//! Renderer for `oxagent usage` — the CLI sibling of the desktop usage panel.
//! Reads the `GET /api/v1/usage-stats` payload and prints: header totals per
//! surface with the coverage-honest cache rate, per-model tables, and (with
//! `--heat`) an ASCII daily-activity calendar. All JSON access is defensive
//! (`serde_json::Value`) to mirror the other session-view renderers.

use std::fmt::Write as _;

use super::style;

/// Coverage-honest rate: basis points → "98.7%", absent → "n/a" (a provider
/// that reports no breakdown must never read as 0%).
fn cache_rate(value: &serde_json::Value) -> String {
    match value.get("cache_hit_rate_bps").and_then(|v| v.as_f64()) {
        Some(bps) => format!("{:.1}%", bps / 100.0),
        None => "n/a".to_string(),
    }
}

fn u64_field(value: &serde_json::Value, key: &str) -> u64 {
    value.get(key).and_then(|v| v.as_u64()).unwrap_or(0)
}

/// The surface spend line: a priced floor with its unknown remainder
/// quantified, or "unknown" when nothing resolved a price. A payload that
/// predates the cost fields renders no line at all — absence is not zero.
fn cost_line(value: &serde_json::Value) -> Option<String> {
    let total = u64_field(value, "total_tokens");
    let cost = value.get("estimated_cost_usd")?.as_f64()?;
    let unpriced = u64_field(value, "unpriced_tokens");
    if total == 0 {
        return None;
    }
    Some(match (cost, unpriced) {
        (cost, 0) => format!("Cost: ${cost:.4}"),
        (cost, n) if cost > 0.0 => format!("Cost: ${cost:.4} priced (+{n} unpriced tokens)"),
        (_, n) => format!("Cost: unknown ({n} unpriced tokens)"),
    })
}

/// Per-model spend cell: the row's resolved-price estimate, or "unknown" —
/// an unpriced model is never drawn as free.
fn model_cost(value: &serde_json::Value) -> String {
    match value.get("estimated_cost_usd").and_then(|v| v.as_f64()) {
        Some(cost) => format!("${cost:.4}"),
        None => "unknown".to_string(),
    }
}

/// Render the usage-stats payload into a string (the test seam; `print_usage`
/// prints it). Mirrors the desktop usage panel's wording.
pub(crate) fn render_usage(value: &serde_json::Value, heat: bool) -> String {
    let mut out = String::new();
    render_usage_into(&mut out, value, heat);
    out
}

pub(crate) fn print_usage(value: &serde_json::Value, heat: bool) {
    print!("{}", render_usage(value, heat));
}

fn render_usage_into(out: &mut String, value: &serde_json::Value, heat: bool) {
    let no_data = serde_json::Value::Null;
    let interactive = value.get("interactive").unwrap_or(&no_data);
    let benchmark = value.get("benchmark").unwrap_or(&no_data);

    let window = match (
        value.get("since").and_then(|v| v.as_str()),
        value.get("until").and_then(|v| v.as_str()),
    ) {
        (Some(since), Some(until)) => format!(" ({since} → {until})"),
        (Some(since), None) => format!(" (since {since})"),
        (None, Some(until)) => format!(" (until {until})"),
        (None, None) => String::new(),
    };
    let _ = writeln!(out, "Usage{window}:");
    print_surface(out, "Interactive", interactive);
    print_surface(out, "Benchmark", benchmark);

    print_model_table(out, "Interactive by model", interactive, "Runs");
    print_model_table(out, "Benchmark by model", benchmark, "Cells");

    if heat {
        print_heat_calendar_into(out, value.get("days").and_then(|v| v.as_array()));
    }
}

/// One surface's totals line. The benchmark `run_count` counts task cells,
/// not benchmark runs — the same disclosure the desktop panel makes.
fn print_surface(out: &mut String, label: &str, surface: &serde_json::Value) {
    if surface.is_null() {
        let _ = writeln!(out, "  {label}: no data");
        return;
    }
    let runs = u64_field(surface, "run_count");
    let prompt = u64_field(surface, "prompt_tokens");
    let completion = u64_field(surface, "completion_tokens");
    let total = u64_field(surface, "total_tokens");
    let cached = u64_field(surface, "cached_tokens");
    let writes = u64_field(surface, "cache_write_tokens");
    let misses = u64_field(surface, "cache_miss_tokens");
    let coverage = u64_field(surface, "cache_reported_calls");
    let rate = cache_rate(surface);
    let unit = if label == "Benchmark" {
        "task cell(s)"
    } else {
        "run(s)"
    };
    let _ = writeln!(
        out,
        "  {label}: {runs} {unit} · {prompt} prompt + {completion} completion tokens ({total} total) · cache {rate} hit rate"
    );
    if let Some(line) = cost_line(surface) {
        let _ = writeln!(out, "    {line}");
    }
    if coverage > 0 || cached > 0 || writes > 0 || misses > 0 {
        let _ = writeln!(out, "    Cache: {cached} hit + {writes} write + {misses} miss tokens · {coverage} call(s) reported");
    }
    if let Some(statuses) = surface.get("runs_by_status").and_then(|v| v.as_object()) {
        let parts: Vec<String> = statuses
            .iter()
            .filter_map(|(status, count)| count.as_u64().map(|c| format!("{c} {status}")))
            .collect();
        if !parts.is_empty() {
            let _ = writeln!(out, "    Runs by status: {}", parts.join(", "));
        }
    }
}

/// One per-model table. Rows arrive sorted by total tokens from the backend.
fn print_model_table(out: &mut String, title: &str, surface: &serde_json::Value, runs_label: &str) {
    let _ = writeln!(out, "{title}:");
    let Some(models) = surface.get("models").and_then(|v| v.as_array()) else {
        let _ = writeln!(out, "  (no data)");
        return;
    };
    if models.is_empty() {
        let _ = writeln!(out, "  (no spend recorded yet)");
        return;
    }
    let _ = writeln!(
        out,
        "  {:<28} {:>8} {:>12} {:>12} {:>12} {:>12} {:>8} {:>10}",
        "Model", runs_label, "Prompt", "Completion", "Total", "Cached", "Hit", "Cost"
    );
    for model in models {
        let name = model.get("model").and_then(|v| v.as_str()).unwrap_or("?");
        let _ = writeln!(
            out,
            "  {:<28} {:>8} {:>12} {:>12} {:>12} {:>12} {:>8} {:>10}",
            style::dim(name),
            u64_field(model, "run_count"),
            u64_field(model, "prompt_tokens"),
            u64_field(model, "completion_tokens"),
            u64_field(model, "total_tokens"),
            u64_field(model, "cached_tokens"),
            cache_rate(model),
            model_cost(model),
        );
    }
}

/// Days-from-civil (Howard Hinnant's algorithm) — days since 1970-01-01 for a
/// proleptic-Gregorian civil date. `date` is `YYYY-MM-DD` (the server's UTC
/// day keys); invalid shapes return `None` and the day is skipped.
fn day_index(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// The `--heat` ASCII calendar: week columns (rows Mon..Sun), one character
/// per day, intensity by combined tokens over the busiest day in the window —
/// the GitHub contribution graph, terminal edition. Column position derives
/// from real weekday math, so idle weeks keep their (blank) columns.
fn print_heat_calendar_into(out: &mut String, days: Option<&Vec<serde_json::Value>>) {
    const LEVELS: [char; 5] = ['·', '░', '▒', '▓', '█'];

    let Some(days) = days else { return };
    // (day_index, weekday Mon=0..Sun=6, tokens) per active day, oldest first
    // (the backend returns the series ascending).
    let parsed: Vec<(i64, usize, u64)> = days
        .iter()
        .filter_map(|day| {
            let date = day.get("date").and_then(|v| v.as_str())?;
            let z = day_index(date)?;
            let tokens = u64_field(day, "interactive_tokens") + u64_field(day, "benchmark_tokens");
            // 1970-01-01 was a Thursday; Monday=0 → weekday = (z + 3) % 7.
            Some((z, ((z + 3).rem_euclid(7)) as usize, tokens))
        })
        .collect();
    if parsed.is_empty() {
        let _ = writeln!(out, "Daily activity: (no usage recorded yet)");
        return;
    }
    let max = parsed.iter().map(|(_, _, t)| *t).max().unwrap_or(0);
    let level = |tokens: u64| -> usize {
        if tokens == 0 || max == 0 {
            0
        } else {
            ((tokens as f64 / max as f64) * 4.0).ceil().clamp(1.0, 4.0) as usize
        }
    };
    // Grid anchored on the Monday of the first active day's week. Every cell
    // renders (idle '·' when no activity) — leading/trailing dead cells stay
    // visible so the weeks read as whole weeks, GitHub-calendar style.
    let first_monday = parsed[0].0 - parsed[0].1 as i64;
    let last_offset = (parsed[parsed.len() - 1].0 - first_monday).max(0) as usize;
    let columns = last_offset / 7 + 1;
    let mut grid = vec![[0u64; 7]; columns];
    for (z, dow, tokens) in &parsed {
        let column = ((z - first_monday).max(0) as usize) / 7;
        grid[column][*dow] = *tokens;
    }

    let _ = writeln!(
        out,
        "Daily activity (UTC days, oldest → newest, Mon top row; ·░▒▓█ = idle → busiest):"
    );
    for row in 0..7 {
        let _ = write!(out, "  ");
        for column in &grid {
            let _ = write!(out, "{}", LEVELS[level(column[row])]);
        }
        let _ = writeln!(out);
    }
    let _ = writeln!(out);
}

#[cfg(test)]
mod tests {
    use super::{cost_line, model_cost, render_usage};

    fn surface_json(extra: &str) -> serde_json::Value {
        serde_json::from_str(&format!("{{\"run_count\":1,\"total_tokens\":1000{extra}}}")).unwrap()
    }

    #[test]
    fn cost_line_renders_floor_unknown_and_absent_honestly() {
        assert_eq!(
            cost_line(&surface_json(
                ",\"estimated_cost_usd\":1.5,\"unpriced_tokens\":0"
            ))
            .unwrap(),
            "Cost: $1.5000"
        );
        assert_eq!(
            cost_line(&surface_json(
                ",\"estimated_cost_usd\":0.25,\"unpriced_tokens\":900"
            ))
            .unwrap(),
            "Cost: $0.2500 priced (+900 unpriced tokens)"
        );
        assert_eq!(
            cost_line(&surface_json(
                ",\"estimated_cost_usd\":0,\"unpriced_tokens\":1000"
            ))
            .unwrap(),
            "Cost: unknown (1000 unpriced tokens)"
        );
        // A payload predating the cost fields renders no line at all.
        assert!(cost_line(&surface_json("")).is_none());
        // No tokens -> no spend claim either way.
        let empty: serde_json::Value = serde_json::from_str(
            "{\"estimated_cost_usd\":0,\"unpriced_tokens\":0,\"total_tokens\":0}",
        )
        .unwrap();
        assert!(cost_line(&empty).is_none());
    }

    #[test]
    fn model_cost_never_draws_an_unpriced_model_as_free() {
        let priced: serde_json::Value =
            serde_json::from_str("{\"estimated_cost_usd\":0.12345}").unwrap();
        assert_eq!(model_cost(&priced), "$0.1235");
        let unpriced: serde_json::Value =
            serde_json::from_str("{\"estimated_cost_usd\":null}").unwrap();
        assert_eq!(model_cost(&unpriced), "unknown");
        let legacy: serde_json::Value = serde_json::from_str("{}").unwrap();
        assert_eq!(model_cost(&legacy), "unknown");
    }

    #[test]
    fn render_usage_prints_the_cost_line_under_each_surface() {
        let value: serde_json::Value = serde_json::from_str(
            "{\"since\":null,\"until\":null,
              \"interactive\":{\"run_count\":1,\"total_tokens\":1000,
                \"estimated_cost_usd\":2.5,\"unpriced_tokens\":0,
                \"cache_hit_rate_bps\":null,\"models\":[]},
              \"benchmark\":{\"run_count\":0,\"total_tokens\":0,
                \"estimated_cost_usd\":0,\"unpriced_tokens\":0,\"models\":[]},
              \"days\":[]}",
        )
        .unwrap();
        let out = render_usage(&value, false);
        assert!(out.contains("Cost: $2.5000"), "render missing cost:\n{out}");
        // Benchmark has no tokens — no spend line, never a misleading $0.
        assert!(!out.contains("Benchmark: 0 task cell") || !out.contains("Cost: $0.0000"));
    }
}
