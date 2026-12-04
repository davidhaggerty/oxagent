use super::*;

pub(crate) fn ensure_session_exists(
    tx: &Transaction<'_>,
    session_id: &SessionId,
    created_at: &Timestamp,
) -> Result<()> {
    tx.execute(
        &sql("ensure_session_exists", &[]),
        params![
            session_id,
            timestamp_string(created_at),
            timestamp_string(created_at)
        ],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

pub(crate) fn insert_agent_run_step(
    stmt: &mut rusqlite::Statement<'_>,
    run_id: &str,
    step: &AgentRunStepRecord,
) -> Result<()> {
    // Takes a pre-prepared statement so the caller can prepare once and rebind
    // per row in a bulk-insert loop (see `record_agent_run`). rusqlite's
    // `Connection::execute` re-parses the SQL each call; reusing a prepared
    // statement amortizes the parse across all rows.
    stmt.execute(params![
        run_id,
        step.iteration as i64,
        &step.llm_content,
        step.llm_reasoning.as_deref(),
        step.finish_reason.as_deref(),
        json_string(&step.tool_calls)?,
        json_string(&step.tool_results)?,
        timestamp_string(&step.started_at),
        step.finished_at.as_ref().map(timestamp_string),
        step.prompt_tokens as i64,
        step.completion_tokens as i64,
        step.total_tokens as i64,
        step.reasoning_tokens.map(|value| value as i64),
        step.reasoning_tokens_estimate.map(|value| value as i64),
        &step.usage_source,
        step.provider_attempts.map(|value| value as i64),
        step.stream_open_ms.map(|value| value as i64),
        step.first_token_ms.map(|value| value as i64),
        step.stream_decode_ms.map(|value| value as i64),
        step.reasoning_decode_ms.map(|value| value as i64),
        step.content_decode_ms.map(|value| value as i64),
    ])
    .map_err(sqlite_err)?;
    Ok(())
}

pub(crate) fn upsert_session(
    tx: &Transaction<'_>,
    session_id: &SessionId,
    metadata: &SessionMetadata,
) -> Result<()> {
    let mut metadata_map = metadata.metadata.clone();
    metadata_map.remove(WORK_STATE_KEY);
    tx.execute(
        &sql("upsert_session", &[]),
        params![
            session_id,
            timestamp_string(&metadata.created_at),
            timestamp_string(&metadata.updated_at),
            metadata.title.as_deref(),
            metadata.channel.as_deref(),
            json_string(&metadata_map)?,
            metadata.parent_session_id.as_deref(),
            metadata.wave_index,
        ],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

pub(crate) fn insert_worker_state(
    tx: &Transaction<'_>,
    session_id: &SessionId,
    goal: Option<&str>,
    worker: &SessionWorkerState,
) -> Result<()> {
    tx.execute(
        &sql("insert_worker_state", &[]),
        params![
            session_id,
            goal,
            worker_status(worker.status),
            worker.auto_run as i64,
            worker.run_requested as i64,
            worker.current_item_id.as_deref(),
            opt_timestamp_string(worker.last_started_at.as_ref()),
            opt_timestamp_string(worker.last_finished_at.as_ref()),
            worker.last_error.as_deref(),
            worker.paused as i64,
        ],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

pub(crate) fn replace_work_state(
    tx: &Transaction<'_>,
    session_id: &SessionId,
    work_state: &crate::SessionWorkState,
) -> Result<()> {
    tx.execute(&sql("delete_worker_state", &[]), params![session_id])
        .map_err(sqlite_err)?;
    tx.execute(&sql("delete_checklist_items", &[]), params![session_id])
        .map_err(sqlite_err)?;
    tx.execute(&sql("delete_inbox_items", &[]), params![session_id])
        .map_err(sqlite_err)?;
    tx.execute(&sql("delete_session_guidance", &[]), params![session_id])
        .map_err(sqlite_err)?;
    tx.execute(&sql("delete_scheduled_tasks", &[]), params![session_id])
        .map_err(sqlite_err)?;

    insert_worker_state(
        tx,
        session_id,
        work_state.goal.as_deref(),
        &work_state.worker,
    )?;
    insert_checklist_items(tx, session_id, &work_state.checklist)?;
    insert_inbox_items(tx, session_id, &work_state.inbox)?;
    insert_session_guidance(tx, session_id, &work_state.guidance)?;
    insert_scheduled_tasks(tx, session_id, &work_state.scheduled_tasks)?;
    Ok(())
}

/// Insert one message row and keep the session's denormalized
/// `message_count` in step with it. Every message insert in the store goes
/// through here (append and fork), so the counter cannot drift from the rows
/// it counts — the column is what list views read instead of a per-session
/// `COUNT(*)`. Both statements run in the caller's transaction.
pub(crate) fn insert_message(
    conn: &Connection,
    session_id: &SessionId,
    message: &Message,
) -> Result<()> {
    conn.execute(
        &sql("insert_message", &[]),
        params![
            session_id,
            message_role(&message.role),
            &message.content,
            timestamp_string(&message.timestamp),
            message
                .tool_calls
                .as_ref()
                .map(json_string)
                .unwrap_or(Ok("[]".to_string()))?,
            message
                .tool_results
                .as_ref()
                .map(json_string)
                .unwrap_or(Ok("[]".to_string()))?,
            json_string(&message.attachments)?,
            message.tool_call_id.as_deref(),
            message.model.as_deref(),
            message.reasoning_content.as_deref(),
            message.reasoning_ms.map(|ms| ms as i64),
            i64::from(message.held),
            message.origin.as_deref(),
        ],
    )
    .map_err(sqlite_err)?;
    conn.prepare_cached(&sql("bump_session_message_count", &[]))
        .map_err(sqlite_err)?
        .execute(params![session_id])
        .map_err(sqlite_err)?;
    Ok(())
}

pub(crate) fn insert_checklist_items(
    tx: &Transaction<'_>,
    session_id: &SessionId,
    items: &[ChecklistItem],
) -> Result<()> {
    // Prepare once, rebind per row. See `replace_flight_receipt_children` for
    // the rationale (rusqlite's `Connection::execute` re-parses per call; the
    // per-connection statement cache only covers `prepare_cached`).
    let mut stmt = tx
        .prepare(&sql("insert_checklist_item", &[]))
        .map_err(sqlite_err)?;
    for item in items {
        stmt.execute(params![
            &item.id,
            session_id,
            &item.title,
            item.details.as_deref(),
            json_string(&item.guidance_ids)?,
            checklist_status(item.status),
            timestamp_string(&item.created_at),
            timestamp_string(&item.updated_at),
            item.outcome.as_deref(),
        ])
        .map_err(sqlite_err)?;
    }
    Ok(())
}

pub(crate) fn insert_inbox_items(
    tx: &Transaction<'_>,
    session_id: &SessionId,
    items: &[InboxItem],
) -> Result<()> {
    let mut stmt = tx
        .prepare(&sql("insert_inbox_item", &[]))
        .map_err(sqlite_err)?;
    for item in items {
        stmt.execute(params![
            &item.id,
            session_id,
            &item.message,
            item.source.as_deref(),
            item.channel.as_deref(),
            inbox_status(item.status),
            i64::from(item.attempts),
            opt_timestamp_string(item.last_attempt_at.as_ref()),
            timestamp_string(&item.created_at),
            opt_timestamp_string(item.processed_at.as_ref()),
        ])
        .map_err(sqlite_err)?;
    }
    Ok(())
}

pub(crate) fn insert_session_guidance(
    tx: &Transaction<'_>,
    session_id: &SessionId,
    guidance: &[SessionGuidance],
) -> Result<()> {
    let mut stmt = tx
        .prepare(&sql("insert_session_guidance", &[]))
        .map_err(sqlite_err)?;
    for entry in guidance {
        stmt.execute(params![
            &entry.id,
            session_id,
            &entry.name,
            &entry.guidance,
            json_string(&entry.tags)?,
            timestamp_string(&entry.created_at),
            timestamp_string(&entry.updated_at),
        ])
        .map_err(sqlite_err)?;
    }
    Ok(())
}

pub(crate) fn insert_scheduled_tasks(
    tx: &Transaction<'_>,
    session_id: &SessionId,
    tasks: &[ScheduledTask],
) -> Result<()> {
    let mut stmt = tx
        .prepare(&sql("insert_scheduled_task", &[]))
        .map_err(sqlite_err)?;
    for task in tasks {
        stmt.execute(params![
            &task.id,
            session_id,
            &task.title,
            &task.prompt,
            &task.schedule,
            scheduled_delivery(task.delivery),
            json_string(&task.guidance_ids)?,
            task.enabled as i64,
            opt_timestamp_string(task.last_run_at.as_ref()),
            opt_timestamp_string(task.next_run_at.as_ref()),
            timestamp_string(&task.created_at),
            timestamp_string(&task.updated_at),
        ])
        .map_err(sqlite_err)?;
    }
    Ok(())
}

pub(crate) fn upsert_message_feedback(
    tx: &Transaction<'_>,
    session_id: &SessionId,
    message_id: i64,
    rating: FeedbackRating,
    note: Option<&str>,
    now: &Timestamp,
) -> Result<()> {
    tx.execute(
        &sql("upsert_message_feedback", &[]),
        params![
            session_id,
            message_id,
            feedback_rating(rating),
            note,
            timestamp_string(now),
            timestamp_string(now),
        ],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

pub(crate) fn delete_message_feedback(
    tx: &Transaction<'_>,
    session_id: &SessionId,
    message_id: i64,
) -> Result<()> {
    tx.execute(
        &sql("delete_message_feedback", &[]),
        params![session_id, message_id],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

pub(crate) fn insert_session_feedback(
    tx: &Transaction<'_>,
    session_id: &SessionId,
    feedback: &SessionFeedback,
) -> Result<()> {
    tx.execute(
        &sql("insert_session_feedback", &[]),
        params![
            &feedback.id,
            session_id,
            &feedback.text,
            timestamp_string(&feedback.created_at),
        ],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

pub(crate) fn delete_session_feedback(
    tx: &Transaction<'_>,
    session_id: &SessionId,
    feedback_id: &str,
) -> Result<()> {
    tx.execute(
        &sql("delete_session_feedback", &[]),
        params![session_id, feedback_id],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

pub(crate) fn insert_prompt_draft(tx: &Transaction<'_>, draft: &PromptDraft) -> Result<()> {
    tx.execute(
        &sql("insert_prompt_draft", &[]),
        params![
            &draft.id,
            &draft.title,
            &draft.body,
            json_string(&draft.tags)?,
            timestamp_string(&draft.created_at),
            timestamp_string(&draft.updated_at),
        ],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

/// Replace a draft's content in place. Returns whether a row was updated —
/// `false` is the caller's not-found signal.
pub(crate) fn update_prompt_draft(tx: &Transaction<'_>, draft: &PromptDraft) -> Result<bool> {
    let affected = tx
        .execute(
            &sql("update_prompt_draft", &[]),
            params![
                &draft.id,
                &draft.title,
                &draft.body,
                json_string(&draft.tags)?,
                timestamp_string(&draft.updated_at),
            ],
        )
        .map_err(sqlite_err)?;
    Ok(affected == 1)
}

pub(crate) fn delete_prompt_draft(tx: &Transaction<'_>, id: &str) -> Result<()> {
    tx.execute(&sql("delete_prompt_draft", &[]), params![id])
        .map_err(sqlite_err)?;
    Ok(())
}
