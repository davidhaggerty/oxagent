//! Benchmark and run-inspection views: definition contamination and
//! discrimination tables, definition/run/result listings, flight-receipt
//! audit, detached-run summary, authoring metadata, the analytics
//! dashboard family, and the model-comparison bar chart.

use super::{short_id, truncate_text};
use crate::style;

pub(crate) fn print_contamination_check(definitions: &[runtime::memory::BenchmarkDefinition]) {
    use nu_ansi_term::Color as C;
    let mut searchable = 0usize;
    for definition in definitions {
        println!(
            "{} — {} task(s)",
            style::paint_bold(C::Cyan, &definition.benchmark_id),
            definition.tasks.len()
        );
        let mut table = style::Table::new(&["TASK", "RULE", "SEARCHABLE", "STRING"]);
        for task in &definition.tasks {
            let task_name = task.task_id.split(':').next_back().unwrap_or(&task.task_id);
            for item in runtime::benchmarks::contamination_items(task) {
                if item.distinctive {
                    searchable += 1;
                }
                table.push_row(vec![
                    style::paint(C::Green, task_name),
                    item.rule.clone(),
                    if item.distinctive {
                        style::paint(C::Yellow, "yes")
                    } else {
                        style::dim("no")
                    },
                    format!("\"{}\"", item.text),
                ]);
            }
        }
        print!("{}", table.render());
        if !definition.tasks.is_empty() {
            println!();
        }
    }
    println!(
        "{} searchable exact string(s) across {} benchmark(s) — web-search each \
         quoted phrase to audit contamination; the calibration loop's lens-3 \
         audit found no public exact matches for the v7 suite",
        style::paint_bold(C::Cyan, &searchable.to_string()),
        definitions.len()
    );
}

pub(crate) fn print_discrimination_by_agent(map: &[runtime::benchmarks::AgentDiscrimination]) {
    use nu_ansi_term::Color as C;
    if map.is_empty() {
        println!("  no task cells to classify");
        return;
    }
    let mut table = style::Table::new(&[
        "TASK",
        "AGENT",
        "CELLS",
        "PASSED",
        "RATE%",
        "CI95%",
        "FIRST FAILURE",
    ]);
    for row in map {
        let stale_mark = if row.stale_task { " *" } else { "" };
        table.push_row(vec![
            style::paint(C::Green, &format!("{}{stale_mark}", row.task_id)),
            style::paint(C::Cyan, &row.agent),
            style::dim(&row.cells.to_string()),
            style::dim(&row.passed.to_string()),
            format!("{:.1}", row.pass_rate),
            match row.pass_rate_ci_95 {
                Some((lo, hi)) => format!("{lo:.1}-{hi:.1}"),
                None => style::dim("—").to_string(),
            },
            match &row.first_failure_reason {
                Some(reason) if reason.chars().count() > 48 => {
                    let truncated: String = reason.chars().take(45).collect();
                    style::dim(&format!("{truncated}…"))
                }
                Some(reason) => style::dim(reason),
                None => style::dim("—").to_string(),
            },
        ]);
    }
    print!("{}", table.render());
    let stale_count = map.iter().filter(|row| row.stale_task).count();
    if stale_count > 0 {
        println!(
            "\n{} * task no longer exists in the current definition — the cells \
             were measured against an earlier version and describe history, \
             not the current suite",
            stale_count
        );
    }
    println!(
        "\n{} (task, agent) row(s) — per-agent drill-down: role patterns \
         (GLM-only / deepseek-only passes) read directly",
        map.len()
    );
}

pub(crate) fn print_discrimination(map: &[runtime::benchmarks::TaskDiscrimination]) {
    use nu_ansi_term::Color as C;
    if map.is_empty() {
        println!("  no task cells to classify");
        return;
    }
    let mut table = style::Table::new(&[
        "TASK",
        "CELLS",
        "PASSED",
        "RATE%",
        "CI95%",
        "AGENTS",
        "CLASS",
        "FIRST FAILURE",
    ]);
    let mut artifact_signals = 0usize;
    let stale_count = map.iter().filter(|row| row.stale_task).count();
    for row in map {
        let artifact = row.error_cells > 0;
        if artifact {
            artifact_signals += 1;
        }
        let class_color = match row.classification.as_str() {
            "ceiling" => C::Blue,
            "floor" => C::Red,
            _ => C::Yellow,
        };
        table.push_row(vec![
            style::paint(
                C::Green,
                &format!("{}{}", row.task_id, if row.stale_task { " *" } else { "" }),
            ),
            style::dim(&row.cells.to_string()),
            style::dim(&row.passed.to_string()),
            format!("{:.1}", row.pass_rate),
            match row.pass_rate_ci_95 {
                Some((lo, hi)) => format!("{lo:.1}-{hi:.1}"),
                None => style::dim("—").to_string(),
            },
            style::dim(&row.agents_measured.to_string()),
            format!(
                "{}{}",
                style::paint(class_color, &row.classification),
                if artifact { " !" } else { "" }
            ),
            match &row.first_failure_reason {
                Some(reason) if reason.chars().count() > 48 => {
                    let truncated: String = reason.chars().take(45).collect();
                    style::dim(&format!("{truncated}…"))
                }
                Some(reason) => style::dim(reason),
                None => style::dim("—").to_string(),
            },
        ]);
    }
    print!("{}", table.render());
    let excluded_rows = map.iter().filter(|r| !r.excluded_agents.is_empty()).count();
    println!(
        "\n{} task(s) — {} ceiling, {} floor, {} discriminating, {} insufficient{}{}{}",
        map.len(),
        map.iter().filter(|r| r.classification == "ceiling").count(),
        map.iter().filter(|r| r.classification == "floor").count(),
        map.iter()
            .filter(|r| r.classification == "discriminating")
            .count(),
        map.iter()
            .filter(|r| r.classification == "insufficient")
            .count(),
        if artifact_signals > 0 {
            format!(
                "\n{} task(s) marked '!' carry harness-error cells — an artifact \
                 signal (e.g. prepare failures), not a model verdict",
                style::paint(C::Red, &artifact_signals.to_string())
            )
        } else {
            String::new()
        },
        if stale_count > 0 {
            format!(
                "\n{} * task no longer exists in the current definition — the cells \
                 were measured against an earlier version and describe history, \
                 not the current suite",
                stale_count
            )
        } else {
            String::new()
        },
        if excluded_rows > 0 {
            format!(
                "\n{} task row(s) exclude wholly-errored agent(s) from the agent \
                 count — every cell those agents recorded is a harness error \
                 (e.g. a dead provider), so they measure nothing (see JSON \
                 `excluded_agents`)",
                excluded_rows
            )
        } else {
            String::new()
        }
    );
}

pub(crate) fn print_benchmarks(value: &serde_json::Value) {
    use nu_ansi_term::Color as C;
    let Some(benchmarks) = value.get("benchmarks").and_then(|value| value.as_array()) else {
        println!("No benchmarks.");
        return;
    };
    println!(
        "{} benchmark(s)",
        style::paint_bold(C::Cyan, &benchmarks.len().to_string())
    );
    let mut table = style::Table::new(&["BENCHMARK", "NAME", "TASKS"]);
    for benchmark in benchmarks {
        let id = benchmark["benchmark_id"].as_str().unwrap_or("unknown");
        let name = benchmark["name"].as_str().unwrap_or("unknown");
        let tasks = benchmark["tasks"].as_array().map(Vec::len).unwrap_or(0);
        table.push_row(vec![
            style::paint(C::Green, id),
            name.to_string(),
            style::dim(&tasks.to_string()),
        ]);
    }
    print!("{}", table.render());
}

/// Render the calibration audit: every cell whose recorded verdict disagrees
/// with the current definition's scoring rule, plus the verdict-correctness
/// rate. Skipped cells (task gone from the definition, or no response text to
/// score) are counted but not listed as flips.
pub(crate) fn print_audit_receipts(
    audits: &[runtime::benchmarks::audit::CellAudit],
    skipped: usize,
    stale_builtin: bool,
) {
    use nu_ansi_term::Color as C;
    if audits.is_empty() {
        println!("  no receipt cells to audit",);
        return;
    }
    let flips: Vec<_> = audits.iter().filter(|a| a.is_flip()).collect();
    let correct = audits
        .iter()
        .filter(|a| a.recorded_pass == a.current_pass)
        .count();
    println!(
        "{} receipt cell(s) re-scored against the current definitions",
        style::paint_bold(C::Cyan, &audits.len().to_string())
    );
    if stale_builtin {
        println!(
            "  {}",
            style::paint(
                C::Yellow,
                "note: the stored built-in definition is older than the code's — \
                 re-run `benchmark create --template <name>` to refresh"
            )
        );
    }
    println!(
        "  {} — recorded verdict matches the current rule",
        style::paint(
            if correct == audits.len() {
                C::Green
            } else {
                C::Yellow
            },
            &format!("{correct}/{}", audits.len())
        )
    );
    if skipped > 0 {
        println!(
            "  {} skipped (task removed from the definition or no response text)",
            style::dim(&skipped.to_string())
        );
    }
    if flips.is_empty() {
        println!("  no verdict flips — every audited receipt grades as recorded");
        return;
    }
    println!();
    println!("  {}", style::paint_bold(C::Yellow, "Verdict flips"));
    for audit in &flips {
        let direction = if audit.recorded_pass {
            "passed → now fails"
        } else {
            "failed → now passes"
        };
        let reason = audit
            .current_failure_reason
            .as_deref()
            .map(|r| format!("  reason: {r}"))
            .unwrap_or_default();
        println!(
            "  {} {}  {}",
            style::dim(&audit.task_id),
            style::paint(
                if audit.recorded_pass {
                    C::Red
                } else {
                    C::Green
                },
                direction
            ),
            style::dim(&format!("({})", short_id(&audit.receipt_id)))
        );
        if !reason.is_empty() {
            println!("    {}", style::dim(&reason));
        }
        // Multi-sample cells: the recorded verdict is the majority vote, but
        // the re-score grades one receipt (one sample). A receipt flip inside
        // a majority verdict must not read as a cell-verdict reversal.
        if audit.samples_total > 1 {
            let verdict = if audit.recorded_pass {
                "passed"
            } else {
                "failed"
            };
            let score_pct = (audit.cell_score * 100.0).round() as i64;
            println!(
                "    {}",
                style::dim(&format!(
                    "note: one of {} samples — the cell's recorded verdict was {verdict} (score {score_pct}%); \
                     a receipt-level flip does not reverse the majority verdict",
                    audit.samples_total
                ))
            );
        }
    }
}

pub(crate) fn print_benchmark_runs(value: &serde_json::Value) {
    use nu_ansi_term::Color as C;
    let Some(runs) = value.get("runs").and_then(|value| value.as_array()) else {
        println!("No benchmark runs.");
        return;
    };
    println!(
        "{} benchmark run(s)",
        style::paint_bold(C::Cyan, &runs.len().to_string())
    );
    let mut table = style::Table::new(&[
        "RUN",
        "BENCHMARK",
        "STATUS",
        "PASS",
        "FAIL",
        "SCORE",
        "UNCERTAINTY",
        "AGENTS",
    ]);
    for run in runs {
        let score = run["score"].as_f64().unwrap_or(0.0);
        let score_pct = (score * 100.0).round() as i64;
        let status = run["status"].as_str().unwrap_or("unknown");
        let agents = run["target_agents"]
            .as_array()
            .map(|agents| {
                agents
                    .iter()
                    .filter_map(|agent| agent.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let failed = run["failed"].as_i64().unwrap_or(0);
        let uncertainty =
            run_uncertainty_label(run.get("metadata").unwrap_or(&serde_json::Value::Null));
        table.push_row(vec![
            short_id(run["run_id"].as_str().unwrap_or("unknown")),
            truncate_text(run["benchmark_id"].as_str().unwrap_or("unknown"), 22),
            style::paint(style::status_color(status), status),
            style::paint(C::Green, &run["passed"].as_i64().unwrap_or(0).to_string()),
            style::paint(
                if failed > 0 { C::Red } else { C::DarkGray },
                &failed.to_string(),
            ),
            style::paint(style::score_color(score), &format!("{score_pct}%")),
            style::dim(&uncertainty),
            style::dim(&agents),
        ]);
    }
    print!("{}", table.render());
}

/// The uncertainty label for a run's score: `n=3 CI [62–96%]` when the run was
/// measured with repetition, `n=1 no CI` for single-execution runs (or runs
/// whose metadata predates the sample-count field — the runner treats absent
/// as the default of one).
///
/// The honesty contract: a bare point score never masquerades as a
/// measurement — every score renders with its sample count, and a CI only
/// when it exists.
pub(crate) fn run_uncertainty_label(metadata: &serde_json::Value) -> String {
    let samples = metadata
        .get("samples")
        .and_then(|v| v.as_u64())
        .unwrap_or(1);
    if samples > 1 {
        let ci = metadata.get("score_ci").cloned().unwrap_or_default();
        match (
            ci.get("low").and_then(|v| v.as_f64()),
            ci.get("high").and_then(|v| v.as_f64()),
        ) {
            (Some(lo), Some(hi)) => {
                format!("n={samples} CI [{:.0}–{:.0}%]", lo * 100.0, hi * 100.0)
            }
            _ => format!("n={samples} (no CI)"),
        }
    } else {
        "n=1 no CI".to_string()
    }
}

/// Grouped scorecard view: runs grouped by benchmark, each group preceded by a
/// vertical per-model pass-rate bar chart. The new default for
/// `oxagent benchmark results` (human output); `--flat` restores the legacy
/// table and `--json` stays the structured contract for scripts.
pub(crate) fn print_benchmark_results_grouped(
    runs: &[runtime::memory::BenchmarkRun],
    benchmarks: &[runtime::memory::BenchmarkDefinition],
    comparisons: &[runtime::benchmarks::ModelComparison],
) {
    use nu_ansi_term::Color as C;

    if runs.is_empty() {
        println!("No benchmark runs.");
        return;
    }
    println!(
        "{} benchmark run(s) across {} suite(s)",
        style::paint_bold(C::Cyan, &runs.len().to_string()),
        style::paint_bold(
            C::Cyan,
            &comparisons
                .iter()
                .map(|c| c.benchmark_id.as_str())
                .collect::<std::collections::HashSet<_>>()
                .len()
                .to_string()
        )
    );
    println!();

    // Preserve first-seen benchmark order from the runs slice, matching the
    // service-layer comparison sort.
    let mut order: Vec<String> = Vec::new();
    for run in runs {
        if !order.iter().any(|b| b == &run.benchmark_id) {
            order.push(run.benchmark_id.clone());
        }
    }
    for benchmark_id in &order {
        let group_runs: Vec<_> = runs
            .iter()
            .filter(|r| &r.benchmark_id == benchmark_id)
            .collect();
        let name = benchmarks
            .iter()
            .find(|b| &b.benchmark_id == benchmark_id)
            .map(|b| b.name.as_str())
            .filter(|n| !n.is_empty())
            .unwrap_or(benchmark_id);
        let group_comparisons: Vec<_> = comparisons
            .iter()
            .filter(|c| &c.benchmark_id == benchmark_id)
            .collect();

        println!("{}", style::paint_bold(C::White, name));
        println!("  {}", style::dim(&format!("{} run(s)", group_runs.len(),)));

        // Per-model pass-rate bar chart. Only show when ≥2 distinct models — a
        // single-model group has nothing to compare and the chart would just be
        // one column.
        let distinct_models: std::collections::HashSet<_> =
            group_comparisons.iter().map(|c| &c.model).collect();
        if distinct_models.len() >= 2 {
            println!();
            print_model_bar_chart(&group_comparisons);
            println!();
        }

        // Compact run list beneath the chart.
        for run in &group_runs {
            let score_pct = (run.score * 100.0).round() as i64;
            println!(
                "  {} {} {} {} {}",
                style::paint_bold(C::White, &short_id(&run.run_id)),
                style::paint(style::status_color(&run.status), &run.status),
                style::paint(style::score_color(run.score), &format!("{score_pct}%")),
                style::dim(&format!(
                    "· {}/{} passed",
                    run.passed,
                    run.passed + run.failed
                )),
                style::dim(&format!("· {}", run_uncertainty_label(&run.metadata))),
            );
        }
        println!();
    }
}

/// Vertical ASCII bar chart of per-model pass rate. Each model is a fixed-width
/// column; bars rise bottom-to-top (each row = 10%), colored by score band, with
/// the model name and `NN%` listed beneath the baseline — matching the desktop
/// chart's shape for parity.
fn print_model_bar_chart(comparisons: &[&runtime::benchmarks::ModelComparison]) {
    for line in render_model_bar_chart(comparisons) {
        println!("  {line}");
    }
}

/// Pure layout for [`print_model_bar_chart`]: returns each rendered line (without
/// the 2-space indent, which the printer adds) so the column math is unit-
/// testable. Coloring is applied but tests run under `NO_COLOR`, so the strings
/// are plain.
pub(crate) fn render_model_bar_chart(
    comparisons: &[&runtime::benchmarks::ModelComparison],
) -> Vec<String> {
    let mut out = Vec::new();
    if comparisons.is_empty() {
        return out;
    }
    const CHART_HEIGHT: usize = 10; // rows; each ≈ 10% of pass rate
    let col_width = comparisons
        .iter()
        .map(|c| style::display_width(&c.model).max(4))
        .max()
        .unwrap_or(4)
        .max(8); // min 8 so the pct label "100%" fits beneath

    // Bar height per model: round(pass_rate * CHART_HEIGHT).
    let heights: Vec<usize> = comparisons
        .iter()
        .map(|c| (c.pass_rate * CHART_HEIGHT as f64).round() as usize)
        .collect();

    // Render top-to-bottom. A cell is a filled block when the model's bar is
    // tall enough to reach this row.
    for row in (0..CHART_HEIGHT).rev() {
        let mut line = String::new();
        for (i, comp) in comparisons.iter().enumerate() {
            let filled = heights[i] > row;
            let cell = if filled {
                style::paint(style::score_color(comp.pass_rate), "█")
            } else {
                style::dim("·")
            };
            line.push_str(&style::pad_to_width(&cell, col_width));
            line.push(' ');
        }
        out.push(line.trim_end().to_string());
    }

    // Baseline rule spanning all columns.
    let rule: String = comparisons
        .iter()
        .map(|_| "─".repeat(col_width))
        .collect::<Vec<_>>()
        .join(" ");
    out.push(style::dim(&rule));

    // Model name row beneath.
    let names: String = comparisons
        .iter()
        .map(|c| style::pad_to_width(&truncate_text(&c.model, col_width), col_width))
        .collect::<Vec<_>>()
        .join(" ");
    out.push(names);

    // Pass-rate row beneath the name.
    let pcts: String = comparisons
        .iter()
        .map(|c| {
            let pct = (c.pass_rate * 100.0).round() as i64;
            style::pad_to_width(
                &style::paint_bold(style::score_color(c.pass_rate), &format!("{pct}%")),
                col_width,
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    out.push(pcts);

    // Passed/total row — secondary detail under the headline percentage.
    let totals: String = comparisons
        .iter()
        .map(|c| style::pad_to_width(&style::dim(&format!("{}/{}", c.passed, c.total)), col_width))
        .collect::<Vec<_>>()
        .join(" ");
    out.push(totals);
    out
}

pub(crate) fn print_detached_summary(run_id: &str, total: usize) {
    println!("  {} oxagent benchmark runs", style::dim("$"),);
    println!(
        "  {} oxagent benchmark scorecard {} --format markdown",
        style::dim("$"),
        style::paint(nu_ansi_term::Color::Green, run_id),
    );
    let _ = total; // reserved for future ETA display
}

pub(crate) fn print_authoring_metadata(value: &serde_json::Value) {
    println!("Benchmark authoring");
    if let Some(templates) = value.get("templates").and_then(|value| value.as_array()) {
        println!("\nTemplates:");
        for template in templates {
            println!(
                "- {} · {} task(s) · {}",
                template["id"].as_str().unwrap_or("unknown"),
                template["task_count"].as_i64().unwrap_or(0),
                template["name"].as_str().unwrap_or("unknown")
            );
        }
    }
    if let Some(presets) = value
        .get("scoring_rule_presets")
        .and_then(|value| value.as_array())
    {
        println!("\nScoring rules:");
        for preset in presets {
            println!(
                "- {} ({})",
                preset["id"].as_str().unwrap_or("unknown"),
                preset["value_type"].as_str().unwrap_or("unknown")
            );
        }
    }
    if let Some(tools) = value.get("tool_catalog").and_then(|value| value.as_array()) {
        println!("\nTools:");
        for tool in tools {
            println!(
                "- {} [{}]",
                tool["name"].as_str().unwrap_or("unknown"),
                tool["category"].as_str().unwrap_or("unknown")
            );
        }
    }
    println!("\nStart a custom benchmark:");
    println!("  oxagent benchmark scaffold my-benchmark.json --id my-benchmark");
    println!("  oxagent benchmark create --file my-benchmark.json");
}

// ---------------------------------------------------------------------------
// Analytics + provider renderers (typed — read from `runtime::benchmarks::Analytics`)
// ---------------------------------------------------------------------------

pub(crate) fn print_analytics_dashboard(analytics: &runtime::benchmarks::Analytics) {
    use nu_ansi_term::Color as C;
    println!(
        "{}  {} run(s) aggregated",
        style::paint_bold(C::Cyan, "Analytics"),
        analytics.run_count
    );
    println!();
    print_analytics_trend(analytics);
    println!();
    print_analytics_leaderboard(analytics);
    println!();
    print_analytics_failures(analytics);
    println!();
    print_analytics_tokens(analytics);
}

pub(crate) fn print_analytics_trend(analytics: &runtime::benchmarks::Analytics) {
    use nu_ansi_term::Color as C;
    if analytics.trend.is_empty() {
        println!("{}  no completed runs yet", style::dim("Score trend"));
        return;
    }
    println!("{}", style::paint_bold(C::Cyan, "Score trend"));
    for point in &analytics.trend {
        let pct = (point.score * 100.0).round() as u64;
        let label = point
            .label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&point.benchmark_id);
        let bar = "█".repeat((pct / 5).max(1) as usize);
        // Each point carries its run's uncertainty (bootstrap CI over cells +
        // per-cell sample count, populated by `analytics::aggregate`); render
        // it so a bare point never reads as a measurement.
        let uncertainty = match (point.ci_low, point.ci_high, point.samples) {
            (Some(lo), Some(hi), Some(n)) if n > 1 => {
                format!("· n={n} CI [{:.0}–{:.0}%]", lo * 100.0, hi * 100.0)
            }
            (_, _, Some(n)) if n <= 1 => "· n=1 no CI".to_string(),
            _ => String::new(),
        };
        // Definition version per point (F16): a trend crossing a version
        // boundary mixes non-comparable task sets — show the version so
        // definition drift never reads as model drift.
        let version = point
            .definition_version
            .map(|v| format!("v{v} "))
            .unwrap_or_default();
        println!(
            "  {} {} {} {} {}",
            style::paint(
                if pct >= 80 {
                    C::Green
                } else if pct >= 50 {
                    C::Yellow
                } else {
                    C::Red
                },
                &format!("{pct:>3}%")
            ),
            style::paint(C::DarkGray, &bar),
            style::paint_bold(C::White, label),
            style::dim(&format!(
                "· {}{} → {}",
                version,
                point.target_agent,
                short_id(&point.run_id)
            )),
            style::dim(&uncertainty),
        );
    }
}

pub(crate) fn print_analytics_leaderboard(analytics: &runtime::benchmarks::Analytics) {
    use nu_ansi_term::Color as C;
    if analytics.leaderboard.is_empty() {
        println!("{}  no scored task runs yet", style::dim("Leaderboard"));
        return;
    }
    println!("{}", style::paint_bold(C::Cyan, "Model leaderboard"));
    println!(
        "  {}",
        style::dim(
            "rank model                         avg-score   pass-rate (95% CI)    runs tasks avg-tokens"
        )
    );
    for (i, row) in analytics.leaderboard.iter().enumerate() {
        let rank = style::paint_bold(C::Yellow, &format!("{}.", i + 1));
        let pct = (row.avg_score * 100.0).round() as u64;
        let pass_pct = (row.pass_rate * 100.0).round() as u64;
        let ci_lo = (row.ci_low * 100.0).round() as u64;
        let ci_hi = (row.ci_high * 100.0).round() as u64;
        let model = if row.model.len() > 28 {
            format!("{}…", &row.model[..27])
        } else {
            row.model.clone()
        };
        println!(
            "  {:>4} {:<28} {:>9}% {:>9}% [{:>3}–{:<3}%] {:>4} {:>5} {:>14}",
            rank,
            style::paint_bold(C::White, &model),
            style::paint(
                if pct >= 80 {
                    C::Green
                } else if pct >= 50 {
                    C::Yellow
                } else {
                    C::Red
                },
                &format!("{pct}")
            ),
            style::paint(C::Green, &format!("{pass_pct}")),
            style::dim(&format!("{ci_lo}")),
            style::dim(&format!("{ci_hi}")),
            style::dim(&format!("{}", row.run_count)),
            style::dim(&format!("{}", row.task_count)),
            style::dim(&format!("{}", row.avg_tokens.round() as u64)),
        );
    }
}

pub(crate) fn print_analytics_failures(analytics: &runtime::benchmarks::Analytics) {
    use nu_ansi_term::Color as C;
    if analytics.failures.is_empty() {
        println!("{}  no failures recorded", style::dim("Failures"));
        return;
    }
    println!("{}", style::paint_bold(C::Cyan, "Failure categories"));
    let max_count = analytics
        .failures
        .iter()
        .map(|f| f.count)
        .max()
        .unwrap_or(1)
        .max(1);
    for slice in &analytics.failures {
        let bar_len = ((slice.count as f64 / max_count as f64) * 30.0).round() as usize;
        let bar = "█".repeat(bar_len.max(1));
        println!(
            "  {:<14} {} {}",
            style::paint_bold(C::Red, &slice.category),
            style::paint(C::DarkGray, &bar),
            style::dim(&format!("{} task(s)", slice.count)),
        );
    }
}

pub(crate) fn print_analytics_tokens(analytics: &runtime::benchmarks::Analytics) {
    use nu_ansi_term::Color as C;
    if analytics.tokens.is_empty() {
        println!("{}  no token usage recorded", style::dim("Tokens"));
        return;
    }
    println!("{}", style::paint_bold(C::Cyan, "Token usage per run"));
    let max_total = analytics
        .tokens
        .iter()
        .map(|t| t.total_tokens)
        .max()
        .unwrap_or(1)
        .max(1);
    for bar in &analytics.tokens {
        let bar_len = ((bar.total_tokens as f64 / max_total as f64) * 30.0).round() as usize;
        let glyph = "█".repeat(bar_len.max(1));
        let label = bar
            .label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&bar.benchmark_id);
        println!(
            "  {} {} ({} + {})",
            style::paint(C::Magenta, &glyph),
            style::paint_bold(C::White, &format!("{} tok", bar.total_tokens)),
            style::dim(&format!("{} prompt", bar.prompt_tokens)),
            style::dim(&format!("{} completion", bar.completion_tokens)),
        );
        println!(
            "       {} {}",
            style::dim(label),
            style::dim(&format!("→ {}", short_id(&bar.run_id))),
        );
    }
}
