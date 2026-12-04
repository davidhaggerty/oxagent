//! Presentation layer for the CLI — pure functions that turn domain data into
//! terminal output (tables, banners, dashboards, session views). Kept separate
//! from `main.rs` so the command handlers stay focused on data access and
//! orchestration. Everything here is a `pub(crate)` transformation with no I/O
//! beyond `println!`/`eprintln!`; the `style` module supplies coloring.

use crate::style;
use runtime::memory::{Memory, QueryRow};
use shared::{
    ChecklistStatus, InboxStatus, Message, MessageRole, MessageSearchHit, WorkerStatus,
    SESSION_ARCHIVED_KEY,
};

/// One row of the session list/detail view, projected from `Memory`. Serialized
/// to JSON by some commands, so it carries `Serialize`.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct SessionOverview {
    pub session_id: String,
    pub title: String,
    pub preview: String,
    pub message_count: usize,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub agent_id: Option<String>,
    pub project_root: Option<String>,
    /// True when the session is archived (`oxagent.archived` metadata flag).
    /// Surfaced so `sessions list --archived/--active` can filter the scan
    /// tool the way the desktop's main/archived views do.
    pub archived: bool,
    pub goal: Option<String>,
    pub pending_checklist: usize,
    pub in_progress_checklist: usize,
    pub blocked_checklist: usize,
    pub pending_inbox: usize,
    pub guidance: usize,
    pub schedules: usize,
    pub enabled_schedules: usize,
    pub worker_status: String,
}

/// Write one banner line to stderr without the broken-pipe panic. `eprintln!`
/// panics on a failed write (os error 32 once the desktop app's stderr pump
/// has died in a restart/quit cycle), and with `panic = "abort"` that aborts
/// the gateway mid-shutdown — the signature behind the recurring silent
/// gateway crashes. Banner output is best-effort decoration; a failed write
/// is dropped.
fn banner_line(line: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Render the gateway startup banner: URL, auth hint, and stop instructions
/// (foreground — "Ctrl+C").
pub(crate) fn print_gateway_banner(config: &config::Config) {
    print_gateway_started_banner(config, "Ctrl+C")
}

/// Render the gateway started banner: URL, auth hint, and a supplied stop
/// instruction (either "Ctrl+C" for foreground or "oxagent gateway stop" for
/// managed/background).
pub(crate) fn print_gateway_started_banner(config: &config::Config, stop_hint: &str) {
    use nu_ansi_term::Color as C;
    let host = crate::gateway_client::loopback_host(&config.gateway.bind);
    let url = format!("http://{host}:{}", config.gateway.port);
    let version = env!("CARGO_PKG_VERSION");
    let token = config
        .gateway
        .auth
        .token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty());

    let title = style::paint_bold(C::Cyan, &format!("  OxAgent v{version} — gateway  "));
    let url_line = format!("  Listening on  {}", style::paint_bold(C::Green, &url));
    let reach_line = format!(
        "  Desktop app   {}",
        style::dim("opens automatically when launched from the app")
    );
    let token_line = match token {
        Some(token) => format!(
            "  Auth token    {}  {}",
            style::dim(&format!("{}…", token.chars().take(6).collect::<String>())),
            style::dim("(from config)")
        ),
        None => format!(
            "  Auth token    {}  {}",
            style::paint(C::Green, "generated per boot"),
            style::dim("(published to the gateway-token file next to the config)")
        ),
    };
    let stop_line = format!("  Stop with  {}", style::dim(stop_hint));

    let lines = [title, url_line, reach_line, token_line, stop_line];
    let width = lines
        .iter()
        .map(|l| style::display_width(l))
        .max()
        .unwrap_or(0)
        + 2;
    let border = style::dim(&"─".repeat(width));
    banner_line(&border);
    for line in lines {
        banner_line(&line);
    }
    banner_line(&border);
}

/// Print a banner for a gateway that was auto-started by the CLI.
pub(crate) fn print_managed_gateway_banner(
    pid: u32,
    config: &config::Config,
    config_path: &std::path::Path,
) {
    use nu_ansi_term::Color as C;
    let host = crate::gateway_client::loopback_host(&config.gateway.bind);
    let url = format!("http://{host}:{}", config.gateway.port);
    let memory_path = config.resolved_memory_path();

    let title = style::paint_bold(C::Cyan, "  ▸ Started managed gateway  ");
    let pid_line = format!(
        "  PID:       {}",
        style::paint_bold(C::Green, &pid.to_string())
    );
    let url_line = format!("  Bind:      {}", style::paint_bold(C::Green, &url));
    let cfg_line = format!(
        "  Config:    {}",
        style::dim(&config_path.display().to_string())
    );
    let mem_line = format!(
        "  Memory DB: {}",
        style::dim(&memory_path.display().to_string())
    );
    let stop_line = format!(
        "  Stop:      {}",
        style::paint_bold(C::Yellow, "oxagent gateway stop")
    );

    let lines = [title, pid_line, url_line, cfg_line, mem_line, stop_line];
    let width = lines
        .iter()
        .map(|l| style::display_width(l))
        .max()
        .unwrap_or(0)
        + 2;
    let border = style::dim(&"─".repeat(width));
    banner_line(&border);
    for line in lines {
        banner_line(&line);
    }
    banner_line(&border);
}

/// Print gateway status output for `oxagent gateway status`.
pub(crate) fn print_gateway_status(status: &crate::gateway_lifecycle::GatewayStatus) {
    use nu_ansi_term::Color as C;
    if status.running {
        println!(
            "{}",
            style::paint_bold(
                C::Green,
                &format!(
                    "Gateway is running (PID {}) on port {}",
                    status.pid.unwrap_or(0),
                    status.port,
                )
            )
        );
    } else if status.healthy {
        println!(
            "{}",
            style::paint(
                C::Yellow,
                "Gateway is responding on the network but not under this pid file"
            )
        );
        println!(
            "  It may have been started by another tool or manually (or the pid file is stale)."
        );
    } else if status.pid.is_some() {
        println!(
            "{}",
            style::paint(
                C::Yellow,
                "Gateway pid file exists but no gateway process is running"
            )
        );
        println!(
            "  The pid is stale or reused. Use {} to clear it.",
            style::dim("oxagent gateway stop")
        );
    } else {
        println!("{}", style::paint(C::Red, "Gateway is not running"));
    }
    println!(
        "  PID:       {}",
        status
            .pid
            .map(|p| p.to_string())
            .unwrap_or_else(|| "—".to_string())
    );
    println!("  Bind:      {}:{}", status.bind, status.port);
    println!("  Config:    {}", status.config_path.display());
    println!("  Memory DB: {}", status.memory_db_path.display());
    println!(
        "  Health:    {}",
        if status.healthy {
            style::paint(C::Green, "✓ responding")
        } else {
            style::paint(C::Red, "✗ unreachable")
        }
    );
}

pub(crate) fn print_flight_receipts(value: &serde_json::Value) {
    let Some(receipts) = value.get("receipts").and_then(|value| value.as_array()) else {
        println!("No receipts.");
        return;
    };
    println!("{} flight receipt(s)", receipts.len());
    for receipt in receipts {
        println!(
            "- {} · {} · {} · {}",
            receipt["receipt_id"].as_str().unwrap_or("unknown"),
            receipt["kind"].as_str().unwrap_or("unknown"),
            receipt["status"].as_str().unwrap_or("unknown"),
            compact_timestamp(receipt["updated_at"].as_str())
        );
    }
}

pub(crate) fn print_oxloop_audit(value: &serde_json::Value) {
    println!(
        "OxLoop {} · {} completed run(s)",
        value["session_id"].as_str().unwrap_or("unknown"),
        value["run_count"].as_u64().unwrap_or(0)
    );

    if let Some(active) = value.get("active_run").and_then(|run| run.as_object()) {
        println!(
            "Active: {} · {} · iteration {}",
            active
                .get("model")
                .and_then(|value| value.as_str())
                .unwrap_or("unknown"),
            active
                .get("status")
                .and_then(|value| value.as_str())
                .unwrap_or("unknown"),
            active
                .get("current_iteration")
                .and_then(|value| value.as_u64())
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string())
        );
        print_pending_approvals(active.get("command_approvals"));
    } else {
        println!("Active: none");
    }

    let Some(runs) = value.get("runs").and_then(|runs| runs.as_array()) else {
        return;
    };
    for run in runs.iter().take(10) {
        println!(
            "- {} · {} · {} event(s)",
            run["run_id"].as_str().unwrap_or("unknown"),
            run["status"].as_str().unwrap_or("unknown"),
            run["events"]
                .as_array()
                .map(|events| events.len())
                .unwrap_or(0)
        );
        if let Some(events) = run["events"].as_array() {
            for event in events.iter().rev().take(3).rev() {
                println!(
                    "  {}: {}",
                    event["name"].as_str().unwrap_or("event"),
                    event["message"].as_str().unwrap_or("")
                );
            }
        }
    }
}

pub(crate) fn print_pending_approvals(approvals: Option<&serde_json::Value>) {
    let Some(approvals) = approvals.and_then(|value| value.as_array()) else {
        return;
    };
    for approval in approvals
        .iter()
        .filter(|approval| approval["status"].as_str() == Some("pending"))
    {
        println!(
            "Pending approval {}: {}",
            approval["id"].as_str().unwrap_or("unknown"),
            approval["command"].as_str().unwrap_or("")
        );
    }
}

pub(crate) async fn build_session_overview(memory: &Memory, session_id: &str) -> SessionOverview {
    let session_id = session_id.to_string();
    let history = memory.get_history(&session_id).await;
    let meta = memory.get_session_metadata(&session_id).await;
    let work = memory.get_work_state(&session_id).await;

    let pending_checklist = work
        .as_ref()
        .map(|work| {
            work.checklist
                .iter()
                .filter(|item| item.status == ChecklistStatus::Pending)
                .count()
        })
        .unwrap_or_default();
    let in_progress_checklist = work
        .as_ref()
        .map(|work| {
            work.checklist
                .iter()
                .filter(|item| item.status == ChecklistStatus::InProgress)
                .count()
        })
        .unwrap_or_default();
    let blocked_checklist = work
        .as_ref()
        .map(|work| {
            work.checklist
                .iter()
                .filter(|item| item.status == ChecklistStatus::Blocked)
                .count()
        })
        .unwrap_or_default();
    let pending_inbox = work
        .as_ref()
        .map(|work| {
            work.inbox
                .iter()
                .filter(|item| item.status == InboxStatus::Pending)
                .count()
        })
        .unwrap_or_default();

    SessionOverview {
        session_id: session_id.clone(),
        title: session_title(meta.as_ref(), &history),
        preview: session_preview(&history),
        message_count: history.len(),
        created_at: meta.as_ref().map(|meta| meta.created_at.to_rfc3339()),
        updated_at: meta
            .as_ref()
            .map(|meta| meta.updated_at.to_rfc3339())
            .or_else(|| history.last().map(|message| message.timestamp.to_rfc3339())),
        agent_id: runtime::agent::selected_agent(meta.as_ref()),
        project_root: runtime::agent::selected_project_root(meta.as_ref()),
        archived: session_is_archived(meta.as_ref()),
        goal: work.as_ref().and_then(|work| work.goal.clone()),
        pending_checklist,
        in_progress_checklist,
        blocked_checklist,
        pending_inbox,
        guidance: work.as_ref().map_or(0, |work| work.guidance.len()),
        schedules: work.as_ref().map_or(0, |work| work.scheduled_tasks.len()),
        enabled_schedules: work.as_ref().map_or(0, |work| {
            work.scheduled_tasks
                .iter()
                .filter(|schedule| schedule.enabled)
                .count()
        }),
        worker_status: work
            .as_ref()
            .map(|work| worker_status_label(work.worker.status).to_string())
            .unwrap_or_else(|| "idle".to_string()),
    }
}

pub(crate) fn sort_session_overviews(sessions: &mut [SessionOverview]) {
    sessions.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| left.session_id.cmp(&right.session_id))
    });
}

/// The `oxagent.archived` metadata flag, with the gateway's lenient boolean
/// semantics (a JSON `true` or integer `1` both count).
pub(crate) fn session_is_archived(meta: Option<&runtime::memory::SessionMetadata>) -> bool {
    meta.and_then(|value| value.metadata.get(SESSION_ARCHIVED_KEY))
        .map(|value| value.as_bool() == Some(true) || value.as_i64() == Some(1))
        .unwrap_or(false)
}

/// Apply the `--archived`/`--active` list filter. Neither flag (the default)
/// keeps the full scan — the CLI list stays the "see everything" tool; the
/// flags narrow it to the two views the desktop splits into main + Archived
/// Threads. Clap makes the two flags mutually exclusive, so `archived` winning
/// over `active` here is unreachable in practice.
pub(crate) fn filter_session_overviews(
    sessions: &mut Vec<SessionOverview>,
    archived: bool,
    active: bool,
) {
    if archived {
        sessions.retain(|session| session.archived);
    } else if active {
        sessions.retain(|session| !session.archived);
    }
}

/// Case-insensitive substring filter on the session title — the desktop
/// sidebar filter's title half. Content search lives in `sessions search`.
pub(crate) fn filter_session_overviews_by_title(sessions: &mut Vec<SessionOverview>, term: &str) {
    let term = term.to_lowercase();
    sessions.retain(|session| session.title.to_lowercase().contains(&term));
}

pub(crate) fn print_session_list(
    memory_path: &std::path::Path,
    sessions: &[SessionOverview],
    limit: usize,
) {
    println!("Memory: {}", memory_path.display());
    if sessions.is_empty() {
        println!("No stored sessions yet.");
        return;
    }
    for line in session_list_lines(sessions, limit) {
        println!("{line}");
    }
}

/// One rendered line of `sessions list` (header or row). Pure so tests can
/// assert content + column alignment without capturing stdout. The header and
/// every row share one format string, so the columns can never drift — the
/// prior header advertised a RUNS column that rows never filled, shifting
/// every value one column left of its heading.
/// Short project label for the session list table: the last path segment of
/// the session's project_root (desktop parity — the sidebar groups by this
/// basename), "-" when the session has no explicit root.
fn project_label(project_root: Option<&str>) -> String {
    project_root
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .map(|raw| {
            raw.trim_end_matches('/')
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(raw)
        })
        .filter(|label| !label.is_empty())
        .unwrap_or("-")
        .to_string()
}

fn session_list_lines(sessions: &[SessionOverview], limit: usize) -> Vec<String> {
    let mut lines = vec![format!(
        "{:<30} {:<19} {:>5} {:>5} {:>5} {:<9} {:<24} {:<56} {:<44}",
        "SESSION", "UPDATED", "MSGS", "WORK", "INBOX", "WORKER", "PROJECT", "TITLE", "PREVIEW"
    )];
    for session in sessions.iter().take(limit) {
        let work_count =
            session.pending_checklist + session.in_progress_checklist + session.blocked_checklist;
        let worker = session.worker_status.trim();
        lines.push(format!(
            "{:<30} {:<19} {:>5} {:>5} {:>5} {:<9} {:<24} {:<56} {:<44}",
            truncate_text(&session.session_id, 30),
            compact_timestamp(session.updated_at.as_deref()),
            session.message_count,
            work_count,
            session.pending_inbox,
            if worker.is_empty() { "-" } else { worker },
            truncate_text(&project_label(session.project_root.as_deref()), 24),
            truncate_text(&session.title, 56),
            truncate_text(&session.preview, 44),
        ));
    }
    if sessions.len() > limit {
        lines.push(format!("... {} more session(s)", sessions.len() - limit));
    }
    lines
}

/// Render `sessions search` hits: one row per matching session with a
/// snippet of the matching message, so the user sees *why* each thread hit.
/// Render the gateway's `GET /api/v1/sessions/search` payload (the desktop
/// sidebar's message-search surface) — the CLI sibling of the local read.
/// The gateway response carries the same hit shape plus a `count`.
pub(crate) fn print_gateway_message_search_hits(query: &str, value: &serde_json::Value) {
    print!("{}", gateway_message_search_hits_text(query, value));
}

/// The gateway search listing as a string — separated so the test can assert
/// without capturing stdout.
fn gateway_message_search_hits_text(query: &str, value: &serde_json::Value) -> String {
    let hits = value.get("hits").and_then(|v| v.as_array());
    let mut lines = vec![format!("Searching messages for: {query}")];
    let Some(hits) = hits else {
        lines.push("No messages matched.".to_string());
        return lines.join("\n");
    };
    if hits.is_empty() {
        lines.push("No messages matched.".to_string());
        return lines.join("\n");
    }
    for hit in hits {
        let session_id = hit
            .get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let title = hit
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("(untitled)");
        let role = hit.get("role").and_then(|v| v.as_str()).unwrap_or("?");
        let when = compact_timestamp(hit.get("timestamp").and_then(|v| v.as_str()));
        lines.push(format!(
            "{}  {}",
            style::paint_bold(nu_ansi_term::Color::Cyan, session_id),
            style::dim(&format!("{title} — {role} @ {when}"))
        ));
        if let Some(snippet) = hit.get("snippet").and_then(|v| v.as_str()) {
            lines.push(format!("    {snippet}"));
        }
    }
    lines.join("\n")
}

pub(crate) fn print_message_search_hits(
    memory_path: &std::path::Path,
    query: &str,
    hits: &[MessageSearchHit],
) {
    println!("Memory: {}", memory_path.display());
    println!("Searching messages for: {}", query);
    if hits.is_empty() {
        println!("No messages matched.");
        return;
    }
    for hit in hits {
        let title = hit.title.as_deref().unwrap_or("(untitled)");
        let when = compact_timestamp(Some(&hit.timestamp.to_rfc3339()));
        println!(
            "{}  {}",
            style::paint_bold(nu_ansi_term::Color::Cyan, &hit.session_id),
            style::dim(&format!("{title} — {} @ {when}", hit.role))
        );
        println!("    {}", hit.snippet);
    }
}

/// Write a session-export document to a file (with a trailing newline) or
/// stdout — the CLI's `sessions export` output path. Split out so the file
/// behavior is unit-testable without a gateway round trip.
pub(crate) fn write_export(text: &str, output: Option<&std::path::Path>) -> std::io::Result<()> {
    match output {
        Some(path) => std::fs::write(path, format!("{text}\n")),
        None => {
            println!("{text}");
            Ok(())
        }
    }
}

/// Render the `GET /api/v1/prompt-drafts` payload — the CLI sibling of the
/// Drafts modal's list. One line per draft (short id for `show`/`delete`,
/// title, tags) with a dimmed first-line body excerpt.
pub(crate) fn print_drafts_list(value: &serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = print_drafts_list_to(&mut out, value);
}

pub(crate) fn print_drafts_list_to(
    out: &mut impl std::io::Write,
    value: &serde_json::Value,
) -> std::io::Result<()> {
    let drafts = value.get("drafts").and_then(|v| v.as_array());
    let Some(drafts) = drafts.filter(|drafts| !drafts.is_empty()) else {
        writeln!(
            out,
            "No prompt drafts saved yet — `oxagent drafts save <title> <body>`."
        )?;
        return Ok(());
    };
    writeln!(out, "{} prompt draft(s) (newest first):", drafts.len())?;
    for draft in drafts {
        let id = draft.get("id").and_then(|v| v.as_str()).unwrap_or("?");
        let title = draft
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("(untitled)");
        let tags = draft
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|tags| {
                tags.iter()
                    .filter_map(|tag| tag.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let tag_suffix = if tags.is_empty() {
            String::new()
        } else {
            format!("  [{tags}]")
        };
        writeln!(out, "  {}  {title}{tag_suffix}", &id[..id.len().min(8)])?;
        if let Some(body) = draft
            .get("body")
            .and_then(|v| v.as_str())
            .filter(|body| !body.is_empty())
        {
            let excerpt: String = body.lines().next().unwrap_or("").chars().take(80).collect();
            if !excerpt.is_empty() {
                writeln!(out, "    {}", style::dim(&excerpt))?;
            }
        }
    }
    writeln!(
        out,
        "Recall in the composer with #, or inspect with `oxagent drafts show <id>`."
    )
}

/// Render the `GET /api/v1/prompt-drafts/:id` payload — the full draft body
/// the composer will insert, plus tags and timestamps.
pub(crate) fn print_draft_show(id: &str, value: &serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = print_draft_show_to(&mut out, id, value);
}

pub(crate) fn print_draft_show_to(
    out: &mut impl std::io::Write,
    id: &str,
    value: &serde_json::Value,
) -> std::io::Result<()> {
    let Some(draft) = value.get("draft").and_then(|v| v.as_object()) else {
        writeln!(out, "No prompt draft {id}.")?;
        return Ok(());
    };
    let title = draft
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("(untitled)");
    let tags = draft
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|tags| {
            tags.iter()
                .filter_map(|tag| tag.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let tag_suffix = if tags.is_empty() {
        String::new()
    } else {
        format!("  [{tags}]")
    };
    let full_id = draft.get("id").and_then(|v| v.as_str()).unwrap_or(id);
    writeln!(out, "Prompt draft {full_id} — {title}{tag_suffix}")?;
    if let Some(updated) = draft.get("updated_at").and_then(|v| v.as_str()) {
        writeln!(out, "Updated {updated}")?;
    }
    let body = draft.get("body").and_then(|v| v.as_str()).unwrap_or("");
    writeln!(out)?;
    writeln!(out, "{body}")
}

/// Render the `POST /api/v1/prompt-drafts` payload — the saved row receipt.
pub(crate) fn print_draft_saved(value: &serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = print_draft_saved_to(&mut out, value);
}

pub(crate) fn print_draft_saved_to(
    out: &mut impl std::io::Write,
    value: &serde_json::Value,
) -> std::io::Result<()> {
    let draft = value.get("draft");
    let title = draft
        .and_then(|d| d.get("title"))
        .and_then(|v| v.as_str())
        .unwrap_or("(untitled)");
    let id = draft
        .and_then(|d| d.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("?");
    writeln!(
        out,
        "Prompt draft saved: {title} (id {id}) — recall it with # in the composer."
    )
}

/// Render the `DELETE /api/v1/prompt-drafts/:id` payload.
pub(crate) fn print_draft_deleted(id: &str, _value: &serde_json::Value) {
    println!("Prompt draft {id} deleted.");
}

pub(crate) async fn print_session_detail(
    memory: &Memory,
    session_id: &str,
    overview: &SessionOverview,
    last: usize,
) {
    println!("Session: {}", session_id);
    println!("Title: {}", overview.title);
    println!(
        "Updated: {}",
        compact_timestamp(overview.updated_at.as_deref())
    );
    println!("Messages: {}", overview.message_count);
    println!(
        "Agent: {}",
        overview.agent_id.as_deref().unwrap_or("default")
    );
    println!(
        "Project: {}",
        overview
            .project_root
            .as_deref()
            .unwrap_or("default workspace")
    );
    if let Some(goal) = &overview.goal {
        println!("Goal: {}", goal);
    }
    println!(
        "Work: {} pending, {} in progress, {} blocked, {} inbox, {} schedule(s), {} guidance",
        overview.pending_checklist,
        overview.in_progress_checklist,
        overview.blocked_checklist,
        overview.pending_inbox,
        overview.schedules,
        overview.guidance
    );

    if let Some(work) = memory.get_work_state(&session_id.to_string()).await {
        let active_items = work
            .checklist
            .iter()
            .filter(|item| item.status != ChecklistStatus::Done)
            .collect::<Vec<_>>();
        if !active_items.is_empty() {
            println!("\nActive checklist:");
            for item in active_items.iter().take(12) {
                println!(
                    "  [{}] {}",
                    checklist_status_label(item.status),
                    truncate_text(&item.title, 100)
                );
                if let Some(details) = item
                    .details
                    .as_ref()
                    .map(|value| normalize_whitespace(value))
                {
                    println!("      {}", truncate_text(&details, 120));
                }
            }
            if active_items.len() > 12 {
                println!("  ... {} more item(s)", active_items.len() - 12);
            }
        }

        let pending_inbox = work
            .inbox
            .iter()
            .filter(|item| item.status == InboxStatus::Pending)
            .collect::<Vec<_>>();
        if !pending_inbox.is_empty() {
            println!("\nPending inbox:");
            for item in pending_inbox.iter().take(8) {
                let source = item.source.as_deref().unwrap_or("manual");
                println!(
                    "  [{}] {}",
                    source,
                    truncate_text(&normalize_whitespace(&item.message), 110)
                );
            }
            if pending_inbox.len() > 8 {
                println!("  ... {} more inbox item(s)", pending_inbox.len() - 8);
            }
        }

        let schedules = work
            .scheduled_tasks
            .iter()
            .filter(|schedule| schedule.enabled)
            .collect::<Vec<_>>();
        if !schedules.is_empty() {
            println!("\nEnabled schedules:");
            for schedule in schedules.iter().take(6) {
                let next = schedule
                    .next_run_at
                    .map(|time| compact_timestamp(Some(&time.to_rfc3339())))
                    .unwrap_or_else(|| "-".to_string());
                println!(
                    "  {} ({}, next {})",
                    truncate_text(&schedule.title, 70),
                    schedule.schedule,
                    next
                );
            }
            if schedules.len() > 6 {
                println!("  ... {} more schedule(s)", schedules.len() - 6);
            }
        }
    }

    let history = memory.get_history(&session_id.to_string()).await;
    let recent = recent_messages(&history, last);
    if !recent.is_empty() {
        println!("\nRecent messages:");
        for message in recent {
            let content = message_summary(message, 110);
            let attachment_note = if message.attachments.is_empty() {
                String::new()
            } else {
                format!(" [{} attachment(s)]", message.attachments.len())
            };
            println!(
                "  {:<9} {}{}",
                message_role_label(message.role),
                content,
                attachment_note
            );
        }
    }
}

fn session_title(meta: Option<&shared::SessionMetadata>, history: &[Message]) -> String {
    if let Some(title) = meta.and_then(|meta| meta.title.as_ref()) {
        let title = title.trim();
        if !title.is_empty() {
            return title.to_string();
        }
    }

    history
        .iter()
        .find(|message| message.role == MessageRole::User)
        .map(|message| message_summary(message, 48))
        .unwrap_or_else(|| "New chat".to_string())
}

fn session_preview(history: &[Message]) -> String {
    history
        .iter()
        .rev()
        .find(|message| !matches!(message.role, MessageRole::Tool | MessageRole::System))
        .map(|message| message_summary(message, 72))
        .unwrap_or_else(|| "No messages yet".to_string())
}

pub(crate) fn recent_messages(history: &[Message], limit: usize) -> Vec<&Message> {
    let mut messages = history
        .iter()
        .filter(|message| message.role != MessageRole::Tool)
        .rev()
        .take(limit)
        .collect::<Vec<_>>();
    messages.reverse();
    messages
}

pub(crate) fn message_summary(message: &Message, max_chars: usize) -> String {
    let content = normalize_whitespace(&message.content);
    if content.is_empty() && !message.attachments.is_empty() {
        format!("{} attachment(s)", message.attachments.len())
    } else if content.is_empty() {
        "No text".to_string()
    } else {
        truncate_text(&content, max_chars)
    }
}

pub(crate) fn normalize_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn truncate_text(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }

    if max_chars <= 3 {
        return value.chars().take(max_chars).collect();
    }

    let mut truncated = value.chars().take(max_chars - 3).collect::<String>();
    truncated.push_str("...");
    truncated
}

pub(crate) fn compact_timestamp(value: Option<&str>) -> String {
    value
        .map(|value| value.chars().take(19).collect::<String>().replace('T', " "))
        .unwrap_or_else(|| "-".to_string())
}

pub(crate) fn short_id(value: &str) -> String {
    value.chars().take(8).collect()
}

pub(crate) fn checklist_status_label(status: ChecklistStatus) -> &'static str {
    match status {
        ChecklistStatus::Pending => "pending",
        ChecklistStatus::InProgress => "running",
        ChecklistStatus::Done => "done",
        ChecklistStatus::Blocked => "blocked",
    }
}

pub(crate) fn worker_status_label(status: WorkerStatus) -> &'static str {
    match status {
        WorkerStatus::Idle => "idle",
        WorkerStatus::Planning => "planning",
        WorkerStatus::Running => "running",
        WorkerStatus::Blocked => "blocked",
    }
}

pub(crate) fn message_role_label(role: MessageRole) -> &'static str {
    match role {
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
        MessageRole::System => "system",
    }
}

pub(crate) fn print_query_table(rows: &[QueryRow], truncate: usize) {
    use nu_ansi_term::Color as C;
    if rows.is_empty() {
        println!("(no rows)");
        return;
    }
    let headers: Vec<&str> = rows[0].iter().map(|(name, _)| name.as_str()).collect();
    // Pre-format every cell so we can compute column widths uniformly.
    let fmt_value = |v: &serde_json::Value| -> String {
        let s = match v {
            serde_json::Value::Null => "␀".to_string(),
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        if truncate > 0 && s.chars().count() > truncate {
            let kept: String = s.chars().take(truncate.saturating_sub(1)).collect();
            format!("{kept}…")
        } else {
            s
        }
    };
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|row| row.iter().map(|(_, v)| fmt_value(v)).collect())
        .collect();
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in &cells {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    // Header row
    let header_line: String = headers
        .iter()
        .enumerate()
        .map(|(i, h)| format!("{:<width$}", h, width = widths[i]))
        .collect::<Vec<_>>()
        .join("  ");
    println!("{}", style::paint_bold(C::Cyan, &header_line));
    let sep: String = widths
        .iter()
        .map(|w| "─".repeat(*w))
        .collect::<Vec<_>>()
        .join("  ");
    println!("{}", style::dim(&sep));
    for row in &cells {
        let line: String = row
            .iter()
            .enumerate()
            .map(|(i, cell)| format!("{:<width$}", cell, width = widths[i]))
            .collect::<Vec<_>>()
            .join("  ");
        println!("{line}");
    }
    println!("\n{} row(s)", rows.len());
}

pub(crate) fn print_provider_list(rows: &[runtime::ProviderRow], default_id: Option<&str>) {
    use nu_ansi_term::Color as C;
    if rows.is_empty() {
        println!("No provider profiles configured. Run: oxagent onboard");
        return;
    }
    let _ = default_id;
    for row in rows {
        let star = if row.is_default {
            style::paint_bold(C::Yellow, "★")
        } else {
            style::dim(" ")
        };
        // Show the configured secret *reference* (never resolve it — resolving
        // hits the keychain and prompts, which is the friction we're avoiding).
        let key_state = match &row.api_key_ref {
            Some(r) if r.starts_with("env:") => style::paint(C::Green, r),
            Some(r) if r.starts_with("keyring:") => style::paint(C::Cyan, r),
            Some(r) => style::paint(C::Yellow, r),
            None => style::paint(C::Red, "no key configured"),
        };
        // Archived profiles stay listed (history intact) but are offered
        // nowhere choosable — this marker mirrors the desktop's Archived
        // section.
        let archived_mark = if row.archived { " [archived]" } else { "" };
        println!(
            "{star} {} {}{archived_mark}",
            style::paint_bold(C::White, &row.agent_id),
            style::dim(&format!("({})", row.display_name)),
        );
        println!(
            "    {} · {} · temp {:.1} · {}s · {} retries",
            style::paint(C::Cyan, &row.model),
            style::dim(&row.provider_type),
            row.temperature,
            row.timeout_seconds,
            row.max_retries,
        );
        println!("    {} · {}", style::dim(&row.base_url), key_state);
        if !row.fallback_providers.is_empty() {
            println!(
                "    {} {}",
                style::dim("fallbacks:"),
                row.fallback_providers.join(", "),
            );
        }
        println!();
    }
}

mod benchmarks;
mod session_views;
#[cfg(test)]
mod tests;
mod usage;
mod work_views;

pub(crate) use benchmarks::*;
pub(crate) use session_views::*;
pub(crate) use usage::*;
pub(crate) use work_views::*;
