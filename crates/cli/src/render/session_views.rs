//! Session detail views: consults, swarm board, router runs, stats,
//! status, compact, approvals, undo, diff, clear, init, model, goal,
//! plan, swarm tools, and the per-session override prints (temperature,
//! approval policy, sandbox, recovery profile, max history window),
//! plus the override-line and display-JSON helpers they share.

use crate::style;

/// Render the `GET /api/v1/sessions/:id/swarm/runs` payload under subagent
/// naming — the `sessions subagents` view. Chat `grug_agent` singletons and
/// swarm launches land in the same run family, so one list covers both.
pub(crate) fn print_session_subagents(session: &str, value: &serde_json::Value) {
    let Some(runs) = value.get("runs").and_then(|v| v.as_array()) else {
        println!("No subagent runs for session {session} yet.");
        return;
    };
    if runs.is_empty() {
        println!("No subagent runs for session {session} yet.");
        return;
    }
    println!("Session {session} subagent runs (newest first):");
    for run in runs {
        let run_id = run
            .get("swarm_run_id")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let status = run.get("status").and_then(|v| v.as_str()).unwrap_or("?");
        let goal = run
            .get("goal")
            .and_then(|v| v.as_str())
            .unwrap_or("(no goal recorded)");
        let workers = run
            .get("worker_count")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let started = run
            .get("started_at")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        println!("  [{status}] {run_id}  workers={workers}  started={started}");
        println!("    {goal}");
        if let Some(error) = run
            .get("error")
            .and_then(|v| v.as_str())
            .filter(|e| !e.is_empty())
        {
            println!("    error: {error}");
        }
    }
}

/// Render the `sessions swarm-uptake` view: one block per swarm run with the
/// terminal mechanics rollup (#2002) — wave-board uptake, child outcomes,
/// final AIMD flow. Runs that predate the rollup (or never drained a wave)
/// say so instead of rendering zeros, so "no data" never reads as "no
/// collaboration".
pub(crate) fn print_session_swarm_uptake(session: &str, value: &serde_json::Value) {
    print_session_swarm_uptake_to(&mut std::io::stdout(), session, value);
}

/// Writer-based body of [`print_session_swarm_uptake`] — testable without
/// capturing stdout.
pub(crate) fn print_session_swarm_uptake_to(
    out: &mut impl std::io::Write,
    session: &str,
    value: &serde_json::Value,
) {
    let Some(runs) = value.get("runs").and_then(|v| v.as_array()) else {
        let _ = writeln!(out, "No swarm runs for session {session} yet.");
        return;
    };
    if runs.is_empty() {
        let _ = writeln!(out, "No swarm runs for session {session} yet.");
        return;
    }
    let _ = writeln!(
        out,
        "Session {session} swarm uptake — {} run(s):",
        runs.len()
    );
    for run in runs {
        let run_id = run
            .get("swarm_run_id")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let status = run.get("status").and_then(|v| v.as_str()).unwrap_or("?");
        let goal = run
            .get("goal")
            .and_then(|v| v.as_str())
            .unwrap_or("(no goal recorded)");
        let _ = writeln!(out, "\n  [{status}] {run_id}");
        let _ = writeln!(out, "    {goal}");
        let Some(rollup) = run.get("rollup").filter(|rollup| !rollup.is_null()) else {
            let _ = writeln!(
                out,
                "    no mechanics rollup (no wave drained, or a pre-rollup record)"
            );
            continue;
        };
        let field = |name: &str| rollup.get(name).and_then(|v| v.as_u64()).unwrap_or(0);
        let _ = writeln!(
            out,
            "    uptake: {}/{} children posted, {} note(s), {} read(s), {} auto-deliverie(s)",
            field("children_posted"),
            field("children_recorded"),
            field("channel_posts"),
            field("channel_reads"),
            field("channel_automatic_deliveries"),
        );
        let _ = writeln!(
            out,
            "    outcomes: {} completed, {} max-iterations, {} cancelled, {} failed",
            field("completed_children"),
            field("max_iterations_children"),
            field("cancelled_children"),
            field("failed_children"),
        );
        match rollup.get("flow") {
            Some(flow) if !flow.is_null() => {
                let f = |name: &str| flow.get(name).and_then(|v| v.as_u64()).unwrap_or(0);
                let _ = writeln!(
                    out,
                    "    flow (final): width {}, {} shrink(s), {} grow(s), {} requeue(s)",
                    f("width"),
                    f("shrinks"),
                    f("grows"),
                    f("requeues"),
                );
            }
            _ => {
                let _ = writeln!(out, "    flow: no snapshot recorded");
            }
        }
    }
}

/// Render the `GET /api/v1/sessions/:id/consults` payload — the CLI sibling of
/// the `/consult` slash read. Mirrors the slash surface's wording so the two
/// read identically.
pub(crate) fn print_session_consults(session: &str, value: &serde_json::Value) {
    let Some(consults) = value.get("consults").and_then(|v| v.as_array()) else {
        println!("No consults in session {session} yet.");
        return;
    };
    if consults.is_empty() {
        println!("No consults in session {session} yet.");
        return;
    }
    println!("Session {session} consults (newest first):");
    // The live per-turn budget, when the turn is capped and active.
    if let Some(budget) = value.get("turn_budget").and_then(|v| v.as_object()) {
        println!(
            "  [consult budget: {}/{} used this turn, {} remaining]",
            budget.get("used").and_then(|v| v.as_u64()).unwrap_or(0),
            budget.get("max").and_then(|v| v.as_u64()).unwrap_or(0),
            budget
                .get("remaining")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
        );
    }
    for (index, consult) in consults.iter().enumerate() {
        let status = consult
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let agent = consult
            .get("selected_agent")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let total = consult
            .get("total_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        // Cache hit-rate when the provider reports a breakdown — mirrors the
        // slash surface's wording.
        let cache = consult
            .get("cache_hit_rate_bps")
            .and_then(|v| v.as_u64())
            .filter(|bps| *bps > 0)
            .map(|bps| format!(" ({}% cache hit)", bps / 100))
            .unwrap_or_default();
        println!(
            "  {} [{status}] Big Brain {agent} — {total} tokens{cache}",
            index + 1
        );
        if let Some(answer) = consult
            .get("final_response")
            .and_then(|v| v.as_str())
            .filter(|text| !text.is_empty())
        {
            println!("    {}", style::dim(&answer.replace('\n', " ")));
        }
    }
}

/// Render the `GET /api/v1/sessions/:id/swarm/board` payload — the CLI
/// sibling of the desktop Wave channel feed. The `historical` flag tells the
/// reader whether these waves are live or the durable trail persisted at each
/// wave's drain, so the same shape reads honestly in both modes.
pub(crate) fn print_session_swarm_board(session: &str, value: &serde_json::Value) {
    print_session_swarm_board_to(&mut std::io::stdout(), session, value);
}

/// Writer-based body of [`print_session_swarm_board`] — testable without
/// capturing stdout.
pub(crate) fn print_session_swarm_board_to(
    out: &mut impl std::io::Write,
    session: &str,
    value: &serde_json::Value,
) {
    let Some(waves) = value.get("waves").and_then(|v| v.as_array()) else {
        let _ = writeln!(out, "No wave notes in session {session} yet.");
        return;
    };
    if waves.is_empty() {
        let _ = writeln!(out, "No wave notes in session {session} yet.");
        return;
    }
    let historical = value
        .get("historical")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mode = if historical {
        "durable trail"
    } else {
        "live board"
    };
    let _ = writeln!(out, "Wave channel for session {session} ({mode}):");
    let label_waves = waves.len() > 1;
    for wave in waves {
        let notes = wave
            .get("notes")
            .and_then(|v| v.as_array())
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        if label_waves {
            let index = wave.get("wave").and_then(|v| v.as_i64()).unwrap_or(0);
            let _ = writeln!(out, "  Wave {}", index + 1);
        }
        for note in notes {
            let author = note
                .get("author")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let message = note.get("message").and_then(|v| v.as_str()).unwrap_or("");
            let at = note
                .get("at")
                .and_then(|v| v.as_str())
                .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                .map(|time| time.format("%H:%M:%S").to_string());
            match at {
                Some(time) => {
                    let _ = writeln!(out, "  {author} · {message} · {time}");
                }
                None => {
                    let _ = writeln!(out, "  {author} · {message}");
                }
            }
        }
    }
}

/// Render the `GET /api/v1/sessions/:id/router/runs` payload — the CLI
/// sibling of the Auto launch's decision line, reviewable per session. The
/// prose mirrors the launch print (`→ agent (role brain) · strategy · NN% —
/// rationale`) so a listed decision reads exactly like the one that was
/// printed live.
pub(crate) fn print_session_router_runs(session: &str, value: &serde_json::Value) {
    print_session_router_runs_to(&mut std::io::stdout(), session, value);
}

/// Writer-based body of [`print_session_router_runs`] — testable without
/// capturing stdout.
pub(crate) fn print_session_router_runs_to(
    out: &mut impl std::io::Write,
    session: &str,
    value: &serde_json::Value,
) {
    let runs = value.get("runs").and_then(|v| v.as_array());
    let Some(runs) = runs else {
        let _ = writeln!(out, "No router decisions for session {session} yet.");
        return;
    };
    if runs.is_empty() {
        let _ = writeln!(out, "No router decisions for session {session} yet.");
        return;
    }
    let _ = writeln!(out, "Session {session} router decisions (newest first):");
    for (index, run) in runs.iter().enumerate() {
        let status = run.get("status").and_then(|v| v.as_str()).unwrap_or("?");
        let chosen = run
            .get("chosen_agent")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let role = run
            .get("chosen_role")
            .and_then(|v| v.as_str())
            .filter(|r| !r.is_empty())
            .unwrap_or("?");
        let strategy = run.get("strategy").and_then(|v| v.as_str()).unwrap_or("?");
        let confidence = run
            .get("confidence")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let rationale = run
            .get("rationale")
            .and_then(|v| v.as_str())
            .filter(|text| !text.is_empty())
            .unwrap_or("");
        let error = run
            .get("error")
            .and_then(|v| v.as_str())
            .filter(|text| !text.is_empty());
        let _ = writeln!(
            out,
            "  {} [{status}] {chosen} ({role} brain) · {strategy} · {conf:.0}%{rationale}",
            index + 1,
            conf = confidence * 100.0,
            rationale = if rationale.is_empty() {
                String::new()
            } else {
                format!(" — {rationale}")
            },
        );
        if let Some(excerpt) = run
            .get("message_excerpt")
            .and_then(|v| v.as_str())
            .filter(|text| !text.is_empty())
        {
            let _ = writeln!(out, "    {}", style::dim(excerpt));
        }
        if let Some(error) = error {
            let _ = writeln!(out, "    {}", style::dim(&format!("error: {error}")));
        }
    }
}

/// The session's decode-throughput line, read from the stats payload.
///
/// The sentence belongs to `runtime::session_stats::decode_throughput_text`
/// — one definition for every surface that prints the number. A second copy
/// of it here would be a definition waiting to drift: the next change to the
/// wording (a new "n/a" reason, a different coverage clause) would move one
/// surface and not the other. The payload is still read defensively here,
/// as everywhere else in this renderer.
pub(crate) fn decode_throughput_line(stats: &serde_json::Map<String, serde_json::Value>) -> String {
    let rate = stats
        .get("decode_tokens_per_second")
        .and_then(|v| v.as_f64());
    let decode_steps = stats
        .get("decode_steps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    let steps = stats.get("steps").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let usage_less_steps = stats
        .get("usage_less_steps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    runtime::session_stats::decode_throughput_text(runtime::session_stats::DecodeThroughput {
        rate,
        decode_steps,
        steps,
        usage_less_steps,
    })
}

/// Render the `GET /api/v1/sessions/:id/stats` payload — the CLI sibling of
/// the `/stats` slash command. Mirrors the slash surface's wording so the two
/// read identically.
pub(crate) fn print_session_stats(session: &str, value: &serde_json::Value) {
    let Some(stats) = value.get("stats").and_then(|v| v.as_object()) else {
        println!("No agent runs in session {session} yet.");
        return;
    };
    let runs = stats.get("runs").and_then(|v| v.as_u64()).unwrap_or(0);
    let prompt = stats
        .get("prompt_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let completion = stats
        .get("completion_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let total = stats
        .get("total_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(prompt + completion);
    let tool_calls = stats
        .get("tool_calls")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    println!("Session {session} usage:");
    println!(
        "  {} run(s) · {} prompt + {} completion tokens ({} total) · {} tool call(s)",
        runs, prompt, completion, total, tool_calls
    );
    // Prefix-cache accounting: the session's
    // automatic-cache hit rate, when any call reported a breakdown. Coverage
    // distinguishes a provider that reports nothing ("n/a") from one that
    // honestly reports zero cached tokens (a measured 0%).
    let cached = stats
        .get("cached_input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_write = stats
        .get("cache_write_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_miss = stats
        .get("cache_miss_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let coverage = stats
        .get("cache_breakdown_calls")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let hit_bps = stats.get("cache_hit_rate_bps").and_then(|v| v.as_u64());
    if let Some(bps) = hit_bps {
        println!(
            "  Cache: {} hit + {} write + {} miss tokens · {:.1}% hit rate · {coverage} call(s) reported",
            cached,
            cache_write,
            cache_miss,
            bps as f64 / 100.0
        );
    } else {
        println!("  Cache: no breakdown reported ({coverage} call(s) reported)");
    }
    // Decode throughput: the SHARED wording (`runtime::session_stats::
    // decode_throughput_text`) — the same sentence the `/stats` slash
    // surface prints, so the two cannot word the same number differently.
    // A second copy of the sentence here would drift from that one the next
    // time the wording changes.
    println!("  Throughput: {}", decode_throughput_line(stats));
    if let Some(by_model) = stats.get("by_model").and_then(|v| v.as_object()) {
        if !by_model.is_empty() {
            println!("Models:");
            for (model, entry) in by_model {
                let model_runs = entry.get("runs").and_then(|v| v.as_u64()).unwrap_or(0);
                let model_tokens = entry.get("tokens").and_then(|v| v.as_u64()).unwrap_or(0);
                println!("  {model} — {model_runs} run(s), {model_tokens} tokens");
            }
        }
    }
    if let Some(by_status) = stats.get("by_status").and_then(|v| v.as_object()) {
        if !by_status.is_empty() {
            println!("Statuses:");
            for (status, count) in by_status {
                let count = count.as_u64().unwrap_or(0);
                println!("  {status}: {count}");
            }
        }
        // The consult bill — the operator's reach-up spend.
        let consults = stats.get("consults").and_then(|v| v.as_u64()).unwrap_or(0);
        if consults > 0 {
            println!(
                "Consults: {} reach-up(s) · {} prompt + {} completion tokens ({} total)",
                consults,
                stats
                    .get("consult_prompt_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                stats
                    .get("consult_completion_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                stats
                    .get("consult_total_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
            );
        }
    }
}

/// Render the `GET /api/v1/sessions/:id/context` payload — the CLI sibling of
/// the `/status` slash command. Mirrors the slash surface's wording.
pub(crate) fn print_session_status(session: &str, value: &serde_json::Value) {
    let context = value.get("context");
    let agent = value
        .get("agent")
        .and_then(|v| v.as_str())
        .unwrap_or("default");
    let total = context
        .and_then(|c| c.get("total_estimated_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let section = |name: &str| {
        context
            .and_then(|c| c.get(name))
            .and_then(|s| s.get("estimated_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
    };
    let system = section("system_prompt") + section("custom_system_prompt");
    let conversation = section("recent_history") + section("current_user");
    let reasoning = section("reasoning");
    let summary = section("history_summary");
    let briefs = section("session_brief") + section("workspace_brief");
    let tools = context
        .and_then(|c| c.get("tool_count"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let messages_total = context
        .and_then(|c| c.get("history_messages_total"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let messages_included = context
        .and_then(|c| c.get("history_messages_included"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let messages_summarized = context
        .and_then(|c| c.get("history_messages_summarized"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let checkpoint = context
        .and_then(|c| c.get("checkpoint_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("none");
    println!("Session {session} status — agent {agent}");
    // Window-first, mirroring the slash surface: the headline denominator is
    // the model's FULL window (the compaction budget — window × threshold —
    // is the internal trigger, not the limit, and made 1M models read at
    // half capacity); the budget rides as the secondary clause.
    let window_tokens = context
        .and_then(|c| c.get("context_window_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let budget_tokens = context
        .and_then(|c| c.get("budget_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if window_tokens > 0 {
        let pct_of = |share: u64| (share as f64 / window_tokens as f64 * 100.0).round() as u64;
        let compact = if budget_tokens > 0 && budget_tokens < window_tokens {
            format!(
                "; auto-compact budget {budget_tokens} ({}% of window)",
                pct_of(budget_tokens)
            )
        } else {
            String::new()
        };
        println!(
            "  Context: ~{total} tokens of the {window_tokens}-token model window ({}% of window){compact}",
            pct_of(total)
        );
    } else {
        println!("  Context: ~{total} tokens");
    }
    println!(
        "  Breakdown — system {system}, conversation {conversation}, reasoning {reasoning}, summary {summary}, briefs {briefs}, tools {tools}"
    );
    println!(
        "  History: {messages_total} messages ({messages_included} included, {messages_summarized} summarized)"
    );
    println!("  Checkpoint: {checkpoint}");
}

/// Render the `POST /api/v1/sessions/:id/compact` payload — the CLI sibling of
/// the `/compact` slash command. Reports before/after tokens + the strategy.
pub(crate) fn print_session_compact(session: &str, value: &serde_json::Value) {
    let strategy = value.get("strategy").and_then(|v| v.as_str()).unwrap_or("");
    let strategy_label = match strategy {
        "llm" => "LLM summary",
        "preview" => "preview digest",
        other => other,
    };
    let before = value
        .get("before")
        .and_then(|b| b.get("estimated_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let after = value
        .get("after")
        .and_then(|a| a.get("estimated_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let summarized = value
        .get("summarized_messages")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    println!("Session {session} compacted ({strategy_label}).");
    println!("  ~{before} → ~{after} tokens; {summarized} messages summarized.");
}

/// Render the `GET /api/v1/sessions/:id/approvals` payload — pending command
/// approvals with age and remaining lifetime. Empty when no approvals are
/// pending. The `id` shown here is what a resolve call (`POST
/// .../oxloop/approvals/:id`) needs.
pub(crate) fn print_session_approvals(session: &str, value: &serde_json::Value) {
    print_session_approvals_to(&mut std::io::stdout(), session, value);
}

/// Writer-based body of [`print_session_approvals`] — testable without
/// capturing stdout.
pub(crate) fn print_session_approvals_to(
    out: &mut impl std::io::Write,
    session: &str,
    value: &serde_json::Value,
) {
    let approvals = value.get("approvals").and_then(|v| v.as_array());
    let Some(approvals) = approvals else {
        let _ = writeln!(out, "Session {session}: no pending approvals.");
        return;
    };
    if approvals.is_empty() {
        let _ = writeln!(out, "Session {session}: no pending approvals.");
        return;
    }
    let _ = writeln!(
        out,
        "Session {session}: {} pending approval(s)",
        approvals.len()
    );
    for row in approvals {
        let id = row.get("id").and_then(|v| v.as_str()).unwrap_or("?");
        let tool = row.get("tool_name").and_then(|v| v.as_str()).unwrap_or("?");
        let command = row
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("?")
            .chars()
            .take(80)
            .collect::<String>();
        let age = row.get("age_seconds").and_then(|v| v.as_u64()).unwrap_or(0);
        let expires = row
            .get("expires_in_seconds")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let _ = writeln!(out, "  {id}  {tool}  age {age}s  expires in {expires}s");
        let _ = writeln!(out, "    {command}");
    }
}

/// Render the `POST /api/v1/sessions/:id/undo` payload — the CLI sibling of
/// the `/undo` slash command. The message mirrors the slash surface's prose;
/// the structured fields (`undid`, `reverted`, `checkpoint`) carry the facts.
pub(crate) fn print_session_undo(session: &str, value: &serde_json::Value) {
    print_session_undo_to(&mut std::io::stdout(), session, value);
}

/// Writer-based body of [`print_session_undo`].
pub(crate) fn print_session_undo_to(
    out: &mut impl std::io::Write,
    session: &str,
    value: &serde_json::Value,
) {
    let message = value
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("Undo failed — no usable response from the gateway.");
    let _ = writeln!(out, "Session {session}: {message}");
    if value
        .get("undid")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        if let Some(reverted) = value.get("reverted").and_then(|v| v.as_array()) {
            for path in reverted.iter().filter_map(|v| v.as_str()) {
                let _ = writeln!(out, "  reverted {path}");
            }
        }
    }
}

/// Render the `GET /api/v1/sessions/:id/diff` payload — the CLI sibling of
/// the `/diff` slash command: the last AI edit's diff, with the slash path's
/// truncation note when the 8k cap applied.
pub(crate) fn print_session_diff(session: &str, value: &serde_json::Value) {
    print_session_diff_to(&mut std::io::stdout(), session, value);
}

/// Writer-based body of [`print_session_diff`].
pub(crate) fn print_session_diff_to(
    out: &mut impl std::io::Write,
    session: &str,
    value: &serde_json::Value,
) {
    let diff = value.get("diff").and_then(|v| v.as_str()).unwrap_or("");
    if diff.trim().is_empty() {
        let _ = writeln!(
            out,
            "Session {session}: no un-checkpointed changes — the workspace matches the last checkpoint."
        );
        return;
    }
    let _ = writeln!(out, "Session {session}: diff since the last checkpoint");
    let _ = writeln!(out, "{diff}");
    if value
        .get("truncated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        let _ = writeln!(
            out,
            "…[diff truncated — use the project explorer for the full view]"
        );
    }
}

/// Render the `POST /api/v1/sessions/:id/clear` payload — the CLI sibling of
/// the `/clear` slash command.
pub(crate) fn print_session_clear(session: &str, value: &serde_json::Value) {
    print_session_clear_to(&mut std::io::stdout(), session, value);
}

/// Writer-based body of [`print_session_clear`].
pub(crate) fn print_session_clear_to(
    out: &mut impl std::io::Write,
    session: &str,
    value: &serde_json::Value,
) {
    let message = value
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("Clear failed — no usable response from the gateway.");
    let _ = writeln!(out, "Session {session}: {message}");
}

/// Render the `POST /api/v1/sessions/:id/init` payload — the CLI sibling of
/// the `/init` slash command.
pub(crate) fn print_session_init(session: &str, value: &serde_json::Value) {
    print_session_init_to(&mut std::io::stdout(), session, value);
}

/// Writer-based body of [`print_session_init`].
pub(crate) fn print_session_init_to(
    out: &mut impl std::io::Write,
    session: &str,
    value: &serde_json::Value,
) {
    let message = value
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("Init failed — no usable response from the gateway.");
    let _ = writeln!(out, "Session {session}: {message}");
}

/// Render the `GET/PATCH /api/v1/sessions/:id/agent` payload — the CLI sibling
/// of the `/model` slash command. `name` is the requested selector when PATCHed
/// (None for a bare read).
pub(crate) fn print_session_model(session: &str, name: Option<&str>, value: &serde_json::Value) {
    let selected = value
        .get("selected_agent")
        .and_then(|v| v.as_str())
        .unwrap_or("(none)");
    let default = value
        .get("default_agent")
        .and_then(|v| v.as_str())
        .unwrap_or("(none)");
    let auto = value
        .get("auto_agent")
        .and_then(|v| v.as_str())
        .unwrap_or("auto");
    let updated = value
        .get("updated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if updated {
        match name {
            Some("default") => println!(
                "Session {session}: agent override cleared — back to default {default}."
            ),
            Some(requested) => println!(
                "Session {session}: agent set to {selected} (resolved from `{requested}`). Next turn runs on it."
            ),
            None => {}
        }
    } else {
        println!("Session {session} agent:");
        println!("  selected: {}", selected);
        println!("  default:  {default}");
        println!("  auto:     {auto}");
        println!("Use `model <session> <name>` to switch, or `model <session> default` to clear.");
    }
}

/// Render the goal-route payloads (`GET/PATCH/DELETE /api/v1/sessions/:id/goal`)
/// — the CLI sibling of the `/goal` slash command. The GET view nests the row
/// under `goal`; mutation responses carry the row (or `cleared`) at the top.
pub(crate) fn print_session_goal(session: &str, value: &serde_json::Value) {
    if value.get("cleared").and_then(|v| v.as_bool()) == Some(true) {
        println!("Session {session}: goal cleared — the session objective is unset until `goal <session> <text>` pins one.");
        return;
    }
    let goal = value.get("goal").filter(|g| g.is_object()).unwrap_or(value);
    let Some(objective) = goal.get("objective").and_then(|v| v.as_str()) else {
        println!("Session {session}: no goal set. Use `goal <session> <text>` to pin one.");
        return;
    };
    let status = goal.get("status").and_then(|v| v.as_str()).unwrap_or("?");
    let iteration = goal.get("iteration").and_then(|v| v.as_i64()).unwrap_or(0);
    let tokens_used = goal
        .get("tokens_used")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let budget = match goal.get("token_budget").and_then(|v| v.as_i64()) {
        Some(budget) => format!("{tokens_used}/{budget} tokens"),
        None => format!("{tokens_used} tokens used (unbounded)"),
    };
    println!("Session {session}: {objective}");
    println!("  status: {status} · iteration {iteration} · {budget}");
    if let Some(verification) = value.get("latest_verification").filter(|v| v.is_object()) {
        let passed = verification
            .get("passed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let reason = verification
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let next = verification
            .get("next_action")
            .and_then(|v| v.as_str())
            .map(|next| format!(" (next: {next})"))
            .unwrap_or_default();
        println!(
            "  verification: {} — {reason}{next}",
            if passed { "PASSED" } else { "FAILED" }
        );
    }
}

/// Render the `GET/PATCH /api/v1/sessions/:id/plan-mode` payload — the CLI
/// sibling of the `/plan` slash command.
pub(crate) fn print_session_plan(session: &str, value: &serde_json::Value) {
    let plan_mode = value
        .get("plan_mode")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let updated = value
        .get("updated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if updated {
        let label = if plan_mode { "enabled" } else { "disabled" };
        println!(
            "Session {session}: plan mode {label}{}.",
            if plan_mode {
                " — the agent stays read-only until it presents a plan you approve"
            } else {
                " — the agent can act immediately"
            }
        );
    } else {
        let state = if plan_mode { "on" } else { "off" };
        println!("Session {session}: plan mode is {state}.");
        println!("Use `plan <session> on|off` to change it.");
    }
}

/// Render the `GET/PATCH /api/v1/sessions/:id/swarm-tools` payload — the
/// operator switch for the per-session swarm delegation tools.
pub(crate) fn print_session_swarm_tools(session: &str, value: &serde_json::Value) {
    let swarm_tools = value
        .get("swarm_tools")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let updated = value
        .get("updated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if updated {
        let label = if swarm_tools { "enabled" } else { "disabled" };
        println!(
            "Session {session}: swarm tools {label}{}.",
            if swarm_tools {
                " — the agent can delegate subtasks with swarm_spawn/swarm_apply"
            } else {
                " — swarm schemas stay out of this session's prompt prefix"
            }
        );
    } else {
        let state = if swarm_tools { "on" } else { "off" };
        println!("Session {session}: swarm tools are {state}.");
        println!("Use `swarm-tools <session> on|off` to change it.");
    }
}

/// Render the `GET/PATCH /api/v1/sessions/:id/domain-tools` payload — the
/// operator toggle for the session's admitted domain tools.
pub(crate) fn print_session_domain_tools(session: &str, value: &serde_json::Value) {
    let admitted = value
        .get("domain_tools")
        .and_then(|v| v.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.as_str())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let updated = value
        .get("updated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if updated {
        if admitted.is_empty() {
            println!(
                "Session {session}: domain-tool admissions cleared — keyword \
                 admission takes over again."
            );
        } else {
            println!(
                "Session {session}: domain tools admitted — {} (the surface updates on \
                 the next run).",
                admitted.join(", ")
            );
        }
    } else if admitted.is_empty() {
        println!("Session {session}: no domain tools admitted.");
        println!("Use `domain-tools <session> <tool>...` (or `all` / `clear`) to change it.");
    } else {
        println!(
            "Session {session}: domain tools admitted — {}.",
            admitted.join(", ")
        );
    }
}

/// Render the `GET/PATCH /api/v1/sessions/:id/grug-roster` payload — the
/// session's Grug Agents roster (eligible Small Brains, thinking levels,
/// Subagents surface).
pub(crate) fn print_session_grug_roster(session: &str, value: &serde_json::Value) {
    let roster = value.get("roster").filter(|roster| roster.is_object());
    let surface = value
        .get("surface")
        .and_then(|v| v.as_str())
        .unwrap_or("auto");
    let workers = roster
        .and_then(|roster| roster.get("workers"))
        .and_then(|v| v.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        });
    let thinking = roster
        .and_then(|roster| roster.get("worker_reasoning"))
        .and_then(|v| v.as_object())
        .map(|map| {
            map.iter()
                .map(|(id, level)| format!("{id}={}", level.as_str().unwrap_or("?")))
                .collect::<Vec<_>>()
                .join(", ")
        });
    let updated = value
        .get("updated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let availability = value
        .get("available_workers")
        .and_then(|v| v.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    if updated && roster.is_none() {
        println!("Session {session}: Grug roster cleared — every axis falls back to its default.");
    } else if updated {
        println!("Session {session}: Grug roster updated — subagents {surface}.");
    } else {
        println!("Session {session}: subagents {surface}.");
    }
    match (workers, thinking) {
        (Some(workers), Some(thinking)) => {
            println!("Workers: {workers}.");
            println!("Thinking overrides: {thinking}.");
        }
        (Some(workers), None) => println!("Workers: {workers} (profile-default thinking)."),
        (None, Some(thinking)) => println!("Thinking overrides: {thinking}."),
        (None, None) => println!("Workers: all configured Small Brains (no override)."),
    }
    if !availability.is_empty() {
        println!("Available Small Brains: {availability}.");
    }
}

/// The lines for a per-session override read/set/clear payload — pure, so the
/// CLI sibling commands of the desktop Session Settings are testable.
/// `field` is the wire key holding the current value, `default_field` the
/// configured default (both optional).
pub(crate) fn override_lines(
    session: &str,
    value: &serde_json::Value,
    field: &str,
    default_field: Option<&str>,
    label: &str,
    choices: &str,
) -> Vec<String> {
    let updated = value
        .get("updated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if updated {
        return match value.get(field) {
            Some(current) if !current.is_null() => {
                vec![format!(
                    "Session {session}: {label} set to {}.",
                    display_json(current)
                )]
            }
            _ => vec![format!("Session {session}: {label} override cleared.")],
        };
    }
    let default = default_field
        .and_then(|d| value.get(d))
        .filter(|v| !v.is_null());
    let mut lines = match (value.get(field), default) {
        (Some(current), _) if !current.is_null() => match default {
            Some(default) => vec![format!(
                "Session {session}: {label} {} (default {}).",
                display_json(current),
                display_json(default)
            )],
            None => vec![format!(
                "Session {session}: {label} {}.",
                display_json(current)
            )],
        },
        (_, Some(default)) => vec![format!(
            "Session {session}: {label} unset — using default {}.",
            display_json(default)
        )],
        _ => vec![format!("Session {session}: {label} unset.")],
    };
    lines.push(format!(
        "Use `{label} <session> {choices}` to set, `default` to clear."
    ));
    lines
}

/// Render a wire value for humans: strings unquoted (the JSON Display quotes
/// them), numbers/booleans as-is.
fn display_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        // The gateway round-trips temperature through f32, so a set 0.4 comes
        // back as 0.4000000059604645 — round floats to 2 decimals for display.
        serde_json::Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() != 0.0 => {
                let rounded = format!("{:.2}", f);
                rounded
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_string()
            }
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

/// Render the `GET/PATCH /api/v1/sessions/:id/temperature` payload.
pub(crate) fn print_session_temperature(session: &str, value: &serde_json::Value) {
    for line in override_lines(
        session,
        value,
        "temperature",
        Some("default"),
        "temperature",
        "<0.0-2.0>",
    ) {
        println!("{line}");
    }
}

/// Render the `GET/PATCH /api/v1/sessions/:id/approval-policy` payload.
pub(crate) fn print_session_approval_policy(session: &str, value: &serde_json::Value) {
    for line in override_lines(
        session,
        value,
        "approval_policy",
        Some("configured_approval_policy"),
        "approval policy",
        "prompt|workspace|unattended",
    ) {
        println!("{line}");
    }
}

/// Render the `GET/PATCH /api/v1/sessions/:id/sandbox` payload.
pub(crate) fn print_session_sandbox(session: &str, value: &serde_json::Value) {
    for line in override_lines(
        session,
        value,
        "sandbox_mode",
        Some("configured_sandbox_mode"),
        "sandbox mode",
        "non-main|full-access",
    ) {
        println!("{line}");
    }
}

/// Render the `GET/PATCH /api/v1/sessions/:id/recovery-profile` payload —
/// its wire shape is `{value, default}` rather than the field/default pair the
/// other overrides use.
pub(crate) fn print_session_recovery_profile(session: &str, value: &serde_json::Value) {
    for line in override_lines(
        session,
        value,
        "value",
        Some("default"),
        "recovery profile",
        "<profile>",
    ) {
        println!("{line}");
    }
}

/// Render the `GET/PATCH /api/v1/sessions/:id/max-history-window` payload.
pub(crate) fn print_session_max_history_window(session: &str, value: &serde_json::Value) {
    for line in override_lines(
        session,
        value,
        "max_history_window",
        Some("default"),
        "max-history-window",
        "<N>",
    ) {
        println!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::decode_throughput_line;

    /// The CLI's throughput line IS the shared wording — the same sentence the
    /// `/stats` slash surface prints. The expected string is the same literal
    /// the runtime's own test pins, so the two surfaces cannot drift apart
    /// without one of the two tests going red.
    #[test]
    fn the_throughput_line_is_the_shared_wording() {
        let stats = serde_json::json!({
            "decode_tokens_per_second": 50.0,
            "decode_steps": 1,
            "steps": 2,
        });
        assert_eq!(
            decode_throughput_line(stats.as_object().unwrap()),
            "50 tok/s (1 of 2 steps measured)"
        );
    }

    /// A session whose steps measured a window but whose usage was never
    /// counted says so — the windows were measured, the provider just never
    /// reported the tokens.
    #[test]
    fn an_unmeasured_session_says_so_in_the_shared_words() {
        let stats = serde_json::json!({ "decode_steps": 0, "steps": 3 });
        assert_eq!(
            decode_throughput_line(stats.as_object().unwrap()),
            "n/a (no streamed step measured a decode window)"
        );
        let usage_less = serde_json::json!({
            "decode_steps": 0, "steps": 3, "usage_less_steps": 2,
        });
        assert_eq!(
            decode_throughput_line(usage_less.as_object().unwrap()),
            "n/a (provider reported no usage)"
        );
    }
}
