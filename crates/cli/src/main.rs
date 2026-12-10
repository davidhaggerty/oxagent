//! OxAgent CLI - command-line interface for creating, running, and analyzing model benchmarks.
//! Provides commands for benchmark authoring, benchmark runs, gateway operation, and configuration.

use chrono::Utc;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};
use uuid::Uuid;

use clap::{Parser, Subcommand};
use dialoguer::{theme::ColorfulTheme, Confirm, Input, Select};

use config::ConfigManager;
use gateway::serve_boot as start_gateway;
use runtime::memory::{BenchmarkRunQuery, FlightReceiptQuery};
use shared::{Message, MessageRole};

#[path = "style.rs"]
mod style;

mod agent;
mod auth_chatgpt;
mod build_info;
mod cli_util;
#[cfg(test)]
mod test_support;

mod agent_stream;
mod benchmark;
mod decisions;
mod gateway_client;
mod gateway_lifecycle;
mod memory;
mod overnight;
mod render;
mod run;
mod sessions;
mod swarm;

// The presentation layer (tables, banners, dashboards) and the gateway HTTP
// client live in their own modules; re-import their items so command handlers
// can call them unqualified.
#[cfg(test)]
use agent::*;
use agent::{command_agent, SessionChoice};
use auth_chatgpt::{command_chatgpt_auth, ChatGptAuthAction};
use benchmark::{command_benchmark, BenchmarkAction};
use cli_util::{confirm_destructive, load_memory, percent_encode_query, read_json};
// Test-only: these helpers' production consumers moved to sibling modules;
// the tests below still assert against them directly.
#[cfg(test)]
use cli_util::{absolute_project_path, suggest_similar};
use decisions::{command_decisions, DecisionsAction};
use memory::{command_memory, MemoryAction};
use overnight::{command_overnight, OvernightAction};
use sessions::{command_sessions, SessionsAction};
use swarm::command_swarm;
#[cfg(test)]
use swarm::*;
// Test-only: the rerun-fidelity tests in this file call it unqualified.
#[cfg(test)]
use benchmark::rerun_fidelity_error;
use gateway_client::{
    api_url, cancel_run_on_gateway, gateway_base_url, gateway_json, gateway_reachable,
    post_run_to_gateway, resolve_key_for_probe, session_override,
};
use render::{
    build_session_overview, export_markdown, filter_session_overviews,
    filter_session_overviews_by_title, print_analytics_dashboard, print_analytics_failures,
    print_analytics_leaderboard, print_analytics_tokens, print_analytics_trend,
    print_audit_receipts, print_authoring_metadata, print_benchmark_results_grouped,
    print_benchmark_runs, print_benchmarks, print_contamination_check, print_detached_summary,
    print_discrimination, print_discrimination_by_agent, print_draft_deleted, print_draft_saved,
    print_draft_show, print_drafts_list, print_flight_receipts, print_gateway_banner,
    print_gateway_message_search_hits, print_gateway_status, print_managed_gateway_banner,
    print_message_search_hits, print_oxloop_audit, print_provider_list, print_query_table,
    print_session_approval_policy, print_session_approvals, print_session_briefing,
    print_session_clear, print_session_compact, print_session_consults, print_session_detail,
    print_session_diff, print_session_domain_tools, print_session_feedback, print_session_goal,
    print_session_grug_roster, print_session_guidance, print_session_inbox,
    print_session_inbox_dismissed, print_session_init, print_session_list,
    print_session_max_history_window, print_session_model, print_session_plan,
    print_session_recovery_profile, print_session_router_runs, print_session_sandbox,
    print_session_schedules, print_session_stats, print_session_status, print_session_swarm_board,
    print_session_swarm_tools, print_session_swarm_uptake, print_session_system_prompt,
    print_session_tasks, print_session_temperature, print_session_undo, print_usage,
    recent_messages, sort_session_overviews, write_export,
};

#[derive(Parser, Debug)]
#[command(name = "oxagent", version = build_info::label())]
#[command(
    about = "OxAgent CLI - coding-agent sessions, gateway control, and the OxAgent eval harness",
    long_about = None
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Path to config file
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,

    /// Enable verbose logging (debug level)
    #[arg(short, long, global = true)]
    verbose: bool,

    /// Skip confirmation prompts (answer yes). For non-interactive / scripted
    /// / agentic use. Actions requiring one-time operator consent are declined.
    #[arg(short = 'y', long = "yes", global = true)]
    yes: bool,
}

/// Account sign-in families under `oxagent auth`.
#[derive(Subcommand, Debug)]
enum AuthAction {
    /// ChatGPT plan (Sign in with ChatGPT) — stores the credential the
    /// `chatgpt_subscription` auth mode consumes
    Chatgpt {
        #[command(subcommand)]
        action: ChatGptAuthAction,
    },
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Create, author, run, and score model benchmarks
    Benchmark {
        #[command(subcommand)]
        action: BenchmarkAction,
    },

    /// Aggregate benchmark results: score trend, model leaderboard, failures, tokens
    Analytics {
        #[command(subcommand)]
        action: AnalyticsAction,
    },

    /// Inspect configured provider profiles and discover available models
    Provider {
        #[command(subcommand)]
        action: ProviderAction,
    },

    /// Manage API-key secret storage (file store, keychain migration)
    Secrets {
        #[command(subcommand)]
        action: SecretsAction,
    },

    /// Provider account sign-in: `oxagent auth chatgpt login|status|logout`
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },

    /// Manage the gateway lifecycle: start, status, stop
    Gateway {
        #[command(subcommand)]
        action: GatewayAction,
    },

    /// Database retention: show the size profile, run the age-based sweep
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },

    /// One-command Grug Swarm: create a workspace + session, pin the goal, and
    /// launch. The gateway git-bootstraps the workspace for worktree isolation
    /// and fails the planner over to the next Big Brain when it dies before
    /// delegating. Requires a running gateway.
    Swarm {
        /// High-level goal for the swarm. The Big Brain decomposes it.
        goal: String,

        /// Workspace directory to create (default: ./oxagent-swarm-<slug> under
        /// the current directory). An existing empty directory is accepted.
        #[arg(long)]
        dir: Option<std::path::PathBuf>,

        /// Session title (default: "Swarm: <goal>").
        #[arg(long)]
        title: Option<String>,

        /// Explicit Big-Brain planner profile.
        #[arg(long)]
        agent: Option<String>,

        /// Comma-separated Small-Brain worker roster (every configured Small
        /// Brain when omitted).
        #[arg(long, value_delimiter = ',')]
        workers: Option<Vec<String>>,

        /// Per-run approval policy: prompt, workspace, or unattended.
        #[arg(long)]
        approval: Option<String>,

        /// Child sandbox override: "full-access" (requires --approval
        /// unattended — the chat Full Access composition, operator-initiated).
        #[arg(long)]
        sandbox: Option<String>,

        /// Apply policy: "agent" (planner applies per prompt guidance, the
        /// default) or "manual" (swarm_apply refuses at the tool level; the
        /// operator applies artifacts by hand).
        #[arg(long)]
        apply_policy: Option<String>,

        /// Block until the swarm reaches a terminal state, then print the
        /// result (status, planner, children, content summary).
        #[arg(long)]
        wait: bool,

        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,

        /// Override the gateway base URL.
        #[arg(long = "base-url")]
        base_url: Option<String>,
    },

    /// Send a direct message through the benchmark agent runtime
    Agent {
        /// Single message to send
        #[arg(short, long)]
        message: Option<String>,

        /// Explicit provider profile to use for this turn
        #[arg(long)]
        agent: Option<String>,

        /// Interactive REPL mode
        #[arg(short, long)]
        interactive: bool,

        /// Session ID to use
        #[arg(short, long)]
        session: Option<String>,

        /// Continue the most recently updated session instead of the default
        /// "main" — terminal-agent `-c`/`resume` parity: pick up the
        /// last conversation without copying a session id. Skips archived and
        /// hidden (benchmark bookkeeping) sessions; falls back to "main" on an
        /// empty store. Mutually exclusive with --session.
        #[arg(long = "continue", conflicts_with = "session")]
        continue_latest: bool,

        /// Pick a session interactively: a
        /// dialoguer Select over the most recent visible sessions, newest
        /// first. Requires an interactive terminal. Mutually exclusive with
        /// --session and --continue.
        #[arg(long, conflicts_with_all = ["session", "continue_latest"])]
        resume: bool,

        /// Full Access mode: `-y` semantics (broker-mediated approvals
        /// auto-resolve) plus per-session `unattended` approval-policy and
        /// `full-access` sandbox overrides — commands run unsandboxed on this
        /// host with your credentials; writes and plans run without approval.
        /// The overrides persist on the session until cleared. Implies -y.
        #[arg(long)]
        full_access: bool,
    },

    /// View or modify configuration
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },

    /// Inspect supporting sessions and work state
    Sessions {
        #[command(subcommand)]
        action: SessionsAction,
    },

    /// Audit decision providers (the decision seam: descriptors, shadow
    /// agreement, hold-corpus replay)
    Decisions {
        #[command(subcommand)]
        action: DecisionsAction,
    },

    /// Queue overnight tasks and read the morning digest
    Overnight {
        #[command(subcommand)]
        action: OvernightAction,
    },

    /// Show operator usage: token + cache spend across interactive and
    /// benchmark surfaces, per model, with the daily activity series. The
    /// gateway sibling of the desktop usage panel. Requires a running gateway.
    Usage {
        /// Include only UTC days on/after this date (YYYY-MM-DD, inclusive)
        #[arg(long)]
        since: Option<String>,

        /// Include only UTC days on/before this date (YYYY-MM-DD, inclusive)
        #[arg(long)]
        until: Option<String>,

        /// Append an ASCII daily-activity calendar (GitHub-style week grid)
        #[arg(long)]
        heat: bool,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Manage global prompt drafts (composer recall — the `#` picker)
    Drafts {
        #[command(subcommand)]
        action: DraftsAction,
    },

    /// Manage MCP (Model Context Protocol) servers
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },

    /// Inspect stored benchmark audit-trail receipts
    FlightRecorder {
        #[command(subcommand)]
        action: FlightRecorderAction,
    },

    /// Call the gateway REST API from the CLI
    Api {
        /// HTTP method: GET, POST, PATCH, PUT, or DELETE
        method: String,

        /// API path, for example /api/v1/sessions or /api/v1/fleet
        path: String,

        /// JSON request body
        #[arg(long)]
        body: Option<String>,

        /// Read JSON request body from a file
        #[arg(long)]
        body_file: Option<PathBuf>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print response body without JSON formatting
        #[arg(long)]
        raw: bool,
    },

    /// Run a read-only SQL query against the configured memory database
    Db {
        #[command(subcommand)]
        action: DbAction,
    },

    /// Manage filesystem-backed Agent Skills
    Skills {
        #[command(subcommand)]
        action: SkillsAction,
    },

    /// Run system health checks
    Doctor,

    /// Show version information
    Version,

    /// Headless single-run driver for containers and eval tools: one message
    /// against an explicit workspace, a versioned JSON envelope on stdout
    /// (status, response, tokens, full trajectory), logs on stderr. Hermetic
    /// by default — no operator config, history, or stored secrets.
    Run {
        /// The single user message to execute
        #[arg(long)]
        message: String,

        /// Absolute workspace root for the run (created when missing; stamped
        /// as the session's project root, so writes are confined to it)
        #[arg(long)]
        workspace: std::path::PathBuf,

        /// Also write the JSON envelope to this file (stdout stays JSON-only)
        #[arg(long)]
        output: Option<std::path::PathBuf>,

        /// Provider profile to run with (a `[multi_agent.agents]` id).
        /// Conflicts with --base-url, which mints its own profile.
        #[arg(long, conflicts_with = "base_url")]
        agent: Option<String>,

        /// Cap the OxLoop iteration budget for this run
        #[arg(long)]
        max_turns: Option<usize>,

        /// OpenAI-compatible endpoint URL — with --model, mints the transient
        /// headless profile so no config file is needed
        #[arg(long, requires = "model")]
        base_url: Option<String>,

        /// Model name for the --base-url profile
        #[arg(long, requires = "base_url")]
        model: Option<String>,

        /// Name of the environment variable holding the API key for the
        /// --base-url profile (api_key_ref = "env:<NAME>")
        #[arg(long, requires = "base_url")]
        api_key_env: Option<String>,
    },

    /// Interactive onboarding wizard
    Onboard {
        /// Skip interactive prompts, use defaults
        #[arg(short, long)]
        auto: bool,
    },
}

#[derive(Subcommand, Debug)]
enum SkillsAction {
    /// List skill packages discovered at bundled + user + workspace scopes
    List,

    /// Show a skill's frontmatter and body
    Show {
        /// Skill name
        name: String,
    },

    /// Create or replace a skill package from a Markdown body file
    Upsert {
        /// Skill name (also the package directory name)
        name: String,

        /// Path to the Markdown body file
        #[arg(long)]
        body: PathBuf,

        /// Optional one-line description
        #[arg(long)]
        description: Option<String>,

        /// Optional short (≤250 char) one-liner shown in autocomplete and the brief
        #[arg(long)]
        short_description: Option<String>,

        /// Optional "when to use" guidance surfaced alongside the description
        #[arg(long)]
        when_to_use: Option<String>,

        /// Optional license string
        #[arg(long)]
        license: Option<String>,

        /// Optional compatibility string
        #[arg(long)]
        compatibility: Option<String>,

        /// Optional comma-separated keyword triggers (OxAgent extension)
        #[arg(long)]
        triggers: Option<String>,

        /// Keep the skill out of the model brief listing (load and keyword
        /// triggers still work)
        #[arg(long)]
        no_advertise: bool,
    },

    /// Delete a skill package by name
    Delete {
        /// Skill name
        name: String,
    },

    /// Enable a skill so the agent can see and invoke it
    Enable {
        /// Skill name
        name: String,

        /// Scope of the copy to toggle (bundled | user | workspace)
        #[arg(long)]
        scope: Option<String>,
    },

    /// Disable a skill so it is hidden from the agent and /skill
    Disable {
        /// Skill name
        name: String,

        /// Scope of the copy to toggle (bundled | user | workspace)
        #[arg(long)]
        scope: Option<String>,
    },

    /// Seed the default operator skill packages into <workspace>/.agents/skills
    Seed,

    /// Import skill packages from another project's skills directory
    Import {
        /// Source skills directory (a directory of <name>/SKILL.md packages)
        source: PathBuf,

        /// Overwrite existing packages with the same name
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand, Debug)]
enum ConfigAction {
    /// Validate an existing persisted config without writes or migrations
    Check,

    /// Apply registered compatibility migrations with a private backup.
    /// Retired keys are parked under [legacy] — never deleted; renamed
    /// keys carry their value to the new location.
    Migrate {
        /// Validate the proposed migration without writing any files
        #[arg(long)]
        dry_run: bool,

        /// Remove the parked [legacy] section instead (the explicit
        /// cleanup lever; values remain in the backup)
        #[arg(long)]
        prune_legacy: bool,
    },

    /// Remove legacy provider mirrors after verifying the SQLite catalog (stop the gateway first)
    MigrateProviders {
        #[arg(long)]
        dry_run: bool,
        /// Keep SQLite when legacy definitions differ; preserve a private rollback copy
        #[arg(long)]
        keep_sqlite: bool,
    },

    /// Show current configuration
    Show,

    /// Set a configuration value (key=value)
    Set { key: String, value: String },

    /// Reset configuration to defaults
    Reset,
}

#[derive(Subcommand, Debug)]
enum FlightRecorderAction {
    /// List materialized flight receipts from the configured memory store
    List {
        /// Filter by session ID
        #[arg(long)]
        session: Option<String>,

        /// Filter by receipt kind: oxloop
        #[arg(long)]
        kind: Option<String>,

        /// Filter by normalized status
        #[arg(long)]
        status: Option<String>,

        /// Maximum receipts to fetch
        #[arg(long, default_value_t = 20)]
        limit: usize,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
enum DbAction {
    /// Run a read-only SELECT/WITH query. Output is JSON by default.
    Query {
        /// SQL statement (SELECT or WITH). Quotes recommended.
        sql: String,

        /// Output format: json (default) or table
        #[arg(long, default_value = "json")]
        format: String,

        /// Truncate long TEXT values in table output
        #[arg(long, default_value_t = 60)]
        truncate: usize,

        /// Maximum rows to print (0 = no limit)
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },

    /// Print the resolved database path (where `db query` runs against)
    Path,

    /// Run a curated read-only rollup — the questions `db query` gets asked
    /// most, spelled once. With no name, lists the catalog.
    Rollup {
        /// Rollup name (omit to list what is available)
        name: Option<String>,

        /// Output format: json (default) or table
        #[arg(long, default_value = "json")]
        format: String,

        /// Truncate long TEXT values in table output
        #[arg(long, default_value_t = 60)]
        truncate: usize,

        /// Maximum rows to print (0 = no limit)
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },
}

#[derive(Subcommand, Debug)]
enum AnalyticsAction {
    /// Show the full dashboard: trend, leaderboard, failures, and tokens.
    Dashboard {
        /// Filter by benchmark ID
        #[arg(long)]
        benchmark: Option<String>,

        /// Filter by target agent
        #[arg(long)]
        agent: Option<String>,

        /// Filter by status
        #[arg(long)]
        status: Option<String>,

        /// Maximum runs to aggregate (most recent first)
        #[arg(long, default_value_t = 100)]
        limit: usize,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Score-over-time trend (one row per terminal run).
    Trend {
        /// Filter by benchmark ID
        #[arg(long)]
        benchmark: Option<String>,

        /// Filter by target agent
        #[arg(long)]
        agent: Option<String>,

        /// Maximum runs to aggregate
        #[arg(long, default_value_t = 100)]
        limit: usize,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Model leaderboard ranked by average score.
    Leaderboard {
        /// Filter by benchmark ID
        #[arg(long)]
        benchmark: Option<String>,

        /// Maximum runs to aggregate
        #[arg(long, default_value_t = 100)]
        limit: usize,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Failure-category breakdown.
    Failures {
        /// Filter by benchmark ID
        #[arg(long)]
        benchmark: Option<String>,

        /// Maximum runs to aggregate
        #[arg(long, default_value_t = 100)]
        limit: usize,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Token usage per run.
    Tokens {
        /// Filter by benchmark ID
        #[arg(long)]
        benchmark: Option<String>,

        /// Maximum runs to aggregate
        #[arg(long, default_value_t = 100)]
        limit: usize,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
enum ProviderAction {
    /// List configured provider profiles (hydrates the SQLite-backed provider store)
    List {
        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },

    /// Archive a provider profile — it stops being offered anywhere choosable
    /// (composer picker, automatic selection) while runs, logs, and threads
    /// recorded against it keep working
    Archive {
        /// Provider profile id to archive
        agent: String,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Restore an archived provider profile — it is offered again
    Unarchive {
        /// Provider profile id to unarchive
        agent: String,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Discover models a provider exposes at its /v1/models endpoint
    DiscoverModels {
        /// Provider profile id to query (uses its configured base_url + api key)
        #[arg(long)]
        provider: Option<String>,

        /// Override the base URL, e.g. http://localhost:1234/v1
        #[arg(long)]
        base_url: Option<String>,

        /// Override the API key (otherwise reads from the provider's secret ref)
        #[arg(long)]
        api_key: Option<String>,

        /// Request timeout in seconds
        #[arg(long, default_value_t = 5)]
        timeout_seconds: u64,
    },
}

/// Gateway lifecycle subcommands.
#[derive(Subcommand, Debug)]
enum GatewayAction {
    /// Start the WebSocket gateway server (foreground by default)
    Start {
        /// Run in background (daemon mode)
        #[arg(short, long)]
        background: bool,

        /// Shut the gateway down when this process exits. The desktop app
        /// passes its own PID so a force-quit or crash (where the app's exit
        /// cleanup never runs) cannot orphan the gateway: it watches the PID
        /// and runs its graceful shutdown when the parent disappears.
        /// Foreground only — a daemon deliberately outlives its launcher.
        #[arg(long, conflicts_with = "background")]
        parent_pid: Option<u32>,
    },

    /// Show gateway status (pid, port, health)
    Status,

    /// Generate an opt-in self-signed HTTPS certificate for the gateway
    /// (for a TLS-terminating front — caddy/nginx — on the LAN)
    Cert {
        /// Extra SANs: DNS names or IP addresses beyond the defaults
        /// (localhost + every interface address this machine answers on)
        #[arg(long = "host")]
        hosts: Vec<String>,

        /// Output directory (default: <config_dir>/certs)
        #[arg(long)]
        out_dir: Option<PathBuf>,
    },

    /// Stop the managed gateway process
    Stop,
}

/// Actions for `oxagent secrets`.
#[derive(Subcommand, Debug)]
enum SecretsAction {
    /// Move OxAgent-owned keychain entries into the no-prompt file store
    /// (`secrets.json`), rewriting the `api_key_ref` of each migrated provider
    /// in `config.toml`. This is the one-time escape hatch for the macOS
    /// keychain prompt-on-rebuild problem: you get one last round of prompts
    /// (one per key), then the keychain is never touched again. Providers with
    /// `env:` or third-party `keyring:` refs are left untouched.
    Migrate {
        /// Show what would change without writing anything. No keychain reads
        /// happen in dry-run (it lists the candidates without resolving keys).
        #[arg(long)]
        dry_run: bool,
    },
}

/// Persist every panic to `<config dir>/oxagent/panics.log` before the process
/// dies. The release profile builds with `panic = "abort"`, so a gateway panic
/// kills the process outright — and when the gateway was spawned outside the
/// desktop app (by an agent session or the CLI) its stderr dies with the
/// spawning shell. All the operator sees is the macOS crash-reporter dialog
/// blaming "OxAgent", with the real reason lost; the crash report itself is
/// unsymbolicated (stripped release binary). The hook keeps the panic message,
/// source location, and backtrace readable next to `gateway.log`.
fn install_panic_hook() {
    use std::io::Write;
    std::panic::set_hook(Box::new(|info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic payload".to_string());
        // The std print machinery (`eprintln!` and friends) panics with
        // "failed printing to stderr: Broken pipe …" when the diagnostic's
        // reader is gone — typically the desktop app died and took the
        // gateway.log pipe with it. The gateway itself is unwell in no way,
        // and under the release profile's `panic = "abort"` letting this
        // panic proceed turns one lost log line into a SIGABRT crash report
        // plus a panics.log entry. Exit quietly instead: the parent watchdog
        // (or launchd) owns shutdown, and an abort here would race it.
        if is_broken_pipe_print_panic(&message) {
            std::process::exit(0);
        }
        let location = info
            .location()
            .map(|l| l.to_string())
            .unwrap_or_else(|| "<unknown>".to_string());
        let thread = std::thread::current();
        let entry = format!(
            "[{}] OxAgent v{} panic in thread '{}' at {location}: {message}\n{}\n",
            chrono::Utc::now().to_rfc3339(),
            build_info::label(),
            thread.name().unwrap_or("<unnamed>"),
            std::backtrace::Backtrace::force_capture(),
        );
        // The durable copy lands FIRST: stderr can be a broken pipe here (a
        // respawn cycle whose pump thread died drops the read end, and every
        // later write fails with EPIPE), and `eprintln!` panics on a failed
        // write — a panic inside the panic hook aborts before the file write
        // below would run, erasing the only record of the crash. A panic hook
        // must itself be incapable of panicking.
        if let Ok(dir) = config::platform_config_dir() {
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("panics.log"))
            {
                let _ = file.write_all(entry.as_bytes());
            }
        }
        let _ = std::io::stderr().write_all(entry.as_bytes());
    }));
}

/// Whether a panic payload is the std print machinery's broken-pipe panic:
/// `print!`/`eprintln!` panic as `failed printing to <stream>: <error>` when
/// the stream write fails, and a `Broken pipe` there means the reader is
/// gone, not that the process is failing.
fn is_broken_pipe_print_panic(message: &str) -> bool {
    message.starts_with("failed printing to ") && message.contains("Broken pipe")
}

/// A `tracing_subscriber` writer that reports success even when the
/// underlying write fails. The gateway's stderr is a pipe into the desktop
/// app's `gateway.log`; when the app dies the read end closes and every later
/// write fails with EPIPE. tracing-subscriber reacts to a writer error by
/// reporting it with an internal `eprintln!` — which hits the same broken
/// pipe, panics inside std's `print_to`, and (with the release profile's
/// `panic = "abort"`) SIGABRTs the gateway. Swallowing the error here keeps
/// a headless gateway alive to finish its runs after its parent dies; log
/// lines lost to a dead pipe are diagnostics, not data.
struct LossyStderr;

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LossyStderr {
    type Writer = Lossy<std::io::Stderr>;

    fn make_writer(&'a self) -> Self::Writer {
        Lossy {
            inner: std::io::stderr(),
        }
    }
}

/// The swallow wrapper, generic so the never-fail contract is unit-testable
/// against a writer that always errors.
struct Lossy<W> {
    inner: W,
}

impl<W: std::io::Write> std::io::Write for Lossy<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = self.inner.write_all(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let _ = self.inner.flush();
        Ok(())
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    // Deployment commands must not trigger directory migration, default-file
    // creation, secret resolution, or startup diagnostics that echo values.
    if let Commands::Config { action } = &cli.command {
        let receipt = match action {
            ConfigAction::Check => {
                let path = config::preflight::config_target(cli.config.clone())?;
                let receipt = config::preflight::check_config(&path)?;
                let mut document = config::Config::load_from_path(&path)
                    .map_err(|_| anyhow::anyhow!("Primary config failed validation"))?;
                if document.multi_agent.catalog_version.is_some() {
                    runtime::read_provider_catalog(&mut document).map_err(|_| {
                        anyhow::anyhow!(
                            "SQLite provider catalog missing or invalid; deployment blocked"
                        )
                    })?;
                }
                Some(receipt)
            }
            ConfigAction::MigrateProviders {
                dry_run,
                keep_sqlite,
            } => {
                let path = config::preflight::config_target(cli.config.clone())?;
                if !dry_run
                    && gateway_lifecycle::read_pid_file(&gateway_lifecycle::config_dir_from_path(
                        &path,
                    ))
                    .is_some_and(gateway_lifecycle::is_pid_running)
                {
                    anyhow::bail!("Stop the gateway before applying provider migration");
                }
                Some(config::preflight::migrate_provider_catalog(
                    &path,
                    *dry_run,
                    |before, after| {
                        verify_provider_cutover(before, after, *dry_run || *keep_sqlite)
                    },
                )?)
            }
            ConfigAction::Migrate {
                dry_run,
                prune_legacy,
            } => Some(config::preflight::migrate_config(
                &config::preflight::config_target(cli.config.clone())?,
                *dry_run,
                *prune_legacy,
            )?),
            _ => None,
        };
        if let Some(receipt) = receipt {
            println!("Validated config: {}", receipt.path.display());
            for warning in receipt.warnings {
                println!("Legacy: {warning}");
            }
            for key in receipt.changed_keys {
                println!("Compatibility migration: {key}");
            }
            if let Some(backup) = receipt.backup {
                println!("Rollback backup: {}", backup.display());
            }
            return Ok(());
        }
    }

    install_panic_hook();

    // Initialize logging
    let filter_level = if cli.verbose { "debug" } else { "info" };

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env().add_directive(filter_level.parse()?),
        )
        .with_target(true)
        // The desktop app pipes stderr into a persisted gateway.log; escape
        // sequences there are unreadable noise, so it opts out via this flag.
        .with_ansi(std::env::var_os("OXAGENT_NO_ANSI_LOG").is_none())
        // Logs are diagnostics: keep them off stdout so `oxagent agent
        // --message … > out.md` (and every other piped command) captures
        // exactly the payload, not interleaved log lines. The writer is
        // EPIPE-immune (see `LossyStderr`): a broken stderr pipe must never
        // take the process down.
        .with_writer(LossyStderr)
        .init();

    info!("OxAgent v{} Starting", build_info::label());

    // Platform-dir migration (0.4.0 rename): move the OS config dir and the
    // home `.oxagent` state dir to their `oxagent` names before anything
    // resolves paths through them (token file, secrets.json, skills bundle,
    // default memory db). Best-effort: a failed migration logs and continues
    // so the operator sees the warning instead of a boot failure — the legacy
    // dir is left intact on the copy path.
    match config::migrate_platform_dirs() {
        Ok(notes) => {
            for note in notes {
                info!("{}", note);
            }
        }
        Err(error) => warn!("platform directory migration failed: {error}"),
    }

    match cli.command {
        Commands::Gateway { action } => {
            command_gateway_action(cli.config, action, cli.yes).await?;
        }
        Commands::Analytics { action } => {
            command_analytics(cli.config, action).await?;
        }
        Commands::Swarm {
            goal,
            dir,
            title,
            agent,
            workers,
            approval,
            sandbox,
            apply_policy,
            wait,
            json,
            base_url,
        } => {
            command_swarm(
                cli.config,
                &goal,
                dir,
                title,
                agent,
                workers,
                approval,
                sandbox,
                apply_policy,
                wait,
                json,
                base_url,
            )
            .await?;
        }
        Commands::Provider { action } => {
            command_provider(cli.config, action).await?;
        }
        Commands::Secrets { action } => {
            command_secrets(cli.config, action).await?;
        }
        Commands::Auth { action } => match action {
            AuthAction::Chatgpt { action } => command_chatgpt_auth(action).await?,
        },
        Commands::Agent {
            message,
            agent,
            interactive,
            session,
            continue_latest,
            resume,
            full_access,
        } => {
            // The three session selectors are mutually exclusive (clap
            // enforces it); collapse them into one choice before the call.
            let session_choice = if let Some(id) = session {
                SessionChoice::Explicit(id)
            } else if resume {
                SessionChoice::Resume
            } else if continue_latest {
                SessionChoice::ContinueLatest
            } else {
                SessionChoice::Default
            };
            command_agent(
                cli.config,
                message,
                agent,
                interactive,
                session_choice,
                cli.yes,
                full_access,
            )
            .await?;
        }
        Commands::Config { action } => {
            command_config(cli.config, action).await?;
        }
        Commands::Sessions { action } => {
            command_sessions(cli.config, action, cli.yes).await?;
        }
        Commands::Decisions { action } => {
            command_decisions(cli.config, action).await?;
        }
        Commands::Overnight { action } => {
            command_overnight(cli.config, action).await?;
        }
        Commands::Memory { action } => {
            command_memory(cli.config.clone(), action).await?;
        }
        Commands::Usage {
            since,
            until,
            heat,
            base_url,
            json,
        } => {
            command_usage(cli.config, since, until, heat, base_url, json).await?;
        }
        Commands::Drafts { action } => {
            command_drafts(cli.config, action, cli.yes).await?;
        }
        Commands::Mcp { action } => {
            command_mcp(cli.config, action).await?;
        }
        Commands::FlightRecorder { action } => {
            command_flight_recorder(cli.config, action).await?;
        }
        Commands::Api {
            method,
            path,
            body,
            body_file,
            base_url,
            raw,
        } => {
            command_api(cli.config, method, path, body, body_file, base_url, raw).await?;
        }
        Commands::Db { action } => {
            command_db(cli.config, action).await?;
        }
        Commands::Skills { action } => {
            command_skills(cli.config, action).await?;
        }
        Commands::Doctor => {
            // doctor is a health gate: it must exit non-zero when checks fail so
            // CI and scripts can act on it. command_doctor returns Ok(all_ok);
            // a failed probe surfaces as a clean exit code, not an anyhow chain.
            let all_ok = command_doctor(cli.config).await?;
            if !all_ok {
                return Err(anyhow::anyhow!("doctor: one or more checks failed"));
            }
        }
        Commands::Benchmark { action } => {
            command_benchmark(cli.config, action, cli.yes).await?;
        }
        Commands::Version => {
            println!("OxAgent v{}", build_info::label());
        }
        Commands::Run {
            message,
            workspace,
            output,
            agent,
            max_turns,
            base_url,
            model,
            api_key_env,
        } => {
            // command_run owns the I/O contract: JSON envelope on stdout,
            // logs on stderr, Ok(false) = the run executed but did not
            // complete (cancelled / errored / hit the iteration cap). The
            // clean exit code is how a driver reads the verdict alongside
            // the envelope.
            let completed = run::command_run(run::RunParams {
                config_path: cli.config,
                message,
                workspace,
                output,
                agent,
                max_turns,
                base_url,
                model,
                api_key_env,
            })
            .await?;
            if !completed {
                std::process::exit(1);
            }
        }
        Commands::Onboard { auto } => {
            command_onboard(cli.config, auto).await?;
        }
    }

    Ok(())
}

/// Key material on disk is operator-private: 0600, unix-only (Windows has no
/// mode bits and the file inherits the profile's default ACL).
fn restrict_key_permissions(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Handle gateway lifecycle commands.
async fn command_gateway_action(
    config_path: Option<PathBuf>,
    action: GatewayAction,
    assume_yes: bool,
) -> anyhow::Result<()> {
    match action {
        GatewayAction::Start {
            background: true, ..
        } => {
            // Background mode: spawn a detached gateway process.
            let boot = ConfigManager::load_gateway(config_path)
                .map_err(|e| anyhow::anyhow!("Failed to load config: {}", e))?;
            std::fs::create_dir_all(&boot.config.agent.workspace)?;
            let child = gateway_lifecycle::start_managed_gateway(&boot.config, &boot.path).await?;
            print_managed_gateway_banner(child.id(), &boot.config, &boot.path);
            // Detach — don't wait for the child.
            let _ = child.id();
            Ok(())
        }
        GatewayAction::Start {
            background: false,
            parent_pid,
        } => command_gateway(config_path, parent_pid).await,
        GatewayAction::Status => {
            let config_manager = ConfigManager::new(config_path)
                .await
                .map_err(|e| anyhow::anyhow!("Failed to load config: {}", e))?;
            let config_path = config_manager.path().to_path_buf();
            let config = config_manager.get().await.clone();
            let status = gateway_lifecycle::gateway_status(&config, &config_path).await;
            print_gateway_status(&status);
            Ok(())
        }
        GatewayAction::Cert { hosts, out_dir } => {
            let config_manager = ConfigManager::new(config_path)
                .await
                .map_err(|e| anyhow::anyhow!("Failed to load config: {}", e))?;
            let config_dir = gateway_lifecycle::config_dir_from_path(config_manager.path());
            let out_dir = out_dir.unwrap_or_else(|| config_dir.join("certs"));
            std::fs::create_dir_all(&out_dir)?;
            let mut sans = gateway::tls_cert::default_hosts();
            for host in hosts {
                if !sans.contains(&host) {
                    sans.push(host);
                }
            }
            let cert = gateway::tls_cert::generate_self_signed(&sans)?;
            let cert_path = out_dir.join("gateway-cert.pem");
            let key_path = out_dir.join("gateway-key.pem");
            std::fs::write(&cert_path, &cert.cert_pem)?;
            std::fs::write(&key_path, &cert.key_pem)?;
            restrict_key_permissions(&key_path)?;
            println!("Self-signed certificate written:");
            println!("  cert: {}", cert_path.display());
            println!("  key:  {}", key_path.display());
            println!("  hosts: {}", sans.join(", "));
            println!();
            println!("The pair covers a TLS-terminating front (caddy/nginx/stunnel), e.g.:");
            println!(
                "  caddy reverse-proxy --from https://<host>:8443 --to 127.0.0.1:<gateway-port> \\"
            );
            println!(
                "    --tls-cert {0} --tls-key {1}",
                cert_path.display(),
                key_path.display()
            );
            println!();
            println!("Browsers will warn once until the cert is trusted. On iOS: Settings →");
            println!("General → VPN & Device Management → install, then enable Full Trust;");
            println!("on macOS: open the cert in Keychain Access and trust it for TLS.");
            Ok(())
        }
        GatewayAction::Stop => {
            // Stopping the gateway may interrupt in-flight runs / agent turns.
            // Confirm unless --yes is set.
            if !confirm_destructive(
                "Stop the gateway? Any in-flight benchmark runs or agent turns will be interrupted.",
                assume_yes,
            ) {
                println!("Cancelled.");
                return Ok(());
            }
            let config_path = match config_path {
                Some(path) => path,
                None => ConfigManager::default_config_path()?,
            };
            let config_dir = gateway_lifecycle::config_dir_from_path(&config_path);
            if gateway_lifecycle::stop_managed_gateway(&config_dir)? {
                println!("Gateway stopped.");
            } else {
                println!("No managed gateway was running.");
            }
            Ok(())
        }
    }
}

/// Start the gateway server
async fn command_gateway(
    config_path: Option<PathBuf>,
    parent_pid: Option<u32>,
) -> anyhow::Result<()> {
    info!("Starting gateway...");

    let boot = ConfigManager::load_gateway(config_path)
        .map_err(|e| anyhow::anyhow!("Failed to load config: {}", e))?;
    std::fs::create_dir_all(&boot.config.agent.workspace)?;
    print_gateway_banner(&boot.config);

    if let Some(pid) = parent_pid {
        info!("Parent watchdog armed: gateway exits when PID {pid} disappears");
    }

    start_gateway(boot, parent_pid)
        .await
        .map_err(|e| anyhow::anyhow!("Gateway error: {}", e))?;

    Ok(())
}

/// `oxagent drafts` — the global prompt-draft store (composer recall). All
/// subcommands are gateway-backed: they call `/api/v1/prompt-drafts*` on a
/// running gateway, honor `--base-url`, and resolve the auth token through the
/// standard chain (env → config → generated `gateway-token` file).
#[derive(Subcommand, Debug)]
enum DraftsAction {
    /// List saved prompt drafts, newest first
    List {
        /// Case-insensitive substring filter over title, body, and tags
        #[arg(long)]
        query: Option<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show one prompt draft (full body)
    Show {
        /// Draft id — `oxagent drafts list` prints them
        id: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Save a new prompt draft
    Save {
        /// Draft title — what the composer's `#` picker filters on
        title: String,

        /// Draft body — the text inserted into the composer when recalled
        body: String,

        /// Tag (repeatable) — the Drafts modal's group-by-tag view sections on these
        #[arg(long = "tag")]
        tags: Vec<String>,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Delete a prompt draft (confirms unless --yes)
    Delete {
        /// Draft id — `oxagent drafts list` prints them
        id: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

/// `oxagent mcp` — MCP server management. All subcommands are gateway-backed:
/// they call `/api/v1/mcp*` on a running gateway, honor `--base-url`, and
/// resolve the auth token through the standard chain (env → config →
/// generated `gateway-token` file). The toggles land through config reloads,
/// so a change is live atomically with the runtime generation swap.
#[derive(Subcommand, Debug)]
enum McpAction {
    /// List configured MCP servers with their live state
    List {
        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Arm the MCP feature (the `[mcp] enabled` master switch)
    On {
        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Disarm the MCP feature (configured servers stay; nothing spawns)
    Off {
        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Enable one configured server
    Enable {
        /// Server name — `oxagent mcp list` prints them
        name: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Disable one configured server (its tools leave the surface at the
    /// next generation reload)
    Disable {
        /// Server name — `oxagent mcp list` prints them
        name: String,

        /// Override gateway base URL, for example http://127.0.0.1:18789. The gateway
        /// token comes from the config file, or `OXAGENT_GATEWAY_TOKEN` when set.
        #[arg(long)]
        base_url: Option<String>,

        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

/// `oxagent mcp` — every action is one REST round trip against a reachable
/// gateway; no local runtime construction.
async fn command_mcp(config_path: Option<PathBuf>, action: McpAction) -> anyhow::Result<()> {
    let config_manager = ConfigManager::new(config_path).await?;
    let config = config_manager.get().await.clone();
    let config_path = Some(config_manager.path());
    match action {
        McpAction::List { base_url, json } => {
            read_json(
                &config,
                config_path,
                reqwest::Method::GET,
                "/api/v1/mcp/servers".to_string(),
                None,
                base_url,
                json,
                print_mcp_list,
            )
            .await?;
        }
        McpAction::On { base_url, json } => {
            let value = gateway_json(
                &config,
                config_path,
                reqwest::Method::PATCH,
                "/api/v1/mcp/enabled",
                Some(serde_json::json!({ "enabled": true })),
                base_url,
            )
            .await?;
            print_mcp_toggled(&value, json, "MCP armed (reload is live)");
        }
        McpAction::Off { base_url, json } => {
            let value = gateway_json(
                &config,
                config_path,
                reqwest::Method::PATCH,
                "/api/v1/mcp/enabled",
                Some(serde_json::json!({ "enabled": false })),
                base_url,
            )
            .await?;
            print_mcp_toggled(&value, json, "MCP disarmed — no server will spawn");
        }
        McpAction::Enable {
            name,
            base_url,
            json,
        } => {
            let value = gateway_json(
                &config,
                config_path,
                reqwest::Method::PATCH,
                &format!("/api/v1/mcp/servers/{name}/enabled"),
                Some(serde_json::json!({ "enabled": true })),
                base_url,
            )
            .await?;
            print_mcp_toggled(&value, json, &format!("MCP server `{name}` enabled"));
        }
        McpAction::Disable {
            name,
            base_url,
            json,
        } => {
            let value = gateway_json(
                &config,
                config_path,
                reqwest::Method::PATCH,
                &format!("/api/v1/mcp/servers/{name}/enabled"),
                Some(serde_json::json!({ "enabled": false })),
                base_url,
            )
            .await?;
            print_mcp_toggled(&value, json, &format!("MCP server `{name}` disabled"));
        }
    }
    Ok(())
}

fn print_mcp_toggled(value: &serde_json::Value, json: bool, prose: &str) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(value).unwrap_or_default()
        );
    } else {
        println!("{prose}");
    }
}

fn print_mcp_list(value: &serde_json::Value) {
    println!(
        "MCP {} — {} server(s)",
        if value["enabled"] == serde_json::Value::Bool(true) {
            "armed"
        } else {
            "disarmed"
        },
        value["count"].as_u64().unwrap_or(0)
    );
    let Some(servers) = value["servers"].as_array() else {
        return;
    };
    for server in servers {
        let state = server["state"].as_str().unwrap_or("unknown");
        let tools = server["tools"]
            .as_array()
            .map(|tools| tools.len().to_string())
            .unwrap_or_else(|| "0".to_string());
        let flags = match (
            server["enabled"] == serde_json::Value::Bool(true),
            server["mutation"] == serde_json::Value::Bool(true),
        ) {
            (true, true) => "enabled, mutating",
            (true, false) => "enabled, read-only",
            (false, _) => "disabled",
        };
        println!(
            "  {}  [{}] {}  tools: {}  ({})",
            server["name"].as_str().unwrap_or("?"),
            server["transport"].as_str().unwrap_or("?"),
            state,
            tools,
            flags
        );
        if let Some(error) = server["error"].as_str() {
            println!("      error: {error}");
        }
    }
}

/// `oxagent drafts` — gateway-backed CRUD over the global prompt-draft store.
/// No local store or runtime construction: every action is one REST round
/// trip, so the command works against any reachable gateway (`--base-url`).
async fn command_drafts(
    config_path: Option<PathBuf>,
    action: DraftsAction,
    assume_yes: bool,
) -> anyhow::Result<()> {
    let config_manager = ConfigManager::new(config_path).await?;
    let config = config_manager.get().await.clone();
    let config_path = Some(config_manager.path());
    match action {
        DraftsAction::List {
            query,
            base_url,
            json,
        } => {
            let path = match query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
                Some(query) => {
                    format!("/api/v1/prompt-drafts?q={}", percent_encode_query(query))
                }
                None => "/api/v1/prompt-drafts".to_string(),
            };
            read_json(
                &config,
                config_path,
                reqwest::Method::GET,
                path,
                None,
                base_url,
                json,
                print_drafts_list,
            )
            .await?;
        }
        DraftsAction::Show { id, base_url, json } => {
            read_json(
                &config,
                config_path,
                reqwest::Method::GET,
                format!("/api/v1/prompt-drafts/{id}"),
                None,
                base_url,
                json,
                |value| print_draft_show(&id, value),
            )
            .await?;
        }
        DraftsAction::Save {
            title,
            body,
            tags,
            base_url,
            json,
        } => {
            let value = gateway_json(
                &config,
                config_path,
                reqwest::Method::POST,
                "/api/v1/prompt-drafts",
                Some(serde_json::json!({ "title": title, "body": body, "tags": tags })),
                base_url,
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                print_draft_saved(&value);
            }
        }
        DraftsAction::Delete { id, base_url, json } => {
            // Fetch first so the confirm names the draft (and a bad id 404s
            // before any prompt).
            let current = gateway_json(
                &config,
                config_path,
                reqwest::Method::GET,
                &format!("/api/v1/prompt-drafts/{id}"),
                None,
                base_url.clone(),
            )
            .await?;
            let title = current
                .get("draft")
                .and_then(|draft| draft.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !confirm_destructive(&format!("Delete prompt draft '{title}'?"), assume_yes) {
                println!("Cancelled.");
                return Ok(());
            }
            let value = gateway_json(
                &config,
                config_path,
                reqwest::Method::DELETE,
                &format!("/api/v1/prompt-drafts/{id}"),
                None,
                base_url,
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                print_draft_deleted(&id, &value);
            }
        }
    }
    Ok(())
}

/// Configuration management
async fn command_config(config_path: Option<PathBuf>, action: ConfigAction) -> anyhow::Result<()> {
    let config_manager = ConfigManager::new(config_path).await?;

    match action {
        ConfigAction::Check
        | ConfigAction::Migrate { .. }
        | ConfigAction::MigrateProviders { .. } => {
            unreachable!("preflight commands dispatch before mutable startup")
        }
        ConfigAction::Show => {
            let config = config_manager.get().await;
            let toml = toml::to_string(&*config)?;
            println!("{}", toml);
        }
        ConfigAction::Set { key, value } => {
            let current = config_manager.get().await.clone();
            let toml_str = toml::to_string(&current)?;
            let mut doc = toml_str
                .parse::<toml_edit::DocumentMut>()
                .map_err(|e| anyhow::anyhow!("Failed to parse config TOML: {}", e))?;

            // Parse key path and set value
            let parts: Vec<&str> = key.split('.').collect();
            if parts.is_empty() {
                anyhow::bail!("Key must not be empty");
            }

            // Navigate to the right table, creating intermediate tables as needed
            let mut table = doc.as_table_mut();
            for &part in &parts[..parts.len() - 1] {
                if !table.contains_table(part) && !table.contains_key(part) {
                    table.insert(part, toml_edit::Item::Table(toml_edit::Table::new()));
                }
                table = table
                    .get_mut(part)
                    .ok_or_else(|| anyhow::anyhow!("Cannot navigate to key '{}'", part))?
                    .as_table_mut()
                    .ok_or_else(|| anyhow::anyhow!("'{}' is not a table", part))?;
            }

            let last_key = parts[parts.len() - 1];

            // Try to parse as number, bool, or keep as string
            let item = if let Ok(n) = value.parse::<i64>() {
                toml_edit::Value::from(n).into()
            } else if let Ok(b) = value.parse::<bool>() {
                toml_edit::Value::from(b).into()
            } else if let Ok(f) = value.parse::<f64>() {
                toml_edit::Value::from(f).into()
            } else {
                toml_edit::Value::from(&value).into()
            };

            table.insert(last_key, item);

            let new_toml = doc.to_string();
            let new_config = config::Config::parse_text(&new_toml, config_manager.path())?;
            if new_config.multi_agent.catalog_version != current.multi_agent.catalog_version {
                anyhow::bail!("Use the provider migration command to change provider storage");
            }
            if new_config.multi_agent.catalog_version.is_some() {
                let mut resolved = new_config.clone();
                runtime::read_provider_catalog(&mut resolved)?;
            }
            config_manager.update(|c| *c = new_config.clone()).await?;
            println!("Set {} = {}", key, value);
        }
        ConfigAction::Reset => {
            if config_manager
                .get()
                .await
                .multi_agent
                .catalog_version
                .is_some()
            {
                anyhow::bail!("Reset is unavailable for a migrated provider catalog; use Settings to change individual options");
            }
            if Confirm::with_theme(&ColorfulTheme::default())
                .with_prompt("Reset configuration to defaults? This cannot be undone.")
                .interact()?
            {
                config_manager
                    .update(|current| *current = config::Config::default())
                    .await?;
                println!("Configuration reset to defaults");
            }
        }
    }

    Ok(())
}

async fn command_flight_recorder(
    config_path: Option<PathBuf>,
    action: FlightRecorderAction,
) -> anyhow::Result<()> {
    let config_manager = ConfigManager::new(config_path).await?;
    let config = config_manager.get().await.clone();

    let memory = load_memory(&config).await?;

    match action {
        FlightRecorderAction::List {
            session,
            kind,
            status,
            limit,
            json,
        } => {
            let receipts = memory
                .list_flight_receipts(FlightReceiptQuery {
                    session_id: session,
                    thread_id: None,
                    route_mode: None,
                    selected_agent: None,
                    kind,
                    status,
                    limit,
                    include_children: false,
                })
                .await?;
            let value = serde_json::json!({
                "receipts": receipts,
                "receipt_count": receipts.len(),
            });
            if json {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                print_flight_receipts(&value);
            }
        }
    }

    Ok(())
}

async fn command_api(
    config_path: Option<PathBuf>,
    method: String,
    path: String,
    body: Option<String>,
    body_file: Option<PathBuf>,
    base_url: Option<String>,
    raw: bool,
) -> anyhow::Result<()> {
    let config_manager = ConfigManager::new(config_path).await?;
    let config = config_manager.get().await.clone();
    let base_url = base_url.unwrap_or_else(|| gateway_base_url(&config));
    let url = api_url(&base_url, &path);
    let method = method.parse::<reqwest::Method>()?;

    let body = match (body, body_file) {
        (Some(_), Some(_)) => anyhow::bail!("Use either --body or --body-file, not both"),
        (Some(body), None) => Some(body),
        (None, Some(path)) => Some(std::fs::read_to_string(path)?),
        (None, None) => None,
    };

    let client = reqwest::Client::builder().no_proxy().build()?;
    let mut request = client
        .request(method, &url)
        .bearer_auth(gateway_client::gateway_token(
            &config,
            Some(config_manager.path()),
        ));
    if let Some(body) = body {
        let json: serde_json::Value = serde_json::from_str(&body)?;
        request = request.json(&json);
    }

    let response = request.send().await?;
    let status = response.status();
    let text = response.text().await?;
    if !status.is_success() {
        anyhow::bail!("{}", style::friendly_http_error(status, &text, 500));
    }

    if raw {
        println!("{}", text);
    } else if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
        println!("{}", serde_json::to_string_pretty(&json)?);
    } else {
        println!("{}", text);
    }

    Ok(())
}

/// Default operator skill packages seeded by `oxagent skills seed`: empty
/// by policy — operator skills are sourced from the
/// operator's dotfiles user scope instead of the product, so `seed` stays a
/// no-op that keeps the command surface stable.
const DEFAULT_OPERATOR_SKILLS: &[(&str, &str, &str)] = &[];

/// The config the `skills` command discovers against: the runtime-only skill
/// roots resolved exactly as the runtime facade resolves them, so the CLI, the
/// gateway, and the agent loop scan the same scopes. A config read straight off
/// disk carries neither root — they are `#[serde(skip)]`, never TOML — and
/// discovery would then silently fall back to the workspace alone.
fn config_with_resolved_skill_roots(config: &config::Config) -> config::Config {
    let mut resolved = config.clone();
    runtime::resolve_skill_roots(&mut resolved);
    resolved
}

/// Name the roots discovery actually read. The bundled and user roots are
/// runtime-resolved and optional — unset when `[features] skills` is off, or
/// when the root itself is absent — and a scope with no root is never read, so
/// it reads as unscanned instead of checked.
fn describe_scanned_scopes(
    skills_feature_enabled: bool,
    bundled_root: Option<&Path>,
    user_root: Option<&Path>,
    workspace: &Path,
) -> String {
    if !skills_feature_enabled {
        return "none — [features] skills is off".to_string();
    }
    [
        ("bundled", bundled_root, "root unresolved"),
        ("user", user_root, "no ~/.agents/skills directory"),
    ]
    .into_iter()
    .map(|(scope, root, unscanned)| match root {
        Some(root) => format!("{scope} {}", root.display()),
        None => format!("{scope} unscanned ({unscanned})"),
    })
    .chain(std::iter::once(format!(
        "workspace {}",
        workspace.join(runtime::skills::SKILLS_PATH).display()
    )))
    .collect::<Vec<String>>()
    .join(", ")
}

/// Manage Agent Skills as filesystem packages discovered at bundled, user,
/// and workspace scopes.
async fn command_skills(config_path: Option<PathBuf>, action: SkillsAction) -> anyhow::Result<()> {
    let config = config_with_resolved_skill_roots(
        &ConfigManager::new(config_path).await?.get().await.clone(),
    );
    let workspace = config.agent.workspace.clone();
    use runtime::skills::{SkillCatalog, SkillDraft};
    let store = runtime::open_store(&config).await?;

    let discover = || {
        SkillCatalog::discover_all(
            &workspace,
            config.agent.loop_config.skills_bundled_root.as_deref(),
            config.agent.loop_config.skills_user_root.as_deref(),
        )
    };
    // The set of (scope, name) the operator has disabled. Absent ⇒ enabled.
    let disabled = store
        .skill_overrides()
        .await
        .into_iter()
        .filter(|(_, _, enabled)| !enabled)
        .map(|(scope, name, _)| (scope, name))
        .collect::<std::collections::HashSet<(String, String)>>();
    let enabled_state = |skill: &runtime::skills::SkillSummary| -> bool {
        !disabled.contains(&(skill.scope.as_str().to_string(), skill.name.clone()))
    };

    match action {
        SkillsAction::List => {
            let catalog = discover()?;
            let skills = catalog.list();
            if skills.is_empty() && catalog.broken_skills().is_empty() {
                println!(
                    "No skill packages discovered.\nScopes scanned: {}.",
                    describe_scanned_scopes(
                        config.features.skills,
                        config.agent.loop_config.skills_bundled_root.as_deref(),
                        config.agent.loop_config.skills_user_root.as_deref(),
                        &workspace,
                    )
                );
                return Ok(());
            }
            println!(
                "{:<24} {:<10} {:<8} DESCRIPTION",
                "NAME", "SCOPE", "ENABLED"
            );
            for skill in &skills {
                let enabled = if enabled_state(skill) { "yes" } else { "no" };
                println!(
                    "{:<24} {:<10} {:<8} {}",
                    skill.name,
                    skill.scope.as_str(),
                    enabled,
                    skill.description
                );
            }
            // A package that could not be loaded is its own state, not a gap
            // in the table: the operator sees WHICH file broke and why.
            for broken in catalog.broken_skills() {
                println!(
                    "{:<24} {:<10} {:<8} could not be loaded: {}",
                    broken.name,
                    broken.scope.as_str(),
                    "-",
                    broken.reason
                );
            }
            println!("\n{} skill(s)", skills.len());
        }
        SkillsAction::Show { name } => {
            let catalog = discover()?;
            let document = match catalog.load(&name) {
                Ok(document) => document,
                Err(_) => {
                    println!("Skill '{}' not found.", name);
                    return Ok(());
                }
            };
            let s = &document.summary;
            println!("# {} ({})\n", s.name, s.scope.as_str());
            println!("> {}\n", s.description);
            if let Some(short) = &s.short_description {
                println!("Short: {}", short);
            }
            if let Some(when) = &s.when_to_use {
                println!("When to use: {}", when);
            }
            if let Some(license) = &s.license {
                println!("License: {}", license);
            }
            if let Some(compatibility) = &s.compatibility {
                println!("Compatibility: {}", compatibility);
            }
            println!("Hash: {}\n", s.package_hash);
            println!("{}", document.instructions);
        }
        SkillsAction::Upsert {
            name,
            body,
            description,
            short_description,
            when_to_use,
            license,
            compatibility,
            triggers,
            no_advertise,
        } => {
            let instructions = std::fs::read_to_string(&body)?;
            let draft = SkillDraft {
                name: name.clone(),
                description: description.unwrap_or_else(|| format!("Skill package '{name}'.")),
                short_description,
                when_to_use,
                license,
                compatibility,
                triggers: triggers
                    .map(|raw| {
                        raw.split(',')
                            .map(str::trim)
                            .filter(|t| !t.is_empty())
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
                advertise: !no_advertise,
                disable_model_invocation: false,
                metadata: std::collections::BTreeMap::new(),
                instructions,
            };
            let summary = match SkillCatalog::discover(&workspace)?.load(&name) {
                Ok(_) => SkillCatalog::update(&workspace, &name, &draft)?,
                Err(_) => SkillCatalog::create(&workspace, &draft)?,
            };
            println!("Skill '{}' saved ({}).", summary.name, summary.package_hash);
        }
        SkillsAction::Delete { name } => {
            if SkillCatalog::delete(&workspace, &name)? {
                println!("Skill '{}' deleted.", name);
            } else {
                println!("Skill '{}' not found.", name);
            }
        }
        SkillsAction::Enable { name, scope } => {
            let catalog = discover()?;
            let resolved_scope = resolve_skill_scope(&catalog, &name, scope.as_deref())?;
            store
                .set_skill_enabled(resolved_scope.as_str(), &name, true)
                .await?;
            println!(
                "Skill '{}' ({} scope) enabled.",
                name,
                resolved_scope.as_str()
            );
        }
        SkillsAction::Disable { name, scope } => {
            let catalog = discover()?;
            let resolved_scope = resolve_skill_scope(&catalog, &name, scope.as_deref())?;
            store
                .set_skill_enabled(resolved_scope.as_str(), &name, false)
                .await?;
            println!(
                "Skill '{}' ({} scope) disabled.",
                name,
                resolved_scope.as_str()
            );
        }
        SkillsAction::Seed => {
            let catalog = SkillCatalog::discover(&workspace)?;
            let mut seeded = 0usize;
            for (name, _description, body_md) in DEFAULT_OPERATOR_SKILLS {
                if catalog.load(name).is_ok() {
                    // Package already present; keep the user's local edits.
                    continue;
                }
                // The bundled files are canonical SKILL.md packages
                // (frontmatter + body). Parse them so the create path emits a
                // fresh, discoverable package.
                let draft = SkillDraft::from_skill_md(body_md)?;
                SkillCatalog::create(&workspace, &draft)?;
                seeded += 1;
            }
            println!(
                "Seeded {} new operator skill package(s) into {}/.agents/skills.",
                seeded,
                workspace.display()
            );
        }
        SkillsAction::Import { source, force } => {
            let imported = SkillCatalog::import(&workspace, &source, force)?;
            if imported.is_empty() {
                println!("No packages imported from {}.", source.display());
            } else {
                for summary in &imported {
                    println!("  imported '{}' ({})", summary.name, summary.package_hash);
                }
                println!(
                    "\nImported {} skill package(s) into {}/.agents/skills.",
                    imported.len(),
                    workspace.display()
                );
            }
        }
    }

    Ok(())
}

/// Resolve the scope label for an enable/disable action. The operator may pass
/// `--scope` to target a specific copy; otherwise the highest-precedence scope
/// at which the skill is discovered wins.
fn resolve_skill_scope(
    catalog: &runtime::skills::SkillCatalog,
    name: &str,
    requested: Option<&str>,
) -> anyhow::Result<runtime::skills::SkillScope> {
    use runtime::skills::SkillScope;
    if let Some(requested) = requested {
        let scope = SkillScope::parse(requested).ok_or_else(|| {
            anyhow::anyhow!("unknown scope '{requested}' (expected bundled | user | workspace)")
        })?;
        if !catalog
            .all_copy_summaries()
            .iter()
            .any(|s| s.name == name && s.scope == scope)
        {
            anyhow::bail!("skill '{name}' not found at the {requested} scope");
        }
        return Ok(scope);
    }
    // Default: the active (highest-precedence) copy.
    catalog
        .list()
        .into_iter()
        .find(|s| s.name == name)
        .map(|s| s.scope)
        .ok_or_else(|| anyhow::anyhow!("skill '{name}' not found"))
}

fn verify_provider_cutover(
    before: &config::Config,
    after: &config::Config,
    allow_conflicts: bool,
) -> shared::error::Result<Vec<String>> {
    let mut hydrated = after.clone();
    runtime::read_provider_catalog(&mut hydrated).map_err(|_| shared::error::Error::Config(
        "SQLite provider catalog missing or invalid. Open the legacy profile normally first; the migration did not modify it".into()
    ))?;
    if before.multi_agent.catalog_version.is_some() {
        return Ok(Vec::new());
    }
    let mut warnings = Vec::new();
    let mut profiles: Vec<_> = before.multi_agent.agents.iter().collect();
    profiles.sort_by_key(|(id, _)| *id);
    for (id, legacy) in profiles {
        let matches = hydrated.multi_agent.agents.get(id).is_some_and(|stored| {
            let mut legacy = legacy.clone();
            if !legacy.name_is_custom {
                legacy.name.clone_from(&stored.name);
            }
            serde_json::to_value(legacy).ok() == serde_json::to_value(stored).ok()
        });
        if !matches {
            warnings.push(format!(
                "Legacy provider profile {id:?} differs from SQLite or is absent there"
            ));
        }
    }
    let mut connections: Vec<_> = before.multi_agent.connections.iter().collect();
    connections.sort_by_key(|(id, _)| *id);
    for (id, legacy) in connections {
        if !hydrated
            .multi_agent
            .connections
            .get(id)
            .is_some_and(|stored| {
                serde_json::to_value(legacy).ok() == serde_json::to_value(stored).ok()
            })
        {
            warnings.push(format!(
                "Legacy provider connection {id:?} differs from SQLite or is absent there"
            ));
        }
    }
    if !warnings.is_empty() && !allow_conflicts {
        return Err(shared::error::Error::Config(format!(
            "{}; preview with --dry-run or explicitly keep SQLite with --keep-sqlite",
            warnings.join("; ")
        )));
    }
    Ok(warnings)
}

/// System health checks
async fn command_doctor(config_path: Option<PathBuf>) -> anyhow::Result<bool> {
    println!("Running OxAgent Doctor...\n");

    let mut all_ok = true;

    // 1. Config
    let config = match ConfigManager::new(config_path).await {
        Ok(cm) => {
            let config = cm.get().await;
            println!("✓ Configuration loaded");
            config.clone()
        }
        Err(e) => {
            error!(error = %e, "Config error");
            println!("✗ Configuration error: {}", e);
            // A config failure is terminal for the rest of the checks.
            println!("\n⚠ Some checks failed — see above");
            return Ok(false);
        }
    };

    let mut config = config;
    if config.resolved_memory_path().is_file() {
        let mut resolved = config.clone();
        match runtime::read_provider_catalog(&mut resolved) {
            Ok(()) => config = resolved,
            Err(_) if config.multi_agent.catalog_version.is_some() => {
                println!("✗ SQLite provider catalog missing or invalid");
                return Ok(false);
            }
            Err(_) => {}
        }
    } else if config.multi_agent.catalog_version.is_some() {
        println!("✗ SQLite provider catalog missing");
        return Ok(false);
    }

    // 2. Workspace
    let ws = &config.agent.workspace;
    if ws.exists() {
        println!("✓ Workspace directory: {}", ws.display());
    } else {
        println!(
            "! Workspace not found at {} (will be created on start)",
            ws.display()
        );
    }

    // 3. Memory
    let mem_path = config.resolved_memory_path();
    if mem_path.exists() {
        let size = std::fs::metadata(&mem_path)?.len();
        println!(
            "✓ Memory store exists at {} ({} bytes)",
            mem_path.display(),
            size
        );
    } else {
        println!(
            "! No memory store yet at {} (will be created on first use)",
            mem_path.display()
        );
    }

    // 3.5 Secret store
    if runtime::llm_providers::secret_store_available() {
        println!("✓ OS secret store available (keyring: references will resolve)");
    } else {
        println!("! OS secret store unavailable — `keyring:` references won't resolve.");
        println!("  On headless Linux this means no Secret Service over D-Bus. Either install a");
        println!("  keyring daemon (e.g. gnome-keyring-daemon) or use `env:VAR_NAME` references.");
    }

    // 4. Provider connectivity
    if let Some(provider) = default_provider_config(&config) {
        print!("⏳ Testing provider connection to {}...", provider.base_url);
        std::io::stdout().flush()?;

        let models_url = format!("{}/models", provider.base_url.trim_end_matches('/'));
        let client = reqwest::Client::builder().no_proxy().build()?;
        let mut request = client
            .get(&models_url)
            .timeout(std::time::Duration::from_secs(5));
        if let Some(api_key) = resolve_key_for_probe(provider.api_key_ref.as_deref())?
            .filter(|value| !value.trim().is_empty())
        {
            request = request.bearer_auth(api_key);
        }
        match request.send().await {
            Ok(resp) if resp.status().is_success() => {
                println!("\r✓ Provider endpoint reachable ({})", provider.base_url);
            }
            Ok(resp) => {
                println!(
                    "\r⚠ Provider endpoint returned HTTP {} — may still work with chat completions",
                    resp.status()
                );
            }
            Err(e) => {
                println!("\r⚠ Could not reach provider endpoint: {} (gateway may still work if provider starts later)", e);
            }
        }
        if provider.model.trim().is_empty() {
            println!("✗ No model configured — set provider.model under multi_agent.agents");
            all_ok = false;
        } else {
            println!("  Model: {}", provider.model);
        }
    } else {
        println!("✗ No provider profiles configured under multi_agent.agents");
        all_ok = false;
    }

    // 5. Tools
    let catalog = runtime::tools::ToolCatalogBuilder::new()
        .register_builtins(&config.tools)
        .build();
    let tool_count = catalog.names().len();
    if tool_count > 0 {
        println!("✓ {} tools registered", tool_count);
    } else {
        println!("✗ No tools registered");
        all_ok = false;
    }

    // 6. Benchmarks
    if let Ok(memory) = runtime::open_store(&config).await {
        match memory.list_benchmarks().await {
            Ok(benchmarks) => println!(
                "✓ Benchmark store ready ({} definition(s))",
                benchmarks.len()
            ),
            Err(_) => {
                println!("✗ Benchmark store unreadable");
                all_ok = false;
            }
        }
    } else {
        println!("✓ Benchmark store will initialize on first use");
    }

    // Summary
    println!(
        "\n{}",
        if all_ok {
            "All checks passed!"
        } else {
            "⚠ Some checks failed — see above"
        }
    );

    Ok(all_ok)
}

/// `oxagent usage` — GET /api/v1/usage-stats through the gateway client (the
/// `sessions stats` shape: `--json` dumps the payload, prose renders the
/// tables, `--heat` appends the ASCII activity calendar). Query bounds are
/// inclusive UTC dates. Reduces through the same `runtime::usage_stats` the
/// desktop usage panel reads, so the two surfaces can never drift.
async fn command_usage(
    config_path: Option<PathBuf>,
    since: Option<String>,
    until: Option<String>,
    heat: bool,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let mut params = Vec::new();
    if let Some(since) = since.as_deref() {
        params.push(format!("since={}", percent_encode_query(since)));
    }
    if let Some(until) = until.as_deref() {
        params.push(format!("until={}", percent_encode_query(until)));
    }
    let path = if params.is_empty() {
        "/api/v1/usage-stats".to_string()
    } else {
        format!("/api/v1/usage-stats?{}", params.join("&"))
    };

    let config_manager = ConfigManager::new(config_path.clone()).await?;
    let config = config_manager.get().await.clone();
    read_json(
        &config,
        config_path.as_deref(),
        reqwest::Method::GET,
        path,
        None,
        base_url,
        json,
        |value| print_usage(value, heat),
    )
    .await?;
    Ok(())
}

/// Load a window of benchmark runs, run the shared aggregation, and return it.
/// Both `command_analytics` and the dashboard renderers call this so the query
/// shape stays consistent. Abandoned runs are swept first so stale "running"
/// rows don't skew the window.
async fn load_analytics(
    config: &config::Config,
    benchmark_id: Option<String>,
    target_agent: Option<String>,
    status: Option<String>,
    limit: usize,
) -> anyhow::Result<runtime::benchmarks::Analytics> {
    let memory = load_memory(config).await?;
    let runtime = runtime::RuntimeBuilder::from_config_and_store(config.clone(), memory)
        .build()
        .await?;
    Ok(runtime
        .analytics()
        .compute(runtime::memory::BenchmarkRunQuery {
            benchmark_id,
            target_agent,
            status,
            limit,
            offset: 0,
        })
        .await?)
}

async fn command_analytics(
    config_path: Option<PathBuf>,
    action: AnalyticsAction,
) -> anyhow::Result<()> {
    let config_manager = ConfigManager::new(config_path).await?;
    let config = config_manager.get().await.clone();

    let (benchmark, agent, status, limit, json, view) = match action {
        AnalyticsAction::Dashboard {
            benchmark,
            agent,
            status,
            limit,
            json,
        } => (
            benchmark,
            agent,
            status,
            limit,
            json,
            AnalyticsView::Dashboard,
        ),
        AnalyticsAction::Trend {
            benchmark,
            agent,
            limit,
            json,
        } => (benchmark, agent, None, limit, json, AnalyticsView::Trend),
        AnalyticsAction::Leaderboard {
            benchmark,
            limit,
            json,
        } => (
            benchmark,
            None,
            None,
            limit,
            json,
            AnalyticsView::Leaderboard,
        ),
        AnalyticsAction::Failures {
            benchmark,
            limit,
            json,
        } => (benchmark, None, None, limit, json, AnalyticsView::Failures),
        AnalyticsAction::Tokens {
            benchmark,
            limit,
            json,
        } => (benchmark, None, None, limit, json, AnalyticsView::Tokens),
    };

    let analytics = load_analytics(&config, benchmark, agent, status, limit).await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&analytics)?);
        return Ok(());
    }

    match view {
        AnalyticsView::Dashboard => print_analytics_dashboard(&analytics),
        AnalyticsView::Trend => print_analytics_trend(&analytics),
        AnalyticsView::Leaderboard => print_analytics_leaderboard(&analytics),
        AnalyticsView::Failures => print_analytics_failures(&analytics),
        AnalyticsView::Tokens => print_analytics_tokens(&analytics),
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum AnalyticsView {
    Dashboard,
    Trend,
    Leaderboard,
    Failures,
    Tokens,
}

/// `oxagent provider` — reads the config TOML directly (no gateway, no DB).
/// The provider profiles live in `config.multi_agent.agents`; this surface is
/// read-mostly because writing it well requires interactive secret handling.
async fn command_provider(
    config_path: Option<PathBuf>,
    action: ProviderAction,
) -> anyhow::Result<()> {
    let config_manager = ConfigManager::new(config_path).await?;
    let mut config = config_manager.get().await.clone();
    let store = runtime::open_store(&config).await?;
    runtime::hydrate_providers(&mut config, &store).await?;

    match action {
        ProviderAction::List { json } => {
            let providers = runtime::ProviderService::from_config(Arc::new(config.clone())).rows();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "config_path": config_manager.path().display().to_string(),
                        "default_agent": config.multi_agent.default_agent,
                        "providers": providers,
                    }))?
                );
            } else {
                print_provider_list(&providers, config.multi_agent.default_agent.as_deref());
            }
        }
        ProviderAction::Archive { agent, json } => {
            set_provider_archived(&config_manager, &config, &store, &agent, true, json).await?;
        }
        ProviderAction::Unarchive { agent, json } => {
            set_provider_archived(&config_manager, &config, &store, &agent, false, json).await?;
        }
        ProviderAction::DiscoverModels {
            provider,
            base_url,
            api_key,
            timeout_seconds,
        } => {
            let (resolved_base_url, resolved_api_key) =
                resolve_discovery_target(&config, provider.as_deref(), base_url.as_deref())?;
            let key = match api_key {
                Some(explicit) if !explicit.trim().is_empty() => explicit,
                _ => resolved_api_key,
            };
            let timeout = timeout_seconds.clamp(1, 30);
            // Discovery is a network call that can take up to `timeout` seconds;
            // show a spinner so the wait isn't silent.
            use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
            use std::io::IsTerminal;
            let spinner = ProgressBar::new(0);
            spinner.set_style(
                ProgressStyle::with_template("{spinner} {msg}")
                    .expect("static template string is valid")
                    .tick_chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"),
            );
            spinner.set_draw_target(if std::io::stderr().is_terminal() {
                ProgressDrawTarget::stderr()
            } else {
                ProgressDrawTarget::hidden()
            });
            spinner.enable_steady_tick(std::time::Duration::from_millis(120));
            spinner.set_message(format!("Querying {resolved_base_url} for models…"));
            // Classified discovery: unreachable endpoints, rejected keys, and
            // timeouts surface their real cause (non-zero exit with a
            // user-facing reason) instead of the historical empty "success"
            // that printed "Discovered 0 model(s)" for a dead provider.
            let mut models =
                match discover_models_classified(&resolved_base_url, &key, timeout).await {
                    Ok(models) => models,
                    Err(error) => {
                        spinner.abandon_with_message(format!("Model discovery failed: {error}"));
                        return Err(error);
                    }
                };
            spinner.finish_with_message(format!("Discovered {} model(s).", models.len()));
            models.sort_by_cached_key(|model| model.to_ascii_lowercase());
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "base_url": resolved_base_url,
                    "model_count": models.len(),
                    "models": models,
                }))?
            );
        }
    }
    Ok(())
}

/// Archive or restore a provider profile from the CLI. The SQLite profile row
/// owns the archived latch (TOML carries no archived flag), so the write is
/// the narrow `set_provider_profile_archived` call; hydration carries it into
/// the config on the next boot. Archiving the profile that is currently the
/// default agent re-pairs the default to the first live profile — config-level
/// policy, so the repair persists through `ConfigManager` — mirroring the
/// gateway's archive route. A default left standing on a retired model would
/// quietly point every unpinned send at it.
async fn set_provider_archived(
    config_manager: &ConfigManager,
    config: &config::Config,
    store: &runtime::memory::Store,
    agent_id: &str,
    archived: bool,
    json: bool,
) -> anyhow::Result<()> {
    let known = config.multi_agent.agents.contains_key(agent_id);
    if !known
        || !store
            .set_provider_profile_archived(agent_id, archived)
            .await?
    {
        anyhow::bail!("Provider profile '{agent_id}' does not exist");
    }
    // Only an archive can strand the default; restoring never re-points it.
    // When every other profile is archived too there is nothing to point at,
    // so the default is left as it stands rather than cleared.
    let repaired = if archived && config.multi_agent.default_agent.as_deref() == Some(agent_id) {
        first_live_agent(config, agent_id)
    } else {
        None
    };
    if let Some(next) = &repaired {
        let next = next.clone();
        config_manager
            .update(move |current| current.multi_agent.default_agent = Some(next))
            .await?;
    }
    let verb = if archived { "archived" } else { "unarchived" };
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "agent": agent_id,
                "archived": archived,
                "default_agent_repaired_to": repaired,
            }))?
        );
    } else {
        match &repaired {
            Some(next) => {
                println!("{verb} provider profile {agent_id}; default re-paired to {next}")
            }
            None => println!("{verb} provider profile {agent_id}"),
        }
    }
    Ok(())
}

/// The first profile that is still offered, by profile id — the one stable
/// order the hydrated config carries (it is a map; the row's ordinal does not
/// survive hydration). `None` when every other profile is archived too.
fn first_live_agent(config: &config::Config, excluding: &str) -> Option<String> {
    let mut live = config
        .multi_agent
        .agents
        .iter()
        .filter(|(id, agent)| id.as_str() != excluding && !agent.archived)
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    live.sort();
    live.into_iter().next()
}

/// `oxagent secrets` — manage API-key secret storage. The headline action is
/// `migrate`, the one-time escape hatch that moves OxAgent-owned keychain
/// entries into the no-prompt file store (`secrets.json`) and rewrites the
/// matching `api_key_ref`s in `config.toml`.
///
/// A provider is "owned" (and therefore migratable) when its `api_key_ref`
/// equals `keyring:oxmark/provider/<id>/api_key` — the exact ref the gateway
/// writes for keychain-stored keys. Third-party
/// `keyring:` refs (a user pointed at an existing entry) and `env:` refs are
/// left alone: OxAgent didn't create them and the file store isn't a better
/// home for them.
async fn command_secrets(
    config_path: Option<PathBuf>,
    action: SecretsAction,
) -> anyhow::Result<()> {
    let config_manager = ConfigManager::new(config_path).await?;
    let mut config = config_manager.get().await.clone();
    let store = runtime::open_store(&config).await?;
    runtime::hydrate_providers(&mut config, &store).await?;

    match action {
        SecretsAction::Migrate { dry_run } => {
            // Collect owned keyring refs in a deterministic order for stable
            // output. Only OxAgent-generated entries match; env: and third-party
            // keyring: refs are skipped.
            let candidates: Vec<String> = config
                .multi_agent
                .agents
                .keys()
                .filter(|id| {
                    let owned_keyring = runtime::llm_providers::provider_api_key_ref(id);
                    config
                        .multi_agent
                        .agents
                        .get(*id)
                        .and_then(|agent| agent.provider.api_key_ref.as_deref())
                        .map(str::trim)
                        == Some(owned_keyring.as_str())
                })
                .cloned()
                .collect();

            if candidates.is_empty() {
                println!(
                    "{} no OxAgent-owned keychain entries found; nothing to migrate.",
                    style::paint(nu_ansi_term::Color::Green, "✓")
                );
                println!(
                    "    Providers without a key, or using env:/custom keyring: refs, are unchanged."
                );
                return Ok(());
            }

            if dry_run {
                println!(
                    "{} would migrate {} entr{}:",
                    style::paint_bold(nu_ansi_term::Color::Cyan, "▸"),
                    candidates.len(),
                    if candidates.len() == 1 { "y" } else { "ies" }
                );
                for id in &candidates {
                    println!(
                        "    {id}: keyring:oxmark/provider/{id}/api_key  →  file:provider/{id}/api_key"
                    );
                }
                println!(
                    "\n    No keychain reads happen in --dry-run. Re-run without --dry-run to migrate\n    (one OS prompt per entry, then the keychain is no longer required)."
                );
                return Ok(());
            }

            // Real migration: resolve each key (one prompt each — the last
            // round), write it to the file store, rewrite the ref in config.
            let mut migrated = 0usize;
            let mut skipped = 0usize;
            for id in &candidates {
                let old_ref = runtime::llm_providers::provider_api_key_ref(id);
                match runtime::llm_providers::resolve_secret_ref(Some(&old_ref))? {
                    Some(key) if !key.is_empty() => {
                        let new_ref = runtime::llm_providers::provider_api_key_ref_file(id);
                        runtime::llm_providers::set_secret_ref(&new_ref, &key)?;
                        if let Some(agent) = config.multi_agent.agents.get_mut(id) {
                            agent.provider.api_key_ref = Some(new_ref.clone());
                            if config.multi_agent.catalog_version.is_some() {
                                let ordinal = store.provider_profile_ordinal(id.clone()).await?;
                                runtime::save_profile(id, agent, ordinal, &store).await?;
                            }
                        }
                        migrated += 1;
                        println!(
                            "{} migrated {id} → {}",
                            style::paint(nu_ansi_term::Color::Green, "✓"),
                            new_ref
                        );
                    }
                    _ => {
                        // No key stored under the owned ref (the user never set
                        // one, or it was already cleared). Leave the ref alone
                        // rather than point it at an empty file entry.
                        skipped += 1;
                        println!(
                            "{} skipped {id}: no key found under {}",
                            style::paint(nu_ansi_term::Color::Yellow, "⚠"),
                            old_ref
                        );
                    }
                }
            }

            if migrated > 0 && config.multi_agent.catalog_version.is_none() {
                config.save_to_path(config_manager.path())?;
            }
            println!(
                "\n{} migrated {} key{}; skipped {}.",
                style::paint_bold(nu_ansi_term::Color::Green, "✓"),
                migrated,
                if migrated == 1 { "" } else { "s" },
                skipped
            );
            if migrated > 0 {
                println!(
                    "    Keys now live in the no-prompt file store. The keychain is no longer required."
                );
            }
        }
    }
    Ok(())
}

/// `oxagent db` — read-only SQL escape hatch against the configured memory
/// database. The connection is opened `SQLITE_OPEN_READ_ONLY` and the lexical
/// gate rejects non-SELECT/WITH statements, so this is safe to hand to agents
/// for ad-hoc analysis. No HTTP, no gateway, no keychain.
async fn command_db(config_path: Option<PathBuf>, action: DbAction) -> anyhow::Result<()> {
    let config_manager = ConfigManager::new(config_path).await?;
    let config = config_manager.get().await.clone();
    let db_path = config.resolved_memory_path();

    match action {
        DbAction::Path => {
            println!("{}", db_path.display());
        }
        DbAction::Query {
            sql,
            format,
            truncate,
            limit,
        } => {
            ensure_database(&db_path)?;
            let rows = runtime::memory::query_readonly(&db_path, &sql)?;
            print_db_rows(rows, &format, truncate, limit)?;
        }
        DbAction::Rollup {
            name,
            format,
            truncate,
            limit,
        } => match name {
            None => print_rollup_catalog(&format)?,
            Some(name) => {
                ensure_database(&db_path)?;
                let rows = runtime::memory::run_rollup(&db_path, &name)?;
                print_db_rows(rows, &format, truncate, limit)?;
            }
        },
    }
    Ok(())
}

/// A missing database is an operator setup state, not an empty result: report
/// it in one place so `query` and `rollup` cannot drift.
fn ensure_database(db_path: &std::path::Path) -> anyhow::Result<()> {
    if db_path.exists() {
        return Ok(());
    }
    anyhow::bail!(
        "Database file '{}' does not exist. Run a benchmark or send a message first to initialize it.",
        db_path.display()
    );
}

fn print_db_rows(
    rows: Vec<runtime::memory::QueryRow>,
    format: &str,
    truncate: usize,
    limit: usize,
) -> anyhow::Result<()> {
    let limited: Vec<_> = if limit > 0 {
        rows.into_iter().take(limit).collect()
    } else {
        rows
    };
    match format {
        "json" => {
            let value: Vec<serde_json::Value> = limited
                .iter()
                .map(|row| {
                    serde_json::Value::Object(
                        row.iter().cloned().collect::<serde_json::Map<_, _>>(),
                    )
                })
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "rows": value,
                    "row_count": limited.len(),
                }))?
            );
            Ok(())
        }
        "table" => {
            print_query_table(&limited, truncate);
            Ok(())
        }
        other => anyhow::bail!("Unsupported format '{other}'. Use json or table."),
    }
}

fn print_rollup_catalog(format: &str) -> anyhow::Result<()> {
    match format {
        "json" => {
            let catalog: Vec<serde_json::Value> = runtime::memory::ROLLUPS
                .iter()
                .map(|rollup| serde_json::json!({"name": rollup.name, "summary": rollup.summary}))
                .collect();
            println!("{}", serde_json::to_string_pretty(&catalog)?);
        }
        "table" => {
            for rollup in runtime::memory::ROLLUPS {
                println!("{:<24} {}", rollup.name, rollup.summary);
            }
        }
        other => anyhow::bail!("Unsupported format '{other}'. Use json or table."),
    }
    Ok(())
}

/// Run classified model discovery against a resolved target.
///
/// `fetch_available_models_detailed` distinguishes unreachable endpoints,
/// rejected keys, timeouts, and genuine empty catalogs — plain
/// `fetch_available_models` collapses every failure into "0 models". The
/// gateway discovery endpoint (and the desktop picker) use the
/// classified variant; this is the CLI side of the same contract.
async fn discover_models_classified(
    base_url: &str,
    api_key: &str,
    timeout_seconds: u64,
) -> anyhow::Result<Vec<String>> {
    runtime::llm_providers::fetch_available_models_detailed(base_url, api_key, timeout_seconds)
        .await
        .map_err(|error| anyhow::anyhow!("model discovery failed: {error}"))
}

/// One row of the provider table, projected from `ProviderAgentConfig`.
/// Resolve the `(base_url, api_key)` to query for model discovery. Either an
/// explicit `--provider` id (looked up in config) or an explicit `--base_url`.
fn resolve_discovery_target(
    config: &config::Config,
    provider: Option<&str>,
    base_url: Option<&str>,
) -> anyhow::Result<(String, String)> {
    match (provider, base_url) {
        (Some(id), None) => {
            let agent = config.multi_agent.agents.get(id).ok_or_else(|| {
                anyhow::anyhow!(
                    "Provider '{id}' not configured. Known: {}",
                    config
                        .multi_agent
                        .agents
                        .keys()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
            let provider = agent
                .resolve_provider(&config.multi_agent.connections)
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            let key = runtime::llm_providers::resolve_secret_ref(provider.api_key_ref.as_deref())?;
            Ok((provider.base_url, key.unwrap_or_default()))
        }
        (None, Some(url)) => Ok((url.trim().to_string(), String::new())),
        (Some(_), Some(_)) => {
            anyhow::bail!("Use either --provider or --base-url, not both.")
        }
        (None, None) => {
            anyhow::bail!("Provide --provider <id> or --base-url <url>.")
        }
    }
}

fn default_provider_config(
    config: &config::Config,
) -> Option<runtime::llm_providers::ProviderConfig> {
    config
        .multi_agent
        .default_agent
        .as_deref()
        .and_then(|id| config.multi_agent.agents.get(id))
        .and_then(|agent| agent.resolve_provider(&config.multi_agent.connections).ok())
}

/// Interactive onboarding wizard
async fn command_onboard(config_path: Option<PathBuf>, auto: bool) -> anyhow::Result<()> {
    let target = config::preflight::config_target(config_path.clone())?;
    if target.is_file()
        && config::Config::load_from_path(&target)?
            .multi_agent
            .catalog_version
            .is_some()
    {
        anyhow::bail!("This profile already uses SQLite provider settings. Use Settings → Providers to change its provider.");
    }
    if !auto && !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        anyhow::bail!(
            "interactive onboarding needs a terminal — run `oxagent onboard --auto` for scripted setup"
        );
    }
    println!("Welcome to OxAgent!");
    println!("Let's get you set up.\n");

    let theme = ColorfulTheme::default();

    // Step 1: Configure LLM. The preset catalog mirrors the desktop Provider
    // Profiles list — a named provider prefills its endpoint and wire mode;
    // "Custom" keeps the historic free-text flow for anything else that speaks
    // the OpenAI-compatible chat-completions surface.
    const ONBOARD_PRESETS: &[(&str, &str, bool, bool)] = &[
        // (label, base_url, messages_wire, key_required)
        ("LM Studio", "http://localhost:1234/v1", false, false),
        ("Ollama", "http://localhost:11434/v1", false, false),
        ("llama.cpp", "http://localhost:8080/v1", false, false),
        ("OpenAI", "https://api.openai.com/v1", false, true),
        ("Anthropic", "https://api.anthropic.com/v1", true, true),
        ("DeepSeek", "https://api.deepseek.com/v1", false, true),
        ("OpenRouter", "https://openrouter.ai/api/v1", false, true),
        ("GLM (Z.ai)", "https://api.z.ai/api/paas/v4", false, true),
        (
            "GLM Coding Plan (Z.ai)",
            "https://api.z.ai/api/coding/paas/v4",
            false,
            true,
        ),
        ("Custom (OpenAI-compatible)", "", false, false),
    ];

    let (base_url, api_key_ref, api_mode): (
        String,
        Option<String>,
        runtime::llm_providers::ApiMode,
    ) = if auto {
        (
            "http://localhost:1234/v1".to_string(),
            None,
            runtime::llm_providers::ApiMode::ChatCompletions,
        )
    } else {
        println!("LLM Configuration:");
        let labels: Vec<&str> = ONBOARD_PRESETS.iter().map(|(label, ..)| *label).collect();
        let preset_index = Select::with_theme(&theme)
            .with_prompt("Model provider")
            .items(&labels)
            .default(0)
            .interact()?;
        let (label, preset_url, messages_wire, key_required) = ONBOARD_PRESETS[preset_index];
        let api_mode = if messages_wire {
            runtime::llm_providers::ApiMode::Messages
        } else {
            runtime::llm_providers::ApiMode::ChatCompletions
        };

        let default_url = if preset_url.is_empty() {
            "http://localhost:1234/v1"
        } else {
            preset_url
        };
        let base_url: String = Input::with_theme(&theme)
            .with_prompt("LLM base URL")
            .default(default_url.to_string())
            .interact()?;

        let key_prompt = if key_required {
            format!(
                "{label} API key (paste it, or an env:<NAME>/keyring:<service>/<account> reference; Enter to skip)"
            )
        } else {
            "API key ref (keyring:<service>/<account> or env:<NAME>; Enter for none)".to_string()
        };
        let api_key_input: String = Input::with_theme(&theme)
            .with_prompt(&key_prompt)
            .allow_empty(true)
            .interact()?;

        let trimmed_api_key = api_key_input.trim();
        let api_key_ref = if trimmed_api_key.is_empty() {
            None
        } else if trimmed_api_key.starts_with("env:")
            || trimmed_api_key.starts_with("keyring:")
            || trimmed_api_key.starts_with("file:")
        {
            Some(trimmed_api_key.to_string())
        } else {
            // A pasted raw key lands in the no-prompt file store (0600
            // secrets.json in the OxAgent config dir) and the config carries
            // only the reference — the same default the desktop saves with.
            let key_ref = runtime::llm_providers::provider_api_key_ref_file("local");
            runtime::llm_providers::set_secret_ref(&key_ref, trimmed_api_key)?;
            println!("✓ Key stored in the local secrets file (secrets.json, 0600)");
            Some(key_ref)
        };
        (base_url, api_key_ref, api_mode)
    };

    println!(
        "\nLLM endpoint: {} ({}){}\n",
        base_url,
        api_key_ref.as_deref().unwrap_or("no key configured"),
        if api_mode == runtime::llm_providers::ApiMode::Messages {
            " [Anthropic Messages wire]"
        } else {
            ""
        }
    );

    // Step 2: Create config
    println!("Creating configuration...");
    let mut multi_agent = config::default_multi_agent_config();
    if let Some(local) = multi_agent.agents.get_mut("local") {
        local.provider.base_url = base_url;
        local.provider.api_key_ref = api_key_ref;
        local.provider.api_mode = api_mode;
    }
    let config = config::Config {
        grug_agents: config::GrugAgentsConfig::default(),
        features: shared::features::FeatureFlags::default(),
        memory: config::MemoryConfig::default(),
        goal: config::GoalConfig::default(),
        benchmark: config::BenchmarkConfig::default(),
        cost: config::CostConfig::default(),
        command_center: config::CommandCenterConfig::default(),
        decision: shared::decisions::DecisionConfig::default(),
        legacy: toml::Table::new(),
        gateway: config::GatewayConfig {
            port: 18789,
            bind: "127.0.0.1".to_string(),
            // Token-less: the gateway generates a per-boot token and
            // publishes it next to this config for local clients.
            auth: config::AuthConfig { token: None },
            runtime: config::GatewayRuntimeConfig::default(),
            // Retired: no mDNS advertisement. Kept in the initializer because
            // the config field stays for compatibility with existing files.
            bonjour: false,
            web_ui: None,
            tls: None,
            allowed_hosts: Vec::new(),
        },
        agent: config::AgentConfig {
            model: "auto".to_string(),
            workspace: config::default_workspace_path(),
            projects_root: config::default_projects_root(),
            additional_workspaces: Vec::new(),
            memory_path: dirs::home_dir()
                .map(|h| h.join(".oxagent").join("memory.db"))
                .unwrap_or_else(|| std::env::temp_dir().join("oxagent").join("memory.db")),
            system_prompt_ids: vec!["default".to_string()],
            resolved_system_prompt: None,
            max_iterations: 64,
            temperature: 1.0,
            max_history_window: 40,
            max_tool_output_chars: 4000,
            compact_mode: false,
            tool_use_policy: runtime::llm_providers::ToolUsePolicy::default(),
            inline_images: true,
            inline_audio: true,
            allow_tools_on_image_turns: false,
            send_reasoning_in_history: true,
            reasoning_replay_window: None,
            loop_config: config::AgentLoopConfig::default(),
        },
        multi_agent,
        tools: config::ToolsConfig::default(),
        security: config::SecurityConfig {
            sandbox_mode: config::SandboxMode::NonMain,
            approval_policy: config::ApprovalPolicy::Prompt,
            approved_command_prefixes: Vec::new(),
            denied_command_prefixes: Vec::new(),
            command_policy: shared::CommandPolicy::default(),
            extra_child_path_dirs: Vec::new(),
            extra_child_env: std::collections::BTreeMap::new(),
            network_policy: shared::NetworkPolicy::default(),
            sandbox_read_roots: Vec::new(),
            allow_full_access_land: false,
        },
        swarm: config::SwarmConfig::default(),
        brain_router: config::BrainRouterConfig::default(),
        consult: config::ConsultConfig::default(),
        benchmark_query: config::BenchmarkQueryConfig::default(),
        benchmark_control: config::BenchmarkControlConfig::default(),
        web_search: config::WebSearchConfig::default(),
        canvas: config::CanvasConfig::default(),
        mcp: config::McpConfig::default(),
    };

    // Save config
    let config_path = if let Some(p) = config_path {
        p
    } else {
        ConfigManager::default_config_path()?
    };

    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let toml = toml::to_string_pretty(&config)?;
    std::fs::write(&config_path, toml)?;

    println!("✓ Configuration saved to {}\n", config_path.display());

    // Step 4: Create workspace
    std::fs::create_dir_all(&config.agent.workspace)?;
    println!(
        "✓ Workspace created at {}\n",
        config.agent.workspace.display()
    );

    // Step 5: Test connection
    println!("Testing connection to LLM...");
    let provider = default_provider_config(&config).ok_or_else(|| {
        anyhow::anyhow!("No provider profiles configured under multi_agent.agents")
    })?;
    let models_url = format!("{}/models", provider.base_url.trim_end_matches('/'));
    let client = reqwest::Client::builder().no_proxy().build()?;
    let mut request = client
        .get(&models_url)
        .timeout(std::time::Duration::from_secs(5));
    if let Some(api_key) = resolve_key_for_probe(provider.api_key_ref.as_deref())?
        .filter(|value| !value.trim().is_empty())
    {
        request = request.bearer_auth(api_key);
    }
    match request.send().await {
        Ok(response) if response.status().is_success() => {
            println!("✓ LLM endpoint reachable at {}", models_url);
        }
        Ok(response) => {
            println!(
                "! LLM endpoint returned HTTP {} at {}",
                response.status(),
                models_url
            );
        }
        Err(error) => {
            println!("! LLM endpoint not reachable at {}: {}", models_url, error);
        }
    }

    // Done!
    println!("\nSetup complete!");
    println!("\nNext steps:");
    println!("  1. Start the gateway: oxagent gateway start");
    println!("  2. Open the desktop app to manage providers and detect models");
    println!("  3. Create the default benchmark: oxagent benchmark create --template oxmark-14");
    println!("  4. Run it against auto routing: oxagent benchmark run oxmark-14 --agent auto");

    Ok(())
}

#[cfg(test)]
mod tests;
