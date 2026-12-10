//! `oxagent overnight` — the queue you set before bed and the digest you
//! read with coffee.
//!
//! Deliberately thin over machinery that already exists: enqueue issues the
//! SAME `delivery: "followup"` messages the desktop's queue-and-run path
//! posts (inbox item + spawned auto-run waiter — `gateway/src/http/
//! messaging.rs`), so items drain serially per session behind the
//! single-active-run guard with the startup rescue intact. The digest is a
//! pure-DB window read: runs' tokens and cache rate, per-run changed-file
//! counts from flight receipts, and benchmark runs' frozen results — no
//! gateway, no model. The prose reports tokens and cache, never money: only
//! the provider knows what it billed, and the `[cost]` catalog is a list
//! price. The `--json` payload still carries the estimate for machine
//! consumers, which is the same contract the gateway's payloads keep.

use std::path::PathBuf;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use clap::Subcommand;

use super::*;

#[derive(Subcommand, Debug)]
pub(crate) enum OvernightAction {
    /// Queue overnight follow-up tasks for a session (the tested
    /// delivery:"followup" path: each item joins the session inbox and the
    /// auto-run waiter drains them serially). Requires a running gateway.
    Enqueue {
        /// Session id to run the tasks in (`sessions list` shows ids).
        session: String,
        /// One task prompt (repeat the flag to queue several).
        #[arg(long = "task")]
        tasks: Vec<String>,
        /// File of prompts: one per line; blank lines and `#` comments
        /// skipped (exactly one of --task / --file).
        #[arg(long)]
        file: Option<PathBuf>,
        /// Print raw JSON (one ack per queued item).
        #[arg(long)]
        json: bool,
    },
    /// Morning digest: runs' tokens and cache rate + per-run changed files +
    /// benchmark results for a window (pure DB — works offline).
    Digest {
        /// Window length in hours, ending now.
        #[arg(long, default_value_t = 12)]
        hours: u64,
        /// Only this session's runs.
        #[arg(long)]
        session: Option<String>,
        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },
}

pub(crate) async fn command_overnight(
    config_path: Option<PathBuf>,
    action: OvernightAction,
) -> anyhow::Result<()> {
    let config_manager = ConfigManager::new(config_path.clone()).await?;
    let config = config_manager.get().await.clone();
    match action {
        OvernightAction::Enqueue {
            session,
            tasks,
            file,
            json,
        } => enqueue(config, config_path, session, tasks, file, json).await,
        OvernightAction::Digest {
            hours,
            session,
            json,
        } => digest(config, hours, session, json).await,
    }
}

/// Parse a `--file` of prompts: one task per line, blanks and `#` comments
/// skipped, surrounding whitespace trimmed. An empty result is an error — a
/// queue of nothing is a typo, not a quiet success.
pub(crate) fn prompts_from_file_text(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

async fn enqueue(
    config: config::Config,
    config_path: Option<PathBuf>,
    session: String,
    tasks: Vec<String>,
    file: Option<PathBuf>,
    json: bool,
) -> anyhow::Result<()> {
    if !tasks.is_empty() && file.is_some() {
        anyhow::bail!("pass exactly one of --task / --file, not both");
    }
    let mut prompts = tasks;
    if let Some(path) = file {
        let text = std::fs::read_to_string(&path)
            .map_err(|error| anyhow::anyhow!("cannot read {}: {error}", path.display()))?;
        prompts.extend(prompts_from_file_text(&text));
    }
    if prompts.is_empty() {
        anyhow::bail!("nothing to queue: pass at least one --task or a non-empty --file");
    }
    let mut acks = Vec::new();
    for prompt in prompts {
        let body = serde_json::json!({
            "message": prompt,
            "delivery": "followup",
            "enqueue_only": true,
        });
        let value = crate::gateway_client::gateway_json(
            &config,
            config_path.as_deref(),
            reqwest::Method::POST,
            &format!("/api/v1/sessions/{session}/message"),
            Some(body),
            None,
        )
        .await?;
        acks.push(value);
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "session": session,
                "queued": acks.len(),
                "acks": acks,
            }))?
        );
    } else {
        println!(
            "queued {} task(s) for session {session} — the auto-run waiter drains them \
             serially; check progress with `sessions inspect` or the desktop",
            acks.len()
        );
    }
    Ok(())
}

/// One windowed run of the digest (the pure row the aggregation + render
/// work over). `estimated_cost_usd` rides the `--json` payload only — the
/// prose prints tokens and the cache rate, never money.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct DigestRun {
    pub run_id: String,
    pub session_id: String,
    pub model: String,
    pub status: String,
    pub started_at: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
    pub cache_breakdown_calls: u64,
    pub estimated_cost_usd: Option<f64>,
    pub held_turns: u64,
    pub changed_files: i64,
}

/// Windowed benchmark result rows — the frozen cell cost sum rides the
/// `--json` payload only; the prose prints the score and the cell counts.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct DigestBenchRun {
    pub run_id: String,
    pub benchmark_id: String,
    pub status: String,
    pub score: f64,
    pub passed: i64,
    pub failed: i64,
    pub cells: usize,
    pub estimated_cost_usd: f64,
    pub unpriced_cells: usize,
}

fn run_started_at(run: &runtime::memory::AgentRunRecord) -> Option<DateTime<Utc>> {
    Some(run.started_at)
}

/// Pure aggregation: window-filter the runs, price each at the resolved
/// `[cost]` source for the `--json` payload, and fold the receipt/file facts
/// the caller fetched. Unpriced models contribute `unpriced_tokens` — never a
/// silent zero.
pub(crate) fn digest_run_rows(
    runs: &[runtime::memory::AgentRunRecord],
    held_by_run: &std::collections::HashMap<String, u64>,
    changed_by_run: &std::collections::HashMap<String, i64>,
    cost: &config::CostConfig,
    cutoff: DateTime<Utc>,
) -> (Vec<DigestRun>, u64, f64) {
    let mut rows = Vec::new();
    let mut unpriced_tokens = 0u64;
    let mut priced_total = 0.0f64;
    for run in runs {
        let Some(started) = run_started_at(run) else {
            continue;
        };
        if started < cutoff {
            continue;
        }
        let estimate = cost.resolve(&run.model).map(|pricing| {
            pricing.estimate_cost(
                run.prompt_tokens,
                run.completion_tokens,
                run.cached_input_tokens as usize,
                run.cache_miss_tokens as usize,
            )
        });
        match estimate {
            Some(amount) => priced_total += amount,
            None => unpriced_tokens += run.total_tokens as u64,
        }
        rows.push(DigestRun {
            run_id: run.run_id.clone(),
            session_id: run.session_id.clone(),
            model: run.model.clone(),
            status: run.status.clone(),
            started_at: started.to_rfc3339(),
            prompt_tokens: run.prompt_tokens as u64,
            completion_tokens: run.completion_tokens as u64,
            cached_tokens: run.cached_input_tokens,
            cache_breakdown_calls: run.cache_breakdown_calls,
            estimated_cost_usd: estimate,
            held_turns: held_by_run.get(&run.run_id).copied().unwrap_or(0),
            changed_files: changed_by_run.get(&run.run_id).copied().unwrap_or(0),
        });
    }
    rows.sort_by(|a, b| a.started_at.cmp(&b.started_at));
    (rows, unpriced_tokens, priced_total)
}

/// Fold loaded benchmark runs (with their cells) into digest rows — frozen
/// cell costs only; tokened cells without one increment `unpriced_cells`.
pub(crate) fn digest_bench_rows(
    runs: &[runtime::memory::BenchmarkRun],
    cutoff: DateTime<Utc>,
) -> Vec<DigestBenchRun> {
    runs.iter()
        .filter(|run| run.started_at >= cutoff)
        .map(|run| {
            let mut cost = 0.0f64;
            let mut unpriced = 0usize;
            for cell in &run.task_runs {
                match cell.estimated_cost_usd {
                    Some(amount) => cost += amount,
                    None if cell.total_tokens > 0 => unpriced += 1,
                    None => {}
                }
            }
            DigestBenchRun {
                run_id: run.run_id.clone(),
                benchmark_id: run.benchmark_id.clone(),
                status: run.status.clone(),
                score: run.score,
                passed: run.passed,
                failed: run.failed,
                cells: run.task_runs.len(),
                estimated_cost_usd: cost,
                unpriced_cells: unpriced,
            }
        })
        .collect()
}

async fn digest(
    config: config::Config,
    hours: u64,
    session: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    use crate::cli_util::load_memory;
    let memory = load_memory(&config).await?;
    let cutoff = Utc::now() - ChronoDuration::hours(hours as i64);

    // Runs in the window (all sessions or one), newest read window wide.
    let all_runs = memory.list_all_agent_runs(500, false).await?;
    let window_runs: Vec<runtime::memory::AgentRunRecord> = all_runs
        .into_iter()
        .filter(|run| run_started_at(run).is_some_and(|started| started >= cutoff))
        .filter(|run| session.as_deref().is_none_or(|id| run.session_id == id))
        .collect();

    // Per-run facts the run row doesn't carry: held-turn counts (the events
    // table) and changed-file counts (flight receipts, session-thread keyed).
    let mut held_by_run = std::collections::HashMap::new();
    let mut changed_by_run = std::collections::HashMap::new();
    let mut sessions: Vec<&str> = window_runs
        .iter()
        .map(|run| run.session_id.as_str())
        .collect();
    sessions.sort_unstable();
    sessions.dedup();
    for run_id in window_runs.iter().map(|run| run.run_id.clone()) {
        let events = memory.read_agent_run_events(run_id.clone()).await?;
        // Every hold class nudges through an `oxloop.*.nudge` event
        // (completion gate, tool-required, verification, narration,
        // inspection, thrash, leaked markup, plan-mode execution) — the
        // digest's "held" count is the family, not one gate.
        let held = events
            .iter()
            .filter(|event| event.name.starts_with("oxloop.") && event.name.ends_with(".nudge"))
            .count() as u64;
        if held > 0 {
            held_by_run.insert(run_id, held);
        }
    }
    for sid in sessions {
        let receipts = memory
            .list_flight_receipts(runtime::memory::FlightReceiptQuery {
                thread_id: Some(sid.to_string()),
                kind: Some("oxloop".to_string()),
                limit: 200,
                ..Default::default()
            })
            .await?;
        for receipt in receipts {
            if window_runs.iter().any(|run| run.run_id == receipt.run_id) {
                changed_by_run.insert(receipt.run_id, receipt.changed_file_count as i64);
            }
        }
    }

    let (run_rows, unpriced_tokens, priced_total) = digest_run_rows(
        &window_runs,
        &held_by_run,
        &changed_by_run,
        &config.cost,
        cutoff,
    );

    // Benchmark runs in the window (loaded with cells for frozen costs).
    let bench_list = memory
        .list_benchmark_runs(runtime::memory::BenchmarkRunQuery {
            limit: 100,
            ..Default::default()
        })
        .await?;
    let mut bench_loaded = Vec::new();
    for summary in bench_list {
        if summary.started_at < cutoff {
            continue;
        }
        if let Some(full) = memory.get_benchmark_run(&summary.run_id).await? {
            bench_loaded.push(full);
        }
    }
    let bench_rows = digest_bench_rows(&bench_loaded, cutoff);

    let value = serde_json::json!({
        "hours": hours,
        "cutoff": cutoff.to_rfc3339(),
        "session": session,
        "runs": run_rows,
        "unpriced_tokens": unpriced_tokens,
        "priced_total_usd": priced_total,
        "benchmarks": bench_rows,
    });
    if json {
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    print!("{}", render_digest(&value));
    Ok(())
}

/// The cache rate a digest row can honestly print: a share of prompt tokens,
/// and only for calls that actually reported a breakdown. A run whose provider
/// sent no breakdown is unmeasured, not a measured 0%, so it prints nothing.
fn cache_rate_note(cached: u64, prompt: u64, measured: bool) -> String {
    if !measured || prompt == 0 {
        return String::new();
    }
    format!(" · cache {}%", (cached * 100) / prompt)
}

/// Prose rendering for `oxagent overnight digest` (pure over the JSON the
/// aggregation produced — the `--json` branch prints the same object).
pub(crate) fn render_digest(value: &serde_json::Value) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let hours = value.get("hours").and_then(|v| v.as_u64()).unwrap_or(12);
    let session = value.get("session").and_then(|v| v.as_str());
    let scope = session.map(|s| format!(" for {s}")).unwrap_or_default();
    let _ = writeln!(out, "Overnight digest — last {hours}h{scope}:");

    let runs = value
        .get("runs")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if runs.is_empty() {
        let _ = writeln!(out, "  no runs in this window.");
    } else {
        let mut total_tokens = 0u64;
        let mut total_prompt = 0u64;
        let mut total_cached = 0u64;
        let mut cache_reported = false;
        let mut held_total = 0u64;
        let mut changed_total = 0i64;
        let _ = writeln!(out, "  Runs ({}):", runs.len());
        for run in &runs {
            let prompt = run
                .get("prompt_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let completion = run
                .get("completion_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let cached = run
                .get("cached_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let breakdown_calls = run
                .get("cache_breakdown_calls")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let tokens = prompt + completion;
            total_tokens += tokens;
            total_prompt += prompt;
            total_cached += cached;
            cache_reported |= breakdown_calls > 0;
            let held = run.get("held_turns").and_then(|v| v.as_u64()).unwrap_or(0);
            held_total += held;
            let changed = run
                .get("changed_files")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            changed_total += changed;
            let cache = cache_rate_note(cached, prompt, breakdown_calls > 0);
            let started = run
                .get("started_at")
                .and_then(|v| v.as_str())
                .unwrap_or("?")
                .to_string();
            let stamp = if started.len() >= 16 {
                started[5..16].replace('T', " ")
            } else {
                started
            };
            let _ = writeln!(
                out,
                "    {stamp} {} {} · {tokens} tok{cache} · {changed} file(s){} · {}",
                run.get("status").and_then(|v| v.as_str()).unwrap_or("?"),
                run.get("model").and_then(|v| v.as_str()).unwrap_or("?"),
                if held > 0 {
                    format!(" · {held} held turn(s)")
                } else {
                    String::new()
                },
                run.get("run_id").and_then(|v| v.as_str()).unwrap_or("?"),
            );
        }
        // The summary carries the same two measured facts as the rows: a token
        // total, and the cache rate over the prompt tokens of the calls that
        // reported one. No money — see the module docs.
        let cache = cache_rate_note(total_cached, total_prompt, cache_reported);
        let _ = writeln!(
            out,
            "  Spend: {total_tokens} tokens{cache} · {held_total} held turn(s) · {changed_total} file change(s)"
        );
    }

    let benches = value
        .get("benchmarks")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if benches.is_empty() {
        let _ = writeln!(out, "  no benchmark runs in this window.");
    } else {
        let _ = writeln!(out, "  Benchmarks ({}):", benches.len());
        for bench in &benches {
            let _ = writeln!(
                out,
                "    {} {} · score {:.2} ({}✔/{}✘, {} cells) · {}",
                bench
                    .get("benchmark_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?"),
                bench.get("status").and_then(|v| v.as_str()).unwrap_or("?"),
                bench.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0),
                bench.get("passed").and_then(|v| v.as_i64()).unwrap_or(0),
                bench.get("failed").and_then(|v| v.as_i64()).unwrap_or(0),
                bench.get("cells").and_then(|v| v.as_u64()).unwrap_or(0),
                bench.get("run_id").and_then(|v| v.as_str()).unwrap_or("?"),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::memory::{AgentRunRecord, BenchmarkRun, BenchmarkTaskRun};

    #[test]
    fn prompts_file_skips_blanks_and_comments() {
        let text = "fix the flaky test\n\n  # note\nrefactor parser  \n\n# another\nbuild docs\n";
        assert_eq!(
            prompts_from_file_text(text),
            vec![
                "fix the flaky test".to_string(),
                "refactor parser".to_string(),
                "build docs".to_string(),
            ]
        );
        assert!(prompts_from_file_text("\n# only comments\n\n").is_empty());
    }

    fn run_record(
        run_id: &str,
        model: &str,
        started: DateTime<Utc>,
        tokens: u64,
    ) -> AgentRunRecord {
        AgentRunRecord {
            final_message_id: None,
            run_id: run_id.to_string(),
            session_id: "s1".to_string(),
            channel: "chat".to_string(),
            user_id: None,
            model: model.to_string(),
            thread_id: "s1".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "completed".to_string(),
            started_at: started,
            finished_at: None,
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: tokens as usize,
            completion_tokens: 0,
            total_tokens: tokens as usize,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: true,
            estimated_reasoning_tokens: 0,
            usage_source: "provider_reported".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: false,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
            reasoning_effort: None,
            thinking_style: None,
            harness_snapshot_id: None,
        }
    }

    #[test]
    fn digest_window_filters_and_prices_with_unpriced_honesty() {
        let now = Utc::now();
        let runs = vec![
            run_record("r-priced", "claude-sonnet-4-5", now, 1_000_000),
            run_record(
                "r-old",
                "claude-sonnet-4-5",
                now - ChronoDuration::hours(48),
                999,
            ),
            run_record("r-unknown", "totally-unlisted-model", now, 5_000),
        ];
        let mut held = std::collections::HashMap::new();
        held.insert("r-priced".to_string(), 2u64);
        let mut changed = std::collections::HashMap::new();
        changed.insert("r-priced".to_string(), 3i64);
        let cost = config::CostConfig::default();
        let cutoff = now - ChronoDuration::hours(12);
        let (rows, unpriced, priced) = digest_run_rows(&runs, &held, &changed, &cost, cutoff);
        // Out-of-window run excluded entirely.
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.run_id != "r-old"));
        // Catalog-priced run: 1M input at $3 = $3.00; unlisted model counts
        // its tokens as unpriced, never as free.
        assert!((priced - 3.0).abs() < 1e-9, "priced = {priced}");
        assert_eq!(unpriced, 5_000);
        let priced_row = rows.iter().find(|r| r.run_id == "r-priced").unwrap();
        assert_eq!(priced_row.held_turns, 2);
        assert_eq!(priced_row.changed_files, 3);
        let unknown = rows.iter().find(|r| r.run_id == "r-unknown").unwrap();
        assert!(unknown.estimated_cost_usd.is_none());
    }

    fn bench_run(started: DateTime<Utc>, cells: Vec<BenchmarkTaskRun>) -> BenchmarkRun {
        let mut run = runtime::memory::BenchmarkRun {
            run_id: "bench-1".to_string(),
            benchmark_id: "oxmark-14".to_string(),
            status: "complete".to_string(),
            target_agents: vec!["glm53flash".to_string()],
            started_at: started,
            finished_at: Some(started),
            score: 0.5,
            passed: 1,
            failed: 1,
            metadata: serde_json::json!({}),
            created_at: started,
            updated_at: started,
            label: None,
            definition_version: Some(3),
            task_runs: cells,
        };
        run.run_id = "bench-1".to_string();
        run
    }

    fn cell(task: &str, cost: Option<f64>, tokens: usize) -> BenchmarkTaskRun {
        BenchmarkTaskRun {
            task_run_id: format!("c-{task}"),
            run_id: "bench-1".to_string(),
            task_id: task.to_string(),
            target_agent: "glm53flash".to_string(),
            requested_agent: None,
            selected_agent: None,
            model: Some("glm53flash".to_string()),
            provider_type: None,
            receipt_id: None,
            status: "passed".to_string(),
            score: 1.0,
            passed: true,
            duration_ms: Some(10),
            tool_call_count: 0,
            disallowed_tool_attempt_count: 0,
            verification_count: 0,
            verification_failed_count: 0,
            changed_file_count: 1,
            failure_reason: None,
            failure_category: None,
            prompt_tokens: tokens,
            completion_tokens: 0,
            total_tokens: tokens,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
            estimated_cost_usd: cost,
            pricing_revision: cost.map(|_| "p1:test".to_string()),
            scoring_details: serde_json::json!({}),
            review_state: None,
            review_note: None,
            reviewed_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn digest_folds_frozen_cell_costs_and_discloses_unpriced_cells() {
        let now = Utc::now();
        let runs = vec![bench_run(
            now,
            vec![
                cell("a", Some(0.25), 100),
                cell("b", Some(0.75), 100),
                cell("c", None, 100),
            ],
        )];
        let rows = digest_bench_rows(&runs, now - ChronoDuration::hours(1));
        assert_eq!(rows.len(), 1);
        assert!((rows[0].estimated_cost_usd - 1.0).abs() < 1e-12);
        assert_eq!(rows[0].unpriced_cells, 1);
        assert_eq!(rows[0].cells, 3);
        // Old runs drop out of the window.
        let old = vec![bench_run(now - ChronoDuration::hours(48), vec![])];
        assert!(digest_bench_rows(&old, now - ChronoDuration::hours(2)).is_empty());
    }

    #[test]
    fn render_is_honest_about_unknowns_and_empty_windows() {
        let empty = serde_json::json!({
            "hours": 12, "session": null,
            "runs": [], "unpriced_tokens": 0, "priced_total_usd": 0.0,
            "benchmarks": [],
        });
        let out = render_digest(&empty);
        assert!(out.contains("last 12h"), "{out}");
        assert!(out.contains("no runs in this window."), "{out}");
        assert!(out.contains("no benchmark runs in this window."), "{out}");

        let full = serde_json::json!({
            "hours": 8, "session": "sess-abc",
            "unpriced_tokens": 4200, "priced_total_usd": 1.5,
            "runs": [{
                "run_id": "r1", "session_id": "sess-abc", "model": "m",
                "status": "completed", "started_at": "2026-09-23T08:15:00+00:00",
                "prompt_tokens": 900, "completion_tokens": 100,
                "cached_tokens": 720, "cache_breakdown_calls": 4,
                "estimated_cost_usd": 1.5, "held_turns": 1, "changed_files": 4,
            }],
            "benchmarks": [{
                "run_id": "b1", "benchmark_id": "oxmark-14", "status": "complete",
                "score": 0.7, "passed": 10, "failed": 4, "cells": 14,
                "estimated_cost_usd": 2.0, "unpriced_cells": 0,
            }],
        });
        let out = render_digest(&full);
        assert!(out.contains("for sess-abc"), "{out}");
        assert!(out.contains("09-23 08:15"), "{out}");
        // The row and the summary carry the same two measured facts.
        assert!(out.contains("1000 tok · cache 80%"), "{out}");
        assert!(out.contains("Spend: 1000 tokens · cache 80%"), "{out}");
        assert!(out.contains("1 held turn(s)"), "{out}");
        assert!(out.contains("4 file(s)"), "{out}");
        assert!(out.contains("score 0.70 (10✔/4✘, 14 cells)"), "{out}");
        // The payload's cost fields reach no pixel: a list price is not a bill.
        assert!(!out.contains('$'), "{out}");
        assert!(!out.contains("unpriced"), "{out}");
    }

    #[test]
    fn cache_rate_note_refuses_an_unmeasured_zero() {
        assert_eq!(cache_rate_note(720, 900, true), " · cache 80%");
        // No breakdown reported: unmeasured, not a measured 0%.
        assert_eq!(cache_rate_note(0, 900, false), "");
        assert_eq!(cache_rate_note(0, 0, true), "");
    }
}
