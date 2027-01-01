use serde::{Deserialize, Serialize};
use shared::command_policy::{CommandPolicy, CommandRule, CommandWorkspaceAccess, NetworkPolicy};
use shared::error::{Error, Result};
use shared::features::FeatureFlags;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const DEFAULT_WORKSPACES_DIR: &str = ".workspaces";

/// Main configuration structure
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub gateway: GatewayConfig,
    pub agent: AgentConfig,
    #[serde(default = "default_multi_agent_config")]
    pub multi_agent: llm_providers::MultiAgentConfig,
    pub tools: ToolsConfig,
    pub security: SecurityConfig,
    /// Grug Swarm hierarchy tuning. Defaults apply when the section is
    /// absent; a present-but-empty `[swarm]` is rejected by `validate()`
    /// because every field has a non-trivial bound.
    #[serde(default)]
    pub swarm: SwarmConfig,
    /// Brain Router chat-mode tuning. Auto routing is opt-in: defaults apply
    /// when the section is absent (`enabled = false`, `prompt` strategy), so
    /// a config that never mentions `[brain_router]` never re-routes a send
    /// the operator aimed at a pin or the default agent. A present section is
    /// checked by `validate()`: the strategy must be a known variant and, if
    /// set, `router_model` must name a configured agent.
    #[serde(default)]
    pub brain_router: BrainRouterConfig,
    /// Consult (Small-Brain → Big-Brain reach-up) tuning. The inverse-direction
    /// sibling of `swarm`: where `[swarm]` arms a Big Brain to fan work down,
    /// `[consult]` arms a Small Brain to reach up for guidance mid-turn.
    /// Defaults apply when the section is absent (`enabled = true`,
    /// `big_brain_access = "read_only"`); a missing section is always valid.
    #[serde(default)]
    pub consult: ConsultConfig,
    /// `[benchmark_query]` arms an agent with the `benchmark_query` tool so it
    /// can query the benchmark DB conversationally (group task runs by a
    /// dimension, reduce to a metric). Shares the pure `benchmarks::pivot`
    /// with the gateway's `/benchmark-analytics/pivot` endpoint — no raw-SQL
    /// surface. Default `enabled = true`; stays inert until benchmark runs exist.
    #[serde(default)]
    pub benchmark_query: BenchmarkQueryConfig,
    /// `[benchmark_control]` arms an agent with the `benchmark_control` and
    /// `benchmark_inspect` tools so it can create, run, observe, and cancel
    /// benchmarks conversationally — the chat-side mirror of the gateway's
    /// `/api/v1/benchmarks*` surface and the `oxagent benchmark` CLI. Shares the
    /// same `BenchmarkService` core as those surfaces, so logic can't drift.
    /// Default `enabled = true`; mutations are approval-gated under `prompt`.
    #[serde(default)]
    pub benchmark_control: BenchmarkControlConfig,
    /// `[benchmark]` — benchmark-surface execution beyond the in-process loop.
    /// Defaults apply when the section is absent (external Pier execution
    /// disabled).
    #[serde(default)]
    pub benchmark: BenchmarkConfig,
    /// `[grug_agents]` — the config form of the Grug Agents types. The
    /// `default_reasoning` levels apply to sessions without their own
    /// `worker_reasoning`; `named` entries are agent definitions with
    /// file definitions winning over config ones (workspace, then user,
    /// then this table — the skills precedence). An absent section yields
    /// the defaults (no named types).
    #[serde(default)]
    pub grug_agents: GrugAgentsConfig,
    /// `[features]` master switches — the unified feature-flag surface. An
    /// absent section yields all defaults (today's behavior); each flag
    /// AND-composes with any existing fine-grained toggle for the same
    /// surface (e.g. `features.consult` ANDs with `[consult] enabled`).
    /// Adding a flag = one entry in `shared::features` + one gate check
    /// (gate-point map: `docs/feature-flags.md`).
    #[serde(default)]
    pub features: FeatureFlags,
    /// `[web_search]` arms agents with the `web_search` tool — query the web
    /// and get ranked results back as text. The keyless DuckDuckGo backend
    /// works out of the box; `provider = "tavily"`/`"brave"`/`"exa"` plug in
    /// behind the same provider trait once an `api_key_ref` is set (resolved
    /// via the standard `file:`/`env:`/`keyring:` secret mechanism). Default
    /// `enabled = true`.
    #[serde(default)]
    pub web_search: WebSearchConfig,
    /// `[canvas]` tunes the Canvas panel + the agent's `canvas` tool (the
    /// surfaces that show a browser pane or a generated document to the
    /// operator). Defaults apply when the section is absent (enabled,
    /// loopback-only browser tabs, 256 KiB HTML cap, 32 tabs per session).
    #[serde(default)]
    pub canvas: CanvasConfig,
    /// `[goal]` — the session goal runtime: a durable per-session objective
    /// with a lifecycle (active / paused / budget_limited / complete),
    /// bounded autonomous continuation while active, and a completion
    /// verifier the model cannot overrule. Defaults apply when the section
    /// is absent (enabled; self-continuation on; 1600 iterations — eight
    /// times the interactive turn budget; pause after
    /// 3 consecutive failures; verification on).
    #[serde(default)]
    pub goal: GoalConfig,
    /// `[memory]` — database housekeeping (age-based retention sweeps).
    /// Tracking is never optional; the knobs bound how long the audit layer
    /// lives. Defaults apply when the section is absent (30 days of run
    /// diagnostics, 90 days of terminal benchmark runs, transcripts kept
    /// forever, 90 days of `.bak` files, daily sweeps).
    #[serde(default)]
    pub memory: MemoryConfig,
    /// `[mcp]` — Model Context Protocol client wiring: operator-configured
    /// external MCP servers whose tools join the agent's tool surface under
    /// the `mcp__<server>__<tool>` namespace. **Disabled by default** —
    /// enabling spawns external child processes at generation build, so it
    /// is opt-in at the config level, not just the server level.
    #[serde(default)]
    pub mcp: McpConfig,
    /// `[cost]` — pricing for spend surfaces. The built-in catalog in
    /// `shared::model_catalog` seeds known list prices; this section overrides
    /// per model (vendor price changes, aggregator tiers, models the catalog
    /// deliberately skips). An absent section = catalog only. Models with
    /// neither source price as `None` and every surface renders "unknown" —
    /// never a silent zero or an estimate.
    #[serde(default)]
    pub cost: CostConfig,
    /// `[command_center]` — display thresholds for the cross-session board.
    /// Board-only by construction: these knobs decide how the desktop board
    /// SORTS and FOLDS its rows, never what a thread is doing. An absent
    /// section yields the defaults (fold a stall after two hours).
    #[serde(default)]
    pub command_center: CommandCenterConfig,
    /// `[decision]` — the multi-provider decision seam: named backends
    /// (hosted Jev / offline sidecar / deterministic rules) plus the slot
    /// bindings consumers resolve (`router`, `shadow_gates`,
    /// `recovery_triage`, `bench_judge`). Absent section = no decision
    /// providers configured; slots fall back to their built-in behavior.
    #[serde(default)]
    pub decision: shared::decisions::DecisionConfig,
    /// Keys retired from the schema park here. The section parses (so a
    /// migrated file loads everywhere), is never read by any runtime
    /// feature, and round-trips on save. `config migrate` writes it with a
    /// per-key comment; the loader tolerates registered retired keys in
    /// memory WITHOUT writing — see `crate::retired`.
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    pub legacy: toml::Table,
}

/// In-process TLS (`[gateway] tls = { cert = "…", key = "…" }`). Present means
/// a second listener on `port` speaks HTTPS while the plain listener stays on
/// `[gateway] port` for the local clients (the shell's `/health` probe and IPC
/// proxy dial loopback over plain HTTP and must keep working). The pair is what
/// `oxagent gateway cert` mints.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TlsConfig {
    pub cert: std::path::PathBuf,
    pub key: std::path::PathBuf,
    /// The HTTPS listener's port. Absent means `[gateway] port + 1` — a
    /// distinct listener is the point: one port cannot speak both protocols,
    /// and the local clients speak plain HTTP to loopback.
    #[serde(default)]
    pub port: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayConfig {
    pub port: u16,
    pub bind: String,
    pub auth: AuthConfig,
    #[serde(default)]
    pub runtime: GatewayRuntimeConfig,
    /// Retired. The gateway registers no Bonjour/mDNS service: multicast
    /// announced this machine's gateway to every device on the network, which
    /// is reconnaissance a paired-device product does not need to hand out.
    /// Pairing is the QR link, a claim code, or a typed address. The key stays
    /// parseable because gateway configs are `deny_unknown_fields`; `true` is
    /// ignored and warned about once at startup.
    #[serde(default)]
    pub bonjour: bool,
    /// Browser shell policy: omitted uses the pairing lifecycle; explicit
    /// true serves continuously, false disables the shell even during pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_ui: Option<bool>,
    /// Serve HTTPS from this process. Absent (the default) keeps plain HTTP;
    /// a phone on another network needs the certificate to be trusted, so the
    /// pairing payload carries its SHA-256 fingerprint for the client to pin.
    #[serde(default)]
    pub tls: Option<TlsConfig>,
    /// Extra Host values the gateway accepts beyond loopback names and IP
    /// literals. Every request whose `Host` names something else — and whose
    /// `Origin` does, when the header is present — is refused before auth:
    /// a browser tricked into dialing this gateway by an attacker's DNS name
    /// (DNS rebinding) sends that name as `Host`, and this is the wall.
    /// The pairing QR dials IP literals and local clients dial loopback, so
    /// the empty default changes nothing; list a name here only when a real
    /// client reaches the gateway by hostname (a domain you front it with, a
    /// VPN's DNS name). Exact, case-insensitive; no wildcards.
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
}

/// Gateway authentication. `token = None` (absent, or the retired
/// `change-me-in-production` sentinel) means the gateway generates a random
/// per-boot token and hands it to local clients through the token file next
/// to the config (see `gateway_token`). Non-loopback binds require an
/// explicit token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GatewayRuntimeConfig {
    pub background_refresh_seconds: u64,
    pub provider_health_refresh_seconds: u64,
    /// Maximum number of benchmark runs allowed to execute concurrently.
    /// Excess runs are queued until a slot frees up. Clamped to `[1, 8]`.
    pub benchmark_max_concurrency: usize,
    /// Default executions per task cell for runs that don't specify
    /// `--samples`/`samples` explicitly. 1 = one verdict per cell (the
    /// operator's standing default); raise within `[1, 8]` for maj@k voting
    /// with a confidence interval. An explicit per-run `samples` always wins.
    pub benchmark_default_samples: u32,
    /// How many of a run's task cells may execute at once. `1` keeps the
    /// matrix strictly sequential — one cell at a time, in task order.
    ///
    /// Cells own isolated workspaces, sessions, and receipts, so widening this
    /// is a throughput knob rather than a correctness one. It is not
    /// measurement-neutral: parallel cells contend for CPU, disk, and provider
    /// capacity, which moves wall-clock metrics (duration, tokens/sec) without
    /// moving token counts. The runner stamps the value on every run it
    /// starts, so a scorecard always says how it was measured. Clamped to
    /// `[1, 4]` — beyond that the contention costs more than the fan-out wins.
    pub benchmark_cell_concurrency: usize,
    /// How many times a queued inbox message (a followup/steer the operator
    /// queued behind a live run) may be launched before it is parked
    /// `failed`. The drain retries a message whose run died of a transient
    /// failure — a provider flake, a lost run slot — because a queued message
    /// that never runs is invisible to the operator while it silently holds
    /// the session's goal loop. Clamped to `[1, 20]`. A session in autonomous
    /// mode multiplies this by
    /// [`inbox_autonomous_attempt_multiplier`](Self::inbox_autonomous_attempt_multiplier).
    pub inbox_max_attempts: u32,
    /// Base wait before retrying a queued inbox message, doubling per
    /// attempt (30s, 60s, 120s …) and capped at 10 minutes. Only failed
    /// attempts back off; a message queued behind a live run fires as soon as
    /// that run clears. Clamped to `[5, 3600]`.
    pub inbox_retry_backoff_seconds: u64,
    /// Retry-budget multiplier for a session in autonomous mode
    /// (`oxagent.autonomous`): unattended work has no operator watching the
    /// queue, so a flaky provider must not be able to park a message on the
    /// budget an attended session uses. `1` disables the widening. Clamped to
    /// `[1, 10]`.
    pub inbox_autonomous_attempt_multiplier: u32,
}

impl Default for GatewayRuntimeConfig {
    fn default() -> Self {
        Self {
            background_refresh_seconds: 60,
            provider_health_refresh_seconds: 60,
            benchmark_max_concurrency: 1,
            benchmark_default_samples: 1,
            benchmark_cell_concurrency: 1,
            inbox_max_attempts: 5,
            inbox_retry_backoff_seconds: 30,
            inbox_autonomous_attempt_multiplier: 4,
        }
    }
}

impl GatewayRuntimeConfig {
    pub const MIN_REFRESH_SECONDS: u64 = 5;
    pub const MAX_BENCHMARK_CONCURRENCY: usize = 8;
    pub const MAX_BENCHMARK_SAMPLES: u32 = 8;
    pub const MAX_BENCHMARK_CELL_CONCURRENCY: usize = shared::api::MAX_BENCHMARK_CELL_CONCURRENCY;
    pub const MIN_INBOX_ATTEMPTS: u32 = 1;
    pub const MAX_INBOX_ATTEMPTS: u32 = 20;
    pub(crate) const MIN_INBOX_BACKOFF_SECONDS: u64 = 5;
    pub const MAX_INBOX_BACKOFF_SECONDS: u64 = 3600;
    pub const MIN_INBOX_ATTEMPT_MULTIPLIER: u32 = 1;
    pub const MAX_INBOX_ATTEMPT_MULTIPLIER: u32 = 10;

    pub fn effective(&self) -> Self {
        Self {
            background_refresh_seconds: self
                .background_refresh_seconds
                .max(Self::MIN_REFRESH_SECONDS),
            provider_health_refresh_seconds: self
                .provider_health_refresh_seconds
                .max(Self::MIN_REFRESH_SECONDS),
            benchmark_max_concurrency: self
                .benchmark_max_concurrency
                .clamp(1, Self::MAX_BENCHMARK_CONCURRENCY),
            benchmark_default_samples: self
                .benchmark_default_samples
                .clamp(1, Self::MAX_BENCHMARK_SAMPLES),
            benchmark_cell_concurrency: self
                .benchmark_cell_concurrency
                .clamp(1, Self::MAX_BENCHMARK_CELL_CONCURRENCY),
            inbox_max_attempts: self
                .inbox_max_attempts
                .clamp(Self::MIN_INBOX_ATTEMPTS, Self::MAX_INBOX_ATTEMPTS),
            inbox_retry_backoff_seconds: self.inbox_retry_backoff_seconds.clamp(
                Self::MIN_INBOX_BACKOFF_SECONDS,
                Self::MAX_INBOX_BACKOFF_SECONDS,
            ),
            inbox_autonomous_attempt_multiplier: self.inbox_autonomous_attempt_multiplier.clamp(
                Self::MIN_INBOX_ATTEMPT_MULTIPLIER,
                Self::MAX_INBOX_ATTEMPT_MULTIPLIER,
            ),
        }
    }

    /// The attempt budget for one session: the configured base, widened for an
    /// autonomous session. Clamped so a multiplied budget can never exceed
    /// `MAX_INBOX_ATTEMPTS` × `MAX_INBOX_ATTEMPT_MULTIPLIER`.
    pub fn inbox_attempt_budget(&self, autonomous: bool) -> u32 {
        let base = self
            .inbox_max_attempts
            .clamp(Self::MIN_INBOX_ATTEMPTS, Self::MAX_INBOX_ATTEMPTS);
        if !autonomous {
            return base;
        }
        let multiplier = self.inbox_autonomous_attempt_multiplier.clamp(
            Self::MIN_INBOX_ATTEMPT_MULTIPLIER,
            Self::MAX_INBOX_ATTEMPT_MULTIPLIER,
        );
        base.saturating_mul(multiplier)
            .min(Self::MAX_INBOX_ATTEMPTS * Self::MAX_INBOX_ATTEMPT_MULTIPLIER)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// The global default agent — the behavior the CLI's `oxagent agent` and the
/// gateway's default agent run with when no profile is selected. The knobs
/// below that also exist as `[multi_agent.agents.<name>] behavior.*` keys
/// (`max_iterations`, `max_history_window`, `max_tool_output_chars`,
/// `compact_mode`, `tool_use_policy`, `inline_images`, `system_prompt_ids`)
/// are **defaults**: selecting a profile replaces them wholesale with that
/// profile's `behavior` table (see `llm_providers::AgentBehaviorConfig`).
pub struct AgentConfig {
    pub model: String,
    /// The scratch root: holds the ephemeral folders the gateway mints for a
    /// plain New Thread (`<slug>-<16hex>`) and for benchmark cells. It is not
    /// where the operator's own repositories belong — see `projects_root`.
    pub workspace: PathBuf,
    /// Parent directory the desktop "New Project" modal suggests and the CLI's
    /// project flow joins a new folder name onto.
    ///
    /// Deliberately separate from `workspace`: `workspace` is scratch, so
    /// pointing it at the harness checkout (its historical default) nested real
    /// projects inside the product's own repository, where they shared a
    /// directory with throwaway thread folders and could not be cleaned up
    /// safely. The default is home-anchored rather than derived from the
    /// gateway's launch directory, so the suggestion cannot move with the
    /// process's cwd.
    #[serde(default = "default_projects_root")]
    pub projects_root: PathBuf,
    /// Additional directory roots the agent may WRITE in, beyond the
    /// workspace itself.
    /// Reads are not confined, so this knob only widens the write jail:
    /// `edit`/`write`/patch paths and the `process_exec` working directory
    /// accept these roots; sandboxed shell commands gain matching mount
    /// grants when the command's workspace access allows writes. Absolute
    /// paths, at most 8, never inside a masked state dir — enforced by
    /// `Config::validate`. Per-session override: the
    /// `oxagent.additional_workspaces` session metadata key (a JSON array of
    /// absolute paths; setting it replaces this list for that session).
    #[serde(default)]
    pub additional_workspaces: Vec<String>,
    /// Path to persistent SQLite memory storage. Relative paths resolve from workspace.
    #[serde(default = "default_memory_path")]
    pub memory_path: PathBuf,
    /// Ordered system-prompt asset IDs resolved from the SQLite prompt
    /// catalog. Prompt bodies are never embedded in provider configuration.
    #[serde(default)]
    pub system_prompt_ids: Vec<String>,
    /// Runtime-only prompt body resolved from `system_prompt_ids` for the
    /// active provider profile. It is deliberately not persisted.
    #[serde(skip)]
    pub resolved_system_prompt: Option<String>,
    /// Per-run turn ceiling for the default agent. Defaults to
    /// [`llm_providers::DEFAULT_MAX_ITERATIONS`] — the same value a profile's
    /// `behavior` table inherits when it omits the key, so a config that sets
    /// neither surface reads the same on both.
    #[serde(default = "default_max_iterations")]
    pub max_iterations: usize,
    /// Temperature for generation (0.0 - 2.0). An omitted key reads as the
    /// interactive default of 1.0 (see `default_temperature`), never serde's
    /// `f32` fallback of 0.0.
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    /// Max messages sent to LLM per request (older ones are summarized)
    #[serde(default = "default_max_history_window")]
    pub max_history_window: usize,
    /// Max chars of tool output sent to LLM (truncated to save context)
    #[serde(default = "default_max_tool_output")]
    pub max_tool_output_chars: usize,
    /// Use short prompts/schemas for weak local LLMs (Tiny model mode).
    /// Off by default; context compaction is a separate feature.
    #[serde(default)]
    pub compact_mode: bool,
    /// Whether a workspace task needs a concrete tool action before it can
    /// complete. `auto` (the default) lets the model decide;
    /// `required_for_workspace_tasks` opts a profile in — see
    /// `llm_providers::ToolUsePolicy`.
    #[serde(default)]
    pub tool_use_policy: llm_providers::ToolUsePolicy,
    /// Send image attachments as inline multimodal content to the LLM.
    /// Disable for text-only models that cannot process images. Note: there is
    /// no fallback tool — with this off, image attachments are rejected. A
    /// benchmark task that carries image attachments forces this on for its run.
    #[serde(default = "default_true")]
    pub inline_images: bool,
    /// Send audio attachments as inline `input_audio` content to the LLM.
    /// Disable for models that cannot process audio. Same no-fallback rule as
    /// `inline_images`: with this off, audio attachments are rejected at send
    /// rather than silently dropped.
    #[serde(default = "default_true")]
    pub inline_audio: bool,
    /// Keep tools available on image turns. An inline image is context, not a
    /// restriction: the tool surface rides an image turn exactly as it rides a
    /// text turn, so "attach a screenshot, then fix what it shows" is one
    /// agentic turn. Never set from TOML — interactive chats always keep the
    /// surface; the one opt-out is a scored benchmark task's own
    /// `allow_tools_on_image_turns` column (SQLite `benchmark_tasks`), which
    /// `scoped_benchmark_config` copies here for that cell only. The drop is
    /// consistent everywhere: the wire `tools` array, the system-prompt tool
    /// index, and dispatch all agree.
    #[serde(skip, default = "default_true")]
    pub allow_tools_on_image_turns: bool,
    /// Re-send the assistant's prior-turn reasoning/chain-of-thought to the
    /// provider so it carries earlier thinking into the next call (and so
    /// reasoning shows up as its own context-usage slice). On by default.
    /// Disable for a strict OpenAI-compatible server that rejects
    /// `reasoning_content` on input, or to save prompt tokens on long chats.
    #[serde(default = "default_true")]
    pub send_reasoning_in_history: bool,
    /// Cap reasoning replay to the LAST N assistant turns: older
    /// chain-of-thought is persisted and surfaced in the context breakdown
    /// but not re-sent on the wire. `None` (the default) replays all of it —
    /// the long-standing behavior. The autonomous-run lever is
    /// `[goal] autonomous_reasoning_replay_window`, which applies only to
    /// goal-channel runs when no per-session override is set.
    #[serde(default)]
    pub reasoning_replay_window: Option<usize>,
    /// Durable agent-loop runtime behavior.
    #[serde(default, rename = "loop")]
    pub loop_config: AgentLoopConfig,
}

/// The loop's stance toward the model: how readily it holds a response
/// instead of honoring it. The gate registry's tier field is consulted
/// against this value; a gate may only fire when the posture intervenes
/// at least as much as the gate's tier requires. Enum-strict: an unknown
/// value is a config parse error, never a silent fallback.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Posture {
    /// Every gate armed — the posture to hand weak or local models.
    Handholding,
    /// The built-in default: keeps the cheap failure-mode holds
    /// (completion, verification, the tightened tool-required contract),
    /// drops the micromanagement ones.
    #[default]
    Balanced,
    /// Trusts completion: only transport-class recovery and diagnostics
    /// remain; the advisory thrash ladder replaces every hold.
    Trusted,
}

impl Posture {
    /// Per-gate precedence (explicit beats posture): an operator pin
    /// always wins; an unset pin defers to whatever armed the gate for
    /// this posture.
    pub fn pin_over_posture(explicit: Option<bool>, posture_armed: bool) -> bool {
        explicit.unwrap_or(posture_armed)
    }
}

/// Commit attribution mode for session workspaces (`[agent.loop]
/// commit_attribution`). Lowercase on the wire (TOML and the settings PATCH).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CommitAttribution {
    /// Pass commit messages through untouched; remove any managed hook.
    Off,
    /// Strip model-vendor `Co-Authored-By` trailers; add nothing.
    Strip,
    /// Strip model-vendor `Co-Authored-By` trailers and append the OxAgent
    /// trailer, so the platform — not whichever model happened to run — owns
    /// the attribution line.
    #[default]
    OxAgent,
}

impl CommitAttribution {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Strip => "strip",
            Self::OxAgent => "oxagent",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentLoopConfig {
    /// Max LLM calls in a single agent run. Default 200 — generous on
    /// purpose: the completion gate, thrash detection, and context
    /// compaction keep long runs healthy, so the cap only exists to stop a
    /// degenerate loop, not to size normal work.
    pub max_turns: usize,
    /// Output-silence ceiling (seconds) on a single model turn, across the
    /// provider's whole internal retry ladder. A streaming turn slides the
    /// deadline to one interval past its last output chunk, so a turn that
    /// keeps generating is never cut however long it runs — only silence
    /// reaches the ceiling. The per-request stream deadlines (headers, first
    /// body byte, byte-idle, no-output stall) each bound one attempt, but a
    /// stalled upstream retried four times can still park a chat turn for the
    /// better part of an hour with no signal (observed live: three runs frozen
    /// while attempts quietly cycled). On expiry the turn fails loudly as an
    /// LLM error naming the watchdog. Grug workers do not inherit this
    /// watchdog. Defaults to 1800 seconds.
    #[serde(default = "default_loop_max_turn_seconds")]
    pub max_turn_seconds: Option<u64>,
    /// Retained UTF-8 bytes per model output field (answer and reasoning).
    /// Zero uses the hard host ceiling instead of the soft guard.
    pub turn_text_char_cap: usize,
    /// How many times a dispatch ladder walks its candidates before the send
    /// gives up. Round 1 is the ladder as configured; a later round re-walks
    /// it after the backoff below, so a provider that recovers mid-turn is
    /// reached instead of the turn dying on its first pass. Defaults to
    /// **2**. Clamped to `[1, 4]` by `shared::failover::RoundPolicy`.
    pub failover_max_rounds: usize,
    /// Base of the between-round failover backoff, doubling per round (5s,
    /// 10s, 20s …) and drawn with equal jitter so concurrent ladders do not
    /// retry in lockstep. This spaces out the *profile* switch; the provider's
    /// own retry ladder already backs off inside a single attempt. Defaults to
    /// **5**; a base above the cap is pulled down to it.
    pub failover_backoff_base_seconds: u64,
    /// Ceiling on a single between-round failover sleep. Defaults to **60**.
    /// Any value is capped at `shared::failover::MAX_ROUND_BACKOFF_SECONDS`.
    pub failover_backoff_cap_seconds: u64,
    /// Number of consecutive read-only turns without new inspection evidence
    /// before the runner emits an action-oriented nudge.
    pub inspection_nudge_after: usize,
    /// Cold-start grace for the inspection guard, in seconds: the evidence
    /// counters still accumulate, but no nudge fires before a run is this
    /// old — legitimate unfamiliar-repo exploration reads several files in
    /// quick succession right after start. `0` arms the guard immediately.
    pub inspection_grace_seconds: u64,
    /// Optional hard cap on read-only inspection turns in one run. When unset,
    /// fresh discovery uses the normal agent `max_turns` and context budgets;
    /// repeated or failed reads still reach the nudge sooner.
    pub inspection_max_turns: Option<usize>,
    /// Compress history before calls when estimated prompt pressure reaches this ratio.
    pub compression_threshold: f32,
    /// Number of recent messages to protect from compression.
    pub protect_last_n: usize,
    /// Strategy used to summarize the older (pre-window) history during
    /// compaction — both the operator-triggered Compact button and the
    /// automatic mid-turn compaction. Defaults to an LLM-generated semantic
    /// recap ([`CompactionStrategy::Llm`]); set `preview` for the cheaper
    /// lossy one-line digest (no LLM call). The LLM path falls back to the
    /// preview digest on any provider error or timeout, so it can never break
    /// a run.
    pub compaction_strategy: CompactionStrategy,
    /// Auto-compaction throttle: only re-summarize the older prefix with an
    /// LLM call once it has grown by this many messages since the last
    /// summary. Caps the per-turn cost of `compaction_strategy = "llm"` on
    /// long-horizon runs that re-enter auto-compaction every turn under
    /// sustained pressure. Does not affect the operator-triggered Compact
    /// button, which always summarizes fresh.
    pub compaction_resummary_delta: usize,
    /// Context archives kept per session for `compaction_strategy = "archive"`:
    /// when a new archive lands, older archives for the same session beyond
    /// this count are deleted (newest first survive). `0` keeps every archive
    /// ever written. Bound the same way as the tool-output spool: the archive
    /// is a working memory, not a durable transcript — SQLite history remains
    /// the record of record.
    #[serde(default = "default_compaction_archive_retention")]
    pub compaction_archive_retention: usize,
    /// The model's context window in tokens. The auto-compaction budget is
    /// `context_window_tokens * compression_threshold`, so compaction fires at
    /// the right point for the actual model — not a hardcoded 32k. Defaults to
    /// `32_000` (the historical literal) so existing configs keep their
    /// behavior; set it to the real window (e.g. `200_000` for a long-context
    /// cloud model, `8_000` for a small local one) so the meter and the
    /// compression trigger match reality.
    pub context_window_tokens: usize,
    /// Overflow-recovery compaction: when the provider
    /// rejects a request as exceeding the model's *real* context window — the
    /// chars/4 estimate (or the configured `context_window_tokens`) just proved
    /// wrong — the runner forces a deterministic compaction checkpoint (preview
    /// digest, no LLM: recovery must not depend on another successful provider
    /// call) and retries the same turn against the compacted context. Bounded
    /// to [`Self::overflow_recovery_max_attempts`] recoveries per run, after
    /// which the overflow error surfaces as a normal `LlmError`. On by
    /// default: it only acts on the error path where the run would otherwise
    /// die. Set `false` to surface the overflow error immediately.
    pub overflow_recovery: bool,
    /// Headroom the auto-compaction trigger reserves inside the effective
    /// context window: the mid-run and run-start triggers fire when the
    /// projected prompt crosses `effective_window − reserve`, so the prune and
    /// summarize tiers act before the provider's hard wall instead of at it —
    /// a wall-adjacent compaction has no room to work, because the
    /// summarizer call itself must fit the window it is trying to shed.
    /// Defaults to 32,768 (≈ the output reserve plus a decision buffer);
    /// `0` restores the at-the-wall trigger.
    #[serde(default = "default_compaction_reserve_tokens")]
    pub compaction_reserve_tokens: usize,
    /// Fraction of the compression budget (`window × compression_threshold`)
    /// at which mid-run compaction is FORCED deterministically: once the
    /// projected prompt crosses `budget × compaction_force_ratio`, the
    /// iteration boundary compacts and rebuilds instead of relying on the
    /// 80%/95% wrap-up nudges — models that ignore those nudges otherwise
    /// ride from the budget band to the effective-window wall with per-call
    /// prompts far past the budget. Defaults to 0.9 (between the amber and
    /// red meter tiers); `0` restores the nudge-only budget band (the
    /// effective-window wall guard still applies).
    #[serde(default = "default_compaction_force_ratio")]
    pub compaction_force_ratio: f32,
    /// Fraction of the compaction trigger at which the micro-compact tier
    /// clears old tool rows: once the projected prompt crosses
    /// `trigger × microcompact_ratio`, every tool result older than the
    /// newest few renders as a short stub (the full text stays in session
    /// history and the spool), so a run that fires hundreds of small tool
    /// calls cannot balloon the wire past the window no matter how hard it
    /// works. The stub is applied at compile time from a persisted marker —
    /// the session log is never rewritten. Defaults to 0.9; `0` disables the
    /// tier (not recommended on long-horizon sessions).
    #[serde(default = "default_microcompact_ratio")]
    pub microcompact_ratio: f32,
    /// Tool-result rows the micro-compact tier keeps verbatim, counting from
    /// the newest. Older rows render as stubs once the tier fires. The
    /// newest rows are the ones the model is actively reasoning over; 5
    /// covers a turn's working set without re-reading from the spool.
    #[serde(default = "default_microcompact_keep_recent")]
    pub microcompact_keep_recent: usize,
    /// How many independent read-only tool calls one batch may run at once.
    /// A model response is partitioned into contiguous batches: consecutive
    /// parallel-safe invocations (a pure read, no mutation, no approval float,
    /// or a per-invocation classification such as a read-only `process_exec`)
    /// share a wave at this width; any other call is its own ordered batch.
    /// `1` disables every wave. Scored benchmark cells pin `1` so their
    /// durations stay comparable across runs. Defaults to 4.
    #[serde(default = "default_parallel_tool_call_width")]
    pub parallel_tool_call_width: usize,
    /// Bounded re-prompt budget when the model returns a tool call whose
    /// `arguments` never formed valid JSON (including a stream that ended
    /// mid-fragment). Each retry refunds the turn and re-prompts with the
    /// parse error; past the budget the provider error surfaces. Default 3.
    #[serde(default = "default_malformed_tool_arg_retries")]
    pub malformed_tool_arg_retries: usize,
    /// Overflow-recovery compactions allowed per run before the provider's
    /// overflow error surfaces (`overflow_recovery` gates the whole ladder;
    /// this bounds it). Default 2.
    #[serde(default = "default_overflow_recovery_max_attempts")]
    pub overflow_recovery_max_attempts: usize,
    /// Re-presented-evidence calls (reads that show the model something it
    /// has already seen) allowed before the inspection guard's nudge ladder
    /// fires on the repeat signal alone. The ladder spends its budget like
    /// the streak signal (`repeat_after × (nudges spent + 1)`), and
    /// workspace progress resets it — this knob exists so a deployment can
    /// tune the repeat cadence independently of the streak threshold; the
    /// default keeps the two cadences paired. Default 4.
    #[serde(default = "default_inspection_repeat_nudge_after")]
    pub inspection_repeat_nudge_after: usize,
    /// Successful explore-class calls (`read`/`grep`/`glob`) a run may
    /// accumulate with zero delegation calls before the delegation nudge
    /// fires: one bounded system note steering the model to `grug_agent`
    /// for the sweep. Only fires when the delegation family is on the run's
    /// wire AND a roster is bound (the pill's On, a launch stamp, or a
    /// scored surface), once per run, and never under the `trusted`
    /// posture (see `delegation_nudge`). `0` disables the nudge entirely.
    /// Default 8.
    #[serde(default = "default_delegation_nudge_after")]
    pub delegation_nudge_after: usize,
    /// Posture pin for the delegation nudge: `None` follows the registry
    /// tier (armed at `balanced` and `handholding`, silent under
    /// `trusted` — scored cells pin `trusted`, so a scored run never
    /// carries the steer). `Some(true)`/`Some(false)` forces it on/off
    /// regardless of posture.
    #[serde(default)]
    pub delegation_nudge: Option<bool>,
    /// Model-facing context-management tools: register
    /// `get_context_remaining` (the agent reads its live token budget) and
    /// `compact_context` (the agent requests a compaction of its own history —
    /// the model-side equivalent of the operator's Compact action). Default on;
    /// disable to keep the tool surface minimal.
    pub context_tools: bool,
    /// Domain-tool surface policy: domain-scoped tools (the benchmark trio,
    /// `router_probe`, `canvas`, `recall_sessions`, `summarize_paths`) stay off
    /// the wire `tools` array, the system-prompt tool index, and dispatch until
    /// a session admits them — by keyword match on the send, or by a persisted
    /// admission (`oxagent.domain_tools`, stamped by `/benchmark-mode on`, the
    /// operator's domain-tools toggle, or a matching earlier send). The median
    /// coding turn's request carries only the core surface. Admission is
    /// deliberately per-session and sticky, so the provider's prefix cache
    /// survives; a keyword that misses costs one ordinary follow-up send
    /// rather than a schema the turn never needed. Default on; `false` restores
    /// the everything-registered surface for every session.
    #[serde(default = "default_true")]
    pub domain_tools_on_demand: bool,
    /// On-demand nested-instruction injection (agents.md "closest file wins"
    /// semantics): when a run successfully reads or edits a file whose nearest
    /// `AGENTS.md` was not part of the run-start brief (deeper than the static
    /// depth-2 walk, e.g. `crates/agent/src/AGENTS.md`), the runner injects
    /// that file's instructions as a system note at the next tool-iteration
    /// boundary — the per-file proximity rule the spec describes ("the closest
    /// AGENTS.md to the edited file wins") made mechanical. Bounded (a few
    /// files per run, one per boundary). Default on.
    pub nested_instruction_injection: bool,
    /// Inject the workspace-derived instruction-file tiers (repo ancestors,
    /// the workspace root file, the nested depth-2 walk). Turning this off
    /// leaves the files on disk for the agent to read as ordinary content —
    /// only their automatic injection into the brief stops. Scored benchmark
    /// cells running on a copy of the configured workspace itself
    /// (`fixture_kind = "inline"`) set this to `false` via
    /// `scoped_benchmark_config`: the operator's repo conventions are not
    /// part of the construct being measured. Default on.
    #[serde(default = "default_true")]
    pub workspace_instruction_files: bool,
    /// Inject the ancestor instruction tier: `AGENTS.md` files in the
    /// directories strictly between the workspace root and the git repo
    /// toplevel, outermost first. Independent of
    /// [`Self::workspace_instruction_files`], which gates every
    /// workspace-derived tier as one set: a caller can keep the workspace's
    /// own root/nested files (fixture content, for a benchmark cell copied
    /// out of a host repo) while refusing the host repo's conventions above
    /// it. Every scored benchmark cell pins this `false` via
    /// `scoped_benchmark_config` — a fixture cell's workspace is often a
    /// detached worktree of the host repo, and the ancestor walk from the
    /// fixture directory up to that worktree's toplevel reads the host
    /// repo's own root `AGENTS.md`, steering the very run being measured.
    /// Default on.
    #[serde(default = "default_true")]
    pub ancestor_instruction_files: bool,
    /// Optional per-file character cap on instruction-file content in the
    /// workspace brief (the user tier, repo ancestors, the workspace root
    /// file, nested files, and the on-demand mid-run injection). Unset
    /// injects instruction files whole: they are operator-authored
    /// conventions, and head-truncating them amputates exactly the sections
    /// that grew past the budget (a 91 KB AGENTS.md served its identity
    /// section at char 5k while the brief carried only the first 1.6k). Set
    /// this only to protect a very small context window — the
    /// context-pressure meter and compaction report the real cost of the
    /// brief either way.
    #[serde(default)]
    pub max_instruction_file_chars: Option<usize>,
    /// Total character budget for the eagerly-injected instruction tiers
    /// combined (the user tier, repo ancestors, the workspace root file),
    /// applied *after* [`Self::max_instruction_file_chars`] and across the
    /// whole set rather than per file. Default 32 KiB.
    ///
    /// Over budget, the tiers degrade by precedence rather than by truncation
    /// order: the broadest file is dropped whole first (the user tier, then
    /// ancestors outermost-first), because the nearest file is the one whose
    /// rules actually govern the work, and only once the most specific file
    /// alone still does not fit is it head-truncated. A brief that says what it
    /// dropped (`Instruction budget …: omitted …; truncated … from A to B
    /// chars`) rides the injection, so a trimmed convention is never silently
    /// absent. `None` removes the bound entirely.
    ///
    /// The default is deliberately a backstop, not a trim: a normal repo's
    /// tiers fit well inside it, and it only engages on an instruction file
    /// that has grown pathologically. Lower it when the brief is genuinely
    /// crowding the window.
    #[serde(default = "default_instruction_budget_chars")]
    pub instruction_budget_chars: Option<usize>,
    /// Runtime-resolved user-level instruction file (`~/.agents/AGENTS.md`,
    /// the agents.md ecosystem's cross-repo user tier — the instruction-file
    /// sibling of `skills_user_root`). Never set from TOML: the runtime facade
    /// populates it at startup when the file exists, and benchmarks clear it
    /// to `None` (via `scoped_benchmark_config`) so a scored run never
    /// inherits the operator's personal instructions. `None` ⇒ no user tier;
    /// the brief injects workspace-scoped instruction files only.
    #[serde(skip, default)]
    pub user_instructions_file: Option<PathBuf>,
    /// Operator persona: the NAME of the persona file injected as the first
    /// instruction tier of every context build. Resolved per run —
    /// `<workspace>/.oxagent/personas/<name>.md` when it exists (workspace
    /// scope, a per-project voice shadows the user voice), else the
    /// user-scope file the facade resolves into `persona_file`
    /// (`~/.oxagent/personas/<name>.md`). Names are file-stem-safe
    /// (letters, digits, `-`, `_`; enforced by `Config::validate` and
    /// re-checked at resolution) so lookup can never traverse. `None` ⇒ no
    /// persona tier. Personas are operator state, never repo content:
    /// scored cells clear both fields in `scoped_benchmark_config`.
    #[serde(default)]
    pub persona: Option<String>,
    /// Runtime-resolved persona scope roots — the persona siblings of
    /// `skills_user_root`/`skills_bundled_root`. Never set from TOML: the
    /// runtime facade populates them at generation start (user:
    /// `<home>/.oxagent/personas` when the directory exists; bundled:
    /// materialized from the binary into `<config_dir>/personas-bundled/`,
    /// write-if-absent), and `scoped_benchmark_config` clears both. The
    /// agent loop resolves the named persona workspace-scope first, then
    /// user, then bundled.
    #[serde(skip, default)]
    pub persona_user_root: Option<PathBuf>,
    #[serde(skip, default)]
    pub persona_bundled_root: Option<PathBuf>,
    /// Tool-result spooling: when a tool result is
    /// truncated for the model, the full output is written to
    /// `<workspace>/.oxagent/spool/<session>/<name>.txt` and the truncation
    /// marker names the path, so the model can `read` the tail it was denied —
    /// command output usually ends with the interesting part. Default on;
    /// disable to skip the disk write (truncation still applies).
    pub tool_result_spool: bool,
    /// Maximum spool files retained per session. The spool is written once
    /// per distinct truncated tool output and nothing else would bound it —
    /// a long-lived session would grow its spool directory forever. After
    /// each new spool write the oldest files beyond this cap are pruned
    /// (best-effort); deleting a session removes its whole spool directory.
    /// Bounded by default; a large explicit value effectively unbinds.
    /// Meaningless with `tool_result_spool = false` (nothing is written).
    pub spool_retention: usize,
    /// Background process jobs: with `process_exec { background: true }` a
    /// model can launch a sandboxed command that outlives its tool call,
    /// keep working, and collect the result later in the same session
    /// (`process_control` status/wait/kill, completion notices at turn
    /// boundaries). Jobs never outlive their session worker unaccounted —
    /// bounded shutdown drain, kill-on-drop, and the kill-at deadline below
    /// all enforce that. Default on; scored benchmark cells force this off.
    pub background_jobs: bool,
    /// Live background jobs allowed per session. An over-cap launch is a
    /// model-visible error naming the cap and the oldest live job id —
    /// kill-then-relaunch is the model's move. Must be in 1..=16; default 4
    /// (build + dev server + test bundle in parallel).
    pub background_job_cap: usize,
    /// Default kill-at deadline for a background job, in seconds. A
    /// `background: true` launch clamps its per-call `timeout_seconds` into
    /// 1..=this value — the deadline kills the job's process group instead
    /// of the launch call blocking. Must be in 1..=7200; default 1800.
    pub background_job_timeout_seconds: u64,
    /// Commit attribution for session workspaces (`[agent.loop]
    /// commit_attribution`). A managed `prepare-commit-msg` hook rewrites
    /// commit messages before they land: `strip` drops model-vendor
    /// `Co-Authored-By` trailers (GPT, Gemini, … — a model's own
    /// training habit, not anything OxAgent writes); `oxagent` also appends
    /// `Co-Authored-By: OxAgent <noreply@oxagent.dev>` so the platform, not
    /// the model, owns the attribution line. `off` restores stock git
    /// behavior (the hook is removed). The hook is installed into the
    /// workspace's `.git/hooks` right before a `git commit` spawns and never
    /// clobbers a hook OxAgent did not write. Default `oxagent`.
    pub commit_attribution: CommitAttribution,
    /// Maximum flight receipts retained per session. Every OxLoop run
    /// finalizes a receipt (the flight-recorder audit row + its child
    /// tables), so a long-lived session grows its receipt history forever
    /// without this cap. After each run's receipt is persisted the oldest
    /// receipts beyond this cap are pruned for that session (best-effort);
    /// `benchmark_task_runs.receipt_id` is ON DELETE SET NULL, so pruning
    /// never orphans a benchmark run, and scorecards hold results
    /// independently. Bounded by default; a large explicit value effectively
    /// unbinds.
    pub receipt_retention: usize,
    /// Session-recall tool: register
    /// `recall_sessions`, which lets the agent keyword-search past sessions or
    /// load a session's first/last few messages — cross-session memory from
    /// the SQLite store. Pure read. Default on; disable for a minimal tool
    /// surface.
    pub recall_tool: bool,
    /// Canvas tool: register `canvas`, which lets the agent open surfaces in
    /// the desktop Canvas panel for the operator — a loopback browser tab
    /// (`show_url`), a generated self-contained HTML document (`show_html`),
    /// a workspace file (`show_file`), plus `list`/`close`. Display-class:
    /// plan-mode permitted. Default on.
    pub canvas_tool: bool,
    /// Model-driven file-summarization tool:
    /// register `summarize_paths`, which distills workspace files/directories
    /// with a focused one-shot provider call instead of reading them all into
    /// the transcript. Pure read of the workspace (provider call only); the
    /// tool falls back to raw excerpts on any provider failure. Default on.
    pub summarize_tool: bool,
    /// Overlapped background summarization ( — `summarize_start`
    /// / `summarize_end`): under sustained pressure the LLM compaction recap
    /// runs in the background while the current turn continues, and the
    /// previous (stale by at most the throttle delta) summary is served for
    /// the current build — hiding the ~20 s summarizer latency from the hot
    /// path instead of blocking before the next request. The background task
    /// only replaces the cache entry it was spawned from, so it can never
    /// clobber a newer summary or resurrect one for a deleted/reused session.
    /// Default on.
    pub overlapped_summarization: bool,
    /// Keyword-triggered skill injection (OpenHands microagent parity): skills
    /// declaring `triggers` keywords in their SKILL.md frontmatter have their
    /// instructions injected into the workspace brief automatically when a
    /// keyword appears in the incoming user message — the model gets the
    /// relevant knowledge without needing to call `skill_load` first. Bounded
    /// to a few matched skills and a per-skill char cap. Default on.
    pub trigger_skills: bool,
    /// Runtime-resolved user-level skills root (`~/.agents/skills`). Never set
    /// from TOML — the runtime facade populates it at startup so the agent
    /// loop's multi-scope discovery (`SkillCatalog::discover_all`) folds in
    /// user-wide skills alongside the workspace catalog. Benchmarks clear this
    /// to `None` (via `scoped_config`) so isolated fixtures never pick up the
    /// operator's personal skills. `None` ⇒ single-scope workspace discovery.
    #[serde(skip, default)]
    pub skills_user_root: Option<PathBuf>,
    /// Runtime-resolved bundled-skills root (materialized from the OxAgent
    /// binary). Same lifecycle as `skills_user_root`: set by the runtime
    /// facade, cleared for benchmarks.
    #[serde(skip, default)]
    pub skills_bundled_root: Option<PathBuf>,
    /// Fallback headroom: tokens
    /// reserved below `context_window_tokens` when the profile's fallback
    /// providers have smaller windows. `context_window_tokens` stays the
    /// primary's real window (the context meter and model-window reports are
    /// unchanged), but the auto-compaction budget and pressure meter compute
    /// against `context_window_tokens - fallback_buffer_tokens`, so the
    /// accumulated context always fits a smaller-window fallback that takes
    /// over mid-conversation. `None` (the default) reserves nothing.
    pub fallback_buffer_tokens: Option<usize>,
    /// Workspace checkpoint tools: register
    /// `workspace_snapshot` / `workspace_restore`, which pin the workspace
    /// state into a private shadow git repo (`<workspace>/.oxagent/
    /// checkpoints-git/`) and rewind it on demand — a rollback primitive
    /// that never touches the user's own git history. When enabled, the
    /// runner also auto-checkpoints before every mutating tool call so
    /// `/undo` can revert the last
    /// AI edit. Default on; disable for a minimal tool surface.
    pub checkpoint_tools: bool,
    /// Maximum checkpoint commits retained in the workspace's shadow repo.
    /// The auto-checkpoint fires before every mutating tool call, so an
    /// unbounded history grows the shadow repo forever on a daily-driver
    /// workspace; once the commit count passes this cap, the oldest
    /// checkpoints are pruned (best-effort, on the snapshot that crossed
    /// the line). Restore-by-hash is guaranteed for listed checkpoints;
    /// a popped commit stays restorable until the next retention pass.
    /// Bounded by default; a large explicit value effectively unbinds.
    pub checkpoint_retention: usize,
    /// Which token count drives auto-compaction. `Total` (the default) counts
    /// the whole estimated history — the historical behavior. `BodyAfterPrefix`
    /// counts only the marginal body after the provider's cached prefix (the
    /// previous turn's reported `cached_input_tokens`), so providers with
    /// automatic prefix caching (DeepSeek, vLLM, SGLang, …) are compacted by
    /// the cost that actually grows per turn, not by the size of their cached
    /// prefix — fewer compactions on long cached conversations. The hard
    /// window stays enforced via the critical nudge and overflow recovery.
    pub token_limit_scope: AutoCompactTokenLimitScope,
    /// Project-memory tool: register `project_memory`, which lets the model curate a
    /// durable memory file at `<workspace>/.oxagent/project-memory.md`
    /// (rewritten whole, capped at 8 KiB) that is injected into the
    /// workspace brief on every context build (capped at 2,600 chars) —
    /// decisions and conventions survive sessions and compaction. Default on.
    pub project_memory: bool,
    /// Repository map: a ranked symbol index
    /// of the workspace (per-language definition heuristics, reference-graph
    /// PageRank, reference-graph edge weights) is injected into the workspace brief
    /// so the model knows where things live before reading files. Bounded
    /// (file/size/symbol/char caps) and rebuilt per context build. Default
    /// on.
    pub repo_map: bool,
    /// Native repo-index tool family: register the read-only
    /// `repo_context` / `repo_symbols` / `repo_map` tools, backed by an
    /// incremental SQLite/FTS5 index of the session's git workspace stored at
    /// `<workspace>/.oxagent/repo-index.sqlite3`. The family rides a session's
    /// wire only when that session's workspace is a git repository; other
    /// sessions see nothing. The index builds lazily on the first call, never
    /// at session start, and output scales with the live context-pressure tier.
    /// Distinct from [`repo_map`](Self::repo_map) (the brief-injected map) —
    /// this flag governs the queryable tools. Default on; `false` is the
    /// operator's kill switch for the whole family.
    #[serde(default = "default_true")]
    pub repo_index: bool,
    /// Workspace listener probe: TCP listeners on this machine are enumerated
    /// per context build (gateway-side, no sandbox or approval) and injected
    /// into the volatile post-history tail, flagging any dev server that
    /// already runs for the workspace so the model reuses or stops it instead
    /// of launching a duplicate into an occupied port. Ports and pids only —
    /// working directories outside the workspace are never named. Default
    /// on.
    pub workspace_listeners: bool,
    /// Exhausted-context fallback: when the accumulated context has reached
    /// budget and the model is about to give a no-tool-call final answer,
    /// the runner injects a decisive wrap-up prompt (once per run) — the
    /// model must answer now, or record remaining steps, before the provider
    /// rejects the next request. Default on.
    pub exhausted_fallback: bool,
    /// Auto-lint after edits: after a successful
    /// `apply_patch` / `workspace_patch`, the changed files are checked with
    /// a per-language linter (`python3` ast parse for `.py`, `node --check`
    /// for `.js`, `gofmt -l` for `.go`, `cargo check` for `.rs`) through the
    /// same sandboxed exec path as `process_exec`, and the results are
    /// appended to the patch tool's output — syntax/compile errors land in
    /// context immediately instead of waiting for the model to run tests.
    /// Best-effort: a missing linter or a timeout skips that file silently;
    /// a lint problem never fails the patch that produced the change. Default
    /// on.
    pub auto_lint: bool,
    /// Verification nudge: when a run claims a final answer but
    /// edited source files while the workspace has test suites it never
    /// executed, the runner holds completion once and injects a nudge naming
    /// the suites — an agent's own new check scripts don't substitute for the
    /// repo's existing ones. Bounded to one nudge per run; after it fires the
    /// model's next final answer is honored (checkpoint, not a block).
    /// Default on.
    pub verification_nudge: bool,
    /// Narration nudge: when a run ends with zero tool
    /// calls and zero changes and its final prose reads as a mid-thought
    /// "here's what I'm about to do" narration ("Let me …", "then I'll …"),
    /// the runner holds completion once and asks for an actual report — acted
    /// results or a plain statement that the task is finished or blocked.
    /// Bounded to one nudge per run. Default on.
    pub narration_nudge: bool,
    /// Master switch for leaked-markup recovery: recover tool calls a host
    /// Degenerate-reasoning watch: scan each turn's reasoning
    /// for token-salad signatures (HTML tag-fragment floods, tab-separated
    /// word salad — tuned silent on healthy symbol-dense reasoning) and emit
    /// one durable `oxloop.reasoning.degenerate` diagnostic per run. A
    /// collapsing stream burns budget with sane tool calls until the operator
    /// cancels, so the event is the early warning. Diagnostics only — it
    /// never holds a turn. Default on.
    pub reasoning_degeneration_watch: bool,
    /// Task anchor: on long threads (40+ persisted messages),
    /// inject one static anchor line after history — "earlier turns are
    /// completed history; respond to the newest request" — because a deep
    /// transcript is the drift vector: the model re-reads an earlier task and
    /// answers it confidently. Post-history placement keeps the provider's
    /// cached history prefix intact. Default on.
    pub task_anchor: bool,
    /// The loop's stance toward the model (see [`Posture`]). The built-in
    /// default arms every gate; the tier map refines it per gate.
    pub posture: Posture,
    /// Explicit per-gate pins: `None` lets the posture tier map decide,
    /// `Some(true/false)` pins the gate regardless of the dial. The
    /// precedence (`pin_over_posture`) is the agreed cascade ceiling —
    /// finer needs go through recovery profiles.
    pub planning_nudge: Option<bool>,
    /// Pin the completion gate (open todos at a prose final).
    pub completion_gate: Option<bool>,
    /// Pin the repeated-tool-failure tripwire.
    pub repeated_thrash_failure: Option<bool>,
    /// Pin the repeated-tool-success tripwire.
    pub repeated_thrash_success: Option<bool>,
    /// Pin the post-approval execution hold.
    pub post_approval_hold: Option<bool>,
    /// Pin the inspection guard (thrash nudge + action phase).
    pub inspection_guard: Option<bool>,
    /// Post-run hook: an operator-authored shell command
    /// executed after every run reaches a terminal state (completed /
    /// cancelled / failed). Runs through the same sandboxed exec path as
    /// `process_exec` (workspace-scoped, no network, 30s cap) with the run's
    /// metadata in the environment (`OXAGENT_HOOK_SESSION_ID`,
    /// `OXAGENT_HOOK_RUN_ID`, `OXAGENT_HOOK_STATUS`, `OXAGENT_HOOK_TOTAL_TOKENS`,
    /// `OXAGENT_HOOK_WORKSPACE`). Best-effort: a hook failure is logged and
    /// never fails the run. `None` (default) disables it.
    pub post_run_hook: Option<String>,
    /// Prefix-cache stability: when `true`, the
    /// wire `tools` array is frozen to the run-start surface for the entire
    /// run. Plan mode, the start-of-run phase gate, and the inspection
    /// action-phase keep their *execute-time* read-only rejections (the
    /// model-visible "plan mode is active" / "investigation phase is active"
    /// errors) and do not mutate the serialized `tools` field mid-run —
    /// each such flip would invalidate the provider's prefix cache (DeepSeek
    /// automatic disk caching, vLLM/SGLang prefix caching, …) from the tools
    /// section onward. The model may *see* the full surface while gated; it
    /// cannot *use* mutating tools. Set `false` for the historical filtered
    /// wire surface (smaller, gate-shaped tool list at the cost of a cache
    /// miss per gate transition). Default on.
    pub stable_tool_surface: bool,
}

fn default_compaction_reserve_tokens() -> usize {
    shared::compaction::DEFAULT_COMPACTION_RESERVE_TOKENS
}
fn default_compaction_force_ratio() -> f32 {
    0.9
}
fn default_compaction_archive_retention() -> usize {
    5
}
fn default_microcompact_ratio() -> f32 {
    0.9
}
fn default_microcompact_keep_recent() -> usize {
    5
}
fn default_parallel_tool_call_width() -> usize {
    4
}
fn default_malformed_tool_arg_retries() -> usize {
    3
}
fn default_overflow_recovery_max_attempts() -> usize {
    2
}
fn default_inspection_repeat_nudge_after() -> usize {
    4
}
fn default_delegation_nudge_after() -> usize {
    8
}

/// A persona name must be a safe file stem: resolution joins it into
/// `~/.oxagent/personas/<name>.md` and `<workspace>/.oxagent/personas/<name>.md`,
/// so anything that could traverse is rejected before it reaches a path.
pub fn persona_name_is_valid(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

impl Default for AgentLoopConfig {
    fn default() -> Self {
        Self {
            max_turns: 200,
            max_turn_seconds: default_loop_max_turn_seconds(),
            turn_text_char_cap: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
            failover_max_rounds: shared::failover::DEFAULT_MAX_ROUNDS,
            failover_backoff_base_seconds: shared::failover::DEFAULT_ROUND_BACKOFF_BASE_SECONDS,
            failover_backoff_cap_seconds: shared::failover::DEFAULT_ROUND_BACKOFF_CAP_SECONDS,
            inspection_nudge_after: 4,
            inspection_grace_seconds: 30,
            inspection_max_turns: None,
            compression_threshold: 0.80,
            protect_last_n: 20,
            compaction_strategy: CompactionStrategy::default(),
            compaction_resummary_delta: 8,
            compaction_archive_retention: default_compaction_archive_retention(),
            context_window_tokens: shared::compaction::DEFAULT_CONTEXT_WINDOW_TOKENS,
            overflow_recovery: true,
            compaction_reserve_tokens: default_compaction_reserve_tokens(),
            compaction_force_ratio: default_compaction_force_ratio(),
            microcompact_ratio: default_microcompact_ratio(),
            microcompact_keep_recent: default_microcompact_keep_recent(),
            parallel_tool_call_width: default_parallel_tool_call_width(),
            malformed_tool_arg_retries: default_malformed_tool_arg_retries(),
            overflow_recovery_max_attempts: default_overflow_recovery_max_attempts(),
            inspection_repeat_nudge_after: default_inspection_repeat_nudge_after(),
            delegation_nudge_after: default_delegation_nudge_after(),
            delegation_nudge: None,
            context_tools: true,
            domain_tools_on_demand: true,
            nested_instruction_injection: true,
            workspace_instruction_files: true,
            ancestor_instruction_files: true,
            max_instruction_file_chars: None,
            instruction_budget_chars: default_instruction_budget_chars(),
            user_instructions_file: None,
            persona: None,
            persona_user_root: None,
            persona_bundled_root: None,
            tool_result_spool: true,
            spool_retention: 64,
            background_jobs: true,
            background_job_cap: 4,
            background_job_timeout_seconds: 1_800,
            commit_attribution: CommitAttribution::default(),
            receipt_retention: 100,
            recall_tool: true,
            canvas_tool: true,
            summarize_tool: true,
            overlapped_summarization: true,
            trigger_skills: true,
            skills_user_root: None,
            skills_bundled_root: None,
            fallback_buffer_tokens: None,
            checkpoint_tools: true,
            checkpoint_retention: 200,
            token_limit_scope: AutoCompactTokenLimitScope::default(),
            project_memory: true,
            repo_map: true,
            repo_index: true,
            workspace_listeners: true,
            exhausted_fallback: true,
            auto_lint: true,
            verification_nudge: true,
            narration_nudge: true,
            reasoning_degeneration_watch: true,
            task_anchor: true,
            posture: Posture::default(),
            planning_nudge: None,
            completion_gate: None,
            repeated_thrash_failure: None,
            repeated_thrash_success: None,
            post_approval_hold: None,
            inspection_guard: None,
            post_run_hook: None,
            stable_tool_surface: true,
        }
    }
}

/// How the older (pre-window) history is summarized during context compaction.
///
/// `Llm` (the default) asks the session's provider for a semantic recap that
/// preserves goals, decisions, file/command outcomes, and errors; on any
/// provider error or timeout it transparently falls back to the preview
/// digest so a summarization failure can never break a run. `Preview` skips
/// the LLM call entirely and uses the cheap lossy one-line digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CompactionStrategy {
    /// Lossy one-line-preview digest (`[Role] <80 chars>`, tool messages
    /// skipped). No LLM call. The historical behavior and the always-safe
    /// fallback for [`Self::Llm`].
    Preview,
    /// Semantic LLM recap of the older prefix. Falls back to [`Self::Preview`]
    /// on any provider error or timeout.
    #[default]
    Llm,
    /// Hybrid context archive: the older prefix is written verbatim to
    /// `.oxagent/compaction/<session>/archive-<hash>.md` inside the session's
    /// workspace, and the in-context summary becomes a pointer to that file
    /// plus the preview digest as a table of contents — the model keeps a
    /// cheap digest in context and recovers any elided detail by grepping the
    /// archive on demand. No LLM call. Falls back to [`Self::Preview`] when
    /// the file cannot be written. Scored benchmark cells pin [`Self::Preview`]
    /// so a cell never writes into its fixture workspace.
    Archive,
}

impl CompactionStrategy {
    /// The config/API token for this strategy, shared by `[agent.loop]
    /// compaction_strategy`, the agent-loop settings route, and receipts.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Preview => "preview",
            Self::Llm => "llm",
            Self::Archive => "archive",
        }
    }
}

/// Which token count drives the auto-compaction trigger and pressure meter
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoCompactTokenLimitScope {
    /// Count the whole estimated history (the historical behavior).
    #[default]
    Total,
    /// Count only the marginal body after the provider's cached prefix: the
    /// estimated history minus the previous turn's reported
    /// `cached_input_tokens`. Providers with automatic prefix caching then
    /// compact by the cost that grows per turn rather than by the size of
    /// the cached prefix.
    BodyAfterPrefix,
}

pub fn default_workspace_path() -> PathBuf {
    let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    workspace_base_dir(&current_dir).join(DEFAULT_WORKSPACES_DIR)
}

/// Directories an operator's own repositories most plausibly live in, most
/// idiomatic first. Probed under the home directory only: a projects root is a
/// human convention, never a property of the harness checkout.
const PROJECTS_ROOT_CANDIDATES: [&str; 3] = ["Developer", "Projects", "Code"];

/// Resolve the default projects root from `dirs::home_dir()`.
pub fn default_projects_root() -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    projects_root_under(&home, Path::is_dir)
}

/// Pick the first candidate that `is_dir` accepts, falling back to the
/// preferred name so the suggestion is a path the operator can edit rather
/// than an empty field.
pub(crate) fn projects_root_under(home: &Path, is_dir: impl Fn(&Path) -> bool) -> PathBuf {
    PROJECTS_ROOT_CANDIDATES
        .iter()
        .map(|name| home.join(name))
        .find(|candidate| is_dir(candidate))
        .unwrap_or_else(|| home.join(PROJECTS_ROOT_CANDIDATES[0]))
}

fn workspace_base_dir(current_dir: &Path) -> PathBuf {
    current_dir
        .ancestors()
        .find(|path| path.join(".git").exists())
        .unwrap_or(current_dir)
        .to_path_buf()
}

fn default_max_history_window() -> usize {
    40
}
/// The `[agent]` table's turn ceiling when the key is absent. One constant
/// with the per-profile `behavior` default, so the two config surfaces cannot
/// drift to different "unset" meanings.
fn default_max_iterations() -> usize {
    llm_providers::DEFAULT_MAX_ITERATIONS
}

/// Interactive `[agent]` temperature default. Vendor reasoning models publish
/// eval configs at 1.0 and degrade under greedy decoding, so an omitted
/// `temperature` must read as 1.0 — not serde's `f32` fallback of 0.0. Mirrors
/// `llm_providers::ProviderConfig`'s own `default_temperature`, so the `[agent]`
/// table and every profile agree on what "unset" means.
fn default_temperature() -> f32 {
    1.0
}
fn default_memory_path() -> PathBuf {
    dirs::home_dir().map_or_else(
        || std::env::temp_dir().join("oxagent").join("memory.db"),
        |h| h.join(".oxagent").join("memory.db"),
    )
}
/// The built-in tool-output cap. Doubles as the "auto" sentinel: a configured
/// value equal to this lets the agent scale the cap with the model's context
/// window; any other value pins it (see the agent crate's
/// `effective_tool_output_cap`).
pub const DEFAULT_MAX_TOOL_OUTPUT_CHARS: usize = 4000;
/// The context window at which the agent crate's auto cap scales up, and the
/// threshold `Config::validate`'s explicit-pin advisory uses to mean
/// "wide-window model". Shared here so the advisory and the scaling cannot
/// drift.
pub const WIDE_CONTEXT_TOKENS: usize = 256_000;
fn default_max_tool_output() -> usize {
    DEFAULT_MAX_TOOL_OUTPUT_CHARS
}
fn default_true() -> bool {
    true
}
/// The shipped total bound on eagerly-injected instruction prose: 32 KiB of
/// characters. Sized as a backstop — a normal repo's user + root tiers fit well
/// inside it (this repo's two are ~28 KB together), and it exists to stop one
/// pathologically-grown instruction file from crowding the window, not to trim
/// ordinary repos. See [`AgentLoopConfig::instruction_budget_chars`].
const DEFAULT_INSTRUCTION_BUDGET_CHARS: usize = 32 * 1024;
fn default_instruction_budget_chars() -> Option<usize> {
    Some(DEFAULT_INSTRUCTION_BUDGET_CHARS)
}

pub fn default_multi_agent_config() -> llm_providers::MultiAgentConfig {
    let mut agents = HashMap::new();
    agents.insert(
        "local".to_string(),
        llm_providers::AgentConfig {
            name: "Local".to_string(),
            name_is_custom: true,
            archived: false,
            provider: llm_providers::ProviderConfig {
                base_url: "http://localhost:1234/v1".to_string(),
                api_key_ref: None,
                model: "auto".to_string(),
                // Interactive default (see AgentConfig::default); the scored
                // benchmark path keeps its own greedy default.
                temperature: 1.0,
                reasoning_effort: None,
                thinking_style: None,
                timeout_seconds: 600,
                max_retries: 3,
                provider_type: Some(llm_providers::ProviderType::Local),
                api_mode: llm_providers::ApiMode::ChatCompletions,
                auth_mode: llm_providers::AuthMode::ApiKey,
                experimental_text_tool_protocol: false,
                recover_leaked_tool_calls: false,
                vision: false,
                fallback_providers: Vec::new(),
                request_options: BTreeMap::new(),
                headers: BTreeMap::new(),
                stream_output_char_cap: None,
                stream_stall_seconds: None,
                secret_configured: false,
            },
            behavior: llm_providers::AgentBehaviorConfig::default(),
            role: llm_providers::AgentRole::Big,
            connection: None,
        },
    );

    llm_providers::MultiAgentConfig {
        catalog_version: None,
        agents,
        connections: HashMap::new(),
        default_agent: Some("local".to_string()),
        default_project_agent: None,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolsConfig {
    /// Tools to disable (all others are enabled by default).
    #[serde(default)]
    pub disabled: Vec<String>,
    /// Per-tool configuration overrides, keyed by tool name.
    #[serde(default)]
    pub overrides: HashMap<String, HashMap<String, serde_json::Value>>,
}

/// Environment variables the sandbox child-env builder owns (`PATH`, `HOME`,
/// `USERPROFILE`, the temp dirs, the locale set, the git identity, and the
/// identity vars it derives). `security.extra_child_env` must not override
/// these — they are what keeps the child's filesystem view and toolchain
/// resolution predictable, and a config override would silently change
/// sandbox semantics for every command.
pub const SECURITY_OWNED_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "TERM",
    "NO_COLOR",
    "USER",
    "LOGNAME",
    "USERNAME",
    "RUSTUP_HOME",
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "EMAIL",
    "GIT_TERMINAL_PROMPT",
    "GH_PROMPT_DISABLED",
    "OXAGENT_SANDBOX",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecurityConfig {
    #[serde(rename = "sandbox_mode")]
    pub sandbox_mode: SandboxMode,
    /// Approval policy governing which tool classes (shell, file writes) require
    /// a human approval stop. Replaces the former `command_approval`
    /// (`never`/`review`/`always`) which only gated shell and silently treated
    /// `review` and `always` as identical.
    #[serde(default)]
    pub approval_policy: ApprovalPolicy,
    /// Command prefixes that can run without an approval stop when the policy
    /// would otherwise require one.
    #[serde(default)]
    pub approved_command_prefixes: Vec<String>,
    /// Command prefixes blocked regardless of approval mode or allow grants.
    #[serde(default)]
    pub denied_command_prefixes: Vec<String>,
    /// Commands the operator authorizes the agent to request. Approval settings
    /// are a second gate and cannot expand this policy.
    #[serde(default = "default_operator_command_policy")]
    pub command_policy: CommandPolicy,
    /// Extra directories for per-user toolchain managers (e.g.
    /// `~/.swiftly/bin`, `~/.cargo/bin`, uv's `~/.local/bin` shims), which
    /// live outside the fixed safe child PATH (e2e audit F2). The declaration
    /// is the strongest PATH lever the product has: the dirs lead the
    /// sandboxed child's PATH and the full-access child's PATH, and bare
    /// `process_exec` commands resolve through them ahead of the host PATH —
    /// so a declared `python3` shim wins over Apple's `/usr/bin/python3` on a
    /// GUI-launched gateway. A leading `~` expands to the home directory;
    /// every entry must be absolute after expansion. The same dirs get
    /// sandbox read access.
    #[serde(default)]
    pub extra_child_path_dirs: Vec<String>,
    /// Extra environment variables injected into every sandboxed child (the
    /// operator-declared machine facts a toolchain needs to run: a
    /// `DEVELOPER_DIR` pointing at full Xcode on an xcode-select-CLT Mac,
    /// `ANDROID_HOME`, a `JAVA_HOME`, …). The child env is built from a fixed
    /// allowlist — arbitrary host variables are deliberately not forwarded —
    /// so machine-specific values land here once, in config, instead of being
    /// rediscovered by the agent per session. Values are literal (no
    /// expansion); sandbox filesystem access is unchanged — an env value never
    /// widens what the child may read or write. Keys must not be empty and
    /// must survive `Config::validate`'s reserved-name check: PATH, HOME,
    /// USERPROFILE, TMPDIR, and their siblings are owned by the sandbox
    /// builder and rejected here.
    #[serde(default)]
    pub extra_child_env: std::collections::BTreeMap<String, String>,
    #[serde(default = "default_operator_network_policy")]
    pub network_policy: NetworkPolicy,
    /// Operator-declared read roots for the shell sandbox: absolute
    /// directories a read-only command's path operands may name, granted
    /// read access in the Seatbelt/bwrap/Landlock profile. The philosophy
    /// bridge between the file tools (free reads anywhere on disk) and the
    /// shell tools (paths the sandbox mount actually covers): `diff
    /// /Applications/Xcode.app/.../SwiftUI.swiftmodule` runs without
    /// symlink bridges while writes stay jailed. Same validation as
    /// additional workspaces — absolute, no `..`, never the filesystem
    /// root, never overlapping masked operator state. The working
    /// directory stays jailed to the workspace ∪ additional workspaces; a
    /// read root never widens writes.
    #[serde(default)]
    pub sandbox_read_roots: Vec<String>,
    /// Land gate (the documented "Part 2"): under the
    /// Full Access composition (`unattended` + `full-access`), `git commit`,
    /// `git push`, and `git tag` pause on the approval floater even though
    /// every other shell command auto-runs — the operator decides when work
    /// lands. `true` restores fully-automatic landing. A session "Always
    /// allow" grant on the command short-circuits the gate either way, and
    /// approval policies below `unattended` already prompt on their own.
    #[serde(default)]
    pub allow_full_access_land: bool,
}

impl SecurityConfig {
    /// The validated `[security] sandbox_read_roots` as canonical
    /// `PathBuf`s. Callers run this per exec; config validation already
    /// guaranteed the entries, so the best-effort canonicalization here only
    /// resolves spelling (symlinks, `/var` vs `/private/var`).
    pub fn resolved_sandbox_read_roots(&self) -> Vec<std::path::PathBuf> {
        self.sandbox_read_roots
            .iter()
            .filter_map(|raw| {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return None;
                }
                let path = std::path::PathBuf::from(trimmed);
                Some(path.canonicalize().unwrap_or(path))
            })
            .collect()
    }
    /// The extra child-PATH dirs as absolute `PathBuf`s, with a leading `~`
    /// expanded to the home directory. `Config::validate` rejects entries that
    /// are not absolute after expansion, so callers can rely on these being
    /// well-formed.
    pub fn resolved_extra_child_path_dirs(&self) -> Vec<std::path::PathBuf> {
        let home = dirs::home_dir();
        self.extra_child_path_dirs
            .iter()
            .map(|raw| {
                let raw = raw.trim();
                if let Some(rest) = raw.strip_prefix("~/") {
                    if let Some(home) = &home {
                        return home.join(rest);
                    }
                }
                std::path::PathBuf::from(raw)
            })
            .collect()
    }
}

pub(crate) fn default_operator_command_policy() -> CommandPolicy {
    use CommandWorkspaceAccess::{None, ReadOnly, ReadWrite};
    CommandPolicy(vec![
        CommandRule::new("rg", Vec::<String>::new(), ReadOnly, 120),
        CommandRule::new("ls", Vec::<String>::new(), ReadOnly, 120),
        CommandRule::new("cat", Vec::<String>::new(), ReadOnly, 120),
        CommandRule::new("head", Vec::<String>::new(), ReadOnly, 120),
        CommandRule::new("tail", Vec::<String>::new(), ReadOnly, 120),
        CommandRule::new("sed", Vec::<String>::new(), ReadOnly, 120),
        CommandRule::new("grep", Vec::<String>::new(), ReadOnly, 120),
        CommandRule::new("find", Vec::<String>::new(), ReadOnly, 120),
        CommandRule::new("sort", Vec::<String>::new(), ReadOnly, 120),
        CommandRule::new("wc", Vec::<String>::new(), ReadOnly, 120),
        CommandRule::new("file", Vec::<String>::new(), ReadOnly, 120),
        CommandRule::new("stat", Vec::<String>::new(), ReadOnly, 120),
        CommandRule::new("tree", Vec::<String>::new(), ReadOnly, 120),
        // Timestamp minting is a pure environment read — models reaching for
        // it are usually dating durable records (ledgers, reports), and a
        // policy float per `date` call is pure friction on that path.
        CommandRule::new("date", Vec::<String>::new(), ReadOnly, 30),
        // Environment probes (`which <runtime>`, `<runtime> --version`).
        // Version/name probes are read-only environment reads, and every one
        // that policy-denies burns a full round-trip on the way to real work
        // — one session stacked five denials (`uv --version`, `nodejs
        // --version`, `deno --version`, `bash -lc command -v node`,
        // `/opt/homebrew/bin/node --version`) probing for runtimes. Shell
        // wrappers (`bash -lc command -v …`) stay excluded — arg-level
        // policy matching cannot see through them; the exec-able equivalent
        // is `which`.
        CommandRule::new("which", Vec::<String>::new(), ReadOnly, 30),
        CommandRule::new("uv", ["--version"], ReadOnly, 30),
        CommandRule::new("uv", ["-V"], ReadOnly, 30),
        CommandRule::new("cargo", ["--version"], ReadOnly, 30),
        CommandRule::new("cargo", ["-V"], ReadOnly, 30),
        CommandRule::new("python", ["--version"], ReadOnly, 30),
        CommandRule::new("python3", ["--version"], ReadOnly, 30),
        CommandRule::new("nodejs", ["--version"], ReadOnly, 30),
        CommandRule::new("nodejs", ["-v"], ReadOnly, 30),
        // `node` is the macOS/Homebrew binary name — the `nodejs` rows cover
        // the Debian-ism only, and a cell burns a
        // denial on `node --version` before reaching real work.
        CommandRule::new("node", ["--version"], ReadOnly, 30),
        CommandRule::new("node", ["-v"], ReadOnly, 30),
        CommandRule::new("deno", ["--version"], ReadOnly, 30),
        CommandRule::new("bun", ["--version"], ReadOnly, 30),
        CommandRule::new("go", ["version"], ReadOnly, 30),
        // Apple toolchain probes (the iOS daily-driver loop). SDK discovery,
        // tool lookup, and simulator inspection are pure reads — without
        // these rows every `xcrun --show-sdk-path` / `simctl list` floats an
        // approval, and a live iOS session rebuilt wrapper scripts to dodge
        // them. Per-SDK probe rows are exact prefixes: a bare `--sdk` row
        // would also match `xcrun --sdk X swiftc …`, executing a compiler
        // under a read-only classification.
        CommandRule::new("xcrun", ["--version"], ReadOnly, 30),
        CommandRule::new("xcrun", ["--find"], ReadOnly, 30),
        CommandRule::new("xcrun", ["--show-sdk-path"], ReadOnly, 30),
        CommandRule::new("xcrun", ["--show-sdk-version"], ReadOnly, 30),
        CommandRule::new(
            "xcrun",
            ["--sdk", "macosx", "--show-sdk-path"],
            ReadOnly,
            30,
        ),
        CommandRule::new(
            "xcrun",
            ["--sdk", "iphoneos", "--show-sdk-path"],
            ReadOnly,
            30,
        ),
        CommandRule::new(
            "xcrun",
            ["--sdk", "iphonesimulator", "--show-sdk-path"],
            ReadOnly,
            30,
        ),
        CommandRule::new(
            "xcrun",
            ["--sdk", "watchsimulator", "--show-sdk-path"],
            ReadOnly,
            30,
        ),
        CommandRule::new("xcrun", ["simctl", "list"], ReadOnly, 120),
        CommandRule::new("xcrun", ["simctl", "status"], ReadOnly, 60),
        CommandRule::new("xcrun", ["simctl", "get_app_container"], ReadOnly, 30),
        // `xctrace list` is the profiling capability probe (devices,
        // templates, instruments) and the one xctrace verb that never attaches
        // to a target — how a run proves the toolchain is alive before
        // spending anything on a recording. Both spellings, because the shim
        // is on PATH as well as under `xcrun`.
        CommandRule::new("xcrun", ["xctrace", "list"], ReadOnly, 120),
        CommandRule::new("xctrace", ["list"], ReadOnly, 120),
        CommandRule::new("xcodebuild", ["-version"], ReadOnly, 30),
        CommandRule::new("xcodebuild", ["-showsdks"], ReadOnly, 30),
        CommandRule::new("xcodebuild", ["-list"], ReadOnly, 120),
        CommandRule::new("xcodebuild", ["-showBuildSettings"], ReadOnly, 120),
        CommandRule::new("mkdir", ["-p"], ReadWrite, 120),
        CommandRule::new("pwd", Vec::<String>::new(), None, 30),
        CommandRule::new("git", ["--version"], ReadOnly, 30),
        CommandRule::new("git", ["status"], ReadOnly, 120),
        // `rev-parse` is how a run locates its own repository root, HEAD, and
        // git dir — the first thing a lost agent reaches for, and the verb the
        // tool-side subcommand gate already admits. Without the rule it dies as
        // a policy denial the approval path never sees.
        CommandRule::new("git", ["rev-parse"], ReadOnly, 120),
        CommandRule::new("git", ["diff"], ReadOnly, 120),
        CommandRule::new("git", ["log"], ReadOnly, 120),
        CommandRule::new("git", ["show"], ReadOnly, 120),
        CommandRule::new("git", ["branch"], ReadOnly, 120),
        // Read-only repository inspection. A live swarm session burned ~10
        // turns on policy denials reaching for exactly these (`git
        // show --stat <sha>`, `git cat-file -p <sha>:<path>`, `git worktree
        // list`, `git for-each-ref`, `git fsck --unreachable`) while trying
        // to verify child commits. `worktree` is scoped to the read-only
        // `list` subcommand — `worktree add/remove/prune` are writes and
        // stay excluded.
        CommandRule::new("git", ["blame"], ReadOnly, 120),
        CommandRule::new("git", ["cat-file"], ReadOnly, 120),
        CommandRule::new("git", ["describe"], ReadOnly, 120),
        CommandRule::new("git", ["for-each-ref"], ReadOnly, 120),
        CommandRule::new("git", ["fsck"], ReadOnly, 120),
        CommandRule::new("git", ["ls-files"], ReadOnly, 120),
        CommandRule::new("git", ["ls-tree"], ReadOnly, 120),
        CommandRule::new("git", ["reflog"], ReadOnly, 120),
        CommandRule::new("git", ["shortlog"], ReadOnly, 120),
        CommandRule::new("git", ["worktree", "list"], ReadOnly, 120),
        // VCS write verbs: staging, committing, branching, and switching are
        // how landed work becomes a commit — without them the agent can write
        // code all day and never land it, and every `git commit` dies as a
        // hard policy rejection the approval path never sees (e2e soak F9:
        // twelve identical rejections, no floater, a retry spiral). ReadWrite
        // (not ReadOnly) so the `prompt` approval policy still floats them
        // like any other mutation — the sandboxed child also gets a synthetic
        // Git identity since it cannot read the operator's gitconfig.
        // Deliberately EXCLUDED: `push`/`pull`/`fetch` (network + externally
        // visible) and the discard verbs `reset`/`clean`/`checkout`/`restore`/
        // `rebase` (they destroy workspace state rather than land it — the
        // same class the full-access audit warning flags; `git switch` covers
        // modern branch changing). Those stay behind an explicit operator rule.
        CommandRule::new("git", ["add"], ReadWrite, 120),
        CommandRule::new("git", ["commit"], ReadWrite, 120),
        CommandRule::new("git", ["switch"], ReadWrite, 120),
        CommandRule::new("git", ["stash"], ReadWrite, 120),
        CommandRule::new("git", ["tag"], ReadWrite, 120),
        CommandRule::new("git", ["merge"], ReadWrite, 120),
        CommandRule::new("git", ["mv"], ReadWrite, 120),
        CommandRule::new("git", ["rm"], ReadWrite, 120),
        // Test runners across the common stacks. ReadWrite because running a
        // suite writes artifacts (`__pycache__`, `target/`, `node_modules/`,
        // build outputs); network stays off by default. Without these the agent
        // can write code for any stack but cannot execute its own tests — the
        // one capability a coding daily-driver cannot lack.
        CommandRule::new("cargo", ["fmt"], ReadWrite, 300).with_leading_args([
            "--offline",
            "--frozen",
            "--locked",
        ]),
        CommandRule::new("cargo", ["build"], ReadWrite, 600).with_leading_args([
            "--offline",
            "--frozen",
            "--locked",
        ]),
        CommandRule::new("cargo", ["check"], ReadWrite, 600).with_leading_args([
            "--offline",
            "--frozen",
            "--locked",
        ]),
        CommandRule::new("cargo", ["test"], ReadWrite, 600).with_leading_args([
            "--offline",
            "--frozen",
            "--locked",
        ]),
        CommandRule::new("cargo", ["clippy"], ReadWrite, 600).with_leading_args([
            "--offline",
            "--frozen",
            "--locked",
        ]),
        CommandRule::new("cargo", ["metadata"], ReadOnly, 120).with_leading_args([
            "--offline",
            "--frozen",
            "--locked",
        ]),
        CommandRule::new("cargo", ["tree"], ReadOnly, 120).with_leading_args([
            "--offline",
            "--frozen",
            "--locked",
        ]),
        CommandRule::new("cargo", ["rustc"], ReadWrite, 600).with_leading_args([
            "--offline",
            "--frozen",
            "--locked",
        ]),
        CommandRule::new("cargo", ["generate-lockfile"], ReadWrite, 120).with_leading_args([
            "--offline",
            "--frozen",
            "--locked",
        ]),
        CommandRule::new("rustc", Vec::<String>::new(), ReadWrite, 600),
        // Python project commands use uv so the project's dependencies and
        // virtual environment are respected (`uv run python`, `uv run pytest`).
        CommandRule::new("uv", ["run"], ReadWrite, 300),
        // The bare name is what models type, and on a host whose only
        // interpreter is `python3` the call fails on the spelling either way.
        // The `--version` row above stays more specific, so probes remain reads.
        CommandRule::new("python", Vec::<String>::new(), ReadWrite, 120),
        CommandRule::new("python3", Vec::<String>::new(), ReadWrite, 120),
        CommandRule::new("pytest", Vec::<String>::new(), ReadWrite, 120),
        CommandRule::new("node", Vec::<String>::new(), ReadWrite, 120),
        CommandRule::new("npm", Vec::<String>::new(), ReadWrite, 300),
        CommandRule::new("npx", Vec::<String>::new(), ReadWrite, 300),
        CommandRule::new("go", Vec::<String>::new(), ReadWrite, 300),
        // iOS simulator lifecycle, artifact capture, and the build loop — the
        // mutation half of the Apple rows above. ReadWrite (not ReadOnly):
        // boot/shutdown/install/launch/terminate mutate device state, `io`
        // writes capture artifacts, and `xcodebuild` builds/test write derived
        // data — under `prompt` each prefix floats an approval once, and the
        // floater's Always-allow covers the prefix thereafter. `simctl spawn`
        // and `simctl io` prefix-match their whole sub-surfaces on purpose:
        // log capture, screenshot, and video are the sanctioned evidence
        // path, and narrower rows would re-fragment it.
        CommandRule::new("xcrun", ["simctl", "io"], ReadWrite, 120),
        CommandRule::new("xcrun", ["simctl", "spawn"], ReadWrite, 300),
        CommandRule::new("xcrun", ["simctl", "boot"], ReadWrite, 120),
        CommandRule::new("xcrun", ["simctl", "bootstatus"], ReadWrite, 600),
        CommandRule::new("xcrun", ["simctl", "shutdown"], ReadWrite, 120),
        CommandRule::new("xcrun", ["simctl", "install"], ReadWrite, 600),
        CommandRule::new("xcrun", ["simctl", "launch"], ReadWrite, 120),
        CommandRule::new("xcrun", ["simctl", "terminate"], ReadWrite, 120),
        // Profiling. `export` reads an existing bundle and writes XML, so it
        // is a capture artifact like `simctl io`; `record` attaches to a
        // target and writes the bundle. The `record` ceiling is a policy-level
        // backstop for the known Simulator hang — an `xctrace record` that
        // outlives its own `--time-limit` is wedged, not slow, and three
        // unbounded attempts cost a live run eighteen minutes of wall clock.
        // It stays under MAX_COMMAND_TIMEOUT_SECONDS so a hung recording
        // cannot outlive the model's patience for it.
        CommandRule::new("xcrun", ["xctrace", "export"], ReadWrite, 120),
        CommandRule::new("xcrun", ["xctrace", "record"], ReadWrite, 300),
        CommandRule::new("xctrace", ["export"], ReadWrite, 120),
        CommandRule::new("xctrace", ["record"], ReadWrite, 300),
        // Any xcodebuild shape (build/test/archive): the read-only shapes
        // above match longer prefixes and stay float-free; everything else is
        // a build, which must float. Bare `swiftc` pairs with `rustc` above.
        CommandRule::new("xcodebuild", Vec::<String>::new(), ReadWrite, 600),
        CommandRule::new("swiftc", Vec::<String>::new(), ReadWrite, 600),
    ])
}

pub(crate) fn default_operator_network_policy() -> NetworkPolicy {
    NetworkPolicy { enabled: true }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SandboxMode {
    Off,
    #[serde(rename = "non-main", alias = "nonmain")]
    NonMain,
    All,
    /// Run process_exec directly on the host with the normal approval gate.
    /// This is the full-access profile.
    #[serde(rename = "full-access", alias = "full_access", alias = "full")]
    FullAccess,
}

/// Approval policy governing which tool classes require a human approval stop.
///
/// Replaces the former `CommandApprovalMode` (`never`/`review`/`always`), which
/// only gated the shell and had no effect on file writes. The three states
/// compose the shell gate and the file-write gate:
///
/// | Policy      | Reads | File writes | Shell | Apply to user branch |
/// |-------------|-------|-------------|-------|----------------------|
/// | `prompt`    | auto  | approval    | approval | approval          |
/// | `workspace` | auto  | auto        | approval | approval          |
/// | `unattended`| auto  | auto        | auto     | approval          |
///
/// "Apply to user branch" is a Part 2 concern (the cherry-pick flow); until
/// then `unattended` behaves as fully automatic for Steps 1–3 since no apply
/// action exists.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalPolicy {
    /// Reads automatic; writes, shell, and apply require approval.
    #[default]
    Prompt,
    /// Reads and writes inside the workspace automatic; shell and apply require
    /// approval.
    Workspace,
    /// Workspace reads, writes, and shell commands automatic; applying to the
    /// user's branch still requires explicit confirmation under the Full
    /// Access composition via the land gate (`git commit`/`push`/`tag`),
    /// unless `allow_full_access_land` is set or a session grant covers the
    /// command.
    Unattended,
}

/// Grug Swarm hierarchy configuration. Controls how a Big Brain fans work out
/// to small-Brain (Grug) child agents on isolated git worktrees.
///
/// All fields default via `Default`; `Config::validate()` enforces the bounds
/// listed below so a malformed `[swarm]` section is rejected at load time, not
/// at the first delegated turn.
///
/// `worker_count` is immutable for a launched swarm. It is both the number of
/// visible worker slots and the maximum number of simultaneously running
/// children. A wave may use fewer slots when the goal has fewer independent
/// tasks; a spawn request exceeding the selected slots is rejected clearly,
/// never silently truncated.
///
/// # Field bounds (enforced in `validate`)
/// - `default_workers` in `[2, max_workers]` — a single-worker swarm has no
///   hierarchy.
/// - `max_workers <= 2048` — hard cap; larger values are almost certainly a typo.
/// - `max_total_tokens > 0` when set — a zero budget forbids every wave.
/// - `max_task_chars` in `[200, 100_000]` — the child-contract cap must
///   actually bound something without forbidding every contract.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SwarmConfig {
    /// Whether Grug Swarm is offered at all (the single off-switch — the
    /// composer mode, the swarm tools, and the orchestrator wiring all read
    /// it). Default on.
    pub enabled: bool,
    /// Allow delegation on ordinary chats without a per-session On/Off choice.
    /// This neither launches a swarm nor enables a disabled swarm subsystem.
    pub default_on: bool,
    /// Default worker slot count for a launched swarm. Defaults to **3** —
    /// the audited sweet spot: planner overhead amortizes over 2–3 real work
    /// units, while more slots multiply per-child repo re-exploration and (on
    /// free-tier models) trip rate limits. The operator may override this
    /// per-run; the per-run value is still clamped to `max_workers`.
    pub default_workers: u32,
    /// Hard ceiling on worker slots. Per-run `worker_count` is clamped to this.
    pub max_workers: u32,
    /// Default per-run approval mode for child agents. The operator may
    /// override this per-run (`prompt` | `workspace` | `unattended`). See
    /// [`ApprovalPolicy`] for the semantics.
    #[serde(default)]
    pub default_approval_policy: ApprovalPolicy,
    /// Keep child worktrees on disk after the run finishes (for debugging).
    /// Default `false` tears them down eagerly so a crashed run doesn't litter
    /// `data_dir/oxagent/worktrees/`.
    pub preserve_worktrees: bool,
    /// Per-child iteration cap, overriding both the parent-inherited ceiling
    /// and the child profile's own `max_iterations`. Defaults to **unset —
    /// inherit the spawning session's turn ceiling** (`[agent.loop]
    /// max_turns`): a child doing the parent's delegated work should not hit
    /// a tighter wall than the parent, so the effective default rides the
    /// parent's budget and the worker profile's own cap remains the fleet's
    /// last-resort backstop. An explicit value is the operator's
    /// "decompose smaller" dial — the planner treats an exhausted child as a
    /// task that was too big — and a large value is the escape hatch to
    /// effectively unbind (TOML has no null). Validated `> 0` when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_iterations: Option<u64>,
    /// Independent wall-clock limit for a child execution attempt.
    pub child_wall_clock_seconds: u64,
    /// Cap on the number of numbered waves a single swarm run may fan out.
    /// Defaults to **64** — high enough that a long-horizon run never hits a
    /// wave wall, while still bounding a runaway planner that would otherwise
    /// spawn without end (concurrency stays bounded by `max_workers`; both are
    /// configurable in `[swarm]` and Swarm settings). The planner prompt
    /// advertises the budget ("you may run up to N waves") so multi-wave
    /// decomposition is sanctioned behavior with a ceiling, and the
    /// orchestrator rejects a `swarm_spawn` beyond it. Validated `> 0`.
    #[serde(default = "default_swarm_max_waves")]
    pub max_waves: usize,
    /// Run-wide token budget (planner + children combined) for a single
    /// swarm launch. At/over the limit the orchestrator refuses further
    /// `swarm_spawn` waves with a wrap-up directive (integrate completed
    /// children and report what remains), and the terminal rollup annotates
    /// the exhaustion for the cost audit. Defaults to unset — unbounded; the
    /// per-child iteration caps and `max_waves`
    /// remain the structural bounds. The planner's own turns count: the 3-up
    /// audit measured the planner at ~52% of a launch's tokens, so a budget
    /// that ignored it would not bound the dominant spend.
    #[serde(default = "default_swarm_max_total_tokens")]
    pub max_total_tokens: Option<u64>,
    /// Sibling communication: swarm children share a wave-scoped note board
    /// (the `swarm_channel` tool) so they can claim files, pin interface
    /// contracts, and stay consistent while working in parallel. Default on;
    /// the operator may disable it in Swarm settings for strictly independent
    /// partitions.
    #[serde(default = "default_true")]
    pub child_channel: bool,
    /// Retention cap on the durable wave-note trail: per session, the newest
    /// `wave_retention` waves' notes are kept when a wave drains; older waves'
    /// notes are pruned (the board read's `historical` view). Default 100 — a
    /// large value effectively unbinds, the same contract as the receipt/spool/
    /// checkpoint retention knobs.
    #[serde(default = "default_wave_retention")]
    pub wave_retention: usize,
    /// Pre-flight planner liveness probe. Before a launch's planning turn,
    /// each failover candidate gets one cheap provider liveness call in
    /// ladder order; the first candidate that answers runs the launch, and a
    /// silent candidate is skipped (and its breaker tripped) instead of
    /// billing a full provider-timeout turn before the failover engages.
    /// Default on — the probe costs one ~models GET, noise against a 90K+
    /// launch. Off restores the probeless ladder (the real planning turn
    /// surfaces provider death itself).
    #[serde(default = "default_true")]
    pub planner_probe: bool,
    /// Pre-flight worker liveness probe (planner_probe parity for the child
    /// roster). Before each wave fans out, every distinct worker profile gets
    /// one cheap provider liveness call; probed-dead profiles are dropped from
    /// the wave's round-robin instead of letting their children die at spawn
    /// (live: both wave children 404'd on a retired slug the discovery catalog
    /// still listed), and an all-dead roster fails the wave fast with the dead
    /// names instead of billing a full planning turn for nothing. Default on —
    /// the probe costs one ~models GET per distinct profile per wave.
    #[serde(default = "default_true")]
    pub worker_probe: bool,
    /// Launch ramp: the first `ramp_initial` children of a wave are queued at
    /// once; each child after that starts `ramp_delay_ms` behind its
    /// predecessor, so early failures and provider rate limits surface before
    /// the full width commits. The concurrency semaphore still bounds width —
    /// the ramp only spaces the starts. A wave of ≤ `ramp_initial` tasks is
    /// unaffected. Defaults: 5 immediate / 700 ms per additional child;
    /// `ramp_delay_ms = 0` disables pacing.
    #[serde(default = "default_swarm_ramp_initial")]
    pub ramp_initial: usize,
    #[serde(default = "default_swarm_ramp_delay_ms")]
    pub ramp_delay_ms: u64,
    /// AIMD flow control: minimum spacing between width shrinks (and the
    /// suspend delay before a rate-limited child re-attempts). A burst of
    /// 429 deaths collapses the width once per cooldown window, not once per
    /// child. Defaults to 30 s.
    #[serde(default = "default_swarm_flow_shrink_cooldown_ms")]
    pub flow_shrink_cooldown_ms: u64,
    /// AIMD flow control: after this long without a rate-limited child
    /// death, the width grows by one slot (up to the wave's worker count) —
    /// additive increase. Defaults to 180 s (Kimi's "+1 slot per 3 quiet
    /// minutes").
    #[serde(default = "default_swarm_flow_quiet_grow_ms")]
    pub flow_quiet_grow_ms: u64,
    /// AIMD flow control: how many times a rate-limited child may be
    /// suspended and requeued (continuing its own session and worktree)
    /// before its failure finalizes. `0` disables requeue (the width still
    /// adapts). Defaults to 2.
    #[serde(default = "default_swarm_flow_max_requeues")]
    pub flow_max_requeues: usize,
    /// Character cap on one child task body (`swarm_spawn`) and one subagent
    /// prompt (`grug_agent`) at the input boundary. A longer "task" is a
    /// transcript, not a contract — it re-bills on the child's every turn
    /// while crowding the wave digest, so the cap exists to keep child
    /// prompts bounded, not to police style. Default 8000 (raised from the
    /// original hard-coded 4000, which rejected real ~5k-char contracts and
    /// cost a full model turn to recover). Bounds `[200, 100_000]` — below
    /// that nothing that fits a child contract fits at all; above it the cap
    /// stops bounding anything.
    #[serde(default = "default_swarm_max_task_chars")]
    pub max_task_chars: usize,
}

fn default_swarm_max_task_chars() -> usize {
    shared::swarm::DEFAULT_MAX_TASK_CHARS
}

fn default_wave_retention() -> usize {
    100
}

impl Default for SwarmConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            default_on: false,
            default_workers: 3,
            max_workers: 64,
            default_approval_policy: ApprovalPolicy::Workspace,
            preserve_worktrees: false,
            max_iterations: None,
            child_wall_clock_seconds: 3600,
            max_waves: default_swarm_max_waves(),
            max_total_tokens: default_swarm_max_total_tokens(),
            child_channel: true,
            wave_retention: 100,
            planner_probe: true,
            worker_probe: true,
            ramp_initial: default_swarm_ramp_initial(),
            ramp_delay_ms: default_swarm_ramp_delay_ms(),
            flow_shrink_cooldown_ms: default_swarm_flow_shrink_cooldown_ms(),
            flow_quiet_grow_ms: default_swarm_flow_quiet_grow_ms(),
            flow_max_requeues: default_swarm_flow_max_requeues(),
            max_task_chars: default_swarm_max_task_chars(),
        }
    }
}

fn default_loop_max_turn_seconds() -> Option<u64> {
    Some(1800)
}

fn default_swarm_max_waves() -> usize {
    64
}

fn default_swarm_max_total_tokens() -> Option<u64> {
    None
}

fn default_swarm_ramp_initial() -> usize {
    5
}

fn default_swarm_ramp_delay_ms() -> u64 {
    700
}

fn default_swarm_flow_shrink_cooldown_ms() -> u64 {
    30_000
}

fn default_swarm_flow_quiet_grow_ms() -> u64 {
    180_000
}

fn default_swarm_flow_max_requeues() -> usize {
    2
}

/// What a Big Brain is allowed to do while answering a consult. Mirrors
/// `shared::consult::ConsultAccess` but lives in `config` so the config crate
/// doesn't need to depend on `shared`. `shared` is the wire surface; this is
/// the operator-facing knob. The two are kept in lockstep by the gateway's
/// wiring step, which converts one to the other when it stamps the run context.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsultAccess {
    /// Investigate only: read files, search, run read-only commands. No writes.
    /// The safe default — the Big Brain advises but cannot touch the Small
    /// Brain's workspace.
    #[default]
    ReadOnly,
    /// May also create/edit files in the Small Brain's workspace via
    /// `workspace_patch`, drafted for the Small Brain to adopt. The Big Brain's
    /// writes still flow through its own approval policy.
    WorkspaceWrite,
}

/// Consult (Small-Brain → Big-Brain reach-up) tuning. The inverse-direction
/// sibling of [`SwarmConfig`]: where `[swarm]` configures a Big Brain fanning
/// work *down* to Small-Brain children, `[consult]` configures a Small Brain
/// reaching *up* to a Big Brain for guidance mid-turn.
///
/// Defaults apply when the section is absent (`enabled = false`,
/// `big_brain_access = "read_only"`, no iteration cap, and no explicit Big
/// Brain target, with unlimited consults per turn). A missing section is
/// always valid; the feature stays inert until `enabled = true` and both a
/// Big and a Small brain are configured (the gateway's `wire_consult_broker`
/// no-ops otherwise).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConsultConfig {
    /// Whether Small-Brain agents get the `consult` tool at all. Default `false`
    /// — the feature is opt-in, and stays inert until a Big Brain is
    /// configured. Set `true` (or Settings → Advanced → Consult) to arm it.
    pub enabled: bool,
    /// What the Big Brain may do during a consult. Default `read_only`
    /// (investigate only). Set `workspace_write` to let the Big Brain draft
    /// changes in the Small Brain's workspace.
    pub big_brain_access: ConsultAccess,
    /// Explicit Big Brain profile for Consult. When unset, the configured
    /// default Big Brain (or the first stable profile) is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub big_brain_profile: Option<String>,
    /// Per-consult iteration cap for the Big Brain. Defaults to **24** — far
    /// above the iterations a normal consult uses (live-observed 1–3), but
    /// well below the profile's 64-iteration ceiling, so a runaway reach-up
    /// stops long before burning the profile cap. Set `None` explicitly to
    /// use the Big Brain profile's configured `max_iterations` (the legacy
    /// unbounded-ish behavior); a large explicit value is the escape hatch
    /// (TOML has no null).
    #[serde(
        default = "default_consult_max_iterations",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_iterations: Option<i64>,
    /// Max number of consults a Small Brain may make in a single OxLoop turn.
    /// Defaults to **8** — live-observed turns use ≤ 2, so 8 never binds
    /// normal work while capping over-consulting. Set a positive integer to
    /// bound the reach-up budget; the broker then tracks a per-turn ledger
    /// (keyed by the OxLoop run id), dedups identical questions, and reports
    /// the remaining count back in each consult result so the model can
    /// conserve its reach-ups. A large explicit value unbounds (TOML has no
    /// null).
    #[serde(
        default = "default_consult_max_per_turn",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_per_turn: Option<usize>,
    /// Wall-clock bound on a single consult (the Big Brain's full run), in
    /// seconds. Defaults to **600** (10 min) — live-observed consults finish
    /// in under ~90 s, so only a true hang binds. On expiry the consult tool
    /// returns a clear timeout error rather than hanging, and the supervisor
    /// entry finalizes (`TimedOut`) with the child aborted (F-23). A large
    /// explicit value unbounds (TOML has no null).
    #[serde(
        default = "default_consult_max_turn_seconds",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_turn_seconds: Option<u64>,
    /// Exact tool allowlist for a **read-only** consult (`big_brain_access =
    /// "read_only"`). `None` (the default) is the built-in list
    /// (`read`/`grep`/`glob`/`process_exec`/`skill_load`). Validation rejects
    /// workspace-mutation tools here — the read-only boundary is an invariant,
    /// not a preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub big_brain_read_tools: Option<Vec<String>>,
    /// Exact tool allowlist for a **workspace-write** consult. `None` (the
    /// default) is the built-in list (`read`/`grep`/`glob`/`workspace_patch`/
    /// `apply_patch`/`process_exec`/`skill_load`). Set an explicit list to opt
    /// the Big Brain into `edit`/`write` (or out of any built-in). Both lists
    /// always reject `consult`/`swarm_*` — one level only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub big_brain_write_tools: Option<Vec<String>>,
}

impl Default for ConsultConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            big_brain_access: ConsultAccess::ReadOnly,
            big_brain_profile: None,
            // Bounded-by-default: every cap ships a safe default —
            // far above live-observed needs (see the field docs), so normal
            // consults never bind while runaways stop.
            max_iterations: default_consult_max_iterations(),
            max_per_turn: default_consult_max_per_turn(),
            max_turn_seconds: default_consult_max_turn_seconds(),
            big_brain_read_tools: None,
            big_brain_write_tools: None,
        }
    }
}

/// Bounded-by-default field defaults. Per-field (not just
/// struct-level) so a PRESENT-but-partial `[consult]` section — the common
/// case, every real config has the section — still gets the safe caps.
/// `#[serde(default)]` alone would fill an omitted key with
/// `Option::default()` = None, silently unbinding the default.
fn default_consult_max_iterations() -> Option<i64> {
    Some(24)
}

fn default_consult_max_per_turn() -> Option<usize> {
    Some(8)
}

fn default_consult_max_turn_seconds() -> Option<u64> {
    Some(600)
}

/// `[benchmark_query]` — arms an agent with the `benchmark_query` tool so it
/// can answer data questions by pivoting the benchmark DB (group task runs by
/// a dimension, reduce to a metric). The tool routes through a broker to the
/// pure `benchmarks::pivot`, the same function the gateway's
/// `/benchmark-analytics/pivot` endpoint calls — so the two surfaces never
/// drift. A missing section is always valid; the feature simply isn't armed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BenchmarkQueryConfig {
    /// Whether agents get the `benchmark_query` tool. Default `true` — opt-out,
    /// not opt-in. The broker is read-only (it pivots existing run data), so
    /// there is no approval gate and no workspace mutation.
    pub enabled: bool,
}

impl Default for BenchmarkQueryConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// `[benchmark_control]` — arms an agent with the `benchmark_control`
/// (mutation) and `benchmark_inspect` (read) tools so it can drive the
/// benchmark lifecycle from chat: create from a template or scaffold, queue a
/// run against target agents, poll it to completion, read the scorecard, and
/// cancel or label runs. The broker delegates to the same `BenchmarkService`
/// the gateway's `/api/v1/benchmarks*` routes and the `oxagent benchmark` CLI
/// call, so the three surfaces never drift on create/run/score logic. A missing
/// section is always valid; the tools simply aren't armed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BenchmarkControlConfig {
    /// Whether agents get the benchmark control + inspect tools. Default
    /// `true` — opt-out, not opt-in. Read actions are ungated; mutation actions
    /// (create/run/cancel/delete/label) are approval-gated under `prompt` and
    /// excluded from plan mode.
    pub enabled: bool,
}

impl Default for BenchmarkControlConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// `[benchmark]` — benchmark-surface execution beyond the in-process loop.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BenchmarkConfig {
    /// External Pier (Harbor) execution targets.
    pub pier: PierBenchmarkConfig,
}

/// `[benchmark.pier]` — run benchmark cells through an external Pier checkout
/// (Harbor-format task harness: per-task Docker container, air-gapped agent
/// network, container-side verifier). Off by default: `enabled = true` plus at
/// least one named target exposes `pier:<name>` benchmark run targets (gateway
/// runs, `oxagent benchmark run --targets`, the desktop run wizard) beside the
/// in-process provider profiles. Paths are machine-specific; `validate()`
/// enforces them only when enabled.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PierBenchmarkConfig {
    /// Master switch. When false the section is inert and validates as empty.
    pub enabled: bool,
    /// Pier source checkout used as the uv project
    /// (`uv run --project <project> pier ...`).
    pub project: PathBuf,
    /// Directory containing the `oxagent_pier` adapter package, exported as
    /// PYTHONPATH for the Pier process (the OxAgent adapter flavor needs it;
    /// the bundled agents do not). Empty = leave PYTHONPATH untouched.
    pub pythonpath: PathBuf,
    /// Harbor-format dataset root: one subdirectory per task, invoked as
    /// `pier run -p <dataset>/<task_ref>`. The root for legacy imports whose
    /// fixture_ref is a bare task-directory name.
    pub dataset: PathBuf,
    /// Named Harbor dataset roots, keyed by the benchmark id used at
    /// `benchmark import-pier` time. Tasks imported from a named dataset
    /// carry `<benchmark_id>/<task-dir>` as their fixture_ref, which the
    /// invoker resolves through this map — one machine can run several Pier
    /// datasets (e.g. DeepSWE and Terminal-Bench) side by side.
    pub datasets: BTreeMap<String, PathBuf>,
    /// Trial output root (Pier's working directory for the run). The invoker
    /// reads `jobs/<job-name>/<trial>/result.json` for the verifier reward.
    pub runs_dir: PathBuf,
    /// Secret reference (`file:`/`env:`/`keyring:`) resolved into the per-run
    /// env file under `api_key_env` — how the provider key reaches the agent
    /// inside the container without entering the Pier process arguments.
    pub api_key_ref: Option<String>,
    /// Env var name the key is written under in the env file. Providers of
    /// OpenAI-compatible OpenRouter models read `OPENROUTER_API_KEY`.
    pub api_key_env: String,
    /// Remove the task's Docker image after each cell. Docker Desktop stores
    /// images on the internal disk, which is the binding constraint on macOS
    /// hosts (a task image is ~3.7 GB); disable only when disk allows and
    /// retry caching is worth more than the space.
    pub prune_images: bool,
    /// Named targets: benchmark target `pier:<name>` runs one Pier trial per
    /// cell with `args` (and `env`) from this table.
    pub targets: BTreeMap<String, PierTargetConfig>,
}

impl Default for PierBenchmarkConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            project: PathBuf::new(),
            pythonpath: PathBuf::new(),
            dataset: PathBuf::new(),
            datasets: BTreeMap::new(),
            runs_dir: PathBuf::new(),
            api_key_ref: None,
            api_key_env: "OPENROUTER_API_KEY".to_string(),
            prune_images: true,
            targets: BTreeMap::new(),
        }
    }
}

/// One named `[benchmark.pier.targets.<name>]` entry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PierTargetConfig {
    /// Model id advertised to the target picker and recorded on cells. Pier
    /// owns the real sampling configuration — OxAgent's run-level temperature
    /// and turn overrides do not reach inside a foreign harness.
    pub model: String,
    /// Additional `pier run` arguments after the common ones — the agent
    /// selection, model id, and `--ak` agent kwargs live here.
    pub args: Vec<String>,
    /// Extra environment for the Pier process itself.
    pub env: BTreeMap<String, String>,
}

impl PierBenchmarkConfig {
    /// The benchmark target ids this section exposes, sorted (`pier:<name>`).
    pub fn target_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .targets
            .keys()
            .map(|name| format!("pier:{name}"))
            .collect();
        ids.sort();
        ids
    }

    pub fn validate(&self) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        for (label, path) in [
            ("project", &self.project),
            ("dataset", &self.dataset),
            ("runs_dir", &self.runs_dir),
        ] {
            if path.as_os_str().is_empty() {
                return Err(Error::Config(format!(
                    "benchmark.pier.{label} must be set when benchmark.pier.enabled = true"
                )));
            }
        }
        if self.targets.is_empty() {
            return Err(Error::Config(
                "benchmark.pier.enabled = true requires at least one \
                 [benchmark.pier.targets.<name>] entry"
                    .to_string(),
            ));
        }
        for (name, path) in &self.datasets {
            // The key becomes the first segment of imported fixture_refs, so
            // a '/' inside it would break the invoker's prefix split.
            if name.is_empty() || name.contains('/') {
                return Err(Error::Config(format!(
                    "benchmark.pier.datasets '{name}': keys must be non-empty and contain no '/'"
                )));
            }
            if path.as_os_str().is_empty() {
                return Err(Error::Config(format!(
                    "benchmark.pier.datasets '{name}': dataset root must be set"
                )));
            }
        }
        if let Some(api_key_ref) = &self.api_key_ref {
            if !(api_key_ref.starts_with("file:")
                || api_key_ref.starts_with("env:")
                || api_key_ref.starts_with("keyring:"))
            {
                return Err(Error::Config(
                    "benchmark.pier.api_key_ref must be 'file:<name>', 'env:VAR', or \
                     'keyring:svc/acct'"
                        .to_string(),
                ));
            }
        }
        for (name, target) in &self.targets {
            PierTargetConfig::validate_named(name, target)?;
        }
        Ok(())
    }
}

impl PierTargetConfig {
    /// Judge one target's config key and its two required fields. Lives here so
    /// `[benchmark.pier]` validation and the target-CRUD route
    /// (`/api/v1/benchmarks/pier-targets`) enforce the identical rules — a
    /// target one surface accepts can never be one the other rejects.
    pub fn validate_named(name: &str, target: &PierTargetConfig) -> Result<()> {
        let valid = !name.is_empty()
            && name.len() <= 64
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid {
            return Err(Error::Config(format!(
                "benchmark.pier.targets '{name}': use 1-64 ascii letters, digits, '-', '_'"
            )));
        }
        if target.model.is_empty() {
            return Err(Error::Config(format!(
                "benchmark.pier.targets '{name}': model must be set (it is what the \
                 target picker and the scorecard record)"
            )));
        }
        if target.args.is_empty() {
            return Err(Error::Config(format!(
                "benchmark.pier.targets '{name}': args must carry at least the agent \
                 selection (a target that runs nothing is a misconfiguration)"
            )));
        }
        Ok(())
    }

    /// The `--ak reasoning_effort=<level>` pin this target ships, when it pins
    /// one. One reader for the config, the run launch's override path, and the
    /// Command Center's chip, so "what effort does this target run" has a
    /// single answer.
    pub fn reasoning_effort_pin(&self) -> Option<String> {
        self.args
            .iter()
            .zip(self.args.iter().skip(1))
            .find(|(flag, value)| flag.as_str() == "--ak" && value.starts_with("reasoning_effort="))
            .and_then(|(_, value)| value.split_once('=').map(|(_, effort)| effort.to_string()))
    }
}

/// Which web-search backend the `web_search` tool uses. All five are
/// implemented in `crates/agent`: the keyless `duckduckgo` default (whose
/// chain adds the keyless `keenable` index as a second free leg) plus the
/// key-bearing `tavily`/`brave`/`exa`, which are armed when their
/// `api_key_ref` resolves at runtime-construction time and fall back to the
/// free chain when it does not (with the fallback named in the tool
/// description and logs).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WebSearchProviderKind {
    /// Keyless HTML-scrape backend. No `api_key_ref` needed; works out of the
    /// box. Rate-limited and lower-fidelity than the paid options. Selected,
    /// it serves through a free chain that adds Keenable's keyless index as
    /// the second leg (see `crates/agent`).
    #[default]
    DuckDuckGo,
    /// Keenable — independent search index with a free keyless tier (own
    /// crawler, no scraping). No `api_key_ref` needed; 1,000 req/hour per IP
    /// with honest `X-RateLimit-*`/`Retry-After` headers.
    Keenable,
    /// Tavily — purpose-built for LLM agents; returns clean markdown plus a
    /// synthesized answer. Needs `api_key_ref = "env:TAVILY_API_KEY"` (or
    /// `file:`/`keyring:`).
    Tavily,
    /// Brave Search API — strong privacy story, generous free tier. Needs
    /// `api_key_ref`.
    Brave,
    /// Exa — neural/semantic search ("find pages like X"). Needs `api_key_ref`.
    Exa,
}

/// `[web_search]` — arms agents with the `web_search` tool. A missing section
/// is always valid and yields the keyless DuckDuckGo default. `validate()`
/// enforces `max_results in [1, 10]` and warns (does not error) when a
/// key-bearing provider is selected without an `api_key_ref`, so the tool can
/// fall back to DuckDuckGo at runtime rather than blocking startup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebSearchConfig {
    /// Whether agents get the `web_search` tool. Default `true` — opt-out, not
    /// opt-in. AND-composes with `features.web_search`.
    pub enabled: bool,
    /// Search backend. Default `duckduckgo` (keyless).
    pub provider: WebSearchProviderKind,
    /// Secret reference for the chosen provider's API key, using the standard
    /// `file:`/`env:`/`keyring:` prefixes (same resolver as provider keys).
    /// Ignored by the keyless providers (`duckduckgo`, `keenable`). Required
    /// by the paid providers; a missing key surfaces as a validation warning
    /// and a runtime fallback to the free chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_ref: Option<String>,
    /// Default cap on the number of results returned per query. The tool clamps
    /// the per-call `max_results` argument into `[1, 10]` using this as the
    /// default when the model omits it. Default `8`.
    pub max_results: u8,
}

impl Default for WebSearchConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: WebSearchProviderKind::DuckDuckGo,
            api_key_ref: None,
            max_results: 8,
        }
    }
}

impl WebSearchConfig {
    /// The backend the configuration selects. A key-bearing provider with an
    /// `api_key_ref` is named directly; without one the note says DuckDuckGo
    /// serves instead (the runtime factory resolves the secret and warns on
    /// the same condition). Pure config knowledge — no secret resolution
    /// happens here, so `/api/v1/info` never touches the keychain; the tool
    /// description carries the *resolved* truth from the factory.
    pub fn effective_backend(&self) -> &'static str {
        match self.provider {
            WebSearchProviderKind::DuckDuckGo => "duckduckgo",
            // Keyless: the served backend is the configured one, no key gate.
            WebSearchProviderKind::Keenable => "keenable",
            WebSearchProviderKind::Tavily => match self.api_key_ref {
                Some(_) => "tavily",
                None => "duckduckgo (fallback; tavily api_key_ref unset)",
            },
            WebSearchProviderKind::Brave => match self.api_key_ref {
                Some(_) => "brave",
                None => "duckduckgo (fallback; brave api_key_ref unset)",
            },
            WebSearchProviderKind::Exa => match self.api_key_ref {
                Some(_) => "exa",
                None => "duckduckgo (fallback; exa api_key_ref unset)",
            },
        }
    }
}

/// `[canvas]` — Canvas panel + agent `canvas` tool tuning. The panel shows
/// live surfaces to the operator: a browser pane pointed at a dev-server UI
/// the agent is building, and generated/requested documents (markdown, HTML,
/// images, PDFs). Defaults apply when the section is absent.
///
/// # Field bounds (enforced in `validate`)
/// - `max_html_chars > 0` — a zero cap would reject every `show_html`.
/// - `tab_retention > 0` — a large value effectively unbinds, the receipt/
///   spool/wave retention contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CanvasConfig {
    /// The single off-switch: with this `false` the `canvas` tool is not
    /// registered and the gateway's canvas routes reject pushes with a
    /// feature-disabled error. Default on.
    pub enabled: bool,
    /// Non-loopback hosts a browser tab may point at. The default is
    /// loopback-only (`localhost`, `127.0.0.1`, `::1`) — dev servers —
    /// mirroring the non-loopback-bind explicit-token philosophy: widening
    /// the reach is an explicit operator act. Exact host matches (case
    /// folded); a trailing `:port` in an entry is not supported (the port
    /// rides the URL, not the policy). Enforced in the tool (the agent path);
    /// the desktop's URL bar enforces the loopback default on top.
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    /// `show_html` body cap, in chars. An oversized HTML document is a
    /// prompt-injection sink and a tab that can't render smoothly; the cap
    /// keeps a generated artifact at document scale. Default 262144 (256 KiB).
    pub max_html_chars: usize,
    /// Per-session cap on canvas tabs (and their artifact files — the spool
    /// retention pattern). After each new tab the oldest beyond the cap are
    /// pruned and their artifacts unlinked; deleting a session removes the
    /// whole directory. Bounded by default; a large explicit value
    /// effectively unbinds.
    pub tab_retention: usize,
}

impl Default for CanvasConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allowed_hosts: Vec::new(),
            max_html_chars: 262_144,
            tab_retention: 32,
        }
    }
}

/// `[goal]` — the session goal runtime. A session goal is a durable row: the
/// objective text, a lifecycle status, optional budgets, usage counters, a
/// continuation-iteration counter, and the latest verification. The `/goal`
/// slash command, the goal REST routes, and the desktop chip are thin
/// surfaces over it.
///
/// # Field bounds (enforced in `validate`)
/// - `max_iterations > 0` — zero would strand every goal on its first claim.
/// - `failure_pause_threshold > 0` — zero would pause every goal instantly.
/// - `default_token_budget > 0` when set — omit the key for unbounded goals.
///
/// `reject_pause_threshold` accepts `0` (the guard is off) like
/// `window_cycle_park_threshold`; the two hard fronts on a goal — its
/// iteration cap and any token budget — are untouched by either.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GoalConfig {
    /// The single off-switch: with this `false` the goal service refuses
    /// writes, the `goal_read` tool is not registered, and the brief carries
    /// no goal line. Existing goal rows stay pinned but inert. Default on.
    pub enabled: bool,
    /// Bounded autonomous continuation: while a goal is `active`, a drain
    /// worker keeps the session working toward it with no operator input
    /// (a pinned goal is a working goal, not a
    /// note). Default on; the autonomy is bounded by `max_iterations`, the
    /// failure auto-pause, optional budgets, and operator stop pausing the
    /// goal — set `false` for goals that only track and verify.
    pub continuation_enabled: bool,
    /// Per-goal cap on continuation iterations. Reaching it flips the goal
    /// to `paused` with an event naming the cap. Default 1600 — eight times
    /// the interactive turn budget (`[agent.loop] max_turns`, default 200):
    /// a goal's autonomous allowance must be an order of magnitude past a
    /// normal run's, and the iteration cap is a backstop, not the working
    /// bound (the failure/reject streaks, the window-cycle park, and the
    /// optional token budget stop a runaway long before this).
    pub max_iterations: u32,
    /// Consecutive failed continuation runs before the goal auto-pauses — a
    /// dead provider must never hot-loop on the goal's dime. Default 3.
    pub failure_pause_threshold: u32,
    /// Consecutive verifier **reject** cycles that landed no work before the
    /// goal auto-pauses. A productive run resets the failure streak, so a
    /// reject → relaunch → reject loop on a goal the environment cannot
    /// satisfy would otherwise burn tokens without bound; the reject streak
    /// carries this separate bound, and only a stalled cycle extends it — a
    /// cycle that changed files restarts the count at 1. Default 3; `0`
    /// disables the guard (the iteration cap and the window-cycle park
    /// remain the harder stops).
    pub reject_pause_threshold: u32,
    /// Consecutive `max_iterations` windows (each a full continuation run
    /// that ended at the turn cap) before the goal soft-parks as
    /// `window_cycling`. Each window lands work, so the failure streak never
    /// trips; this is the bound for an unbudgeted goal whose windows cycle
    /// without a completion (3 windows can burn ~45M
    /// tokens with no ceiling). Default 3; `0` disables the guard (iteration
    /// caps and budgets remain the harder stops).
    pub window_cycle_park_threshold: u32,
    /// Compact the session at goal-iteration boundaries when context pressure
    /// reaches the amber line (80%), before firing the next continuation.
    /// Cross-goal transcript inheritance means the in-run pressure machinery
    /// would otherwise compact mid-verification. Default on.
    pub compact_at_boundaries: bool,
    /// The completion verifier: a focused one-shot provider call that must
    /// confirm every goal requirement before the goal may complete. Default
    /// on; off means a failed claim keeps the loop going with no verdict
    /// recorded.
    pub verify_enabled: bool,
    /// Provider profile used for the verifier pass, matched against the
    /// configured multi-agent profiles. Default `None` = the first
    /// small-brain profile, falling back to the default agent.
    pub verify_profile: Option<String>,
    /// Token budget stamped onto newly set goals when the operator doesn't
    /// pin one. Default `None` = unbounded (surfaced loudly in the chip;
    /// operators who want a ceiling set one per goal).
    pub default_token_budget: Option<i64>,
    /// Reasoning-replay window applied to GOAL-CHANNEL runs when the session
    /// carries no explicit `oxagent.reasoning_replay_window` override.
    /// Long-horizon autonomous sessions accrue hundreds of KB of persisted
    /// chain-of-thought that `send_reasoning_in_history` would replay on
    /// every call; capping the replay to the latest N assistant turns keeps
    /// the uncached slice and compaction cadence bounded without touching
    /// interactive chat. Default `None` = follow
    /// `[agent] reasoning_replay_window` (itself `None` = replay everything,
    /// the long-standing default — flipping this needs operator sign-off).
    #[serde(default)]
    pub autonomous_reasoning_replay_window: Option<usize>,
    /// Auto-resume a **failure-threshold park** on an autonomous session
    /// (`oxagent.autonomous`) after this many seconds, so a roster-wide
    /// provider storm (every free tier 429ing at once) rides out instead of
    /// parking the loop until the operator notices. Attended sessions keep
    /// the operator-owned park — the card and its Resume button are the
    /// surface there. Default 1800 (30 minutes).
    pub auto_resume_cooldown_seconds: u64,
    /// How many auto-resumes one goal may spend before a completed
    /// continuation resets the counter. `0` disables auto-resume entirely.
    /// Default 3.
    pub auto_resume_max: u32,
}

impl Default for GoalConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            continuation_enabled: true,
            max_iterations: 1600,
            failure_pause_threshold: 3,
            reject_pause_threshold: 3,
            window_cycle_park_threshold: 3,
            compact_at_boundaries: true,
            verify_enabled: true,
            verify_profile: None,
            default_token_budget: None,
            autonomous_reasoning_replay_window: None,
            auto_resume_cooldown_seconds: 1800,
            auto_resume_max: 3,
        }
    }
}

/// `[command_center]` — display thresholds for the cross-session board.
///
/// Board-only, by construction: these knobs decide how the desktop board inks
/// its rows, never what a thread is doing. The board's waiting threads are
/// *idle* ones (a parked goal, a goal blocked on a guard the loop will not
/// cross, an armed session with nothing to work), and their state rides the
/// ended tail's row for the same thread. Past `stalled_after_minutes` such a
/// row stops wearing warn ink — the pill still names the state, it just stops
/// shouting — so an old stall cannot make the board a wall of alerts. Nothing
/// is stopped, paused, or cancelled by this: the row keeps whatever state it
/// had, and a thread that has actually stopped is a lifecycle question,
/// answered by the goal and run surfaces, not here.
///
/// # Field bounds (enforced in `validate`)
/// - `stalled_after_minutes` — any value is valid; `0` means never age a
///   stall out, so every waiting row keeps its warn ink at any age.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommandCenterConfig {
    /// How long a thread may sit stalled before its row stops wearing warn
    /// ink. Default 120 (two hours): long enough that a coffee break never
    /// mutes a fresh stall, short enough that a week-old parked loop is not
    /// shouting. `0` = never age out.
    pub stalled_after_minutes: u64,
}

impl Default for CommandCenterConfig {
    fn default() -> Self {
        Self {
            stalled_after_minutes: 120,
        }
    }
}

/// `[memory]` — local database housekeeping. The tracking itself is never
/// optional (the audit trail is load-bearing: startup recovery, receipts,
/// analytics all read it); what is configurable is how long the audit layer
/// lives. Defaults sweep the pure-telemetry tables aggressively and the
/// operator-visible history conservatively.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryConfig {
    /// Age-based retention sweeps, run at gateway startup and then on an
    /// interval (`sweep_interval_hours`). Explicit and operator-controllable —
    /// surfaced in the desktop Settings "Data & retention" card and exposed
    /// to `oxagent memory stats` / `oxagent memory purge`.
    pub retention: MemoryRetentionConfig,
}

/// Retention sweep knobs. Every scope is days-based; `0` disables that scope
/// (keep forever) — the explicit escape hatch, never a silent one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryRetentionConfig {
    /// `agent_run_events`, `agent_run_steps`, and flight receipts (with their
    /// child tables) older than this are swept. Pure run telemetry: the
    /// transcript (`messages`) is never touched by this scope. Receipts are
    /// additionally count-capped per session (`receipt_retention`); this adds
    /// the global age bound. Default 30.
    pub run_diagnostics_days: u32,
    /// Terminal benchmark runs older than this are purged through the same
    /// cascade as `oxagent benchmark purge --older-than-days` (definition
    /// snapshot, task runs, scorecards, and the hidden bookkeeping sessions).
    /// `queued`/`running` runs are never swept. Default 0 (keep forever):
    /// scorecards cost real tokens to reproduce, so aging them out is an
    /// explicit choice — the same line archived transcripts take.
    pub benchmark_runs_days: u32,
    /// Archived sessions untouched for this long are deleted entirely —
    /// transcript included. Default 0 (keep forever): transcripts are the
    /// operator's record; aging them out is always an explicit choice.
    pub archived_session_days: u32,
    /// `memory.db.bak.v*` crash/rebuild backups older than this are removed
    /// (the newest backup is always kept regardless of age). Default 90.
    pub backup_files_days: u32,
    /// Session-goal change-log rows (`session_goal_events`) older than this
    /// are swept. Pure audit telemetry: the goal row and verifier verdicts
    /// live and die with the session, never this scope. Default 30.
    pub goal_events_days: u32,
    /// Hours between automatic sweeps. `0` sweeps at startup only. Default 24.
    pub sweep_interval_hours: u32,
}

impl Default for MemoryRetentionConfig {
    fn default() -> Self {
        Self {
            run_diagnostics_days: 30,
            benchmark_runs_days: 0,
            archived_session_days: 0,
            backup_files_days: 90,
            goal_events_days: 30,
            sweep_interval_hours: 24,
        }
    }
}

/// Which routing engine Auto mode uses to decide which brain handles each
/// project-work message. The enum keeps the engine string out of free-form
/// config so a typo fails loudly at load time rather than silently degrading
/// to the default. Each engine is swappable via `[brain_router] engine`;
/// `deterministic` also serves as the prompt engine's degradation fallback.
///
/// Adding another engine (e.g. a learned cost/latency model) later is a new
/// variant here + a match arm in `brain_router::build_router_engine` — no
/// structural change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrainRouterEngine {
    /// A narrow classification prompt run on the router's provider (default:
    /// the configured `router_model`, falling back to the first small-brain
    /// profile). The model returns `{agent, confidence, rationale}`; on any
    /// provider/parse failure it degrades to [`Self::Deterministic`] so a
    /// routing call never errors into the run path. This is the transparent,
    /// model-driven default — the operator sees exactly which agent the model
    /// chose and why.
    #[default]
    Prompt,
    /// A task-type keyword heuristic (port of the default-chat `RouteTask`
    /// classifier + score). Zero latency, zero tokens — the fallback the prompt
    /// engine degrades to and a valid standalone engine.
    Deterministic,
    /// The decision seam (E3): a bound `[decision.slots] router` provider
    /// answers one typed Choice over the roster — hosted (Jev) or offline
    /// (sidecar) — with no decoder call. Unbound slot or a failing provider
    /// degrades to [`Self::Deterministic`] with a warning, mirroring the
    /// prompt engine's no-provider path.
    Classifier,
}

impl BrainRouterEngine {
    pub fn as_str(self) -> &'static str {
        match self {
            BrainRouterEngine::Prompt => "prompt",
            BrainRouterEngine::Deterministic => "deterministic",
            BrainRouterEngine::Classifier => "classifier",
        }
    }
}

/// Per-brain overrides inside the cohort. All optional — a brain present in the
/// cohort with no overrides is a plain candidate. Sliders and execution flags
/// land here so the operator can shape the team without editing provider config.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CohortMemberConfig {
    /// Priority weight in `[-10, 10]`. Higher biases the deterministic
    /// engines toward this brain on near-ties. The prompt engine receives it as
    /// guidance. Default 0. Placeholder for a fuller attribute system (latency
    /// budget, cost cap, specialization tags) — the field is real and flows
    /// through, the UI exposes the slider.
    pub priority: i32,
    /// When `true`, this brain may be *executed* (run a turn) but the engine
    /// will not *pick it first* — it is a fallback/fill brain, not a primary.
    /// Useful for a slow-but-strong model you only want on hard overflows.
    pub execution_only: bool,
}

/// The cohort — the team of brains Auto mode routes among. Members key off the
/// `[multi_agent.agents]` profile id. A brain not listed here is excluded from
/// Auto routing entirely (it remains available in Chat/Swarm via the session's
/// selected agent). An empty cohort defaults to "every configured agent" so a
/// fresh install gets sensible behavior with no setup.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CohortConfig {
    /// Per-brain overrides keyed by agent profile id. Validation rejects a key
    /// that names no configured agent.
    pub members: HashMap<String, CohortMemberConfig>,
    /// Optional free-form roster label (e.g. "Local-first", "Cloud-heavy").
    /// Cosmetic — shown in the settings panel.
    pub label: Option<String>,
}

/// Brain Router (Auto mode) configuration. Controls which engine classifies
/// each request, which provider runs the classification, and the cohort the
/// engine routes among.
///
/// All fields default via `Default`; `Config::validate()` enforces that
/// `router_model` (when set) and every cohort member key name a configured
/// `[multi_agent.agents]` entry. A missing `[brain_router]` section is always
/// valid: enabled, prompt engine, router model = first small-brain profile,
/// cohort = every configured agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BrainRouterConfig {
    /// Whether Auto mode is offered at all. When `false`, the gateway refuses
    /// to wire a router engine and the launch endpoint returns 409.
    pub enabled: bool,
    /// Which engine classifies each request.
    pub engine: BrainRouterEngine,
    /// Optional override for the provider that runs the prompt engine's
    /// classification call. When `None`, the router uses the first small-brain
    /// profile (a tiny local model is the intended fit — e.g.
    /// deepseek-v4-flash). This is the seam for "a dedicated router provider" —
    /// point it at any configured agent.
    pub router_model: Option<String>,
    /// The cohort — the team of brains Auto mode routes among. Empty = every
    /// configured agent.
    pub cohort: CohortConfig,
    /// Prefer local providers when scoring candidates. Consulted by the
    /// deterministic engine (and the default-chat `auto` heuristic, which
    /// folded its former `[multi_agent.routing] prefer_local` copy into this
    /// key — one routing surface).
    pub prefer_local: bool,
    /// Cap on the message excerpt handed to the prompt engine, to bound the
    /// classification cost. The full message is always delivered to the chosen
    /// brain; only the router sees the truncated view.
    pub max_message_chars: usize,
}

impl Default for BrainRouterConfig {
    fn default() -> Self {
        Self {
            // Auto routing is opt-in: an absent [brain_router] section must
            // never re-route a send the operator aimed at a pin or the
            // default agent. Enabling is an explicit operator act (Settings
            // → Auto Routing or this flag).
            enabled: false,
            engine: BrainRouterEngine::Prompt,
            router_model: None,
            cohort: CohortConfig::default(),
            prefer_local: true,
            max_message_chars: 4_000,
        }
    }
}

#[cfg(test)]
mod tests;

/// One named Grug agent definition in the config form — the `[grug_agents
/// .<name>]` alternative/addition to a workspace `AGENT.md` file. `tools` is
/// a per-type allowlist (empty = the access-tier default surface); `model`
/// (alias `profile`) optionally pins the Small-Brain profile; `access`
/// optionally pins a maximum access class; `instructions` is the
/// system-prompt addendum for the child.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct GrugAgentDef {
    /// "When to use" — what the parent model sees in the type listing.
    pub description: String,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default, alias = "profile")]
    pub model: Option<String>,
    #[serde(default)]
    pub access: Option<String>,
    #[serde(default)]
    pub instructions: String,
}

/// The `[grug_agents]` config section.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct GrugAgentsConfig {
    /// Default per-worker thinking levels for sessions without their own
    /// `worker_reasoning` (`profile id -> off|minimal|low|medium|high`),
    /// shadowed by a session's own `worker_reasoning`.
    #[serde(default)]
    pub default_reasoning: std::collections::BTreeMap<String, String>,
    /// Named agent definitions (the config form of the type catalog).
    #[serde(default)]
    pub named: std::collections::BTreeMap<String, GrugAgentDef>,
}

impl GrugAgentsConfig {
    /// Config-time validation for the parts knowable without the DB:
    /// definition names, access pins, and reasoning levels.
    pub fn validate(&self) -> Result<()> {
        for (name, def) in &self.named {
            let valid = !name.is_empty()
                && name.len() <= 64
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if !valid {
                return Err(Error::Config(format!(
                    "grug_agents.named '{name}': use 1-64 ascii letters, digits, '-', '_'"
                )));
            }
            if def.description.trim().is_empty() {
                return Err(Error::Config(format!(
                    "grug_agents.named '{name}': description must not be empty (it is the                      when-to-use the model sees)"
                )));
            }
            if let Some(access) = &def.access {
                if access != "read_only" && access != "workspace_write" {
                    return Err(Error::Config(format!(
                        "grug_agents.named '{name}': access must be 'read_only' or \
                         'workspace_write', got '{access}'"
                    )));
                }
            }
            if let Some(level) = self.default_reasoning.get(name) {
                if shared::ReasoningEffort::parse(level).is_none() {
                    return Err(Error::Config(format!(
                        "grug_agents.default_reasoning['{name}'] must be one of \
                         off|minimal|low|medium|high, got '{level}'"
                    )));
                }
            }
        }
        for (id, level) in &self.default_reasoning {
            if shared::ReasoningEffort::parse(level).is_none() {
                return Err(Error::Config(format!(
                    "grug_agents.default_reasoning['{id}'] must be one of \
                     off|minimal|low|medium|high, got '{level}'"
                )));
            }
        }
        Ok(())
    }
}

/// `[mcp]` — Model Context Protocol (MCP) client wiring: operator-configured
/// external MCP servers whose tools join the agent's tool surface under the
/// `mcp__<server>__<tool>` namespace. **Disabled by default** — enabling
/// spawns external child processes at generation build, so it is opt-in at
/// the config level, not just the server level. Server startup is
/// best-effort: a server that fails to start never blocks the gateway or a
/// settings reload — it is recorded in the live status catalog and its tools
/// are simply absent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpConfig {
    /// Master switch. Default `false` — MCP spawns external subprocesses,
    /// so unlike the swarm/consult sections it stays off until armed.
    pub enabled: bool,
    /// Which MCP tool calls require an approval pause (beyond the mutation
    /// annotation). `mutations` (default) floats only servers annotated
    /// `mutation = true`; `all` floats every MCP call — the cautious posture
    /// for third-party servers whose read tools are trusted less.
    pub require_approval: McpApprovalMode,
    /// Server definitions, keyed by server name (validated to
    /// `[a-zA-Z0-9_-]+`; the name namespaces tool names:
    /// `mcp__web_search__search`).
    #[serde(default)]
    pub servers: BTreeMap<String, McpServerConfig>,
}

/// Which MCP tool calls pause for operator approval (beyond the mutation
/// annotation). `mutations` — the default — floats only servers annotated
/// `mutation = true`; `all` floats every MCP call, the cautious posture for
/// third-party servers whose read tools are trusted less.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpApprovalMode {
    #[default]
    Mutations,
    All,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTransportKind {
    /// Local server: spawn `command args…` and speak newline-delimited
    /// JSON-RPC over its stdin/stdout (the standard MCP stdio transport).
    #[default]
    Stdio,
    /// Remote server: POST JSON-RPC to `url` (the streamable-HTTP transport).
    Http,
}

/// `[cost]` — per-model price overrides in USD per million tokens, checked
/// before the built-in `shared::model_catalog` list-price table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CostConfig {
    /// Model name → override. Keys match with the window catalog's rules:
    /// case-insensitive exact match first, then longest prefix; a vendor
    /// prefix (`vendor/model`) resolves through the tail segment.
    pub price_per_mtok: BTreeMap<String, PriceOverride>,
}

/// One model's price. `cached_input` is optional — providers that don't
/// publish a cache-read rate stay `None` (renders "n/a", never guessed).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceOverride {
    pub input: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input: Option<f64>,
    pub output: f64,
}

impl CostConfig {
    /// Resolve the effective price for a model: exact override key, then
    /// longest override prefix (tail-segment aware), then the built-in
    /// catalog. `None` = unknown — callers must render "unknown".
    pub fn resolve(&self, model: &str) -> Option<shared::model_catalog::Pricing> {
        let needle = model.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return None;
        }
        let mut candidates = vec![needle.as_str()];
        if let Some((_, tail)) = needle.rsplit_once('/') {
            candidates.push(tail);
        }
        let override_hit = candidates.iter().find_map(|candidate| {
            self.price_per_mtok
                .iter()
                .filter(|(key, _)| key.to_ascii_lowercase().as_str() == *candidate)
                .max_by_key(|(key, _)| key.len())
                .map(|(_, price)| *price)
        });
        let override_hit = override_hit.or_else(|| {
            candidates.iter().find_map(|candidate| {
                self.price_per_mtok
                    .iter()
                    .filter(|(key, _)| candidate.starts_with(&key.to_ascii_lowercase()))
                    .max_by_key(|(key, _)| key.len())
                    .map(|(_, price)| *price)
            })
        });
        if let Some(price) = override_hit {
            return Some(shared::model_catalog::Pricing {
                input_per_mtok: price.input,
                cached_input_per_mtok: price.cached_input,
                output_per_mtok: price.output,
            });
        }
        shared::model_catalog::pricing_for(model)
    }

    /// Reject negative or non-finite amounts at config load — a price is a
    /// policy number, and garbage here corrupts every spend surface.
    pub fn validate(&self) -> Result<()> {
        for (key, price) in &self.price_per_mtok {
            if key.trim().is_empty() {
                return Err(Error::Config(
                    "cost.price_per_mtok: model key cannot be empty".to_string(),
                ));
            }
            let mut amounts = vec![("input", price.input), ("output", price.output)];
            if let Some(cached) = price.cached_input {
                amounts.push(("cached_input", cached));
            }
            for (label, amount) in amounts {
                if !amount.is_finite() || amount < 0.0 {
                    return Err(Error::Config(format!(
                        "cost.price_per_mtok['{key}'].{label}: must be a finite, \
                         non-negative USD amount, got {amount}"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// One MCP server definition. Field names mirror the shape other agents use
/// for the same concepts (`command`/`args`/`cwd`/`env` for stdio,
/// `url`/`headers` for http, `enabled`/`timeout` knobs), so translating a
/// vendor's install instructions is mechanical.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpServerConfig {
    /// Transport. Default `stdio`.
    #[serde(rename = "type")]
    pub kind: McpTransportKind,
    /// Per-server kill switch without deleting the definition. Default true.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Opt-in annotation that this server's tools mutate external state. A
    /// `true` server's tools are approval-gated under `prompt`/`workspace`
    /// policy, run serial-only, and are rejected in plan mode — the same
    /// treatment a built-in mutation tool gets. Default `false`
    /// (read-only): an unannotated server never weakens a policy.
    #[serde(default)]
    pub mutation: bool,
    /// stdio: executable to spawn (a PATH name or an absolute path).
    pub command: Option<String>,
    /// stdio: arguments after `command`. `{workspace}` expands to the
    /// configured `agent.workspace` at generation build.
    #[serde(default)]
    pub args: Vec<String>,
    /// stdio: working directory for the child (a relative path resolves
    /// against the workspace). Servers usually take their target through an
    /// argument instead; set this when the server insists on cwd.
    pub cwd: Option<String>,
    /// stdio: extra environment entries layered over the fixed child-env
    /// allowlist (sandbox-owned names rejected at validation).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// http: streamable-HTTP endpoint URL.
    pub url: Option<String>,
    /// http: static request headers (e.g. an Authorization bearer).
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Per-request cap for `tools/call` (seconds). Default 60.
    pub timeout_seconds: Option<u64>,
    /// Cap on spawn + `initialize` + `tools/list` at generation build
    /// (seconds). Default 10.
    pub startup_timeout_seconds: Option<u64>,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            kind: McpTransportKind::Stdio,
            enabled: true,
            mutation: false,
            command: None,
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
            url: None,
            headers: BTreeMap::new(),
            timeout_seconds: None,
            startup_timeout_seconds: None,
        }
    }
}

impl McpConfig {
    /// Config-level validation. Server startup itself is best-effort at
    /// generation build; a malformed *definition* (missing command, bad
    /// name, transport-mismatched field) fails loudly here instead — the
    /// operator wrote it, the operator sees the typo at load time, not a
    /// mystery "failed" row at runtime.
    pub fn validate(&self) -> Result<()> {
        for (name, server) in &self.servers {
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err(Error::Config(format!(
                    "mcp.servers key '{name}' must match [a-zA-Z0-9_-]+ (it namespaces tool names)"
                )));
            }
            match server.kind {
                McpTransportKind::Stdio => {
                    if server.command.as_deref().unwrap_or("").trim().is_empty() {
                        return Err(Error::Config(format!(
                            "mcp.servers.{name}: type \"stdio\" requires a non-empty command"
                        )));
                    }
                    if !server.headers.is_empty() {
                        return Err(Error::Config(format!(
                            "mcp.servers.{name}: headers is only valid for type \"http\""
                        )));
                    }
                }
                McpTransportKind::Http => {
                    let url = server.url.as_deref().unwrap_or("");
                    if !(url.starts_with("http://") || url.starts_with("https://")) {
                        return Err(Error::Config(format!(
                            "mcp.servers.{name}: type \"http\" requires an http(s) url"
                        )));
                    }
                    if server.command.is_some()
                        || !server.args.is_empty()
                        || server.cwd.is_some()
                        || !server.env.is_empty()
                    {
                        return Err(Error::Config(format!(
                            "mcp.servers.{name}: command/args/cwd/env are only valid for type \"stdio\""
                        )));
                    }
                }
            }
            if let Some(seconds) = server.timeout_seconds {
                if !(1..=600).contains(&seconds) {
                    return Err(Error::Config(format!(
                        "mcp.servers.{name}: timeout_seconds must be in 1..=600, got {seconds}"
                    )));
                }
            }
            if let Some(seconds) = server.startup_timeout_seconds {
                if !(1..=120).contains(&seconds) {
                    return Err(Error::Config(format!(
                        "mcp.servers.{name}: startup_timeout_seconds must be in 1..=120, got {seconds}"
                    )));
                }
            }
            if let Some(cwd) = &server.cwd {
                if cwd.trim().is_empty() {
                    return Err(Error::Config(format!(
                        "mcp.servers.{name}: cwd must not be empty (omit it to run in the workspace)"
                    )));
                }
            }
            for key in server.env.keys() {
                if SECURITY_OWNED_ENV.contains(&key.as_str()) {
                    return Err(Error::Config(format!(
                        "mcp.servers.{name}: env key '{key}' is owned by the child-environment builder and cannot be overridden"
                    )));
                }
                if key.is_empty() || key.contains('=') || key.contains('\0') {
                    return Err(Error::Config(format!(
                        "mcp.servers.{name}: env key '{key}' is not a valid environment variable name"
                    )));
                }
            }
        }
        Ok(())
    }
}
