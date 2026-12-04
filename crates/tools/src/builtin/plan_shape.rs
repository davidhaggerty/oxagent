//! The mechanism behind both plan tools — `todo` and `update_plan`.
//!
//! Two wire shapes are real and both are in use: `{todos:[{title,status}]}` with
//! `done`, and `{plan:[{step,status}]}` with `completed`. What is *not*
//! different is anything behind them: one bounded list, the same per-row
//! validation, the same rendered summary, and the same `data["todos"]` payload
//! the runner persists to `oxagent.todos` session metadata. That mechanism
//! lives here exactly once.
//!
//! The vocabulary the two shapes force — what a row is called, which status
//! spellings the refusal advertises, what the summary headline says — stays a
//! [`PlanDialect`], declared next to the tool that speaks it. A copy of the
//! mechanism is invisible until it drifts: a row limit raised in one tool, a
//! glyph changed in the other, and nothing fails until a model hits it.

use super::*;

/// Maximum rows either tool accepts. Past this the model is over-decomposing;
/// a focused list is more useful than a sprawling one, and the session-metadata
/// payload stays bounded.
pub(crate) const MAX_PLAN_ROWS: usize = 30;

/// How one plan tool names its rows and summarises them. The wire shape, the
/// accepted status spellings, and the status→internal mapping stay in the tool;
/// this carries only the words.
pub(crate) struct PlanDialect {
    /// Tool name — the error prefix and the `ToolResult`'s own name.
    pub tool: &'static str,
    /// One row, for refusals: `item` / `step`.
    pub row: &'static str,
    /// Many rows, for refusals and the row limit: `items` / `steps`.
    pub rows: &'static str,
    /// The row's text field, named as the wire shape names it: `title` / `step`.
    pub field: &'static str,
    /// The status spellings this tool accepts, quoted for the refusal.
    pub status_help: &'static str,
    /// Summary headline: `Updated progress` / `Updated plan`.
    pub headline: &'static str,
    /// What a finished row is called in the summary: `done` / `completed`.
    pub done: &'static str,
}

/// One row as the tool parsed it, before validation. `status` is still the raw
/// wire value: refusals quote what the model actually sent, not its mapping.
pub(crate) struct RawPlanRow {
    pub text: String,
    pub status: String,
    pub note: Option<String>,
}

pub(crate) fn default_status() -> String {
    "pending".to_string()
}

/// Validate a plan write and build its result: the row limit, the per-row
/// checks, the rendered summary, and the `data["todos"]` payload the runner's
/// persistence bridge stores.
///
/// `map_status` translates the tool's own vocabulary to the internal one and
/// gets a trimmed, lowercased value; the raw value is what the refusal quotes.
pub(crate) fn write_plan(
    dialect: &PlanDialect,
    rows: Vec<RawPlanRow>,
    map_status: fn(&str) -> &str,
) -> Result<ToolResult> {
    if rows.len() > MAX_PLAN_ROWS {
        return Err(Error::Tool(format!(
            "{}: too many {} ({}); the maximum is {}. Consolidate or remove finished {} older \
             than the current one.",
            dialect.tool,
            dialect.rows,
            rows.len(),
            MAX_PLAN_ROWS,
            dialect.rows
        )));
    }

    // A bad status or empty row is a hard error, so the model gets clear
    // feedback and retries rather than silently storing garbage the session
    // brief would then re-inject every turn.
    let mut items: Vec<shared::types::TodoItem> = Vec::with_capacity(rows.len());
    for (i, row) in rows.into_iter().enumerate() {
        let title = row.text.trim().to_string();
        if title.is_empty() {
            return Err(Error::Tool(format!(
                "{}: {} {i} has an empty {field}; every {} needs a non-empty {field}",
                dialect.tool,
                dialect.row,
                dialect.row,
                field = dialect.field
            )));
        }
        let raw_status = row.status.trim().to_lowercase();
        let status = map_status(&raw_status);
        if !matches!(status, "pending" | "in_progress" | "done") {
            return Err(Error::Tool(format!(
                "{}: {} {i} ('{title}') has invalid status '{raw_status}'; must be {}",
                dialect.tool, dialect.row, dialect.status_help
            )));
        }
        let note = row
            .note
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty());
        items.push(shared::types::TodoItem {
            title,
            status: status.to_string(),
            note,
        });
    }

    let done = items.iter().filter(|t| t.status == "done").count();
    let in_progress = items.iter().filter(|t| t.status == "in_progress").count();
    let pending = items.iter().filter(|t| t.status == "pending").count();
    let output = format!(
        "{} — {done} {}, {in_progress} in progress, {pending} pending:\n{}",
        dialect.headline,
        dialect.done,
        items
            .iter()
            .map(|t| {
                let glyph = match t.status.as_str() {
                    "done" => "[x]",
                    "in_progress" => "[~]",
                    _ => "[ ]",
                };
                match &t.note {
                    Some(note) => format!("  {glyph} {} ({note})", t.title),
                    None => format!("  {glyph} {}", t.title),
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(ToolResult {
        tool_name: dialect.tool.to_string(),
        output,
        data: Some(serde_json::json!({ "todos": items })),
        error: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODO: PlanDialect = PlanDialect {
        tool: "todo",
        row: "item",
        rows: "items",
        field: "title",
        status_help: "'pending', 'in_progress', or 'done'",
        headline: "Updated progress",
        done: "done",
    };

    const PLAN: PlanDialect = PlanDialect {
        tool: "update_plan",
        row: "step",
        rows: "steps",
        field: "step",
        status_help: "'pending', 'in_progress', or 'completed'",
        headline: "Updated plan",
        done: "completed",
    };

    fn row(text: &str, status: &str, note: Option<&str>) -> RawPlanRow {
        RawPlanRow {
            text: text.to_string(),
            status: status.to_string(),
            note: note.map(str::to_string),
        }
    }

    /// The point of the shared mechanism: the row limit is one number, so it
    /// cannot be raised for one tool and left behind for the other. The bound is
    /// pinned literally: a test that derives it from the constant it guards
    /// cannot notice the constant moving.
    #[test]
    fn one_row_limit_covers_both_dialects() {
        assert_eq!(MAX_PLAN_ROWS, 30, "the advertised row limit");
        for dialect in [&TODO, &PLAN] {
            let at_limit: Vec<_> = (0..30)
                .map(|i| row(&format!("row {i}"), "pending", None))
                .collect();
            let accepted = write_plan(dialect, at_limit, |status| status).unwrap();
            assert_eq!(
                accepted.data.unwrap()["todos"].as_array().unwrap().len(),
                30
            );

            let over: Vec<_> = (0..31)
                .map(|i| row(&format!("row {i}"), "pending", None))
                .collect();
            let err = write_plan(dialect, over, |status| status).unwrap_err();
            let message = err.to_string();
            assert!(message.contains(dialect.tool), "{message}");
            assert!(message.contains(dialect.rows), "{message}");
            assert!(
                message.contains("the maximum is 30"),
                "the refusal names the limit: {message}"
            );
        }
    }

    /// Both tools render through one renderer, so equivalent input differs only
    /// by the words the dialect declares.
    #[test]
    fn both_dialects_share_one_renderer() {
        let rows = || {
            vec![
                row("Write auth client", "done", None),
                row(
                    "Add retry logic",
                    "in_progress",
                    Some(" exploring backoff "),
                ),
                row("Write tests", "pending", Some("   ")),
            ]
        };
        let todo = write_plan(&TODO, rows(), |status| status).unwrap();
        let plan = write_plan(&PLAN, rows(), |s| match s {
            "completed" => "done",
            other => other,
        })
        .unwrap();

        assert_eq!(
            todo.output,
            "Updated progress — 1 done, 1 in progress, 1 pending:\n  \
             [x] Write auth client\n  [~] Add retry logic (exploring backoff)\n  \
             [ ] Write tests"
        );
        assert_eq!(
            plan.output,
            "Updated plan — 1 completed, 1 in progress, 1 pending:\n  \
             [x] Write auth client\n  [~] Add retry logic (exploring backoff)\n  \
             [ ] Write tests"
        );
        // The row bodies are the renderer's, not the dialect's: identical.
        let body = |s: &str| s.split_once(":\n").unwrap().1.to_string();
        assert_eq!(body(&todo.output), body(&plan.output));
        // Both hand the runner the same internal shape.
        assert_eq!(todo.data, plan.data);
    }

    #[test]
    fn refusals_quote_the_raw_status_and_the_dialect_set() {
        let err = write_plan(&PLAN, vec![row("bad", " Finished ", None)], |s| match s {
            "completed" => "done",
            other => other,
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains("invalid status 'finished'"), "{err}");
        assert!(err.contains("'completed'"), "{err}");
        assert!(
            !err.contains("'done',"),
            "advertises only its own set: {err}"
        );

        let err = write_plan(&TODO, vec![row("   ", "pending", None)], |status| status)
            .unwrap_err()
            .to_string();
        assert!(
            err.ends_with("todo: item 0 has an empty title; every item needs a non-empty title"),
            "{err}"
        );
    }

    #[test]
    fn empty_list_renders_a_zero_summary() {
        let result = write_plan(&TODO, Vec::new(), |status| status).unwrap();
        assert_eq!(
            result.output,
            "Updated progress — 0 done, 0 in progress, 0 pending:\n"
        );
        assert_eq!(result.data.unwrap()["todos"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn status_defaults_to_pending_when_the_tool_omits_it() {
        assert_eq!(default_status(), "pending");
    }
}
