//! Command Center — the cross-session in-flight surface.
//!
//! `GET /api/v1/command-center` enriches the supervisor's live run registry
//! (every active Chat / Auto / Swarm / Consult / scheduled / benchmark run,
//! including children) with the session, agent, and approval context the
//! desktop Command Center tab renders. `POST /api/v1/runs/:run_id/{pause,
//! resume, cancel}` are the operator controls — they act on the supervisor
//! directly, so any supervised run answers to them regardless of how it was
//! launched. The supervisor is in-memory and per-process; SQLite remains the
//! authoritative store for completed runs — the payload's `recently_ended`
//! tail reads the run audit's last terminal rows (operator-tunable window,
//! default 24 h) so the surface can answer "what just finished?" after the
//! registry dropped it.

use std::collections::{HashMap, HashSet};

use axum::{
    extract::{Json, Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chrono::Utc;
use runtime::agent::{
    selected_agent as selected_agent_from_meta,
    selected_project_root as selected_project_root_from_meta, session_objective, FleetAgentStatus,
};
use runtime::goal::{goal_block, GoalBlock};
use shared::goal::GoalStatus;
use shared::supervisor::{RunKind, RunSnapshot, RunStatus, RunSupervisor};
use shared::types::{autonomous_mode, SessionMetadata};

use super::{json_error, json_value, TransportState};

/// Benchmark runs register under a pseudo-session id (`benchmark:<run_id>`)
/// rather than a real session row — the benchmark run row is their context.
const BENCHMARK_PSEUDO_SESSION_PREFIX: &str = "benchmark:";

/// Benchmark cells register under `benchmark-task:<run>:<target>:<task>` — the
/// same "no real session row" rule as their parent, one prefix further out.
const BENCHMARK_CELL_SESSION_PREFIX: &str = "benchmark-task:";

/// Whether a run's session id belongs to the harness rather than to an operator
/// thread. Both benchmark prefixes count: a cell's session has no metadata row
/// of its own and nothing to approve, exactly like its parent's.
fn is_benchmark_session(session_id: Option<&str>) -> bool {
    session_id.is_some_and(|id| {
        id.starts_with(BENCHMARK_PSEUDO_SESSION_PREFIX)
            || id.starts_with(BENCHMARK_CELL_SESSION_PREFIX)
    })
}

/// Query tuning for the recently-ended tail (all optional). Defaults keep the
/// section a glanceable "what just finished" — a day's depth, 40 rows — while
/// the Command Center can widen both ("show older") or narrow to one side of
/// the chat/benchmarks split.
#[derive(serde::Deserialize, Default)]
pub(super) struct EndedQuery {
    ended_window_minutes: Option<i64>,
    ended_limit: Option<usize>,
    /// `all` (default) · `chat` (thread-backed rows) · `bench` (benchmark runs + cells).
    ended_channel: Option<String>,
}

/// The two-sided classification behind `ended_channel`: benchmark rows are the
/// harness channels plus the harness-namespaced pseudo-sessions — everything
/// else (desktop, cli, api, chat, skill, goal, swarm children, consult) is
/// operator conversation work.
fn is_bench_ended_row(channel: &str, session_id: &str) -> bool {
    matches!(channel, "benchmark" | "benchmark-task" | "benchmark_cell")
        || session_id.starts_with(BENCHMARK_PSEUDO_SESSION_PREFIX)
        || session_id.starts_with("benchmark-task:")
}

/// Benchmark cell run ids are `<run_id>:cell:<target_ordinal>:<task_ordinal>`
/// (see `benchmarks::runner`); the target ordinal indexes the run's
/// `target_agents` list and the task ordinal indexes its definition's tasks —
/// the same pair the cell's session id embeds.
fn parse_cell_id(cell_run_id: &str) -> Option<(String, usize, usize)> {
    let (run_id, rest) = cell_run_id.split_once(":cell:")?;
    let mut ordinals = rest.split(':');
    let target_ordinal = ordinals.next()?.parse::<usize>().ok()?;
    let task_ordinal = ordinals.next()?.parse::<usize>().ok()?;
    Some((run_id.to_string(), target_ordinal, task_ordinal))
}

/// The benchmark run (and, for a cell, the task) an ENDED row belongs to.
///
/// The harness names a cell's session `benchmark-task:<run_id>:<target>:<task>`
/// (a sample adds `:<sample>`), and the run audit records that session as the
/// row's id — so the parent run and the task ordinal are both in the id. A run
/// row's session is `benchmark:<run_id>`, which names the run alone.
fn ended_bench_target(session_id: &str) -> Option<(String, Option<usize>)> {
    if let Some(rest) = session_id.strip_prefix("benchmark-task:") {
        let mut parts = rest.split(':');
        let run_id = parts.next()?.to_string();
        // The target ordinal indexes the run's models; the task ordinal
        // indexes its definition's tasks — the second number is the task.
        let _target_ordinal = parts.next()?.parse::<usize>().ok()?;
        let task_ordinal = parts.next()?.parse::<usize>().ok()?;
        return Some((run_id, Some(task_ordinal)));
    }
    let run_id = session_id.strip_prefix(BENCHMARK_PSEUDO_SESSION_PREFIX)?;
    Some((run_id.to_string(), None))
}

/// What a benchmark row can be named by: the run's launch list (its models) and
/// its definition's task names, in launch/definition order. Fetched through the
/// memo below because a fan-out run carries one cell row per model × task, and
/// each of those rows wants both.
#[derive(Clone)]
struct BenchmarkInfo {
    targets: Vec<String>,
    task_names: Vec<String>,
}

/// `BenchmarkInfo` for one run, memoized across the request. The store lookup is
/// two queries (run row, then definition) that every cell of the same run would
/// otherwise repeat.
async fn benchmark_info<'a>(
    state: &TransportState,
    run_id: &str,
    cache: &'a mut HashMap<String, Option<BenchmarkInfo>>,
) -> Option<&'a BenchmarkInfo> {
    if !cache.contains_key(run_id) {
        let benchmarks = state.runtime.benchmarks();
        let info = match benchmarks.run(run_id).await.ok().flatten() {
            Some(run) => {
                let task_names = benchmarks
                    .definition(&run.benchmark_id)
                    .await
                    .ok()
                    .flatten()
                    .map(|definition| definition.tasks.into_iter().map(|task| task.name).collect())
                    .unwrap_or_default();
                Some(BenchmarkInfo {
                    targets: run.target_agents,
                    task_names,
                })
            }
            None => None,
        };
        cache.insert(run_id.to_string(), info);
    }
    cache.get(run_id).and_then(Option::as_ref)
}

/// One waiting-thread candidate, held with the keys the snapshot's ordering
/// is built from. The serialized row rides inside it, so the sort never
/// re-parses what it just built.
struct AttentionCandidate {
    /// Severity: a thread stopped at a guard is waiting on a decision now,
    /// while a parked loop and an unfed autonomous session are waiting on the
    /// operator's own schedule.
    rank: u8,
    /// When the thread stalled — the age the board files the row under.
    stalled_since: chrono::DateTime<Utc>,
    /// Final tiebreaker, so the order is total and cannot wobble between polls.
    session_id: String,
    row: serde_json::Value,
}

/// Severity rank for the board's ordering; lower sorts first.
fn attention_rank(kind: &str) -> u8 {
    match kind {
        "goal_blocked" => 0,
        "goal_parked" => 1,
        _ => 2,
    }
}

/// Collapse a user message to a short title excerpt (mirrors the sidebar's
/// first-user-message title derivation).
fn title_excerpt(content: &str) -> String {
    let collapsed = content.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > 48 {
        let mut excerpt: String = collapsed.chars().take(47).collect();
        excerpt.push('…');
        excerpt
    } else {
        collapsed
    }
}

fn role_str(role: &runtime::llm_providers::AgentRole) -> &'static str {
    match role {
        runtime::llm_providers::AgentRole::Big => "big",
        runtime::llm_providers::AgentRole::Small => "small",
    }
}

/// The chip for an external `pier:<name>` target: the target's own `model`
/// and reasoning pin are the truth — the fleet roster has no row for it, and
/// the pool-default fallback would mislabel the run with whatever profile
/// the config names default. `None` when the id names no configured target.
fn pier_agent_chip(
    profile_id: &str,
    targets: &std::collections::BTreeMap<String, config::PierTargetConfig>,
) -> Option<serde_json::Value> {
    let name = profile_id.strip_prefix("pier:")?;
    let target = targets.get(name)?;
    let reasoning_effort = target.reasoning_effort_pin();
    Some(serde_json::json!({
        "profile_id": profile_id,
        "model": target.model,
        "provider": "pier (external harness)",
        "role": "target",
        "reasoning_effort": reasoning_effort,
    }))
}

/// The agent profile working a run, as a JSON chip: profile id + roster
/// display (model, provider) + big/small role. Resolved per kind from the
/// data that actually selected the model:
///
/// - Chat / Swarm / Scheduled: the session's `oxagent.agent` metadata
///   (the same key the runner reads live), falling back to the pool default.
/// - Auto: the persisted router decision (`router_runs.chosen_agent`).
/// - SwarmChild: the child row's `specialist` (the small-Brain profile the
///   orchestrator resolved).
/// - BenchmarkCell: the parent run's `target_agents[ordinal]`.
/// - Consult: the child session's metadata, then the parent session's.
/// - Benchmark: the run's single target agent (multi-target runs carry no
///   chip — several models, one card). A benchmark row never falls back to
///   the pool default: the default agent has nothing to do with what the
///   benchmark is running.
async fn resolve_agent(
    state: &TransportState,
    snapshot: &RunSnapshot,
    meta: Option<&SessionMetadata>,
    metadata_all: &HashMap<String, SessionMetadata>,
    roster: &HashMap<String, FleetAgentStatus>,
) -> Option<serde_json::Value> {
    let ticket = &snapshot.ticket;
    let profile_id = match ticket.kind {
        RunKind::Auto => state
            .runtime
            .durable_runs()
            .router_run(&ticket.run_id)
            .await
            .ok()
            .flatten()
            .and_then(|row| row.chosen_agent),
        RunKind::SwarmChild => {
            let parent = ticket.parent_run_id.as_deref()?;
            let session_id = ticket.session_id.as_deref()?;
            state
                .runtime
                .durable_runs()
                .swarm_children(parent)
                .await
                .ok()
                .and_then(|children| {
                    children
                        .into_iter()
                        .find(|child| child.child_session_id == session_id)
                        .map(|child| child.specialist)
                })
        }
        RunKind::BenchmarkCell => {
            let (run_id, ordinal, _) = parse_cell_id(&ticket.run_id)?;
            // `get_benchmark_run` loads task_runs; the ordinal indexes the
            // run's target_agents list at launch time.
            state
                .runtime
                .benchmarks()
                .run(&run_id)
                .await
                .ok()
                .flatten()
                .and_then(|run| run.target_agents.get(ordinal).cloned())
        }
        // Benchmark rows span several target agents — a single-target run
        // resolves to that target (the pier chip below names its real model);
        // multi-target runs get no chip rather than a wrong one.
        RunKind::Benchmark => {
            let run = state
                .runtime
                .benchmarks()
                .run(&ticket.run_id)
                .await
                .ok()
                .flatten()?;
            let mut targets = run.target_agents.into_iter();
            match (targets.next(), targets.next()) {
                (Some(single), None) => Some(single),
                _ => None,
            }
        }
        _ => selected_agent_from_meta(meta).or_else(|| {
            // Consult children inherit their parent session's agent when the
            // child session carries none.
            if ticket.kind == RunKind::Consult {
                meta.and_then(|value| value.parent_session_id.as_ref())
                    .and_then(|parent| metadata_all.get(parent))
                    .and_then(|parent_meta| selected_agent_from_meta(Some(parent_meta)))
            } else {
                None
            }
        }),
    };
    let benchmark_row = matches!(ticket.kind, RunKind::Benchmark | RunKind::BenchmarkCell);
    let profile_id = match profile_id {
        Some(id) => Some(id),
        // A benchmark row never falls back to the pool default: the default
        // agent has nothing to do with what the benchmark is running, and
        // labeling a Pro run with the default profile is worse than no chip.
        None if benchmark_row => return None,
        None => state
            .agent_pool()
            .await
            .default_agent_name()
            .map(str::to_string)
            .map(Some)?,
    };
    let profile_id = profile_id?;
    // An external harness target isn't a fleet profile: the roster has no
    // row for it, and the target's own model + reasoning pin are the truth.
    if let Some(chip) = pier_agent_chip(
        &profile_id,
        &state.runtime.generation().config.benchmark.pier.targets,
    ) {
        return Some(chip);
    }
    let status = roster.get(&profile_id);
    // A benchmark target is a MODEL under test, never a brain: BIG/SMALL would
    // claim a planner tier no cell has, and the config lookup would then assert
    // it silently for every target profile outside `[multi_agent]`.
    let role = if benchmark_row {
        "target"
    } else {
        state
            .runtime
            .generation()
            .config
            .multi_agent
            .agents
            .get(&profile_id)
            .map(|profile| role_str(&profile.role))
            .unwrap_or("big")
    };
    Some(serde_json::json!({
        "profile_id": profile_id,
        "model": status.map(|agent| agent.model.clone()).unwrap_or_else(|| "unknown".to_string()),
        "provider": status.map(|agent| agent.provider_name.clone()).unwrap_or_else(|| "unknown".to_string()),
        "role": role,
    }))
}

pub(super) async fn command_center(
    State(state): State<TransportState>,
    Query(query): Query<EndedQuery>,
) -> Response {
    // The live registry is a HashMap, so `active_runs` hands back that map's
    // iteration order — which reshuffles whenever a run is added or removed
    // (a resize rehashes the whole table). The board polls every couple of
    // seconds and cards carry controls, so that read as rows swapping places
    // under the operator's cursor. Sort by start, then id: a total order no
    // lifecycle event can disturb.
    let mut snapshots = match state.runtime.runs().active_runs().await {
        Ok(snapshots) => snapshots,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    snapshots.sort_by(|a, b| {
        a.ticket
            .created_at
            .cmp(&b.ticket.created_at)
            .then_with(|| a.ticket.run_id.cmp(&b.ticket.run_id))
    });

    // Batch the context once across all active runs: every session's metadata
    // + message summaries (titles) in two round-trips, plus the fleet roster
    // for agent chips and the config for big/small roles.
    let sessions = state.runtime.sessions();
    let metadata_all = match sessions.metadata_all().await {
        Ok(metadata) => metadata,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let summaries = sessions.message_summaries().await;
    let roster = state
        .agent_pool()
        .await
        .statuses_snapshot()
        .await
        .into_iter()
        .map(|agent| (agent.id.clone(), agent))
        .collect::<HashMap<_, _>>();

    // Sessions with a live run, so the attention scan below never repeats a
    // row the board already speaks for.
    let live: HashSet<String> = snapshots
        .iter()
        .filter_map(|snapshot| snapshot.ticket.session_id.clone())
        .collect();

    // Benchmark labels and target lists, memoized per run across the loop below:
    // a fan-out run contributes one cell row per model × task and every one of
    // them wants the same two lookups.
    let mut benchmark_info_cache: HashMap<String, Option<BenchmarkInfo>> = HashMap::new();

    let mut runs = Vec::with_capacity(snapshots.len());
    for snapshot in snapshots {
        let ticket = &snapshot.ticket;
        let session_id = ticket.session_id.as_deref();
        let is_benchmark_row = is_benchmark_session(session_id);
        let meta = match session_id {
            Some(id) if !is_benchmark_row => metadata_all.get(id),
            _ => None,
        };
        // What this row is called by: a benchmark run by its own label (the
        // operator's name for it), a cell by the task it is running. Both ride
        // `label`, so the client's headline rule stays one line — and neither is
        // the pseudo-session id, which is all a card would otherwise have to
        // read.
        let (label, targets) = match ticket.kind {
            RunKind::Benchmark => {
                let label = state
                    .runtime
                    .benchmarks()
                    .run(&ticket.run_id)
                    .await
                    .ok()
                    .flatten()
                    .map(|run| {
                        run.label
                            .filter(|label| !label.trim().is_empty())
                            .unwrap_or(run.benchmark_id)
                    });
                let targets = benchmark_info(&state, &ticket.run_id, &mut benchmark_info_cache)
                    .await
                    .map(|info| info.targets.clone())
                    .unwrap_or_default();
                (label, targets)
            }
            RunKind::BenchmarkCell => {
                let label = match parse_cell_id(&ticket.run_id) {
                    Some((run_id, _, task_ordinal)) => {
                        benchmark_info(&state, &run_id, &mut benchmark_info_cache)
                            .await
                            .and_then(|info| info.task_names.get(task_ordinal).cloned())
                    }
                    None => None,
                };
                (label, Vec::new())
            }
            _ => (None, Vec::new()),
        };
        let title = meta
            .and_then(|value| value.title.clone())
            .filter(|title| !title.trim().is_empty())
            .or_else(|| {
                session_id.and_then(|id| {
                    summaries
                        .get(id)
                        .and_then(|summary| summary.first_user_message.as_ref())
                        .map(|message| title_excerpt(&message.content))
                })
            })
            .or_else(|| session_id.map(str::to_string));
        let pending_approvals = match session_id {
            Some(id) if !is_benchmark_row => state
                .runtime
                .approvals()
                .pending_command_approvals(id)
                .await
                .len(),
            _ => 0,
        };
        let agent = resolve_agent(&state, &snapshot, meta, &metadata_all, &roster).await;
        runs.push(serde_json::json!({
            "run_id": ticket.run_id,
            "kind": ticket.kind.as_str(),
            "status": match snapshot.status {
                RunStatus::Queued => "queued",
                RunStatus::Running => "running",
                RunStatus::Paused => "paused",
                RunStatus::Completed => "completed",
                RunStatus::Cancelled => "cancelled",
                RunStatus::Failed => "failed",
                RunStatus::Interrupted => "interrupted",
                RunStatus::TimedOut => "timed_out",
            },
            "session_id": session_id,
            "session_title": title,
            "project_root": meta.and_then(|value| selected_project_root_from_meta(Some(value))),
            "parent_run_id": ticket.parent_run_id,
            "wave_index": meta.and_then(|value| value.wave_index),
            "agent": agent,
            "label": label,
            // The models a benchmark run launched, in launch order. A run with
            // several of them has no single agent chip on purpose; this is what
            // the board names instead of pretending resolution failed.
            "targets": targets,
            "created_at": ticket.created_at.to_rfc3339(),
            "duration_ms": Utc::now()
                .signed_duration_since(ticket.created_at)
                .num_milliseconds()
                .max(0) as u64,
            "tokens_used": snapshot.tokens_used,
            "error": snapshot.error,
            "pending_approvals": pending_approvals,
        }));
    }

    // The scheduled-work umbrella is bookkeeping, not a second thread: it is
    // registered per item with the same session, title, and start instant as
    // the item run it wraps, and its controls bind to nothing — the item run
    // carries the live cancellation and pause signal. When a child row is on
    // the board, the umbrella row only reads as a duplicate thread with dead
    // Cancel/Pause, so it yields its row to the child that speaks for the
    // work. (Between items no umbrella exists: register_item mints it and
    // finish_item removes both.)
    let umbrella_parents: HashSet<String> = runs
        .iter()
        .filter_map(|row| row["parent_run_id"].as_str().map(str::to_string))
        .collect();
    runs.retain(|row| {
        !(row["kind"] == serde_json::json!("scheduled_work")
            && row["parent_run_id"].is_null()
            && umbrella_parents.contains(row["run_id"].as_str().unwrap_or_default()))
    });

    // The recently-ended tail: the durable run audit's last terminal rows
    // inside the window. The supervisor registry only carries ACTIVE runs
    // (terminal ones are removed), so SQLite is the only "what just
    // finished?" source — the surface that answers "I heard the completion
    // sound: which thread was it?". Titles resolve exactly like the live
    // cards; error text is capped so one pathological failure message cannot
    // balloon the snapshot.
    //
    // The tail is CONDENSED against the live board before it ships, because a
    // raw audit page repeats itself: a session that ran three turns in the
    // window contributes three near-identical rows, and a session whose next
    // turn is already in flight appears in BOTH lists. Two rules, applied
    // here — where the live registry and the audit are read in one handler —
    // so the payload is internally consistent rather than reconciled per
    // client: drop a row whose session has a live run (the board already
    // speaks for it), and keep only the newest row per session (the run that
    // just finished is the one the completion sound meant).
    // The tail's depth is operator-tunable: a rebuild-and-relaunch cycle can
    // outrun a half-hour window easily, so the default reaches back a day and
    // the query params widen or narrow both bounds. Clamps keep one bad
    // client from paging the whole audit into a single snapshot.
    const ENDED_WINDOW_DEFAULT_MINUTES: i64 = 24 * 60;
    const ENDED_WINDOW_MAX_MINUTES: i64 = 7 * 24 * 60;
    const ENDED_LIMIT_DEFAULT: usize = 40;
    const ENDED_LIMIT_MAX: usize = 200;
    let ended_window_minutes = query
        .ended_window_minutes
        .unwrap_or(ENDED_WINDOW_DEFAULT_MINUTES)
        .clamp(1, ENDED_WINDOW_MAX_MINUTES);
    let ended_limit = query
        .ended_limit
        .unwrap_or(ENDED_LIMIT_DEFAULT)
        .clamp(1, ENDED_LIMIT_MAX);
    let ended_channel = match query.ended_channel.as_deref() {
        None | Some("all") => "all",
        Some("chat") => "chat",
        Some("bench") => "bench",
        Some(other) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!("unknown ended_channel `{other}` (expected all, chat, or bench)"),
            )
        }
    };
    // Condensing only ever removes rows, so the audit is read deeper than the
    // section shows and trimmed back to the limit afterwards — otherwise one
    // chatty session would fill the whole page and collapse to a single row.
    let ended_fetch = ended_limit.saturating_mul(4);
    let finished_after = Utc::now() - chrono::Duration::minutes(ended_window_minutes);
    let recently_ended = match state
        .runtime
        .durable_runs()
        .recently_finished_runs(finished_after, ended_fetch)
        .await
    {
        Ok(rows) => rows,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let live_sessions = runs
        .iter()
        .filter_map(|run| run.get("session_id").and_then(serde_json::Value::as_str))
        .collect::<HashSet<_>>();
    let mut seen_sessions = HashSet::new();
    // A finished benchmark row is named by what it RAN, not by the harness's
    // prompt: the tail's title falls back to the session's first message, and
    // a cell's first message is the instruction the harness sent it
    // ("[Benchmark task 1/5: …]") — so the operator's "what just finished?"
    // answer would be a truncated instruction. The live cards above name the
    // same cell by its task; the tail must agree.
    let mut bench_labels: HashMap<String, String> = HashMap::new();
    for row in recently_ended.iter() {
        if !is_bench_ended_row(&row.channel, &row.session_id) {
            continue;
        }
        let Some((run_id, task_ordinal)) = ended_bench_target(&row.session_id) else {
            continue;
        };
        let label = match task_ordinal {
            Some(task_ordinal) => benchmark_info(&state, &run_id, &mut benchmark_info_cache)
                .await
                .and_then(|info| info.task_names.get(task_ordinal).cloned()),
            None => state
                .runtime
                .benchmarks()
                .run(&run_id)
                .await
                .ok()
                .flatten()
                .map(|run| {
                    run.label
                        .filter(|label| !label.trim().is_empty())
                        .unwrap_or(run.benchmark_id)
                }),
        };
        if let Some(label) = label {
            bench_labels.insert(row.session_id.clone(), label);
        }
    }
    let ended_rows = recently_ended
        .iter()
        .filter(|run| {
            // A live run owns its session's story right now — the board row
            // carries the controls and the current status.
            if live_sessions.contains(run.session_id.as_str()) {
                return false;
            }
            // The channel split (chat vs benchmarks) is applied here, where
            // both sides of the classification live, so the payload stays
            // internally consistent rather than filtered per client.
            match ended_channel {
                "all" => true,
                "bench" => is_bench_ended_row(&run.channel, &run.session_id),
                _ => !is_bench_ended_row(&run.channel, &run.session_id),
            }
        })
        .filter(|run| {
            // Newest wins: the audit is ORDER BY finished_at DESC, so the first
            // row for a session is its latest ending.
            seen_sessions.insert(run.session_id.as_str())
        })
        .take(ended_limit)
        .map(|run| {
            let session_id = &run.session_id;
            let meta = metadata_all.get(session_id);
            let title = meta
                .and_then(|value| value.title.clone())
                .filter(|title| !title.trim().is_empty())
                .or_else(|| {
                    summaries
                        .get(session_id)
                        .and_then(|summary| summary.first_user_message.as_ref())
                        .map(|message| title_excerpt(&message.content))
                })
                .unwrap_or_else(|| session_id.clone());
            let duration_ms = run
                .finished_at
                .map(|finished| (finished - run.started_at).num_milliseconds().max(0) as u64)
                .unwrap_or(0);
            serde_json::json!({
                "run_id": run.run_id,
                "session_id": session_id,
                "channel": run.channel,
                "session_title": title,
                // A benchmark row's own name (the run's label, or the task a
                // cell ran) — the same naming the live cards above use. The
                // client prefers it over the session title, which for a cell
                // is the harness's prompt.
                "label": bench_labels.get(session_id).cloned(),
                "project_root": meta.and_then(|value| selected_project_root_from_meta(Some(value))),
                "status": run.status,
                "started_at": run.started_at.to_rfc3339(),
                "finished_at": run.finished_at.map(|finished| finished.to_rfc3339()),
                "duration_ms": duration_ms,
                "tokens_used": u64::try_from(run.total_tokens).ok(),
                "error": run
                    .error
                    .as_deref()
                    .map(|error| error.chars().take(280).collect::<String>()),
            })
        })
        .collect::<Vec<_>>();

    // Idle attention: threads that are *armed* but will not move on their own.
    // The live board cannot speak for them — an idle session has no run — so
    // without this an operator has to open every thread to find out why
    // nothing is happening (the observed shape: a loop that went quiet and was
    // only noticed an hour later). Two cases:
    //   - a goal loop that is parked, or active but blocked on a guard the
    //     drain refuses to cross. `goal_block` mirrors the drain's guard order,
    //     so this read can never disagree with the loop.
    //   - an autonomous session with no goal at all: armed, with nothing to
    //     work.
    // Candidates come from the metadata batch already in hand and the goal row
    // is a point read, so this is a scan of loaded state rather than a sweep.
    //
    // The ORDER here is load-bearing, and it was the defect: `metadata_all` is
    // a HashMap, and the batch is re-read on every poll, so candidates arrived
    // in a different order each request — the rows visibly reshuffled under a
    // 2-second poll. Worse, the cap was applied DURING that walk, so a full
    // board showed an arbitrary 20 of the stalled threads with no guarantee a
    // fresh stall made the cut at all. Collect every candidate, sort by an
    // explicit key, truncate last.
    const ATTENTION_LIMIT: usize = 20;
    let mut attention: Vec<AttentionCandidate> = Vec::new();
    for (session_id, meta) in &metadata_all {
        if live.contains(session_id) {
            continue;
        }
        let autonomous = autonomous_mode(meta);
        if !autonomous && session_objective(meta).is_none() {
            continue;
        }
        let goal = state
            .runtime
            .sessions()
            .goal(session_id)
            .await
            .ok()
            .flatten();
        // `stalled_since` is the age the board files this row under: the park
        // stamp when the goal carries one, else the goal row's last write, else
        // (a session that never had a goal) the session's own last write. It is
        // always present, so a row is never filed under an unknown age.
        let (kind, reason, detail, resumable, stalled_since) = match goal {
            Some(goal) if goal.status == GoalStatus::Paused => (
                "goal_parked",
                serde_json::json!(goal.paused_reason),
                serde_json::json!(goal.paused_detail),
                true,
                goal.paused_at.unwrap_or(goal.updated_at),
            ),
            Some(goal) if goal.status == GoalStatus::Active => {
                match goal_block(&state.runtime, session_id, &goal).await {
                    // The next pass fires on its own: the loop is fine.
                    None => continue,
                    Some(block) => (
                        "goal_blocked",
                        serde_json::json!(block.as_str()),
                        serde_json::Value::Null,
                        // Resume grants another window; a spent budget or a
                        // disabled continuation is a config answer, not a
                        // button.
                        matches!(block, GoalBlock::IterationCeiling),
                        goal.updated_at,
                    ),
                }
            }
            // Complete and budget-limited goals are terminal, not stalled.
            Some(_) => continue,
            None if autonomous => (
                "autonomous_no_plan",
                serde_json::Value::Null,
                serde_json::Value::Null,
                false,
                meta.updated_at,
            ),
            None => continue,
        };
        let title = meta
            .title
            .clone()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| session_id.clone());
        attention.push(AttentionCandidate {
            rank: attention_rank(kind),
            stalled_since,
            session_id: session_id.clone(),
            row: serde_json::json!({
                "session_id": session_id,
                "session_title": title,
                "kind": kind,
                "reason": reason,
                "detail": detail,
                "resumable": resumable,
                "stalled_since": stalled_since.to_rfc3339(),
            }),
        });
    }
    // Taken BEFORE the truncation, so the client can say "20 of 34" instead of
    // presenting a capped list as if it were the whole story.
    let attention_total = attention.len();
    attention.sort_by(|a, b| {
        a.rank
            .cmp(&b.rank)
            // Newest stall first: the freshest thing demanding an eye leads.
            .then_with(|| b.stalled_since.cmp(&a.stalled_since))
            // A total order — equal ranks and stamps can never tie into an
            // unstable order.
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    attention.truncate(ATTENTION_LIMIT);
    let attention = attention
        .into_iter()
        .map(|candidate| candidate.row)
        .collect::<Vec<_>>();

    // The board's one display threshold, echoed so the window and the config
    // can never disagree about what counts as news.
    let stalled_after_minutes = state
        .runtime
        .generation()
        .config
        .command_center
        .stalled_after_minutes;
    // Swarm-uptake trend (F-SWARM-02): finished swarm runs across every
    // session, newest finish first, each with its parsed terminal rollup —
    // the cross-session answer to "is delegation collaborating?" without a
    // per-session CLI pass. Pre-rollup records (or runs that never drained a
    // wave) carry an explicit null so no data never reads as no
    // collaboration. Bounded to the same shape as the ended tail.
    const SWARM_UPTAKE_RECENT_LIMIT: i64 = 10;
    let swarm_uptake_recent = match state
        .runtime
        .durable_runs()
        .list_recent_swarm_runs(finished_after, SWARM_UPTAKE_RECENT_LIMIT)
        .await
    {
        Ok(rows) => rows
            .iter()
            .map(|row| {
                let result = super::swarm_routes::result_json_value(row.result_json.as_deref());
                let rollup = result
                    .as_ref()
                    .and_then(|result| result.get("rollup"))
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                serde_json::json!({
                    "swarm_run_id": row.run_id,
                    "session_id": row.session_id,
                    "goal": row.goal,
                    "status": row.status,
                    "worker_count": row.worker_count,
                    "started_at": row.started_at,
                    "finished_at": row.finished_at,
                    "rollup": rollup,
                })
            })
            .collect::<Vec<_>>(),
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    json_value(serde_json::json!({
        "generated_at": Utc::now().to_rfc3339(),
        "run_count": runs.len(),
        "runs": runs,
        "attention": attention,
        // Counted before the cap, so the client can say "20 of 34" instead of
        // passing a truncated list off as the whole picture.
        "attention_total": attention_total,
        "stalled_after_minutes": stalled_after_minutes,
        "recently_ended": ended_rows,
        // The swarm-uptake trend section (F-SWARM-02) — finished swarm runs
        // with their terminal rollups, newest finish first.
        "swarm_uptake_recent": swarm_uptake_recent,
        // The effective tail bounds, echoed so a client driving "show older"
        // pages from the server's clamped truth rather than its own guess.
        "recently_ended_window_minutes": ended_window_minutes,
        "recently_ended_limit": ended_limit,
        "recently_ended_channel": ended_channel,
    }))
}

/// Map a supervisor error onto an HTTP status: unknown run → 404, anything
/// else (already terminal, not paused) → 409.
fn run_control_error(error: &shared::error::Error) -> Response {
    let message = error.to_string();
    let status = if message.contains("not registered") {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::CONFLICT
    };
    json_error(status, message)
}

pub(super) async fn pause_run(
    State(state): State<TransportState>,
    Path(run_id): Path<String>,
) -> Response {
    match state.runtime.runs().pause(&run_id).await {
        Ok(()) => json_value(serde_json::json!({ "run_id": run_id, "status": "paused" })),
        Err(error) => run_control_error(&error),
    }
}

pub(super) async fn resume_run(
    State(state): State<TransportState>,
    Path(run_id): Path<String>,
) -> Response {
    match state.runtime.runs().resume(&run_id).await {
        Ok(()) => json_value(serde_json::json!({ "run_id": run_id, "status": "running" })),
        Err(error) => run_control_error(&error),
    }
}

#[derive(Debug, serde::Deserialize)]
pub(super) struct CancelRunParams {
    /// The run generation the caller believes is live. A mismatch refuses the
    /// stop (`stale_generation`) — a control carried over from a previous
    /// process generation must never land on a re-armed run id.
    generation: Option<u64>,
}

/// Map a supervisor cancel refusal onto a distinct body: unknown run → 404,
/// stale generation → 409 `stale_generation`, a run whose owning worker is
/// already terminal → 409 `unreachable`.
pub(super) fn cancel_refusal(error: &shared::error::Error) -> Response {
    let message = error.to_string();
    let (status, reason) = if message.contains("not registered") {
        (StatusCode::NOT_FOUND, "unknown_run")
    } else if message.contains("is stale") {
        (StatusCode::CONFLICT, "stale_generation")
    } else if message.contains("unreachable") {
        (StatusCode::CONFLICT, "unreachable")
    } else {
        (StatusCode::CONFLICT, "refused")
    };
    (
        status,
        Json(serde_json::json!({ "error": message, "reason": reason })),
    )
        .into_response()
}

pub(super) async fn cancel_run(
    State(state): State<TransportState>,
    Path(run_id): Path<String>,
    Query(params): Query<CancelRunParams>,
) -> Response {
    // The live ticket is read only for the ScheduledWork park decision; the
    // stale/unknown/unreachable guard lives in the supervisor itself.
    let ticket = state
        .runtime
        .runs()
        .snapshot(&run_id)
        .await
        .ok()
        .flatten()
        .map(|snapshot| snapshot.ticket);
    match state
        .runtime
        .runs()
        .cancel(&run_id, params.generation)
        .await
    {
        Ok(()) => {
            // The board's cancel is an operator stop: on scheduled work the
            // fired token alone only ends the current item — the worker would
            // arm the next pending item (and the cadence the next due)
            // seconds later. Park the worker with the run.
            let worker_parked = match ticket
                .filter(|ticket| ticket.kind == RunKind::ScheduledWork)
                .and_then(|ticket| ticket.session_id)
            {
                Some(session_id) => state
                    .runtime
                    .park_work_for_operator_stop(&session_id)
                    .await
                    .unwrap_or(false),
                None => false,
            };
            json_value(
                serde_json::json!({ "run_id": run_id, "status": "cancelled", "worker_parked": worker_parked }),
            )
        }
        Err(error) => cancel_refusal(&error),
    }
}

/// The board's display threshold as the settings surface speaks it. Deliberately
/// board-only: nothing here changes a run, a goal, or a session — an operator
/// asking "when does an old stall stop shouting at me?" must not be able to
/// accidentally stop anything.
fn command_center_settings_payload(cc: &config::CommandCenterConfig) -> serde_json::Value {
    serde_json::json!({
        "stalled_after_minutes": cc.stalled_after_minutes,
    })
}

pub(super) async fn get_command_center_settings(State(state): State<TransportState>) -> Response {
    match state.config_snapshot() {
        Ok(config) => json_value(command_center_settings_payload(&config.command_center)),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

#[derive(Debug, serde::Deserialize)]
pub(super) struct CommandCenterSettingsRequest {
    stalled_after_minutes: Option<u64>,
}

pub(super) async fn update_command_center_settings(
    State(state): State<TransportState>,
    Json(req): Json<CommandCenterSettingsRequest>,
) -> Response {
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    if let Some(value) = req.stalled_after_minutes {
        config.command_center.stalled_after_minutes = value;
    }
    match state.apply_config(config).await {
        Ok(()) => match state.config_snapshot() {
            Ok(config) => json_value(command_center_settings_payload(&config.command_center)),
            Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        },
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::{ended_bench_target, is_benchmark_session, parse_cell_id, pier_agent_chip};
    use config::PierTargetConfig;

    /// A cell's run id carries BOTH ordinals: the target indexes the launch
    /// list, the task indexes the definition's tasks. Dropping either one made a
    /// cell's label unresolvable (and would have opened the wrong transcript).
    #[test]
    fn cell_ids_carry_the_target_and_task_ordinals() {
        assert_eq!(
            parse_cell_id("run-1:cell:2:7"),
            Some(("run-1".to_string(), 2, 7))
        );
        // A malformed id resolves to nothing rather than a guessed ordinal.
        assert_eq!(parse_cell_id("run-1:cell:2"), None);
        assert_eq!(parse_cell_id("run-1"), None);
    }

    /// An ended benchmark row's session id carries the parent run and (for a
    /// cell) the task ordinal — the tail names the row from it, so a cell
    /// answers "what just finished?" with the task it ran rather than the
    /// harness's prompt.
    #[test]
    fn ended_bench_rows_resolve_their_run_and_task() {
        assert_eq!(
            ended_bench_target("benchmark-task:run-1:2:7"),
            Some(("run-1".to_string(), Some(7)))
        );
        assert_eq!(
            ended_bench_target("benchmark:run-1"),
            Some(("run-1".to_string(), None))
        );
        // A sample's session carries an extra suffix; the task is still the
        // second number.
        assert_eq!(
            ended_bench_target("benchmark-task:run-1:0:3:s0"),
            Some(("run-1".to_string(), Some(3)))
        );
        // An operator thread is not a benchmark row at all.
        assert_eq!(ended_bench_target("chat-session"), None);
    }

    /// Both harness prefixes are "not an operator thread": a cell's session has
    /// no metadata row of its own and nothing to approve, exactly like its
    /// parent's, so it takes the harness branch rather than the thread branch.
    #[test]
    fn both_benchmark_session_prefixes_are_harness_namespaces() {
        assert!(is_benchmark_session(Some("benchmark:run-1")));
        assert!(is_benchmark_session(Some("benchmark-task:run-1:0:0")));
        assert!(!is_benchmark_session(Some("chat-session")));
        assert!(!is_benchmark_session(None));
    }

    fn pier_target(args: &[&str]) -> PierTargetConfig {
        PierTargetConfig {
            model: "xiaomi/mimo-v2.6-pro".to_string(),
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
            env: Default::default(),
        }
    }

    #[test]
    fn pier_chip_names_the_target_model_and_reasoning_pin() {
        let mut targets = std::collections::BTreeMap::new();
        targets.insert(
            "oxagent-mimo26pro".to_string(),
            pier_target(&[
                "--agent-import-path",
                "oxagent_pier:OxAgentAgent",
                "-m",
                "xiaomi/mimo-v2.6-pro",
                "--ak",
                "binary_path=/dist/oxagent-linux-x86_64",
                "--ak",
                "base_url=https://openrouter.ai/api/v1",
                "--ak",
                "reasoning_effort=high",
                "--ak",
                "temperature=1.0",
            ]),
        );
        let chip = pier_agent_chip("pier:oxagent-mimo26pro", &targets).unwrap();
        assert_eq!(chip["profile_id"], "pier:oxagent-mimo26pro");
        assert_eq!(chip["model"], "xiaomi/mimo-v2.6-pro");
        assert_eq!(chip["provider"], "pier (external harness)");
        assert_eq!(chip["reasoning_effort"], "high");
    }

    #[test]
    fn pier_chip_reports_no_reasoning_when_the_target_pins_none() {
        let mut targets = std::collections::BTreeMap::new();
        targets.insert(
            "oxagent".to_string(),
            pier_target(&[
                "-m",
                "deepseek/deepseek-v4.1-flash",
                "--ak",
                "temperature=1.0",
            ]),
        );
        let chip = pier_agent_chip("pier:oxagent", &targets).unwrap();
        assert_eq!(chip["model"], "xiaomi/mimo-v2.6-pro");
        assert_eq!(chip["reasoning_effort"], serde_json::Value::Null);
    }

    #[test]
    fn pier_chip_ignores_unknown_targets_and_non_pier_ids() {
        let targets = std::collections::BTreeMap::new();
        assert!(pier_agent_chip("pier:gone", &targets).is_none());
        assert!(pier_agent_chip("xiaomi_mimo_v2_6_flash_big", &targets).is_none());
    }
}
