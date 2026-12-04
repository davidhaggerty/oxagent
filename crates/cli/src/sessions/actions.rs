//! Clap definition of the `oxagent sessions` subcommand surface — one
//! variant per operator action, with the doc comments that become the
//! `--help` text. Parsing only; execution lives in the dispatcher.

use super::*;

#[derive(Subcommand, Debug)]
pub(crate) enum SessionsAction {
    /// List recent sessions from the configured memory store
    List {
        /// Maximum number of sessions to print
        #[arg(long, default_value_t = 20)]
        limit: usize,

        /// Show only archived sessions (default shows the full scan)
        #[arg(long, conflicts_with = "active")]
        archived: bool,

        /// Show only active (non-archived) sessions
        #[arg(long, conflicts_with = "archived")]
        active: bool,

        /// Case-insensitive substring filter on the session title (the
        /// desktop sidebar filter's title half — content search lives in
        /// `sessions search`)
        #[arg(long)]
        search: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Render a session's latest run efficiency timeline (pure DB — no
    /// gateway, no model call): run header with cache coverage, then the
    /// durable oxloop efficiency events (prefix, compaction, pressure
    /// transitions, request shrinks, truncation pressure) and a usage rollup.
    Inspect {
        /// Session id (exact; `sessions list` shows ids)
        session: String,
        /// Print raw JSON (run summary + every run event)
        #[arg(long)]
        json: bool,
    },

    /// List the session's guidance entries (GET /api/v1/sessions/:id/guidance —
    /// the work-state guidance the model's brief renders). Requires a running
    /// gateway.
    Guidance {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// List the session's tasks + checklist (GET /api/v1/sessions/:id/tasks —
    /// the work-state checklist read) with their statuses and the worker
    /// state; `--add <title>` appends a checklist item (the POST route).
    /// Requires a running gateway.
    Tasks {
        /// Session ID to inspect
        session: String,

        /// Append a checklist item with this title, then re-list
        #[arg(long)]
        add: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Dump the session's raw work state (goal, checklist, inbox, guidance,
    /// scheduled tasks, worker — GET /api/v1/sessions/:id/work) as the JSON
    /// document the derived reads summarize. Requires a running gateway.
    Work {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,
    },

    /// Show the session's work-state briefing (goal, next actions, alerts —
    /// GET /api/v1/sessions/:id/briefing, the model-facing brief's operator
    /// view). Requires a running gateway.
    Briefing {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show one session with recent messages and active work
    Show {
        /// Session ID to inspect
        session: String,

        /// Number of recent non-tool messages to include
        #[arg(long, default_value_t = 12)]
        last: usize,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Create a new session
    Create {
        /// Optional explicit session ID
        #[arg(long)]
        session_id: Option<String>,

        /// Optional session title
        #[arg(long)]
        title: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Send a user message to a session (store only; no agent reply)
    Message {
        /// Session ID to message
        session: String,

        /// Message text
        message: String,
    },

    /// Run a Grug Swarm goal against a session's Big-Brain agent. The Big Brain
    /// decomposes the goal and delegates to small-Brain (Grug) children on
    /// isolated git worktrees. Requires a running gateway with at least one
    /// Big-Brain agent configured (`role = "big"`, the default).
    Swarm {
        /// Session ID whose Big Brain should plan and delegate.
        session: String,

        /// High-level goal for the swarm. The Big Brain decomposes it.
        goal: String,

        /// Optional explicit Big-Brain agent name. Defaults to the session's
        /// selected agent.
        #[arg(long)]
        agent: Option<String>,

        /// Optional worker slot count. Defaults to the gateway's configured
        /// `swarm.default_workers`; clamped to `swarm.max_workers`.
        #[arg(long)]
        workers: Option<usize>,

        /// Optional per-run approval mode: "prompt", "workspace", or
        /// "unattended". Defaults to the gateway's
        /// `swarm.default_approval_policy`.
        #[arg(long)]
        approval: Option<String>,
    },

    /// List a session's subagent runs — every delegation run on the session
    /// (a chat `grug_agent` singleton and a swarm launch persist into the
    /// same run family), newest first. The subagent-named read of the swarm
    /// runs surface: a chat session's background subagents are inspectable
    /// without going through swarm wording. Requires a running gateway.
    Subagents {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Per-run collaboration uptake for a session's swarm launches — the
    /// terminal mechanics rollup (children posted, note counts, child
    /// outcomes, final AIMD flow) rendered per run, so "did delegation
    /// actually collaborate?" is one command. Runs whose record predates
    /// the rollup render as such. Requires a running gateway.
    SwarmUptake {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Route a message through Brain Router (Auto mode) and run the chosen
    /// brain's turn. The configured engine classifies the message and picks a
    /// small or big brain from the cohort; the decision is printed before the
    /// turn runs. Pick-and-pin: the winner becomes the session's selected
    /// agent (the same pin `/model default` clears), so later turns run on it
    /// without another router call — a model change resets the provider
    /// prefix cache. Requires a running gateway with at least one cohort
    /// candidate configured.
    Auto {
        /// Session ID to run against.
        session: String,

        /// The message to route and run.
        message: String,

        /// Optional explicit agent override — skips the engine and runs this
        /// brain (still recorded as an Auto run, still pinned).
        #[arg(long)]
        agent: Option<String>,
    },

    /// List a session's router decisions — every Auto turn's routing choice
    /// (agent, role, strategy, confidence, rationale) persisted since the
    /// run, newest first (`GET /api/v1/sessions/:id/router/runs`). The CLI
    /// sibling of the Auto launch's decision line, reviewable without re-
    /// running anything. Requires a running gateway.
    RouterRuns {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Stop the active run without deleting the session
    Stop {
        /// Session ID to stop
        session: String,

        /// Override the gateway base URL
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Delete a session and all its messages
    Delete {
        /// Session ID to delete
        session: String,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Rename a session
    Rename {
        /// Session ID to rename
        session: String,

        /// New title
        title: String,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Archive a session
    Archive {
        /// Session ID to archive
        session: String,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Unarchive a session
    Unarchive {
        /// Session ID to unarchive
        session: String,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Fork a session at its last completed turn: a new
    /// session bound to the same workspace, seeded with the source transcript
    /// up to the last completed turn (an interrupted tail is trimmed)
    Fork {
        /// Session ID to fork
        session: String,

        /// Print machine-readable JSON — the full fork result (new session
        /// id, title, copy/trim counts, lineage), same shape as the REST
        /// fork response
        #[arg(long)]
        json: bool,
    },

    /// Initialize the session workspace as a Git repository with a baseline
    /// commit so swarm isolation can run on it. Unlike the New Project
    /// empty-folder init, this also handles a non-empty tree (the current
    /// contents become the baseline commit; `.gitignore` is respected). Safe:
    /// command-local identity/signing, no remotes, no-op on an existing repo.
    GitBootstrap {
        /// Session ID whose workspace to initialize
        session: String,
    },

    /// Show OxLoop run audit state for a session through the gateway API
    Oxloop {
        /// Session ID to inspect
        session: String,

        /// Maximum completed runs to fetch
        #[arg(long, default_value_t = 20)]
        limit: usize,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// List the workspace checkpoint commits (hash + reason) for a session
    Checkpoints {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,
    },

    /// Show cumulative session usage (run count, token totals, per-model and
    /// per-status breakdowns) — the gateway sibling of the `/stats` slash
    /// command. Requires a running gateway.
    Stats {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// List the Big-Brain consults a session has had (answer, profile, cost,
    /// status — newest first) — the gateway sibling of the `/consult` slash
    /// read. Requires a running gateway.
    Consults {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// List the session's scheduled tasks and — with `--enable`/`--disable`/
    /// `--delete` — mutate one through the existing routes (the desktop
    /// Scheduled Tasks modal's CLI sibling). Requires a running gateway.
    Schedules {
        /// Session ID to inspect
        session: String,

        /// Enable one schedule by id (PATCH {enabled: true})
        #[arg(long)]
        enable: Option<String>,

        /// Disable one schedule by id (PATCH {enabled: false})
        #[arg(long)]
        disable: Option<String>,

        /// Delete one schedule by id (DELETE /api/v1/sessions/:id/schedules/:schedule_id)
        #[arg(long)]
        delete: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// List the session's inbox and —
    /// with `--dismiss` — remove one item. Requires a running gateway.
    Inbox {
        /// Session ID to inspect
        session: String,

        /// Dismiss one inbox item by id (DELETE /api/v1/sessions/:id/inbox/:item_id)
        #[arg(long)]
        dismiss: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// List the session's `/feedback` entries (text, timestamp — newest
    /// first) — the gateway sibling of the `/feedback` slash's read side.
    /// Requires a running gateway.
    Feedback {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Export a session (metadata + full message transcript) as one JSON
    /// document — the gateway sibling of the desktop's "Export Thread…"
    /// (GET /api/v1/sessions/:id/export). Requires a running gateway.
    Export {
        /// Session ID to export
        session: String,

        /// Write the export to this file instead of stdout
        #[arg(long)]
        output: Option<std::path::PathBuf>,

        /// Export format: `json` (default — the lossless machine form) or
        /// `md` (a human-readable Markdown transcript, the desktop
        /// Export-Thread-as-Markdown sibling)
        #[arg(long, default_value = "json")]
        format: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,
    },

    /// Show the live context report (tokens vs budget, per-section breakdown,
    /// history shape) — the gateway sibling of the `/status` slash command.
    /// Requires a running gateway.
    Status {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Compact the session context now (summarize older history, keep the
    /// recent window) — the gateway sibling of the `/compact` slash command.
    /// Long-running (one-shot LLM call by default). Requires a running gateway.
    Compact {
        /// Session ID to compact
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// List a session's pending command approvals with their age and remaining
    /// lifetime (the 30-minute expiry, surfaced from the same constant the
    /// broker enforces). The `approval_id` a resolve call needs is only
    /// discoverable here — before this command a CLI-only operator could not
    /// enumerate pending approvals at all. Requires a running gateway.
    Approvals {
        /// Session ID whose pending approvals to list
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Revert the session workspace to the most recent checkpoint and pop it —
    /// the gateway sibling of the `/undo` slash command. Repeat to walk back
    /// one edit at a time. Requires a running gateway.
    Undo {
        /// Session ID whose workspace to rewind
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show the last AI edit's diff (changes since the last checkpoint) — the
    /// gateway sibling of the `/diff` slash command, the review side of
    /// `undo`. Requires a running gateway.
    Diff {
        /// Session ID whose workspace to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Clear the session transcript only (goal, settings, and work state
    /// survive) — the gateway sibling of the `/clear` slash command.
    /// Requires a running gateway.
    Clear {
        /// Session ID whose transcript to truncate
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Analyze the session workspace and scaffold a starter AGENTS.md from
    /// the detected project stack (only when none exists) — the gateway
    /// sibling of the `/init` slash command. Requires a running gateway.
    Init {
        /// Session ID whose workspace to analyze
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show or switch the session's agent — the gateway sibling of the
    /// `/model` slash command. Bare lists the configured agents and the current
    /// selection; `model <session> <name>` pins the override; `model <session>
    /// default` clears it. Requires a running gateway.
    Model {
        /// Session ID to inspect or update
        session: String,

        /// Agent name to pin (or `default` to clear). Bare reads the current
        /// selection.
        name: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show, pin, or manage the session goal — the gateway sibling of the
    /// `/goal` slash command. Bare reads full goal status; `goal <session>
    /// <text>` sets or replaces the objective; `--pause` / `--resume` drive
    /// the lifecycle; `--complete [--note N]` accepts the goal as done;
    /// `--verify` re-runs the completion verifier; `--budget N` sets the
    /// token budget; `--clear` unpins. Requires a running gateway.
    Goal {
        /// Session ID to inspect or update
        session: String,

        /// Objective text to pin (replaces any existing goal and resets its
        /// usage). Bare reads the current goal status.
        text: Option<String>,

        /// Pause the goal — the session stops working toward it until a
        /// resume (the sibling of `/goal pause`).
        #[arg(long, conflicts_with_all = ["text", "budget"])]
        pause: bool,

        /// Resume the goal (the sibling of `/goal resume`). A goal paused by
        /// budget exhaustion revives only after `--budget` raises the cap.
        #[arg(long, conflicts_with_all = ["text", "budget"])]
        resume: bool,

        /// Mark the goal complete on the operator's authority — an
        /// acceptance, not a machine verification (the sibling of `/goal
        /// complete`). Legal from active, paused, or budget-limited; the
        /// acceptance is recorded as its own verdict row.
        #[arg(long, conflicts_with_all = ["text", "pause", "resume", "budget"])]
        complete: bool,

        /// The acceptance sentence recorded with `--complete` (default
        /// `operator accepted`).
        #[arg(long, requires = "complete")]
        note: Option<String>,

        /// Re-run the completion verifier on the last run without spending a
        /// turn (the sibling of `/goal verify`) — the recovery verb for a goal
        /// parked by a verifier outage. A parked goal resumes through the same
        /// path, preflight included.
        #[arg(long, conflicts_with_all = ["text", "pause", "resume", "complete", "budget", "clear"])]
        verify: bool,

        /// Set the per-goal token budget, in tokens. Re-arming a
        /// budget-limited goal with headroom revives it.
        #[arg(long, conflicts_with_all = ["text", "pause", "resume"])]
        budget: Option<i64>,

        /// Clear the pinned objective (the sibling of `/goal clear`); the
        /// session objective is unset until one is pinned again.
        #[arg(long, conflicts_with_all = ["text", "pause", "resume", "budget"])]
        clear: bool,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show or toggle the session's plan mode — the gateway sibling of the
    /// `/plan` slash command. Bare shows the current state; `plan <session>
    /// on|off` sets it explicitly. Requires a running gateway.
    Plan {
        /// Session ID to inspect or update
        session: String,

        /// `on` or `off`. Bare reads the current state.
        state: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show or toggle the session's swarm delegation tools — whether
    /// `swarm_spawn`/`swarm_apply` sit in this session's tool surface. Bare
    /// shows the current state; `swarm-tools <session> on|off` sets it for
    /// opt-in delegation from a normal chat. The swarm launch stamps it
    /// automatically. Requires a running gateway.
    SwarmTools {
        /// Session ID to inspect or update
        session: String,

        /// `on` or `off`. Bare reads the current state.
        state: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show or set the session's admitted domain tools — the niche tools
    /// (benchmark trio, router_probe, canvas, recall_sessions,
    /// summarize_paths) held out of the surface until admitted. Bare shows
    /// the current list; `domain-tools <session> <tool>...` admits exactly
    /// those; `all` admits everything; `clear` falls back to keyword
    /// admission. Requires a running gateway.
    DomainTools {
        /// Session ID to inspect or update
        session: String,

        /// Tool names to admit, or `all` / `clear`. Bare reads the current
        /// list.
        #[arg(trailing_var_arg = true)]
        tools: Vec<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show or set the session's Grug Agents roster — which Small Brains
    /// accept delegated work, their per-profile thinking levels, and the
    /// Subagents surface (`oxagent.grug_roster`). Bare shows the roster;
    /// `auto` / `on` / `off` set the Subagents surface; `workers <id>...`
    /// narrows the eligible Small Brains; `thinking <id>=<level>...` pins
    /// per-worker reasoning (levels: off|minimal|low|medium|high); `clear`
    /// resets every axis to the default. Requires a running gateway.
    GrugRoster {
        /// Session ID to inspect or update
        session: String,

        /// `auto` / `on` / `off` (surface), `workers <id>...`,
        /// `thinking <id>=<level>...`, or `clear`. Bare reads.
        #[arg(trailing_var_arg = true)]
        directives: Vec<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show the session's wave channel — the sibling-communication board
    /// (`GET /api/v1/sessions/:id/swarm/board`): file claims, interface
    /// contracts, and operator steers. Live while a wave runs; the durable
    /// trail once it drains. The CLI sibling of the desktop Wave channel
    /// feed. Requires a running gateway.
    SwarmBoard {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show or set the session's temperature override — the CLI sibling of
    /// the desktop Session Settings. Bare shows the current value; `<value>`
    /// sets it (0.0–2.0); `default` clears the override. Requires a running
    /// gateway.
    Temperature {
        /// Session ID to inspect or update
        session: String,

        /// Temperature in [0.0, 2.0], or `default` to clear. Bare reads.
        value: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show or set the session's approval-policy override — `prompt`,
    /// `workspace`, or `unattended`; `default` clears the override. Bare reads.
    ApprovalPolicy {
        /// Session ID to inspect or update
        session: String,

        /// prompt|workspace|unattended, or `default` to clear. Bare reads.
        policy: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show or set the session's sandbox-mode override — `non-main` or
    /// `full-access`; `default` clears the override. Bare reads.
    Sandbox {
        /// Session ID to inspect or update
        session: String,

        /// non-main|full-access, or `default` to clear. Bare reads.
        mode: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show or set the session's recovery-profile override; `default` clears
    /// it. Bare shows the active profile. Requires a running gateway.
    RecoveryProfile {
        /// Session ID to inspect or update
        session: String,

        /// Recovery profile name, or `default` to clear. Bare reads.
        profile: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show or set the session's max-history-window override (the cap on
    /// history messages fed into context); `default` clears it. Bare reads.
    MaxHistoryWindow {
        /// Session ID to inspect or update
        session: String,

        /// History-window cap (>= 1), or `default` to clear. Bare reads.
        window: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Rewind the session workspace to a checkpoint commit (destructive)
    CheckpointRestore {
        /// Session ID whose workspace to rewind
        session: String,

        /// Snapshot hash returned by `checkpoints` (or workspace_snapshot)
        hash: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,
    },

    /// Show the session workspace's project-memory file
    Memory {
        /// Session ID to inspect
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,
    },

    /// Remove the session workspace's project-memory file
    MemoryClear {
        /// Session ID whose memory to remove
        session: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,
    },

    /// Export one OxLoop flight receipt (read directly from memory)
    Receipt {
        /// Session ID that owns the run
        session: String,

        /// OxLoop run ID
        run_id: String,

        /// Output format: json or markdown
        #[arg(long, default_value = "markdown")]
        format: String,
    },

    /// Approve or deny a pending OxLoop command approval
    Approval {
        /// Session ID that owns the approval
        session: String,

        /// Approval ID to resolve
        approval_id: String,

        /// Deny instead of approve
        #[arg(long)]
        deny: bool,

        /// Approve this command preview as a runtime prefix for the current gateway process
        #[arg(long)]
        approve_prefix: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,
    },

    /// Move a session to another configured agent without dropping history
    Handoff {
        /// Session ID to hand off
        session: String,

        /// Target configured agent ID
        #[arg(long)]
        agent: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,
    },

    /// Search message content across sessions (what was *said*, not just
    /// titles) — the CLI sibling of `GET /api/v1/sessions/search`. Reads the
    /// local memory store directly, or the gateway's FTS5 index when
    /// `--base-url` is given (the desktop sidebar's search surface).
    Search {
        /// Search term (case-insensitive for ASCII; `%`/`_` match literally)
        query: String,

        /// Maximum sessions to return (one hit per session, newest first)
        #[arg(long, default_value_t = 20)]
        limit: usize,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        /// When set, the search runs against the gateway's FTS5 index instead
        /// of the local memory file.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Read, set, or clear the per-session system-prompt override
    /// (GET/PATCH /api/v1/sessions/:id/system-prompt). Bare reads; an
    /// argument sets; `--clear` removes. Requires a running gateway.
    SystemPrompt {
        /// Session ID to inspect
        session: String,

        /// The override text to set (omitted = read the current override)
        text: Option<String>,

        /// Clear the override so the session falls back to the agent's prompt
        #[arg(long, conflicts_with = "text")]
        clear: bool,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Set or clear the project workspace for a session through the gateway API
    Workspace {
        /// Session ID to update
        session: String,

        /// Project workspace path. Relative paths resolve from the current directory.
        #[arg(long)]
        path: Option<PathBuf>,

        /// Clear the session project workspace and use the default workspace
        #[arg(long)]
        clear: bool,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}
