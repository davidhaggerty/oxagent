use super::*;

pub(crate) fn finalize_flight_receipt_children(
    tx: &Transaction<'_>,
    receipt: &FlightReceipt,
) -> Result<()> {
    // Each child-table upsert loop prepares its statement once and rebinds per
    // row — the rusqlite-recommended bulk-write pattern. Upserting (rather
    // than delete-all + reinsert) keeps a re-finalize of a checkpointed
    // receipt content-identical instead of rewriting every row.
    {
        let mut stmt = tx
            .prepare(&sql("upsert_flight_receipt_tool_call", &[]))
            .map_err(sqlite_err)?;
        for item in &receipt.tool_calls {
            stmt.execute(params![
                &receipt.receipt_id,
                item.ordinal as i64,
                item.iteration.map(|value| value as i64),
                &item.tool_name,
                json_string(&item.arguments)?,
                item.result_text.as_deref(),
                item.success.map(i64::from),
                item.started_at.as_ref().map(timestamp_string),
                item.finished_at.as_ref().map(timestamp_string),
            ])
            .map_err(sqlite_err)?;
        }
    }
    {
        let mut stmt = tx
            .prepare(&sql("upsert_flight_receipt_approval", &[]))
            .map_err(sqlite_err)?;
        for item in &receipt.command_approvals {
            stmt.execute(params![
                &receipt.receipt_id,
                &item.approval_id,
                &item.command,
                item.reason.as_deref(),
                &item.status,
                timestamp_string(&item.requested_at),
                item.resolved_at.as_ref().map(timestamp_string),
                item.resolved_by.as_deref(),
                item.latency_ms,
            ])
            .map_err(sqlite_err)?;
        }
    }
    {
        let mut stmt = tx
            .prepare(&sql("upsert_flight_receipt_verification", &[]))
            .map_err(sqlite_err)?;
        for item in &receipt.verifications {
            stmt.execute(params![
                &receipt.receipt_id,
                item.ordinal as i64,
                &item.command,
                i64::from(item.success),
                item.exit_code,
                &item.output,
                timestamp_string(&item.executed_at),
            ])
            .map_err(sqlite_err)?;
        }
    }
    {
        let mut stmt = tx
            .prepare(&sql("upsert_flight_receipt_file", &[]))
            .map_err(sqlite_err)?;
        for item in &receipt.files {
            stmt.execute(params![
                &receipt.receipt_id,
                item.ordinal as i64,
                &item.path,
                &item.change_kind,
            ])
            .map_err(sqlite_err)?;
        }
    }
    {
        let mut stmt = tx
            .prepare(&sql("upsert_flight_receipt_event", &[]))
            .map_err(sqlite_err)?;
        for item in &receipt.events {
            stmt.execute(params![
                &receipt.receipt_id,
                item.ordinal as i64,
                item.event_id.as_deref(),
                &item.name,
                item.iteration.map(|value| value as i64),
                &item.message,
                json_string(&item.payload)?,
                timestamp_string(&item.created_at),
            ])
            .map_err(sqlite_err)?;
        }
    }
    {
        let mut stmt = tx
            .prepare(&sql("upsert_flight_receipt_skill", &[]))
            .map_err(sqlite_err)?;
        for item in &receipt.skills {
            stmt.execute(params![
                &receipt.receipt_id,
                item.ordinal as i64,
                &item.skill_name,
                &item.package_hash,
                &item.scope,
                timestamp_string(&item.activated_at),
            ])
            .map_err(sqlite_err)?;
        }
    }
    // End-state authority for length: ordinal-keyed rows past the receipt's
    // high-water are stale (a shorter re-finalize, a cleared receipt) and go.
    tx.execute(
        &sql("delete_flight_receipt_tool_calls_beyond", &[]),
        params![&receipt.receipt_id, receipt.tool_calls.len() as i64],
    )
    .map_err(sqlite_err)?;
    tx.execute(
        &sql("delete_flight_receipt_verifications_beyond", &[]),
        params![&receipt.receipt_id, receipt.verifications.len() as i64],
    )
    .map_err(sqlite_err)?;
    tx.execute(
        &sql("delete_flight_receipt_files_beyond", &[]),
        params![&receipt.receipt_id, receipt.files.len() as i64],
    )
    .map_err(sqlite_err)?;
    tx.execute(
        &sql("delete_flight_receipt_events_beyond", &[]),
        params![&receipt.receipt_id, receipt.events.len() as i64],
    )
    .map_err(sqlite_err)?;
    tx.execute(
        &sql("delete_flight_receipt_skills_beyond", &[]),
        params![&receipt.receipt_id, receipt.skills.len() as i64],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

/// The receipt row's upsert binds, shared by the terminal write (which then
/// reconciles all children) and the checkpoint write (which appends child
/// deltas) so the two can never drift.
pub(crate) fn write_flight_receipt_row(
    tx: &Transaction<'_>,
    receipt: &FlightReceipt,
) -> Result<()> {
    tx.execute(
        &sql("upsert_flight_receipt", &[]),
        params![
            &receipt.receipt_id,
            &receipt.kind,
            &receipt.run_id,
            &receipt.session_id,
            &receipt.thread_id,
            receipt.route_mode.as_deref(),
            receipt.requested_agent.as_deref(),
            receipt.selected_agent.as_deref(),
            normalize_stored_status(&receipt.status),
            receipt.outcome_reason.as_deref(),
            receipt.channel.as_deref(),
            receipt.user_id.as_deref(),
            receipt.model.as_deref(),
            receipt.trigger.as_deref(),
            receipt.workspace_path.as_deref(),
            receipt.branch_name.as_deref(),
            receipt.base_revision.as_deref(),
            receipt.head_revision.as_deref(),
            receipt.started_at.as_ref().map(timestamp_string),
            receipt.finished_at.as_ref().map(timestamp_string),
            receipt.duration_ms,
            receipt.total_tool_calls as i64,
            receipt.verification_count as i64,
            receipt.verification_failed_count as i64,
            receipt.approval_count as i64,
            receipt.approval_denied_count as i64,
            receipt.changed_file_count as i64,
            receipt.changes_diff.as_deref(),
            receipt.final_response.as_deref(),
            receipt.final_reasoning.as_deref(),
            receipt.error.as_deref(),
            receipt.summary.as_deref(),
            receipt.prompt_tokens as i64,
            receipt.completion_tokens as i64,
            receipt.total_tokens as i64,
            json_string(&receipt.metadata)?,
            timestamp_string(&receipt.created_at),
            timestamp_string(&receipt.updated_at),
        ],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

/// Mid-run audit checkpoint for one receipt: upsert the receipt row, then
/// APPEND only each ordinal-keyed child table's rows beyond the store's
/// high-water mark — the checkpoint counterpart of
/// `replace_flight_receipt_children`'s delete-all-then-reinsert. Approval
/// rows are upserted whole: their status evolves (pending → approved/denied)
/// under a stable key. Step-derived child content is immutable once written
/// (a pushed step never changes), so first write == final content; the
/// terminal replace remains the end-state authority.
pub(crate) fn checkpoint_flight_receipt_children(
    tx: &Transaction<'_>,
    receipt: &FlightReceipt,
) -> Result<()> {
    let persisted_through = |name: &str| -> Result<i64> {
        tx.query_row(&sql(name, &[]), params![&receipt.receipt_id], |row| {
            row.get(0)
        })
        .map_err(sqlite_err)
    };
    {
        let past = persisted_through("max_flight_receipt_tool_call_ordinal")?;
        let mut stmt = tx
            .prepare(&sql("upsert_flight_receipt_tool_call", &[]))
            .map_err(sqlite_err)?;
        for item in receipt
            .tool_calls
            .iter()
            .filter(|item| item.ordinal as i64 > past)
        {
            stmt.execute(params![
                &receipt.receipt_id,
                item.ordinal as i64,
                item.iteration.map(|value| value as i64),
                &item.tool_name,
                json_string(&item.arguments)?,
                item.result_text.as_deref(),
                item.success.map(i64::from),
                item.started_at.as_ref().map(timestamp_string),
                item.finished_at.as_ref().map(timestamp_string),
            ])
            .map_err(sqlite_err)?;
        }
    }
    {
        let mut stmt = tx
            .prepare(&sql("upsert_flight_receipt_approval", &[]))
            .map_err(sqlite_err)?;
        for item in &receipt.command_approvals {
            stmt.execute(params![
                &receipt.receipt_id,
                &item.approval_id,
                &item.command,
                item.reason.as_deref(),
                &item.status,
                timestamp_string(&item.requested_at),
                item.resolved_at.as_ref().map(timestamp_string),
                item.resolved_by.as_deref(),
                item.latency_ms,
            ])
            .map_err(sqlite_err)?;
        }
    }
    {
        let past = persisted_through("max_flight_receipt_verification_ordinal")?;
        let mut stmt = tx
            .prepare(&sql("upsert_flight_receipt_verification", &[]))
            .map_err(sqlite_err)?;
        for item in receipt
            .verifications
            .iter()
            .filter(|item| item.ordinal as i64 > past)
        {
            stmt.execute(params![
                &receipt.receipt_id,
                item.ordinal as i64,
                &item.command,
                i64::from(item.success),
                item.exit_code,
                &item.output,
                timestamp_string(&item.executed_at),
            ])
            .map_err(sqlite_err)?;
        }
    }
    {
        let past = persisted_through("max_flight_receipt_file_ordinal")?;
        let mut stmt = tx
            .prepare(&sql("upsert_flight_receipt_file", &[]))
            .map_err(sqlite_err)?;
        for item in receipt
            .files
            .iter()
            .filter(|item| item.ordinal as i64 > past)
        {
            stmt.execute(params![
                &receipt.receipt_id,
                item.ordinal as i64,
                &item.path,
                &item.change_kind,
            ])
            .map_err(sqlite_err)?;
        }
    }
    {
        let past = persisted_through("max_flight_receipt_event_ordinal")?;
        let mut stmt = tx
            .prepare(&sql("upsert_flight_receipt_event", &[]))
            .map_err(sqlite_err)?;
        for item in receipt
            .events
            .iter()
            .filter(|item| item.ordinal as i64 > past)
        {
            stmt.execute(params![
                &receipt.receipt_id,
                item.ordinal as i64,
                item.event_id.as_deref(),
                &item.name,
                item.iteration.map(|value| value as i64),
                &item.message,
                json_string(&item.payload)?,
                timestamp_string(&item.created_at),
            ])
            .map_err(sqlite_err)?;
        }
    }
    {
        let past = persisted_through("max_flight_receipt_skill_ordinal")?;
        let mut stmt = tx
            .prepare(&sql("upsert_flight_receipt_skill", &[]))
            .map_err(sqlite_err)?;
        for item in receipt
            .skills
            .iter()
            .filter(|item| item.ordinal as i64 > past)
        {
            stmt.execute(params![
                &receipt.receipt_id,
                item.ordinal as i64,
                &item.skill_name,
                &item.package_hash,
                &item.scope,
                timestamp_string(&item.activated_at),
            ])
            .map_err(sqlite_err)?;
        }
    }
    Ok(())
}

pub(crate) fn read_flight_tool_calls(
    conn: &Connection,
    receipt_id: &str,
) -> Result<Vec<FlightToolCall>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_flight_receipt_tool_calls", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![receipt_id], |row| {
            Ok(FlightToolCall {
                receipt_id: row.get(0)?,
                ordinal: row.get::<_, i64>(1)? as usize,
                iteration: row.get::<_, Option<i64>>(2)?.map(|value| value as usize),
                tool_name: row.get(3)?,
                arguments: parse_json_value(&row.get::<_, String>(4)?)?,
                result_text: row.get(5)?,
                success: row.get::<_, Option<i64>>(6)?.map(|value| value != 0),
                started_at: opt_parsed_timestamp(row.get(7)?)?,
                finished_at: opt_parsed_timestamp(row.get(8)?)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

pub(crate) fn read_flight_approvals(
    conn: &Connection,
    receipt_id: &str,
) -> Result<Vec<FlightCommandApproval>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_flight_receipt_approvals", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![receipt_id], |row| {
            Ok(FlightCommandApproval {
                receipt_id: row.get(0)?,
                approval_id: row.get(1)?,
                command: row.get(2)?,
                reason: row.get(3)?,
                status: row.get(4)?,
                requested_at: parse_timestamp(&row.get::<_, String>(5)?)?,
                resolved_at: opt_parsed_timestamp(row.get(6)?)?,
                resolved_by: row.get(7)?,
                latency_ms: row.get(8)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

pub(crate) fn read_flight_verifications(
    conn: &Connection,
    receipt_id: &str,
) -> Result<Vec<FlightVerification>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_flight_receipt_verifications", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![receipt_id], |row| {
            Ok(FlightVerification {
                receipt_id: row.get(0)?,
                ordinal: row.get::<_, i64>(1)? as usize,
                command: row.get(2)?,
                success: row.get::<_, i64>(3)? != 0,
                exit_code: row.get(4)?,
                output: row.get(5)?,
                executed_at: parse_timestamp(&row.get::<_, String>(6)?)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

pub(crate) fn read_flight_files(conn: &Connection, receipt_id: &str) -> Result<Vec<FlightFile>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_flight_receipt_files", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![receipt_id], |row| {
            Ok(FlightFile {
                receipt_id: row.get(0)?,
                ordinal: row.get::<_, i64>(1)? as usize,
                path: row.get(2)?,
                change_kind: row.get(3)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

pub(crate) fn read_flight_events(conn: &Connection, receipt_id: &str) -> Result<Vec<FlightEvent>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_flight_receipt_events", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![receipt_id], |row| {
            Ok(FlightEvent {
                receipt_id: row.get(0)?,
                ordinal: row.get::<_, i64>(1)? as usize,
                event_id: row.get(2)?,
                name: row.get(3)?,
                iteration: row.get::<_, Option<i64>>(4)?.map(|value| value as usize),
                message: row.get(5)?,
                payload: parse_json_value(&row.get::<_, String>(6)?)?,
                created_at: parse_timestamp(&row.get::<_, String>(7)?)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

pub(crate) fn read_flight_skills(conn: &Connection, receipt_id: &str) -> Result<Vec<FlightSkill>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_flight_receipt_skills", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![receipt_id], |row| {
            Ok(FlightSkill {
                receipt_id: row.get(0)?,
                ordinal: row.get::<_, i64>(1)? as usize,
                skill_name: row.get(2)?,
                package_hash: row.get(3)?,
                scope: row.get(4)?,
                activated_at: parse_timestamp(&row.get::<_, String>(5)?)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

// ── Grouped child reads ──────────────────────────────────────────────────
//
// `list_flight_receipts(include_children=true)` would otherwise issue 6 child
// queries per receipt (the 6N N+1 pattern). These grouped variants fire one
// query per child table for all receipt ids at once, then bucket the rows by
// `receipt_id` in Rust — the same shape `read_benchmark_task_runs_grouped`
// uses to fix the analogous benchmark N+1. The SQL adds `ORDER BY receipt_id,
// <per-table ordering>` so each bucket preserves the same per-receipt order
// the per-receipt query returned (ordinal / requested_at).
//
// Each query's row layout matches its per-receipt counterpart exactly, so the
// row mappers are identical. The `receipt_id` column (index 0) is read twice:
// once for the bucket key, once inside the row mapper.

/// Build `?1, ?2, ...` placeholders and substitute into the `{in_clause}`
/// template, mirroring `read_benchmark_task_runs_grouped`.
fn grouped_query(name: &str, receipt_ids: &[String]) -> Result<String> {
    let placeholders = (1..=receipt_ids.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(sql(name, &[("in_clause", &placeholders)]).into_owned())
}

pub(crate) fn read_flight_tool_calls_grouped(
    conn: &Connection,
    receipt_ids: &[String],
) -> Result<HashMap<String, Vec<FlightToolCall>>> {
    if receipt_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = grouped_query("read_flight_receipt_tool_calls_for_receipts", receipt_ids)?;
    let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(receipt_ids.iter()), |row| {
            let receipt_id: String = row.get(0)?;
            let tool_call = FlightToolCall {
                receipt_id: receipt_id.clone(),
                ordinal: row.get::<_, i64>(1)? as usize,
                iteration: row.get::<_, Option<i64>>(2)?.map(|value| value as usize),
                tool_name: row.get(3)?,
                arguments: parse_json_value(&row.get::<_, String>(4)?)?,
                result_text: row.get(5)?,
                success: row.get::<_, Option<i64>>(6)?.map(|value| value != 0),
                started_at: opt_parsed_timestamp(row.get(7)?)?,
                finished_at: opt_parsed_timestamp(row.get(8)?)?,
            };
            Ok((receipt_id, tool_call))
        })
        .map_err(sqlite_err)?;
    let mut grouped: HashMap<String, Vec<FlightToolCall>> = HashMap::new();
    for row in rows {
        let (receipt_id, tool_call) = row.map_err(sqlite_err)?;
        grouped.entry(receipt_id).or_default().push(tool_call);
    }
    Ok(grouped)
}

pub(crate) fn read_flight_approvals_grouped(
    conn: &Connection,
    receipt_ids: &[String],
) -> Result<HashMap<String, Vec<FlightCommandApproval>>> {
    if receipt_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = grouped_query("read_flight_receipt_approvals_for_receipts", receipt_ids)?;
    let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(receipt_ids.iter()), |row| {
            let receipt_id: String = row.get(0)?;
            let approval = FlightCommandApproval {
                receipt_id: receipt_id.clone(),
                approval_id: row.get(1)?,
                command: row.get(2)?,
                reason: row.get(3)?,
                status: row.get(4)?,
                requested_at: parse_timestamp(&row.get::<_, String>(5)?)?,
                resolved_at: opt_parsed_timestamp(row.get(6)?)?,
                resolved_by: row.get(7)?,
                latency_ms: row.get(8)?,
            };
            Ok((receipt_id, approval))
        })
        .map_err(sqlite_err)?;
    let mut grouped: HashMap<String, Vec<FlightCommandApproval>> = HashMap::new();
    for row in rows {
        let (receipt_id, approval) = row.map_err(sqlite_err)?;
        grouped.entry(receipt_id).or_default().push(approval);
    }
    Ok(grouped)
}

pub(crate) fn read_flight_verifications_grouped(
    conn: &Connection,
    receipt_ids: &[String],
) -> Result<HashMap<String, Vec<FlightVerification>>> {
    if receipt_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = grouped_query(
        "read_flight_receipt_verifications_for_receipts",
        receipt_ids,
    )?;
    let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(receipt_ids.iter()), |row| {
            let receipt_id: String = row.get(0)?;
            let verification = FlightVerification {
                receipt_id: receipt_id.clone(),
                ordinal: row.get::<_, i64>(1)? as usize,
                command: row.get(2)?,
                success: row.get::<_, i64>(3)? != 0,
                exit_code: row.get(4)?,
                output: row.get(5)?,
                executed_at: parse_timestamp(&row.get::<_, String>(6)?)?,
            };
            Ok((receipt_id, verification))
        })
        .map_err(sqlite_err)?;
    let mut grouped: HashMap<String, Vec<FlightVerification>> = HashMap::new();
    for row in rows {
        let (receipt_id, verification) = row.map_err(sqlite_err)?;
        grouped.entry(receipt_id).or_default().push(verification);
    }
    Ok(grouped)
}

pub(crate) fn read_flight_files_grouped(
    conn: &Connection,
    receipt_ids: &[String],
) -> Result<HashMap<String, Vec<FlightFile>>> {
    if receipt_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = grouped_query("read_flight_receipt_files_for_receipts", receipt_ids)?;
    let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(receipt_ids.iter()), |row| {
            let receipt_id: String = row.get(0)?;
            let file = FlightFile {
                receipt_id: receipt_id.clone(),
                ordinal: row.get::<_, i64>(1)? as usize,
                path: row.get(2)?,
                change_kind: row.get(3)?,
            };
            Ok((receipt_id, file))
        })
        .map_err(sqlite_err)?;
    let mut grouped: HashMap<String, Vec<FlightFile>> = HashMap::new();
    for row in rows {
        let (receipt_id, file) = row.map_err(sqlite_err)?;
        grouped.entry(receipt_id).or_default().push(file);
    }
    Ok(grouped)
}

pub(crate) fn read_flight_events_grouped(
    conn: &Connection,
    receipt_ids: &[String],
) -> Result<HashMap<String, Vec<FlightEvent>>> {
    if receipt_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = grouped_query("read_flight_receipt_events_for_receipts", receipt_ids)?;
    let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(receipt_ids.iter()), |row| {
            let receipt_id: String = row.get(0)?;
            let event = FlightEvent {
                receipt_id: receipt_id.clone(),
                ordinal: row.get::<_, i64>(1)? as usize,
                event_id: row.get(2)?,
                name: row.get(3)?,
                iteration: row.get::<_, Option<i64>>(4)?.map(|value| value as usize),
                message: row.get(5)?,
                payload: parse_json_value(&row.get::<_, String>(6)?)?,
                created_at: parse_timestamp(&row.get::<_, String>(7)?)?,
            };
            Ok((receipt_id, event))
        })
        .map_err(sqlite_err)?;
    let mut grouped: HashMap<String, Vec<FlightEvent>> = HashMap::new();
    for row in rows {
        let (receipt_id, event) = row.map_err(sqlite_err)?;
        grouped.entry(receipt_id).or_default().push(event);
    }
    Ok(grouped)
}

pub(crate) fn read_flight_skills_grouped(
    conn: &Connection,
    receipt_ids: &[String],
) -> Result<HashMap<String, Vec<FlightSkill>>> {
    if receipt_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = grouped_query("read_flight_receipt_skills_for_receipts", receipt_ids)?;
    let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(receipt_ids.iter()), |row| {
            let receipt_id: String = row.get(0)?;
            let skill = FlightSkill {
                receipt_id: receipt_id.clone(),
                ordinal: row.get::<_, i64>(1)? as usize,
                skill_name: row.get(2)?,
                package_hash: row.get(3)?,
                scope: row.get(4)?,
                activated_at: parse_timestamp(&row.get::<_, String>(5)?)?,
            };
            Ok((receipt_id, skill))
        })
        .map_err(sqlite_err)?;
    let mut grouped: HashMap<String, Vec<FlightSkill>> = HashMap::new();
    for row in rows {
        let (receipt_id, skill) = row.map_err(sqlite_err)?;
        grouped.entry(receipt_id).or_default().push(skill);
    }
    Ok(grouped)
}

impl SqliteMemoryStore {
    pub fn upsert_flight_receipt(&self, receipt: &FlightReceipt) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        ensure_session_exists(&tx, &receipt.session_id, &receipt.created_at)?;
        write_flight_receipt_row(&tx, receipt)?;
        finalize_flight_receipt_children(&tx, receipt)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    /// Mid-run audit checkpoint (F-DP-18): the receipt row and only the not-
    /// yet-persisted child rows are written — no delete-all sweep. The
    /// terminal `upsert_flight_receipt` remains the end-state authority.
    pub fn checkpoint_flight_receipt(&self, receipt: &FlightReceipt) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        ensure_session_exists(&tx, &receipt.session_id, &receipt.created_at)?;
        write_flight_receipt_row(&tx, receipt)?;
        checkpoint_flight_receipt_children(&tx, receipt)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    /// Keep the newest `keep` flight receipts for one session, deleting the
    /// rest. The child tables cascade; `benchmark_task_runs.receipt_id` is
    /// ON DELETE SET NULL, so a benchmark run row survives its receipt.
    /// Returns the number of receipts deleted (0 = already within the cap).
    pub fn prune_flight_receipts(&self, session_id: &str, keep: usize) -> Result<usize> {
        let conn = self.conn()?;
        let deleted = conn
            .execute(
                &sql("prune_flight_receipts", &[]),
                params![session_id, keep as i64],
            )
            .map_err(sqlite_err)?;
        Ok(deleted)
    }

    pub fn get_flight_receipt(&self, receipt_id: &str) -> Result<Option<FlightReceipt>> {
        let conn = self.conn()?;
        let mut receipt = conn
            .query_row(
                &sql("get_flight_receipt", &[]),
                params![receipt_id],
                row_to_flight_receipt,
            )
            .optional()
            .map_err(sqlite_err)?;
        if let Some(receipt) = &mut receipt {
            read_flight_receipt_children(&conn, receipt)?;
        }
        Ok(receipt)
    }

    pub fn list_flight_receipts(&self, query: &FlightReceiptQuery) -> Result<Vec<FlightReceipt>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_flight_receipts", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(
                params![
                    query.session_id.as_deref(),
                    query.thread_id.as_deref(),
                    query.route_mode.as_deref(),
                    query.selected_agent.as_deref(),
                    query.kind.as_deref(),
                    query.status.as_deref(),
                    query.limit.clamp(1, 500) as i64,
                ],
                row_to_flight_receipt,
            )
            .map_err(sqlite_err)?;
        let mut receipts = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)?;
        if query.include_children {
            // One round-trip per child table for all receipts (grouped reads),
            // replacing the prior per-receipt 6-query fan-out (6N). See
            // `populate_flight_receipt_children_grouped` for ordering.
            populate_flight_receipt_children_grouped(&conn, &mut receipts)?;
        }
        Ok(receipts)
    }
}
