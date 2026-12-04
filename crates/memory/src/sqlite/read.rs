use super::*;
use tracing::warn;
pub(crate) fn read_agent_run_steps(
    conn: &Connection,
    run_id: &str,
) -> Result<Vec<AgentRunStepRecord>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_agent_run_steps", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![run_id], |row| {
            Ok(AgentRunStepRecord {
                iteration: row.get::<_, i64>(0)? as usize,
                llm_content: row.get(1)?,
                llm_reasoning: row.get(2)?,
                finish_reason: row.get(3)?,
                tool_calls: parse_json_vec(&row.get::<_, String>(4)?)?,
                tool_results: parse_json_vec(&row.get::<_, String>(5)?)?,
                started_at: parse_timestamp(&row.get::<_, String>(6)?)?,
                finished_at: opt_parsed_timestamp(row.get(7)?)?,
                prompt_tokens: row.get::<_, i64>(8)? as usize,
                completion_tokens: row.get::<_, i64>(9)? as usize,
                total_tokens: row.get::<_, i64>(10)? as usize,
                reasoning_tokens: row.get::<_, Option<i64>>(11)?.map(|value| value as u64),
                reasoning_tokens_estimate: row.get::<_, Option<i64>>(12)?.map(|value| value as u64),
                usage_source: row.get(13)?,
                provider_attempts: row.get::<_, Option<i64>>(14)?.map(|value| value as usize),
                stream_open_ms: row.get::<_, Option<i64>>(15)?.map(|value| value as u64),
                first_token_ms: row.get::<_, Option<i64>>(16)?.map(|value| value as u64),
                stream_decode_ms: row.get::<_, Option<i64>>(17)?.map(|value| value as u64),
                reasoning_decode_ms: row.get::<_, Option<i64>>(18)?.map(|value| value as u64),
                content_decode_ms: row.get::<_, Option<i64>>(19)?.map(|value| value as u64),
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

pub(crate) fn read_agent_run_events(
    conn: &Connection,
    run_id: &str,
) -> Result<Vec<AgentRunEventRecord>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_agent_run_events", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![run_id], agent_run_event_from_row)
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

fn agent_run_event_from_row(
    row: &rusqlite::Row<'_>,
) -> std::result::Result<AgentRunEventRecord, rusqlite::Error> {
    let iteration: Option<i64> = row.get(4)?;
    Ok(AgentRunEventRecord {
        event_id: row.get(0)?,
        run_id: row.get(1)?,
        session_id: row.get(2)?,
        name: row.get(3)?,
        iteration: iteration.map(|value| value as usize),
        message: row.get(5)?,
        payload: parse_json_value(&row.get::<_, String>(6)?)?,
        created_at: parse_timestamp(&row.get::<_, String>(7)?)?,
    })
}

/// The newest event of one name for one session, excluding one run — see the
/// SQL comment on `read_latest_session_event_by_name` for the consumer.
pub(crate) fn read_latest_session_event_by_name(
    conn: &Connection,
    session_id: &str,
    name: &str,
    exclude_run_id: &str,
) -> Result<Option<AgentRunEventRecord>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_latest_session_event_by_name", &[]))
        .map_err(sqlite_err)?;
    let mut rows = stmt
        .query(params![session_id, name, exclude_run_id])
        .map_err(sqlite_err)?;
    match rows.next().map_err(sqlite_err)? {
        Some(row) => Ok(Some(agent_run_event_from_row(row).map_err(sqlite_err)?)),
        None => Ok(None),
    }
}

pub(crate) fn read_agent_command_approvals(
    conn: &Connection,
    run_id: &str,
) -> Result<Vec<AgentCommandApproval>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_agent_command_approvals", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![run_id], agent_command_approval_from_row)
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

pub(crate) fn read_agent_command_approval(
    conn: &Connection,
    session_id: &SessionId,
    approval_id: &str,
) -> Result<Option<AgentCommandApproval>> {
    conn.query_row(
        &sql("read_agent_command_approval", &[]),
        params![session_id, approval_id],
        agent_command_approval_from_row,
    )
    .optional()
    .map_err(sqlite_err)
}

pub(crate) fn read_pending_command_approvals(
    conn: &Connection,
    session_id: &SessionId,
) -> Result<Vec<AgentCommandApproval>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_pending_command_approvals", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![session_id], agent_command_approval_from_row)
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

// ── Grouped agent-run child reads ────────────────────────────────────────
//
// `list_agent_runs(include_detail=true)` would otherwise issue 3 child queries
// per run (steps, events, approvals) — the 3N N+1. These grouped variants
// fire one query per child table for all run ids and bucket by `run_id`,
// mirroring `populate_flight_receipt_children_grouped`. Each grouped query
// selects `run_id` as column 0 (the per-run queries don't, since the run_id
// is the bind param) and orders by `(run_id, <per-run column>)` so each
// bucket matches the per-run query's ordering.

pub(crate) fn grouped_query(name: &str, run_ids: &[String]) -> Result<String> {
    let placeholders = (1..=run_ids.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(sql(name, &[("in_clause", &placeholders)]).into_owned())
}

pub(crate) fn read_agent_run_steps_grouped(
    conn: &Connection,
    run_ids: &[String],
) -> Result<HashMap<String, Vec<AgentRunStepRecord>>> {
    if run_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = grouped_query("read_agent_run_steps_for_runs", run_ids)?;
    let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(run_ids.iter()), |row| {
            // run_id is column 0; the step fields follow the per-run `read_agent_run_steps`
            // layout shifted by one column.
            let run_id: String = row.get(0)?;
            let step = AgentRunStepRecord {
                iteration: row.get::<_, i64>(1)? as usize,
                llm_content: row.get(2)?,
                llm_reasoning: row.get(3)?,
                finish_reason: row.get(4)?,
                tool_calls: parse_json_vec(&row.get::<_, String>(5)?)?,
                tool_results: parse_json_vec(&row.get::<_, String>(6)?)?,
                started_at: parse_timestamp(&row.get::<_, String>(7)?)?,
                finished_at: opt_parsed_timestamp(row.get(8)?)?,
                prompt_tokens: row.get::<_, i64>(9)? as usize,
                completion_tokens: row.get::<_, i64>(10)? as usize,
                total_tokens: row.get::<_, i64>(11)? as usize,
                reasoning_tokens: row.get::<_, Option<i64>>(12)?.map(|value| value as u64),
                reasoning_tokens_estimate: row.get::<_, Option<i64>>(13)?.map(|value| value as u64),
                usage_source: row.get(14)?,
                provider_attempts: row.get::<_, Option<i64>>(15)?.map(|value| value as usize),
                stream_open_ms: row.get::<_, Option<i64>>(16)?.map(|value| value as u64),
                first_token_ms: row.get::<_, Option<i64>>(17)?.map(|value| value as u64),
                stream_decode_ms: row.get::<_, Option<i64>>(18)?.map(|value| value as u64),
                reasoning_decode_ms: row.get::<_, Option<i64>>(19)?.map(|value| value as u64),
                content_decode_ms: row.get::<_, Option<i64>>(20)?.map(|value| value as u64),
            };
            Ok((run_id, step))
        })
        .map_err(sqlite_err)?;
    let mut grouped: HashMap<String, Vec<AgentRunStepRecord>> = HashMap::new();
    for row in rows {
        let (run_id, step) = row.map_err(sqlite_err)?;
        grouped.entry(run_id).or_default().push(step);
    }
    Ok(grouped)
}

pub(crate) fn read_agent_run_events_grouped(
    conn: &Connection,
    run_ids: &[String],
) -> Result<HashMap<String, Vec<AgentRunEventRecord>>> {
    if run_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = grouped_query("read_agent_run_events_for_runs", run_ids)?;
    let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(run_ids.iter()), |row| {
            let run_id: String = row.get(0)?;
            let iteration: Option<i64> = row.get(4)?;
            let event = AgentRunEventRecord {
                event_id: row.get(1)?,
                run_id: run_id.clone(),
                session_id: row.get(2)?,
                name: row.get(3)?,
                iteration: iteration.map(|value| value as usize),
                message: row.get(5)?,
                payload: parse_json_value(&row.get::<_, String>(6)?)?,
                created_at: parse_timestamp(&row.get::<_, String>(7)?)?,
            };
            Ok((run_id, event))
        })
        .map_err(sqlite_err)?;
    let mut grouped: HashMap<String, Vec<AgentRunEventRecord>> = HashMap::new();
    for row in rows {
        let (run_id, event) = row.map_err(sqlite_err)?;
        grouped.entry(run_id).or_default().push(event);
    }
    Ok(grouped)
}

pub(crate) fn read_agent_command_approvals_grouped(
    conn: &Connection,
    run_ids: &[String],
) -> Result<HashMap<String, Vec<AgentCommandApproval>>> {
    if run_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = grouped_query("read_agent_command_approvals_for_runs", run_ids)?;
    let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(run_ids.iter()), |row| {
            let run_id: String = row.get(0)?;
            let approval = AgentCommandApproval {
                id: row.get(1)?,
                session_id: row.get(2)?,
                run_id: run_id.clone(),
                tool_call_id: row.get(3)?,
                tool_name: row.get(4)?,
                command: row.get(5)?,
                reason: row.get(6)?,
                status: parse_agent_command_approval_status(&row.get::<_, String>(7)?)?,
                requested_at: parse_timestamp(&row.get::<_, String>(8)?)?,
                resolved_at: opt_parsed_timestamp(row.get(9)?)?,
                resolved_by: row.get(10)?,
                arguments_json: row.get(11)?,
            };
            Ok((run_id, approval))
        })
        .map_err(sqlite_err)?;
    let mut grouped: HashMap<String, Vec<AgentCommandApproval>> = HashMap::new();
    for row in rows {
        let (run_id, approval) = row.map_err(sqlite_err)?;
        grouped.entry(run_id).or_default().push(approval);
    }
    Ok(grouped)
}

/// Attach agent-run children (steps, events, approvals) to every run using
/// grouped queries — one round-trip per child table for all runs, instead of
/// 3 round-trips per run (the prior 3N N+1). Per-run ordering is preserved.
pub(crate) fn populate_agent_run_children_grouped(
    conn: &Connection,
    runs: &mut [AgentRunRecord],
) -> Result<()> {
    if runs.is_empty() {
        return Ok(());
    }
    let run_ids: Vec<String> = runs.iter().map(|r| r.run_id.clone()).collect();
    let steps = read_agent_run_steps_grouped(conn, &run_ids)?;
    let events = read_agent_run_events_grouped(conn, &run_ids)?;
    let approvals = read_agent_command_approvals_grouped(conn, &run_ids)?;
    for run in runs {
        let id = &run.run_id;
        run.steps = steps.get(id).cloned().unwrap_or_default();
        run.events = events.get(id).cloned().unwrap_or_default();
        run.command_approvals = approvals.get(id).cloned().unwrap_or_default();
    }
    Ok(())
}

pub(crate) fn read_flight_receipt_children(
    conn: &Connection,
    receipt: &mut FlightReceipt,
) -> Result<()> {
    receipt.tool_calls = read_flight_tool_calls(conn, &receipt.receipt_id)?;
    receipt.command_approvals = read_flight_approvals(conn, &receipt.receipt_id)?;
    receipt.verifications = read_flight_verifications(conn, &receipt.receipt_id)?;
    receipt.files = read_flight_files(conn, &receipt.receipt_id)?;
    receipt.events = read_flight_events(conn, &receipt.receipt_id)?;
    receipt.skills = read_flight_skills(conn, &receipt.receipt_id)?;
    Ok(())
}

/// Attach flight-receipt children to every receipt using grouped queries — one
/// round-trip per child table for all receipts, instead of 6 round-trips per
/// receipt (the prior 6N N+1). Used by `list_flight_receipts` when
/// `include_children` is set. Per-receipt ordering is preserved because each
/// grouped query orders by `(receipt_id, <per-table column>)`, so a bucket
/// matches what the per-receipt query would have returned.
pub(crate) fn populate_flight_receipt_children_grouped(
    conn: &Connection,
    receipts: &mut [FlightReceipt],
) -> Result<()> {
    if receipts.is_empty() {
        return Ok(());
    }
    let receipt_ids: Vec<String> = receipts.iter().map(|r| r.receipt_id.clone()).collect();
    let tool_calls = read_flight_tool_calls_grouped(conn, &receipt_ids)?;
    let approvals = read_flight_approvals_grouped(conn, &receipt_ids)?;
    let verifications = read_flight_verifications_grouped(conn, &receipt_ids)?;
    let files = read_flight_files_grouped(conn, &receipt_ids)?;
    let events = read_flight_events_grouped(conn, &receipt_ids)?;
    let skills = read_flight_skills_grouped(conn, &receipt_ids)?;
    for receipt in receipts {
        let id = &receipt.receipt_id;
        receipt.tool_calls = tool_calls.get(id).cloned().unwrap_or_default();
        receipt.command_approvals = approvals.get(id).cloned().unwrap_or_default();
        receipt.verifications = verifications.get(id).cloned().unwrap_or_default();
        receipt.files = files.get(id).cloned().unwrap_or_default();
        receipt.events = events.get(id).cloned().unwrap_or_default();
        receipt.skills = skills.get(id).cloned().unwrap_or_default();
    }
    Ok(())
}

pub(crate) fn row_to_flight_receipt(row: &rusqlite::Row<'_>) -> rusqlite::Result<FlightReceipt> {
    Ok(FlightReceipt {
        receipt_id: row.get(0)?,
        kind: row.get(1)?,
        run_id: row.get(2)?,
        session_id: row.get(3)?,
        status: row.get(4)?,
        outcome_reason: row.get(5)?,
        channel: row.get(6)?,
        thread_id: row.get(7)?,
        route_mode: row.get(8)?,
        requested_agent: row.get(9)?,
        selected_agent: row.get(10)?,
        user_id: row.get(11)?,
        model: row.get(12)?,
        trigger: row.get(13)?,
        workspace_path: row.get(14)?,
        branch_name: row.get(15)?,
        base_revision: row.get(16)?,
        head_revision: row.get(17)?,
        started_at: opt_parsed_timestamp(row.get(18)?)?,
        finished_at: opt_parsed_timestamp(row.get(19)?)?,
        duration_ms: row.get(20)?,
        total_tool_calls: row.get::<_, i64>(21)? as usize,
        verification_count: row.get::<_, i64>(22)? as usize,
        verification_failed_count: row.get::<_, i64>(23)? as usize,
        approval_count: row.get::<_, i64>(24)? as usize,
        approval_denied_count: row.get::<_, i64>(25)? as usize,
        changed_file_count: row.get::<_, i64>(26)? as usize,
        changes_diff: row.get(27)?,
        final_response: row.get(28)?,
        final_reasoning: row.get(29)?,
        error: row.get(30)?,
        summary: row.get(31)?,
        prompt_tokens: row
            .get::<_, Option<i64>>(32)?
            .map(|value| value as usize)
            .unwrap_or(0),
        completion_tokens: row
            .get::<_, Option<i64>>(33)?
            .map(|value| value as usize)
            .unwrap_or(0),
        total_tokens: row
            .get::<_, Option<i64>>(34)?
            .map(|value| value as usize)
            .unwrap_or(0),
        metadata: parse_json_value(&row.get::<_, String>(35)?)?,
        created_at: parse_timestamp(&row.get::<_, String>(36)?)?,
        updated_at: parse_timestamp(&row.get::<_, String>(37)?)?,
        tool_calls: Vec::new(),
        command_approvals: Vec::new(),
        verifications: Vec::new(),
        files: Vec::new(),
        events: Vec::new(),
        skills: Vec::new(),
    })
}

pub(crate) fn agent_command_approval_from_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<AgentCommandApproval> {
    Ok(AgentCommandApproval {
        id: row.get(0)?,
        session_id: row.get(1)?,
        run_id: row.get(2)?,
        tool_call_id: row.get(3)?,
        tool_name: row.get(4)?,
        command: row.get(5)?,
        reason: row.get(6)?,
        status: parse_agent_command_approval_status(&row.get::<_, String>(7)?)?,
        requested_at: parse_timestamp(&row.get::<_, String>(8)?)?,
        resolved_at: opt_parsed_timestamp(row.get(9)?)?,
        resolved_by: row.get(10)?,
        arguments_json: row.get(11)?,
    })
}

pub(crate) fn read_work_state(
    conn: &Connection,
    session_id: &SessionId,
) -> Result<Option<crate::SessionWorkState>> {
    let worker_row: Option<WorkerStateRow> = conn
        .query_row(&sql("read_worker_state", &[]), params![session_id], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
            ))
        })
        .optional()
        .map_err(sqlite_err)?;

    let checklist = read_checklist_items(conn, session_id)?;
    let inbox = read_inbox_items(conn, session_id)?;
    let guidance = read_session_guidance(conn, session_id)?;
    let scheduled_tasks = read_scheduled_tasks(conn, session_id)?;

    let Some((
        goal,
        status,
        auto_run,
        run_requested,
        current_item_id,
        last_started_at,
        last_finished_at,
        last_error,
        paused,
    )) = worker_row
    else {
        if checklist.is_empty()
            && inbox.is_empty()
            && guidance.is_empty()
            && scheduled_tasks.is_empty()
        {
            return Ok(None);
        }
        return Ok(Some(crate::SessionWorkState {
            goal: None,
            checklist,
            inbox,
            guidance,
            scheduled_tasks,
            worker: SessionWorkerState::default(),
        }));
    };

    Ok(Some(crate::SessionWorkState {
        goal,
        checklist,
        inbox,
        guidance,
        scheduled_tasks,
        worker: SessionWorkerState {
            status: parse_worker_status(&status).map_err(sqlite_err)?,
            auto_run: auto_run != 0,
            run_requested: run_requested != 0,
            current_item_id,
            last_started_at: opt_parsed_timestamp(last_started_at).map_err(sqlite_err)?,
            last_finished_at: opt_parsed_timestamp(last_finished_at).map_err(sqlite_err)?,
            last_error,
            paused: paused != 0,
        },
    }))
}

/// Collect `row_to_message` rows tolerantly: a single unreadable row (a
/// version-skewed write, an external edit, a corrupted blob) is skipped with a
/// WARN instead of failing the whole read. All-or-nothing reads made one bad
/// row erase an entire session transcript while the sessions list still showed
/// its preview — the chat appeared empty with no degradation (verified live,
/// cycle #378).
fn collect_messages_tolerant(
    rows: impl Iterator<Item = std::result::Result<Message, rusqlite::Error>>,
    session_id: &SessionId,
) -> Vec<Message> {
    let mut messages = Vec::new();
    for row in rows {
        match row {
            Ok(message) => messages.push(message),
            Err(error) => {
                warn!(?session_id, ?error, "Skipping unreadable message row");
            }
        }
    }
    messages
}

pub(crate) fn read_messages(conn: &Connection, session_id: &SessionId) -> Result<Vec<Message>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_messages", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![session_id], row_to_message)
        .map_err(sqlite_err)?;
    Ok(collect_messages_tolerant(rows, session_id))
}

pub(crate) fn read_message_page(
    conn: &Connection,
    session_id: &SessionId,
    limit: Option<usize>,
    before_id: Option<i64>,
    after_id: Option<i64>,
    oldest_first: bool,
) -> Result<Vec<Message>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_message_page", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(
            params![
                session_id,
                before_id,
                limit.map(|value| value as i64).unwrap_or(-1),
                after_id,
                i64::from(oldest_first)
            ],
            row_to_message,
        )
        .map_err(sqlite_err)?;
    let mut messages = collect_messages_tolerant(rows, session_id);
    if !oldest_first {
        messages.reverse();
    }
    Ok(messages)
}

/// How many messages in the session are older than `before_id` (None = all of
/// them). The windowed history read pairs this with the page itself so a client
/// knows what it still has to backfill.
pub(crate) fn count_messages_before(
    conn: &Connection,
    session_id: &SessionId,
    before_id: Option<i64>,
) -> Result<usize> {
    let count: i64 = conn
        .query_row(
            &sql("count_messages_before", &[]),
            params![session_id, before_id],
            |row| row.get(0),
        )
        .map_err(sqlite_err)?;
    Ok(count as usize)
}

pub(crate) fn count_messages_after(
    conn: &Connection,
    session_id: &SessionId,
    after_id: Option<i64>,
) -> Result<usize> {
    let count: i64 = conn
        .query_row(
            &sql("count_messages_after", &[]),
            params![session_id, after_id],
            |row| row.get(0),
        )
        .map_err(sqlite_err)?;
    Ok(count as usize)
}
pub(crate) fn read_history_after(
    conn: &Connection,
    session_id: &SessionId,
    offset: usize,
) -> Result<Vec<Message>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_history_after", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![session_id, offset as i64], row_to_message)
        .map_err(sqlite_err)?;
    Ok(collect_messages_tolerant(rows, session_id))
}

pub(crate) fn read_latest_context_checkpoint(
    conn: &Connection,
    session_id: &SessionId,
) -> Result<Option<ContextCheckpoint>> {
    conn.query_row(
        &sql("read_latest_context_checkpoint", &[]),
        params![session_id],
        |row| {
            Ok(ContextCheckpoint {
                checkpoint_id: row.get(0)?,
                session_id: row.get(1)?,
                source_message_count: row.get::<_, i64>(2)? as usize,
                summary: row.get(3)?,
                retained_tail: parse_json_vec(&row.get::<_, String>(4)?)?,
                details: parse_json(&row.get::<_, String>(5)?)?,
                tokens_before: row.get::<_, i64>(6)? as usize,
                model_context_window: row.get::<_, i64>(7)? as usize,
                created_at: parse_timestamp(&row.get::<_, String>(8)?)?,
            })
        },
    )
    .optional()
    .map_err(sqlite_err)
}

pub(crate) fn read_recent_messages(
    conn: &Connection,
    session_id: &SessionId,
    limit: usize,
) -> Result<Vec<Message>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_recent_messages", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![session_id, limit as i64], row_to_message)
        .map_err(sqlite_err)?;
    let mut messages = collect_messages_tolerant(rows, session_id);
    messages.reverse();
    Ok(messages)
}

pub(crate) fn row_to_message(
    row: &rusqlite::Row<'_>,
) -> std::result::Result<Message, rusqlite::Error> {
    // A reasoning-back placeholder (or a model's echo of it) is not reasoning.
    // Rows written before the ingest guard carry it, and surfacing it would put
    // the sentence in the transcript and replay it to the model on the next
    // turn. Read it as no reasoning at all, wall clock included.
    let stored_reasoning: Option<String> = row.get(9).ok();
    let reasoning_echoed = stored_reasoning
        .as_deref()
        .is_some_and(shared::text::is_reasoning_placeholder);
    Ok(Message {
        // `id` is the persisted row id (message-feedback keying); NULL only
        // for synthetic rows that never hit the database.
        id: row.get(0).ok(),
        role: parse_message_role(&row.get::<_, String>(1)?)?,
        content: row.get(2)?,
        timestamp: parse_timestamp(&row.get::<_, String>(3)?)?,
        tool_calls: parse_optional_json::<Vec<ToolCall>>(row.get(4)?)?,
        tool_results: parse_optional_json::<Vec<ToolResult>>(row.get(5)?)?,
        attachments: parse_json_vec(&row.get::<_, String>(6)?)?,
        tool_call_id: row.get(7)?,
        // `model` is nullable; older rows (pre-v19) have no value.
        model: row.get(8).ok(),
        // `reasoning_content` is nullable (v26); non-assistant and pre-v26 rows
        // have no value. Re-sent to the provider on subsequent turns (gated by
        // `[agent] send_reasoning_in_history`).
        reasoning_content: stored_reasoning.filter(|_| !reasoning_echoed),
        // `reasoning_ms` is nullable (v47); the reasoning-phase wall clock for
        // the transcript's "thought for Ns" line.
        reasoning_ms: if reasoning_echoed {
            None
        } else {
            row.get::<_, Option<i64>>(10)
                .ok()
                .flatten()
                .map(|ms| ms.max(0) as u64)
        },
        // `held` (v75): tolerant like the other trailing columns — a row
        // read before the column existed (or through a query that lacks it)
        // reads as an ordinary, unheld turn.
        held: row
            .get::<_, Option<i64>>(11)
            .ok()
            .flatten()
            .is_some_and(|flag| flag != 0),
        // `origin` (v85): tolerant like `held` — NULL or a query without the
        // column reads as the operator's own send.
        origin: row.get(12).ok().flatten(),
    })
}

/// Read every feedback row for a session, oldest first (creation order —
/// append-order contract).
pub(crate) fn read_message_feedback(
    conn: &Connection,
    session_id: &SessionId,
) -> Result<Vec<MessageFeedback>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_message_feedback", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![session_id], |row| {
            Ok(MessageFeedback {
                session_id: session_id.clone(),
                message_id: row.get(0)?,
                rating: parse_feedback_rating(&row.get::<_, String>(1)?)?,
                note: row.get(2)?,
                created_at: parse_timestamp(&row.get::<_, String>(3)?)?,
                updated_at: parse_timestamp(&row.get::<_, String>(4)?)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

pub(crate) fn read_checklist_items(
    conn: &Connection,
    session_id: &SessionId,
) -> Result<Vec<ChecklistItem>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_checklist_items", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![session_id], |row| {
            Ok(ChecklistItem {
                id: row.get(0)?,
                title: row.get(1)?,
                details: row.get(2)?,
                guidance_ids: parse_json_vec(&row.get::<_, String>(3)?)?,
                status: parse_checklist_status(&row.get::<_, String>(4)?)?,
                created_at: parse_timestamp(&row.get::<_, String>(5)?)?,
                updated_at: parse_timestamp(&row.get::<_, String>(6)?)?,
                outcome: row.get(7)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

pub(crate) fn read_inbox_items(
    conn: &Connection,
    session_id: &SessionId,
) -> Result<Vec<InboxItem>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_inbox_items", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![session_id], |row| {
            Ok(InboxItem {
                id: row.get(0)?,
                message: row.get(1)?,
                source: row.get(2)?,
                channel: row.get(3)?,
                status: parse_inbox_status(&row.get::<_, String>(4)?)?,
                attempts: row.get::<_, i64>(5)?.max(0) as u32,
                last_attempt_at: opt_parsed_timestamp(row.get(6)?)?,
                created_at: parse_timestamp(&row.get::<_, String>(7)?)?,
                processed_at: opt_parsed_timestamp(row.get(8)?)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

pub(crate) fn read_session_guidance(
    conn: &Connection,
    session_id: &SessionId,
) -> Result<Vec<SessionGuidance>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_session_guidance", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![session_id], |row| {
            Ok(SessionGuidance {
                id: row.get(0)?,
                name: row.get(1)?,
                guidance: row.get(2)?,
                tags: parse_json_vec(&row.get::<_, String>(3)?)?,
                created_at: parse_timestamp(&row.get::<_, String>(4)?)?,
                updated_at: parse_timestamp(&row.get::<_, String>(5)?)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

pub(crate) fn read_scheduled_tasks(
    conn: &Connection,
    session_id: &SessionId,
) -> Result<Vec<ScheduledTask>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_scheduled_tasks", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![session_id], |row| {
            Ok(ScheduledTask {
                id: row.get(0)?,
                title: row.get(1)?,
                prompt: row.get(2)?,
                schedule: row.get(3)?,
                delivery: parse_scheduled_delivery(&row.get::<_, String>(4)?)?,
                guidance_ids: parse_json_vec(&row.get::<_, String>(5)?)?,
                enabled: row.get::<_, i64>(6)? != 0,
                last_run_at: opt_parsed_timestamp(row.get(7)?)?,
                next_run_at: opt_parsed_timestamp(row.get(8)?)?,
                created_at: parse_timestamp(&row.get::<_, String>(9)?)?,
                updated_at: parse_timestamp(&row.get::<_, String>(10)?)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

pub(crate) fn count_messages(conn: &Connection, session_id: Option<&SessionId>) -> Result<usize> {
    let count: i64 = if let Some(session_id) = session_id {
        // The session row's denormalized counter, not a scan of `messages`:
        // this is the history-length read the agent loop makes every turn, so
        // it must stay O(1) in the session's message count. A missing session
        // row answers 0 — the same answer a message-less session gives.
        conn.query_row(
            &sql("read_session_message_count", &[]),
            params![session_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sqlite_err)?
        .unwrap_or(0)
    } else {
        conn.query_row(&sql("count_messages_all", &[]), [], |row| row.get(0))
            .map_err(sqlite_err)?
    };
    Ok(count as usize)
}

/// Quote a search term as ONE literal FTS5 phrase — FTS5 syntax is data
/// Embedded double quotes are doubled per FTS5 string-literal escaping.
fn fts_literal_phrase(term: &str) -> String {
    format!("\"{}\"", term.replace('"', "\"\""))
}

/// Search user/assistant message content across sessions via the FTS5 index
/// (see the `search_messages` query). Returns at most `limit` sessions — one
/// hit per session, the most recent matching message — newest first. The
/// snippet is a bounded window around the first occurrence of the term.
pub(crate) fn search_messages(
    conn: &Connection,
    term: &str,
    limit: usize,
) -> Result<Vec<MessageSearchHit>> {
    let phrase = fts_literal_phrase(term);
    let mut stmt = conn
        .prepare_cached(&sql("search_messages", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![phrase, limit as i64], |row| {
            let content: String = row.get(3)?;
            Ok(MessageSearchHit {
                session_id: row.get(0)?,
                title: row.get(1)?,
                role: row.get(2)?,
                snippet: snippet_around(&content, term, SEARCH_SNIPPET_CHARS),
                timestamp: parse_timestamp(&row.get::<_, String>(4)?)?,
                channel: row.get(5)?,
                parent_session_id: row.get(6)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

/// FTS5 relevance-ranked search without the per-session dedup — the
/// `recall_sessions` tool's backend (`search_messages_ranked` query). bm25
/// order, newest tiebreak, at most `limit` hits.
pub(crate) fn search_messages_ranked(
    conn: &Connection,
    term: &str,
    limit: usize,
) -> Result<Vec<MessageSearchHit>> {
    let phrase = fts_literal_phrase(term);
    let mut stmt = conn
        .prepare_cached(&sql("search_messages_ranked", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![phrase, limit as i64], |row| {
            let content: String = row.get(3)?;
            Ok(MessageSearchHit {
                session_id: row.get(0)?,
                title: row.get(1)?,
                role: row.get(2)?,
                snippet: snippet_around(&content, term, SEARCH_SNIPPET_CHARS),
                timestamp: parse_timestamp(&row.get::<_, String>(4)?)?,
                channel: row.get(5)?,
                parent_session_id: row.get(6)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

/// Characters on each side of the first match kept in a snippet.
const SEARCH_SNIPPET_CHARS: usize = 80;

/// A bounded window of `content` around the first (case-insensitive ASCII)
/// occurrence of `term`, with a leading/trailing ellipsis when clipped.
fn snippet_around(content: &str, term: &str, radius: usize) -> String {
    let lower = content.to_lowercase();
    let term_lower = term.to_lowercase();
    let Some(index) = lower.find(&term_lower) else {
        return shared::text::ellipsize(content, radius * 2);
    };
    // `index` is a byte index into the lowercased copy; `radius` is a char
    // count — the arithmetic can land mid-codepoint when multibyte text sits
    // near the match, and slicing there panics. Clamp to char boundaries so a
    // search can never crash the gateway worker (regression: end byte index
    // mid-'—' panicked read.rs, 500ing every later request).
    let start = content.floor_char_boundary(index.saturating_sub(radius));
    let end = content.ceil_char_boundary((index + term_lower.len() + radius).min(content.len()));
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.push_str(&content[start..end]);
    if end < content.len() {
        out.push('…');
    }
    out
}

/// One feedback row, or `None` when the (session, message) pair has none —
/// the absence postcondition `delete` and the initial `get` both need.
pub(crate) fn get_message_feedback(
    conn: &Connection,
    session_id: &SessionId,
    message_id: i64,
) -> Result<Option<MessageFeedback>> {
    let mut stmt = conn
        .prepare_cached(&sql("get_message_feedback", &[]))
        .map_err(sqlite_err)?;
    let result = stmt
        .query_row(params![session_id, message_id], |row| {
            Ok(MessageFeedback {
                session_id: session_id.clone(),
                message_id: row.get(0)?,
                rating: parse_feedback_rating(&row.get::<_, String>(1)?)?,
                note: row.get(2)?,
                created_at: parse_timestamp(&row.get::<_, String>(3)?)?,
                updated_at: parse_timestamp(&row.get::<_, String>(4)?)?,
            })
        })
        .optional()
        .map_err(sqlite_err)?;
    Ok(result)
}

/// Whether the target message exists and is an assistant turn — the
/// "append-origin assistant/message only" target contract. Anything else
/// (missing, user, tool, system) is a target-not-found for `put`.
pub(crate) fn message_role_is_assistant(
    conn: &Connection,
    session_id: &SessionId,
    message_id: i64,
) -> Result<bool> {
    let mut stmt = conn
        .prepare_cached(&sql("message_role_is_assistant", &[]))
        .map_err(sqlite_err)?;
    let role = stmt
        .query_row(params![session_id, message_id], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .map_err(sqlite_err)?;
    Ok(role.as_deref() == Some("assistant"))
}

/// Every session-level feedback entry, newest first.
pub(crate) fn read_session_feedback(
    conn: &Connection,
    session_id: &SessionId,
) -> Result<Vec<SessionFeedback>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_session_feedback", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![session_id], |row| {
            Ok(SessionFeedback {
                id: row.get(0)?,
                session_id: row.get(1)?,
                text: row.get(2)?,
                created_at: parse_timestamp(&row.get::<_, String>(3)?)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

/// Every prompt draft, newest first. `query` (case-insensitive substring)
/// filters on title, body, and tags in Rust — the operator's draft list is
/// small and Unicode-aware case folding beats SQLite's ASCII-only LIKE.
pub(crate) fn list_prompt_drafts(
    conn: &Connection,
    query: Option<&str>,
) -> Result<Vec<PromptDraft>> {
    let mut stmt = conn
        .prepare_cached(&sql("list_prompt_drafts", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok(PromptDraft {
                id: row.get(0)?,
                title: row.get(1)?,
                body: row.get(2)?,
                tags: parse_json_vec(&row.get::<_, String>(3)?)?,
                created_at: parse_timestamp(&row.get::<_, String>(4)?)?,
                updated_at: parse_timestamp(&row.get::<_, String>(5)?)?,
            })
        })
        .map_err(sqlite_err)?;
    let drafts = rows
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)?;
    let needle = query
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_lowercase);
    Ok(match needle {
        None => drafts,
        Some(needle) => drafts
            .into_iter()
            .filter(|draft| {
                draft.title.to_lowercase().contains(&needle)
                    || draft.body.to_lowercase().contains(&needle)
                    || draft
                        .tags
                        .iter()
                        .any(|tag| tag.to_lowercase().contains(&needle))
            })
            .collect(),
    })
}

/// One prompt draft, or `None` for an unknown id — the absence postcondition
/// `delete` and the update-then-reread path both rely on.
pub(crate) fn get_prompt_draft(conn: &Connection, id: &str) -> Result<Option<PromptDraft>> {
    let mut stmt = conn
        .prepare_cached(&sql("get_prompt_draft", &[]))
        .map_err(sqlite_err)?;
    let result = stmt
        .query_row(params![id], |row| {
            Ok(PromptDraft {
                id: row.get(0)?,
                title: row.get(1)?,
                body: row.get(2)?,
                tags: parse_json_vec(&row.get::<_, String>(3)?)?,
                created_at: parse_timestamp(&row.get::<_, String>(4)?)?,
                updated_at: parse_timestamp(&row.get::<_, String>(5)?)?,
            })
        })
        .optional()
        .map_err(sqlite_err)?;
    Ok(result)
}

/// The hold corpus index for `decisions audit`: (session, message) ids of
/// held turns, newest first. Content loads through `read_messages`.
pub(crate) fn read_held_message_refs(
    conn: &Connection,
    limit: usize,
) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_held_message_refs", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![limit as i64], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}
