//! Session work-state views: message feedback, inbox, schedules, the
//! markdown session export, system prompt, briefing, tasks, and guidance
//! prints plus the private text renderers the tests exercise directly.

pub(crate) fn print_session_feedback(session: &str, value: &serde_json::Value) {
    println!("{}", session_feedback_text(session, value));
}

/// The rendered feedback listing (newest first, one line per entry) as a
/// string — separated so the test can assert without capturing stdout.
pub(crate) fn session_feedback_text(session: &str, value: &serde_json::Value) -> String {
    let Some(feedback) = value.get("feedback").and_then(|v| v.as_array()) else {
        return format!("No feedback in session {session} yet.");
    };
    if feedback.is_empty() {
        return format!("No feedback in session {session} yet.");
    }
    let mut lines = vec![format!("Feedback for session {session} (newest first):")];
    for (index, entry) in feedback.iter().enumerate() {
        let text = entry
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("?")
            .replace('\n', " ");
        let created = entry
            .get("created_at")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        lines.push(format!("  {} · {created} · {text}", index + 1));
    }
    lines.join("\n")
}

/// Render the work-state `inbox` array (GET /api/v1/sessions/:id/work) — the
/// CLI sibling of the desktop Inbox modal. Pending items
/// list with their state + message + created time; processed ones are muted.
pub(crate) fn print_session_inbox(session: &str, value: &serde_json::Value) {
    print!("{}", inbox_text(session, value));
}

/// The inbox listing as a string — separated so the test can assert without
/// capturing stdout.
pub(crate) fn inbox_text(session: &str, value: &serde_json::Value) -> String {
    let work = value
        .get("work")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let items = work.get("inbox").and_then(|v| v.as_array());
    let mut lines = vec![format!("Inbox for session {session}:")];
    let Some(items) = items else {
        lines.push("  (no inbox in this session's work state)".to_string());
        return lines.join("\n");
    };
    if items.is_empty() {
        lines.push("  (empty)".to_string());
        return lines.join("\n");
    }
    for item in items {
        let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("?");
        let message = item.get("message").and_then(|v| v.as_str()).unwrap_or("?");
        let status = item.get("status").and_then(|v| v.as_str()).unwrap_or("?");
        let created = item
            .get("created_at")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        lines.push(format!("  [{status}] {message}  ({id} @ {created})"));
    }
    lines.join("\n")
}

/// Render the inbox-dismiss response (DELETE /api/v1/sessions/:id/inbox/:item_id),
/// which carries the remaining inbox so one listing shows the dismissal.
pub(crate) fn print_session_inbox_dismissed(session: &str, value: &serde_json::Value) {
    print!("{}", inbox_dismissed_text(session, value));
}

/// The dismiss listing as a string — separated so the test can assert.
pub(crate) fn inbox_dismissed_text(session: &str, value: &serde_json::Value) -> String {
    let item_id = value.get("item_id").and_then(|v| v.as_str()).unwrap_or("?");
    let remaining = value
        .get("inbox")
        .and_then(|v| v.as_array())
        .map(|items| items.len())
        .unwrap_or(0);
    let mut text =
        format!("Dismissed inbox item {item_id} from session {session} ({remaining} remaining):\n");
    let inbox_value = serde_json::json!({ "work": { "inbox": value.get("inbox") } });
    text.push_str(&inbox_text(session, &inbox_value));
    text
}

/// Render the `GET /api/v1/sessions/:id/schedules` payload (the desktop
/// Scheduled Tasks modal's CLI sibling): one line per
/// schedule with enabled state, title, cron, delivery, and next run.
pub(crate) fn print_session_schedules(session: &str, value: &serde_json::Value) {
    print!("{}", schedules_text(session, value));
}

/// The schedule listing as a string — separated so the test can assert
/// without capturing stdout.
pub(crate) fn schedules_text(session: &str, value: &serde_json::Value) -> String {
    let schedules = value.get("schedules").and_then(|v| v.as_array());
    let mut lines = vec![format!("Schedules for session {session}:")];
    let Some(schedules) = schedules else {
        lines.push("  (no schedules in this session's work state)".to_string());
        return lines.join("\n");
    };
    if schedules.is_empty() {
        lines.push("  (none)".to_string());
        return lines.join("\n");
    }
    for schedule in schedules {
        let id = schedule.get("id").and_then(|v| v.as_str()).unwrap_or("?");
        let title = schedule
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let cron = schedule
            .get("schedule")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let delivery = schedule
            .get("delivery")
            .and_then(|v| v.as_str())
            .unwrap_or("task");
        let delivery_label = if delivery == "inbox" {
            "inbox message"
        } else {
            "checklist item"
        };
        let enabled = schedule
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let state = if enabled { "enabled" } else { "disabled" };
        let next = schedule
            .get("next_run_at")
            .and_then(|v| v.as_str())
            .map(|when| format!(", next {when}"))
            .unwrap_or_default();
        lines.push(format!(
            "  [{state}] {title} — {cron} ({delivery_label}{next}) [{id}]"
        ));
    }
    lines.join("\n")
}

/// Render the session-export payload as a Markdown transcript (the CLI
/// sibling of the desktop "Export Thread as Markdown…" item): title, export
/// line, one section per message with the content fenced verbatim, tool
/// messages as blockquotes. Pure over the JSON payload so it is testable
/// without a gateway round trip.
pub(crate) fn export_markdown(value: &serde_json::Value) -> String {
    let session = value.get("session");
    let title = session
        .and_then(|s| s.get("title"))
        .and_then(|t| t.as_str())
        .unwrap_or("Session");
    let exported = value
        .get("exported_at")
        .and_then(|t| t.as_str())
        .unwrap_or("?");
    let messages = value.get("messages").and_then(|m| m.as_array());
    let mut lines = vec![format!("# {}", title.replace('\n', " "))];
    lines.push(format!(
        "_Exported {exported} · {} messages_",
        messages.map(|m| m.len()).unwrap_or(0)
    ));
    lines.push(String::new());
    let Some(messages) = messages else {
        return lines.join("\n");
    };
    // Feedback appendix: the operator's annotations ride the export (card 53)
    // so a shared transcript keeps its ratings and /feedback notes.
    let message_feedback = value.get("message_feedback").and_then(|v| v.as_array());
    let session_feedback = value.get("session_feedback").and_then(|v| v.as_array());
    for message in messages {
        let role = message
            .get("role")
            .and_then(|r| r.as_str())
            .unwrap_or("message");
        let when = message
            .get("timestamp")
            .and_then(|t| t.as_str())
            .map(|stamp| format!(" — {stamp}"))
            .unwrap_or_default();
        if role == "tool" {
            let tool_name = message
                .get("tool_results")
                .and_then(|r| r.as_array())
                .and_then(|results| results.first())
                .and_then(|r| r.get("tool_name"))
                .and_then(|n| n.as_str())
                .unwrap_or("tool");
            let content = message
                .get("content")
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let body = if content.is_empty() {
                String::new()
            } else {
                format!(
                    "\n{}\n",
                    content
                        .split('\n')
                        .map(|l| format!("> {l}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            };
            lines.push(format!("> **{tool_name}**{body}"));
            lines.push(String::new());
            continue;
        }
        lines.push(format!("### {role}{when}"));
        let content = message
            .get("content")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        lines.push(if content.is_empty() {
            "_(no text)_".to_string()
        } else {
            format!("```\n{}\n```", content.replace("```", "\\`\\`\\`"))
        });
        lines.push(String::new());
    }
    let mut feedback_lines = Vec::new();
    if let Some(session_feedback) = session_feedback {
        for entry in session_feedback {
            if let Some(text) = entry.get("text").and_then(|t| t.as_str()) {
                feedback_lines.push(format!("- {text}"));
            }
        }
    }
    if let Some(message_feedback) = message_feedback {
        for rating in message_feedback {
            let label = if rating.get("rating").and_then(|r| r.as_str()) == Some("positive") {
                "👍"
            } else {
                "👎"
            };
            let message_id = rating
                .get("message_id")
                .and_then(|m| m.as_i64())
                .unwrap_or(0);
            let note = rating
                .get("note")
                .and_then(|n| n.as_str())
                .filter(|n| !n.is_empty())
                .map(|n| format!(" — {n}"))
                .unwrap_or_default();
            feedback_lines.push(format!("- {label} message {message_id}{note}"));
        }
    }
    if !feedback_lines.is_empty() {
        lines.push(String::new());
        lines.push("## Feedback".to_string());
        lines.extend(feedback_lines);
    }
    lines.join("\n")
}

/// Render the session system-prompt override read/write response — the CLI
/// sibling of the desktop System Prompt modal. Bare
/// reads state the current override (or its absence); writes acknowledge.
pub(crate) fn print_session_system_prompt(
    session: &str,
    cleared: bool,
    set_text: Option<&str>,
    value: &serde_json::Value,
) {
    print!(
        "{}",
        session_system_prompt_text(session, cleared, set_text, value)
    );
}

/// The override read/write rendering as a string — separated so the test can
/// assert without capturing stdout.
pub(crate) fn session_system_prompt_text(
    session: &str,
    cleared: bool,
    set_text: Option<&str>,
    value: &serde_json::Value,
) -> String {
    let current = value
        .get("system_prompt")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty());
    if cleared {
        format!("System prompt override cleared for session {session}.")
    } else if let Some(text) = set_text {
        format!(
            "System prompt override set for session {session} ({} chars):\n{text}",
            text.chars().count()
        )
    } else {
        match current {
            Some(prompt) => format!("System prompt override for session {session}:\n{prompt}"),
            None => format!(
                "No system-prompt override for session {session} — the agent's configured prompt applies."
            ),
        }
    }
}

/// Render the session briefing (GET /api/v1/sessions/:id/briefing) — the
/// CLI sibling of the model-facing work brief's operator view: headline,
/// goal, next actions, alerts, guidance, and the updated-at stamp.
pub(crate) fn print_session_briefing(session: &str, value: &serde_json::Value) {
    print!("{}", session_briefing_text(session, value));
}

/// The briefing rendering as a string — separated so the test can assert
/// without capturing stdout.
pub(crate) fn session_briefing_text(session: &str, value: &serde_json::Value) -> String {
    let briefing = value
        .get("briefing")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let mut lines = vec![format!("Briefing for session {session}:")];
    let headline = briefing
        .get("headline")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !headline.is_empty() {
        lines.push(format!("  {headline}"));
    }
    if let Some(goal) = briefing
        .get("goal")
        .and_then(|v| v.as_str())
        .filter(|g| !g.is_empty())
    {
        lines.push(format!("  Goal: {goal}"));
    }
    if let Some(next) = briefing.get("next_actions").and_then(|v| v.as_array()) {
        for action in next {
            if let Some(action) = action.as_str() {
                lines.push(format!("  Next: {action}"));
            }
        }
    }
    if let Some(alerts) = briefing.get("alerts").and_then(|v| v.as_array()) {
        for alert in alerts {
            if let Some(alert) = alert.as_str() {
                lines.push(format!("  ! {alert}"));
            }
        }
    }
    // The payload carries the live workspace-context preview —
    // what the agent's next (or first) run will pick up from the attached
    // workspace.
    let workspace = value.get("workspace_context").filter(|v| !v.is_null());
    if let Some(root) = workspace
        .and_then(|ws| ws.get("root"))
        .and_then(|v| v.as_str())
    {
        lines.push(format!("  Workspace: {root}"));
    }
    if let Some(instructions) = workspace
        .and_then(|ws| ws.get("instructions"))
        .and_then(|v| v.as_array())
        .filter(|list| !list.is_empty())
    {
        let names = instructions
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("  Instructions: {names}"));
    }
    if let Some(updated) = briefing.get("updated_at").and_then(|v| v.as_str()) {
        lines.push(format!("  Updated: {updated}"));
    }
    if lines.len() == 1 {
        lines.push("  (no briefing content)".to_string());
    }
    lines.join("\n")
}

/// Render the session tasks/checklist read (GET /api/v1/sessions/:id/tasks):
/// goal, one line per checklist item (status + title + outcome), and the
/// worker state — the CLI sibling of the desktop plan strip.
pub(crate) fn print_session_tasks(session: &str, value: &serde_json::Value) {
    print!("{}", session_tasks_text(session, value));
}

/// The tasks rendering as a string — separated so the test can assert.
pub(crate) fn session_tasks_text(session: &str, value: &serde_json::Value) -> String {
    let mut lines = vec![format!("Tasks for session {session}:")];
    if let Some(goal) = value
        .get("goal")
        .and_then(|v| v.as_str())
        .filter(|g| !g.is_empty())
    {
        lines.push(format!("  Goal: {goal}"));
    }
    let checklist = value.get("checklist").and_then(|v| v.as_array());
    let Some(checklist) = checklist else {
        lines.push("  (no checklist in this session's work state)".to_string());
        return lines.join("\n");
    };
    if checklist.is_empty() {
        lines.push("  (empty)".to_string());
    }
    for item in checklist {
        let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("?");
        let status = item.get("status").and_then(|v| v.as_str()).unwrap_or("?");
        let outcome = item
            .get("outcome")
            .and_then(|v| v.as_str())
            .filter(|o| !o.is_empty())
            .map(|o| format!(" — {o}"))
            .unwrap_or_default();
        lines.push(format!("  [{status}] {title}{outcome}"));
    }
    if let Some(worker) = value
        .get("worker")
        .and_then(|v| v.get("status"))
        .and_then(|v| v.as_str())
    {
        lines.push(format!("  Worker: {worker}"));
    }
    lines.join("\n")
}

/// Render the session guidance read (GET /api/v1/sessions/:id/guidance):
/// one block per entry (name + guidance text), the CLI sibling of the
/// desktop Guidance modal.
pub(crate) fn print_session_guidance(session: &str, value: &serde_json::Value) {
    print!("{}", session_guidance_text(session, value));
}

/// The guidance rendering as a string — separated so the test can assert.
pub(crate) fn session_guidance_text(session: &str, value: &serde_json::Value) -> String {
    let guidance = value.get("guidance").and_then(|v| v.as_array());
    let mut lines = vec![format!("Guidance for session {session}:")];
    let Some(guidance) = guidance else {
        lines.push("  (no guidance in this session's work state)".to_string());
        return lines.join("\n");
    };
    if guidance.is_empty() {
        lines.push("  (none)".to_string());
    }
    for entry in guidance {
        let name = entry.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let text = entry.get("guidance").and_then(|v| v.as_str()).unwrap_or("");
        lines.push(format!("  {name}: {text}"));
    }
    lines.join("\n")
}
