//! Terminal styling + output helpers for the OxAgent CLI.
//!
//! All color output goes through [`paint`], which is a no-op when stdout is
//! not a TTY or when `NO_COLOR` is set, so piping `oxagent` output to a file or
//! another command never emits raw ANSI escapes.

use nu_ansi_term::{Color, Style};
use std::io::IsTerminal;
use std::time::Duration;

/// Whether colored output should be used. Honors `NO_COLOR` and a non-TTY stdout.
pub fn color_enabled() -> bool {
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    std::io::stdout().is_terminal()
}

/// Paint `text` with `color`, but only when stdout is a color-capable TTY.
pub fn paint(color: Color, text: &str) -> String {
    if color_enabled() {
        color.paint(text).to_string()
    } else {
        text.to_string()
    }
}

/// Paint `text` bold in `color`.
pub fn paint_bold(color: Color, text: &str) -> String {
    if color_enabled() {
        Style::new().fg(color).bold().paint(text).to_string()
    } else {
        text.to_string()
    }
}

/// Dim/grey text, for secondary metadata.
pub fn dim(text: &str) -> String {
    if color_enabled() {
        Color::DarkGray.paint(text).to_string()
    } else {
        text.to_string()
    }
}

/// Color for a run/task status string.
///
/// Run-level status describes completion; quality is colored separately via
/// `score_color`. `complete` (ran all cells) is green-neutral, `partial`
/// (interrupted) is amber, `failed`/`cancelled` are red.
pub(crate) fn status_color(status: &str) -> Color {
    match status {
        "complete" | "done" => Color::Green,
        "failed" | "cancelled" | "error" | "blocked" => Color::Red,
        // 'partial' = fewer cells ran than expected (interrupted); amber until
        // the per-score cell's score_color takes over for finer shading.
        "partial" | "running" | "in_progress" | "queued" | "planning" => Color::Yellow,
        _ => Color::DarkGray,
    }
}

/// Color a score in [0, 1]: green ≥ 0.8, amber ≥ 0.5, red otherwise.
pub fn score_color(score: f64) -> Color {
    if score >= 0.8 {
        Color::Green
    } else if score >= 0.5 {
        Color::Yellow
    } else {
        Color::Red
    }
}

/// A simple aligned column printer. Columns are left-padded to the max width
/// seen for that column so values line up regardless of ANSI escapes or
/// multibyte characters (width is measured by [`display_width`]).
pub struct Table {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    pub fn new(headers: &[&str]) -> Self {
        Self {
            headers: headers.iter().map(|h| (*h).to_string()).collect(),
            rows: Vec::new(),
        }
    }

    pub fn push_row(&mut self, cells: Vec<String>) {
        self.rows.push(cells);
    }

    /// Render the table to a single string (without a trailing newline).
    pub fn render(&self) -> String {
        let mut widths: Vec<usize> = self.headers.iter().map(|h| display_width(h)).collect();
        for row in &self.rows {
            for (i, cell) in row.iter().enumerate() {
                let w = display_width(cell);
                if i < widths.len() && w > widths[i] {
                    widths[i] = w;
                }
            }
        }
        let mut out = String::new();
        out.push_str(&format_row(&self.headers, &widths));
        out.push('\n');
        out.push_str(&dim(
            &"-".repeat(widths.iter().sum::<usize>() + widths.len() * 3 - 1)
        ));
        out.push('\n');
        for row in &self.rows {
            out.push_str(&format_row(row, &widths));
            out.push('\n');
        }
        out
    }
}

fn format_row(cells: &[String], widths: &[usize]) -> String {
    cells
        .iter()
        .enumerate()
        .map(|(i, cell)| {
            let pad = widths.get(i).copied().unwrap_or(0);
            pad_to_width(cell, pad)
        })
        .collect::<Vec<_>>()
        .join("  ")
}

/// Display width of a string, ignoring ANSI escape sequences and counting
/// wide characters (approximate: counts each non-control char's width via the
/// unicode-width crate if present, else char count). We avoid pulling
/// unicode-width by using a char-based heuristic; benchmark/task IDs and names
/// are overwhelmingly ASCII so this is sufficient and keeps the dep set small.
pub fn display_width(s: &str) -> usize {
    strip_ansi(s).chars().count()
}

/// Pad `s` with trailing spaces so its display width equals `width`.
pub fn pad_to_width(s: &str, width: usize) -> String {
    let current = display_width(s);
    if current >= width {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(width - current))
    }
}

/// Remove ANSI escape sequences from a string.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            // Consume the rest of the CSI sequence: '[' ... letter
            chars.next(); // consume '['
            for inner in chars.by_ref() {
                if inner.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Human-friendly duration for ETAs/elapsed, e.g. "2m 14s", "48s", "1h 03m".
pub(crate) fn human_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs < 60 {
        return format!("{secs}s");
    }
    let mins = secs / 60;
    let rem_secs = secs % 60;
    if mins < 60 {
        return format!("{mins}m {:02}s", rem_secs);
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    format!("{hours}h {:02}m", rem_mins)
}

/// Estimate remaining time from completed task durations.
/// Returns `None` when there is no data to estimate from.
pub(crate) fn estimate_remaining(
    completed_durations_ms: &[i64],
    total_tasks: u64,
    scored: u64,
) -> Option<Duration> {
    if completed_durations_ms.is_empty() || total_tasks == 0 {
        return None;
    }
    let remaining = total_tasks.saturating_sub(scored);
    if remaining == 0 {
        return Some(Duration::ZERO);
    }
    let avg_ms = completed_durations_ms
        .iter()
        .filter(|d| **d > 0)
        .sum::<i64>() as f64
        / completed_durations_ms
            .iter()
            .filter(|d| **d > 0)
            .count()
            .max(1) as f64;
    if avg_ms <= 0.0 {
        return None;
    }
    Some(Duration::from_millis((avg_ms * remaining as f64) as u64))
}

/// Extract a human-friendly error message from a raw HTTP response body.
///
/// Gateway errors are usually JSON like `{"error":"…"}` or `{"message":"…"}`;
/// some return a large HTML trace. This surfaces the structured message when
/// present and otherwise truncates the body to `max_body` chars so the user
/// isn't flooded with a multi-KB page.
pub fn friendly_http_error(status: reqwest::StatusCode, body: &str, max_body: usize) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
        for key in ["error", "message", "detail"] {
            if let Some(msg) = value.get(key).and_then(|v| v.as_str()) {
                if !msg.trim().is_empty() {
                    return format!("{status} {msg}");
                }
            }
        }
        // Structured but unknown shape — show the JSON compactly.
        let compact = serde_json::to_string(&value).unwrap_or_else(|_| body.to_string());
        let truncated = truncate(&compact, max_body);
        return format!("{status} {truncated}");
    }
    if body.trim().is_empty() {
        return format!("{status}");
    }
    format!("{} {}", status, truncate(body.trim(), max_body))
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(12)).collect();
        t.push_str("… (truncated)");
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_duration_formats() {
        assert_eq!(human_duration(Duration::from_secs(0)), "0s");
        assert_eq!(human_duration(Duration::from_secs(48)), "48s");
        assert_eq!(human_duration(Duration::from_secs(134)), "2m 14s");
        assert_eq!(human_duration(Duration::from_secs(3750)), "1h 02m");
    }

    #[test]
    fn estimate_remaining_uses_average() {
        // avg of [1000, 3000] = 2000ms; 10 total, 2 scored → 8 remaining → 16s
        let eta = estimate_remaining(&[1000, 3000], 10, 2).unwrap();
        assert_eq!(eta, Duration::from_secs(16));
    }

    #[test]
    fn estimate_remaining_none_without_data() {
        assert!(estimate_remaining(&[], 10, 0).is_none());
        assert!(estimate_remaining(&[1000], 0, 0).is_none());
    }

    #[test]
    fn estimate_remaining_zero_when_done() {
        let eta = estimate_remaining(&[1000], 5, 5).unwrap();
        assert_eq!(eta, Duration::ZERO);
    }

    #[test]
    fn friendly_error_extracts_json_message() {
        let status = reqwest::StatusCode::NOT_FOUND;
        let body = r#"{"error":"Benchmark run abc not found"}"#;
        assert_eq!(
            friendly_http_error(status, body, 500),
            "404 Not Found Benchmark run abc not found"
        );
    }

    #[test]
    fn friendly_error_truncates_long_html() {
        let status = reqwest::StatusCode::INTERNAL_SERVER_ERROR;
        let body = "<html>".to_string() + &"x".repeat(2000) + "</html>";
        let msg = friendly_http_error(status, &body, 500);
        assert!(msg.contains("truncated"));
        assert!(msg.chars().count() < body.len());
    }

    #[test]
    fn friendly_error_handles_empty_body() {
        assert_eq!(
            friendly_http_error(reqwest::StatusCode::BAD_GATEWAY, "", 500),
            "502 Bad Gateway"
        );
    }

    #[test]
    fn display_width_ignores_ansi() {
        let colored = paint(Color::Red, "hello");
        assert_eq!(display_width(&colored), 5);
    }

    #[test]
    fn table_renders_aligned_columns() {
        let mut t = Table::new(&["RUN", "STATUS"]);
        t.push_row(vec![paint(Color::Green, "ab"), "passed".to_string()]);
        t.push_row(vec!["longid".to_string(), paint(Color::Red, "failed")]);
        let rendered = t.render();
        // Both status cells should start at the same column index.
        let first = rendered.lines().nth(2).unwrap();
        let second = rendered.lines().nth(3).unwrap();
        let first_status_col = first.find("passed").unwrap();
        let second_status_col = strip_ansi(second).find("failed").unwrap();
        assert_eq!(first_status_col, second_status_col);
    }
}
