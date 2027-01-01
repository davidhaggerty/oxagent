use super::*;
use std::collections::HashMap;
pub(crate) fn row_to_benchmark(row: &rusqlite::Row<'_>) -> rusqlite::Result<BenchmarkDefinition> {
    Ok(BenchmarkDefinition {
        benchmark_id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        cell_concurrency: row.get(3)?,
        version: row.get(4)?,
        created_at: parse_timestamp(&row.get::<_, String>(5)?)?,
        updated_at: parse_timestamp(&row.get::<_, String>(6)?)?,
        tasks: Vec::new(),
    })
}

pub(crate) fn read_benchmark_tasks(
    conn: &Connection,
    benchmark_id: &str,
) -> Result<Vec<BenchmarkTask>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_benchmark_tasks", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![benchmark_id], row_to_benchmark_task)
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

/// Grouped sibling of [`read_benchmark_tasks`](Self::read_benchmark_tasks):
/// every task for every benchmark id in one round-trip (the `IN`-batch
/// pattern `read_benchmark_task_runs_grouped` uses), bucketed by benchmark
/// id. Task order within a bucket is the SQL's `benchmark_id, ordinal`
/// order — the per-benchmark read's ordinal order.
pub(crate) fn read_benchmark_tasks_grouped(
    conn: &Connection,
    benchmark_ids: &[String],
) -> Result<HashMap<String, Vec<BenchmarkTask>>> {
    if benchmark_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let placeholders = (1..=benchmark_ids.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let query = sql(
        "read_benchmark_tasks_for_benchmarks",
        &[("in_clause", &placeholders)],
    );
    let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(benchmark_ids.iter()), |row| {
            Ok((row.get::<_, String>(1)?, row_to_benchmark_task(row)?))
        })
        .map_err(sqlite_err)?;
    let mut grouped: HashMap<String, Vec<BenchmarkTask>> = HashMap::new();
    for row in rows {
        let (benchmark_id, task) = row.map_err(sqlite_err)?;
        grouped.entry(benchmark_id).or_default().push(task);
    }
    Ok(grouped)
}

pub(crate) fn row_to_benchmark_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<BenchmarkTask> {
    Ok(BenchmarkTask {
        task_id: row.get(0)?,
        benchmark_id: row.get(1)?,
        ordinal: row.get(2)?,
        name: row.get(3)?,
        description: row.get(4)?,
        prompt: row.get(5)?,
        fixture_kind: row.get(6)?,
        fixture_ref: row.get(7)?,
        allowed_tools: parse_json_vec(&row.get::<_, String>(8)?)?,
        allowed_skills: parse_json_vec(&row.get::<_, String>(9)?)?,
        verification_commands: parse_json_vec(&row.get::<_, String>(10)?)?,
        scoring_rules: parse_json_value(&row.get::<_, String>(11)?)?,
        max_iterations: row.get(12)?,
        turn_text_char_cap: row.get::<_, Option<u32>>(24)?.map(|cap| cap as usize),
        timeout_seconds: row.get(13)?,
        protected_paths: parse_json_vec(&row.get::<_, String>(14)?)?,
        command_policy: parse_json(&row.get::<_, String>(15)?)?,
        network_policy: parse_json(&row.get::<_, String>(16)?)?,
        attachments: parse_json(&row.get::<_, String>(17)?)?,
        allow_tools_on_image_turns: row.get::<_, bool>(18)?,
        harness_features: parse_json_vec(&row.get::<_, String>(19)?)?,
        created_at: parse_timestamp(&row.get::<_, String>(20)?)?,
        updated_at: parse_timestamp(&row.get::<_, String>(21)?)?,
        render_check: row
            .get::<_, Option<String>>(22)?
            .as_deref()
            .map(parse_json)
            .transpose()?,
        additional_write_roots: parse_json_vec(&row.get::<_, String>(23)?)?,
    })
}

pub(crate) fn row_to_benchmark_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<BenchmarkRun> {
    Ok(BenchmarkRun {
        run_id: row.get(0)?,
        benchmark_id: row.get(1)?,
        status: row.get(2)?,
        target_agents: parse_json_vec(&row.get::<_, String>(3)?)?,
        started_at: parse_timestamp(&row.get::<_, String>(4)?)?,
        finished_at: opt_parsed_timestamp(row.get(5)?)?,
        score: row.get(6)?,
        passed: row.get(7)?,
        failed: row.get(8)?,
        metadata: parse_json_value(&row.get::<_, String>(9)?)?,
        created_at: parse_timestamp(&row.get::<_, String>(10)?)?,
        updated_at: parse_timestamp(&row.get::<_, String>(11)?)?,
        // `label` and `definition_version` are appended last to every SELECT
        // list (see 50_benchmarks.sql) so adding them didn't shift the
        // preceding positional indices.
        label: row.get(12)?,
        definition_version: row.get(13)?,
        task_runs: Vec::new(),
    })
}

pub(crate) fn read_benchmark_task_runs(
    conn: &Connection,
    run_id: &str,
) -> Result<Vec<BenchmarkTaskRun>> {
    let mut stmt = conn
        .prepare_cached(&sql("read_benchmark_task_runs", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![run_id], row_to_benchmark_task_run)
        .map_err(sqlite_err)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sqlite_err)
}

/// Fetch the task runs for a whole page of runs in a single query, returning
/// them bucketed by `run_id`. This replaces the previous per-run `IN`-loop
/// (one query per run) so listing N runs costs 2 queries total instead of N+1.
///
/// The order produced by the SQL (`ORDER BY run_id, target_agent, task_id`)
/// matches the per-run query's order within each bucket, so callers observe the
/// same per-run ordering as before.
pub(crate) fn read_benchmark_task_runs_grouped(
    conn: &Connection,
    run_ids: &[String],
) -> Result<HashMap<String, Vec<BenchmarkTaskRun>>> {
    if run_ids.is_empty() {
        return Ok(HashMap::new());
    }
    // Build `?1, ?2, ...` placeholders and substitute into the SQL template.
    // We bind the same values positionally via `params_from_iter`.
    let placeholders = (1..=run_ids.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let query = sql(
        "read_benchmark_task_runs_for_runs",
        &[("in_clause", &placeholders)],
    );
    let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(run_ids.iter()), |row| {
            Ok((row.get::<_, String>(1)?, row_to_benchmark_task_run(row)?))
        })
        .map_err(sqlite_err)?;
    let mut grouped: HashMap<String, Vec<BenchmarkTaskRun>> = HashMap::new();
    for row in rows {
        let (run_id, task_run) = row.map_err(sqlite_err)?;
        grouped.entry(run_id).or_default().push(task_run);
    }
    Ok(grouped)
}

pub(crate) fn row_to_benchmark_task_run(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<BenchmarkTaskRun> {
    Ok(BenchmarkTaskRun {
        task_run_id: row.get(0)?,
        run_id: row.get(1)?,
        task_id: row.get(2)?,
        target_agent: row.get(3)?,
        requested_agent: row.get(4)?,
        selected_agent: row.get(5)?,
        model: row.get(6)?,
        provider_type: row.get(7)?,
        receipt_id: row.get(8)?,
        status: row.get(9)?,
        score: row.get(10)?,
        passed: row.get::<_, i64>(11)? != 0,
        duration_ms: row.get(12)?,
        tool_call_count: row.get(13)?,
        disallowed_tool_attempt_count: row.get(14)?,
        verification_count: row.get(15)?,
        verification_failed_count: row.get(16)?,
        changed_file_count: row.get(17)?,
        failure_reason: row.get(18)?,
        failure_category: row.get(19)?,
        prompt_tokens: row.get::<_, i64>(20)? as usize,
        completion_tokens: row.get::<_, i64>(21)? as usize,
        total_tokens: row.get::<_, i64>(22)? as usize,
        cached_input_tokens: row.get::<_, i64>(23)? as usize,
        cache_write_tokens: row.get::<_, i64>(24)? as usize,
        cache_miss_tokens: row.get::<_, i64>(25)? as usize,
        cache_breakdown_calls: row.get::<_, i64>(26)? as usize,
        estimated_cost_usd: row.get(27)?,
        pricing_revision: row.get(28)?,
        scoring_details: parse_json_value(&row.get::<_, String>(29)?)?,
        created_at: parse_timestamp(&row.get::<_, String>(30)?)?,
        updated_at: parse_timestamp(&row.get::<_, String>(31)?)?,
        review_state: row.get(32)?,
        review_note: row.get(33)?,
        reviewed_at: row.get(34)?,
    })
}

pub(crate) fn row_to_benchmark_scorecard(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<BenchmarkScorecard> {
    Ok(BenchmarkScorecard {
        scorecard_id: row.get(0)?,
        run_id: row.get(1)?,
        format: row.get(2)?,
        content: row.get(3)?,
        summary_json: parse_json_value(&row.get::<_, String>(4)?)?,
        created_at: parse_timestamp(&row.get::<_, String>(5)?)?,
        updated_at: parse_timestamp(&row.get::<_, String>(6)?)?,
    })
}

impl SqliteMemoryStore {
    pub fn upsert_benchmark(&self, benchmark: &BenchmarkDefinition) -> Result<BenchmarkDefinition> {
        let mut conn = self.conn()?;
        // Immediate: this write transaction reads `benchmark_has_runs` before
        // its first write. A deferred tx would pin a WAL read snapshot, and a
        // concurrent writer between the SELECT and the first write would fail
        // with `SQLITE_BUSY_SNAPSHOT` — which `busy_timeout` does not retry.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_err)?;

        // If benchmark runs already exist, reject the update. Benchmark definitions
        // must be immutable once runs reference them, otherwise historical task_runs
        // would either be deleted (via CASCADE) or reference a divergent definition.
        let has_runs: Option<i64> = tx
            .query_row(
                &sql("benchmark_has_runs", &[]),
                params![&benchmark.benchmark_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_err)?;

        if has_runs.is_some() {
            return Err(Error::Memory(format!(
                "Benchmark '{}' cannot be modified because runs already exist. \
                 Benchmark definitions are immutable once executed.",
                benchmark.benchmark_id
            )));
        }

        // Version is server-authoritative: the upsert SQL bumps version by one on
        // conflict (update) and keeps the caller's value on first insert (create).
        // updated_at is stamped here so a caller can't freeze the timestamp.
        let now = chrono::Utc::now();
        let mut stored = benchmark.clone();
        stored.updated_at = now;
        for task in &mut stored.tasks {
            task.updated_at = now;
        }

        tx.execute(
            &sql("upsert_benchmark", &[]),
            params![
                &stored.benchmark_id,
                &stored.name,
                stored.description.as_deref(),
                stored.cell_concurrency,
                stored.version,
                timestamp_string(&stored.created_at),
                timestamp_string(&stored.updated_at),
            ],
        )
        .map_err(sqlite_err)?;
        tx.execute(
            &sql("delete_benchmark_tasks", &[]),
            params![&stored.benchmark_id],
        )
        .map_err(sqlite_err)?;
        // Prepare once, rebind per task (avoids rusqlite's per-call re-parse).
        {
            let mut stmt = tx
                .prepare(&sql("insert_benchmark_task", &[]))
                .map_err(sqlite_err)?;
            for task in &stored.tasks {
                stmt.execute(params![
                    &task.task_id,
                    &task.benchmark_id,
                    task.ordinal,
                    &task.name,
                    task.description.as_deref(),
                    &task.prompt,
                    &task.fixture_kind,
                    task.fixture_ref.as_deref(),
                    json_string(&task.allowed_tools)?,
                    json_string(&task.allowed_skills)?,
                    json_string(&task.verification_commands)?,
                    json_string(&task.scoring_rules)?,
                    task.max_iterations,
                    task.timeout_seconds,
                    json_string(&task.protected_paths)?,
                    json_string(&task.command_policy)?,
                    json_string(&task.network_policy)?,
                    json_string(&task.attachments)?,
                    task.allow_tools_on_image_turns,
                    json_string(&task.harness_features)?,
                    timestamp_string(&task.created_at),
                    timestamp_string(&task.updated_at),
                    match &task.render_check {
                        Some(config) => Some(json_string(config)?),
                        None => None,
                    },
                    json_string(&task.additional_write_roots)?,
                    task.turn_text_char_cap
                        .map(i64::try_from)
                        .transpose()
                        .map_err(|e| Error::Memory(e.to_string()))?,
                ])
                .map_err(sqlite_err)?;
            }
        }
        tx.commit().map_err(sqlite_err)?;

        // Re-read the stored row so the returned version reflects the SQL's
        // conflict-branch bump (the caller-supplied version is ignored on update).
        // Falls back to the stamped copy if the read fails, so a transient read
        // error never masks a successful write.
        Ok(self.get_benchmark(&stored.benchmark_id)?.unwrap_or(stored))
    }

    pub fn list_benchmarks(&self) -> Result<Vec<BenchmarkDefinition>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_benchmarks", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt.query_map([], row_to_benchmark).map_err(sqlite_err)?;
        let mut benchmarks = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)?;
        // Tasks arrive in one grouped read (a per-benchmark read here was
        // 1 + N queries per catalog view); bucket by benchmark_id, then
        // assign in list order. Definitions without tasks simply miss the
        // bucket.
        let ids: Vec<String> = benchmarks
            .iter()
            .map(|benchmark| benchmark.benchmark_id.clone())
            .collect();
        let mut grouped = read_benchmark_tasks_grouped(&conn, &ids)?;
        for benchmark in &mut benchmarks {
            benchmark.tasks = grouped.remove(&benchmark.benchmark_id).unwrap_or_default();
        }
        Ok(benchmarks)
    }

    /// Every benchmark_id that has at least one run, anywhere in the table. This
    /// is the exact, window-independent basis for the UI's "locked" state: a
    /// definition is immutable once it has any run, whether or not that run falls
    /// inside the loaded results window. A single DISTINCT read beats probing
    /// each benchmark_id with `benchmark_has_runs`.
    pub fn benchmark_ids_with_runs(&self) -> Result<std::collections::HashSet<String>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("benchmark_run_benchmark_ids", &[]))
            .map_err(sqlite_err)?;
        let ids = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sqlite_err)?
            .collect::<std::result::Result<std::collections::HashSet<_>, _>>()
            .map_err(sqlite_err)?;
        Ok(ids)
    }

    /// Whether a definition row exists — the cheap probe a run owner uses
    /// before persisting, so a definition deleted mid-flight is a known state
    /// rather than an FK violation.
    pub fn benchmark_exists(&self, benchmark_id: &str) -> Result<bool> {
        let conn = self.conn()?;
        let found: Option<i64> = conn
            .query_row(
                &sql("benchmark_exists", &[]),
                params![benchmark_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_err)?;
        Ok(found.is_some())
    }

    /// Whether this profile has already seen the shipped template. The marker
    /// is written whether or not the definition had to be created, so a
    /// deliberate delete is not undone by every subsequent start.
    pub fn benchmark_template_installed(&self, template_id: &str) -> Result<bool> {
        let conn = self.conn()?;
        let found: Option<i64> = conn
            .query_row(
                &sql("benchmark_template_installed", &[]),
                params![template_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_err)?;
        Ok(found.is_some())
    }

    pub fn mark_benchmark_template_installed(&self, template_id: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("mark_benchmark_template_installed", &[]),
            params![template_id, timestamp_string(&chrono::Utc::now())],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    pub fn get_benchmark(&self, benchmark_id: &str) -> Result<Option<BenchmarkDefinition>> {
        let conn = self.conn()?;
        let mut benchmark = conn
            .query_row(
                &sql("get_benchmark", &[]),
                params![benchmark_id],
                row_to_benchmark,
            )
            .optional()
            .map_err(sqlite_err)?;
        if let Some(benchmark) = &mut benchmark {
            benchmark.tasks = read_benchmark_tasks(&conn, benchmark_id)?;
        }
        Ok(benchmark)
    }

    pub fn upsert_benchmark_run(&self, run: &BenchmarkRun) -> Result<()> {
        let mut conn = self.conn()?;
        // Immediate: this transaction reads the definition probe before its
        // first write. A deferred tx would pin a WAL read snapshot, and a
        // concurrent writer between the probe and the insert fails with
        // `SQLITE_BUSY_SNAPSHOT` — which `busy_timeout` does not retry.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_err)?;
        // A definition is the run's FK parent and its delete cascades this row
        // away, so a persist arriving after that delete is a resurrection
        // attempt. Naming it here keeps the operator's own delete from reading
        // as `FOREIGN KEY constraint failed` ("is the DB broken?").
        let definition_exists: Option<i64> = tx
            .query_row(
                &sql("benchmark_exists", &[]),
                params![&run.benchmark_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_err)?;
        if definition_exists.is_none() {
            return Err(Error::Memory(format!(
                "Benchmark definition '{}' no longer exists, so run '{}' cannot be persisted: \
                 the definition was deleted while the run was in flight and its delete cascaded \
                 the run away",
                run.benchmark_id, run.run_id
            )));
        }
        tx.execute(
            &sql("upsert_benchmark_run", &[]),
            params![
                &run.run_id,
                &run.benchmark_id,
                &run.status,
                json_string(&run.target_agents)?,
                timestamp_string(&run.started_at),
                opt_timestamp_string(run.finished_at.as_ref()),
                run.score,
                run.passed,
                run.failed,
                json_string(&run.metadata)?,
                timestamp_string(&run.created_at),
                timestamp_string(&run.updated_at),
                run.label.as_deref(),
                run.definition_version,
            ],
        )
        .map_err(sqlite_err)?;
        tx.execute(
            &sql("delete_benchmark_task_runs", &[]),
            params![&run.run_id],
        )
        .map_err(sqlite_err)?;
        // Prepare once, rebind per task_run (avoids rusqlite's per-call re-parse).
        {
            let mut stmt = tx
                .prepare(&sql("insert_benchmark_task_run", &[]))
                .map_err(sqlite_err)?;
            for task_run in &run.task_runs {
                stmt.execute(params![
                    &task_run.task_run_id,
                    &task_run.run_id,
                    &task_run.task_id,
                    &task_run.target_agent,
                    task_run.requested_agent.as_deref(),
                    task_run.selected_agent.as_deref(),
                    task_run.model.as_deref(),
                    task_run.provider_type.as_deref(),
                    task_run.receipt_id.as_deref(),
                    &task_run.status,
                    task_run.score,
                    if task_run.passed { 1 } else { 0 },
                    task_run.duration_ms,
                    task_run.tool_call_count,
                    task_run.disallowed_tool_attempt_count,
                    task_run.verification_count,
                    task_run.verification_failed_count,
                    task_run.changed_file_count,
                    task_run.failure_reason.as_deref(),
                    task_run.failure_category.as_deref(),
                    task_run.prompt_tokens as i64,
                    task_run.completion_tokens as i64,
                    task_run.total_tokens as i64,
                    task_run.cached_input_tokens as i64,
                    task_run.cache_write_tokens as i64,
                    task_run.cache_miss_tokens as i64,
                    task_run.cache_breakdown_calls as i64,
                    task_run.estimated_cost_usd,
                    task_run.pricing_revision.as_deref(),
                    json_string(&task_run.scoring_details)?,
                    timestamp_string(&task_run.created_at),
                    timestamp_string(&task_run.updated_at),
                    task_run.review_state.as_deref(),
                    task_run.review_note.as_deref(),
                    task_run.reviewed_at.as_deref(),
                ])
                .map_err(sqlite_err)?;
            }
        }
        tx.commit().map_err(sqlite_err)
    }

    /// Tokens spent so far by a run's cells — the LIVE figure.
    ///
    /// A benchmark cell's `benchmark_task_runs` row exists only after the cell
    /// finalizes, so a running run's spend is invisible in that table; the
    /// per-iteration `agent_run_steps` checkpoint is where a live cell's tokens
    /// already are. This sums them across the run's own sessions (the harness
    /// session plus every `benchmark-task:` cell session).
    pub fn benchmark_run_live_tokens(&self, run_id: &str) -> Result<(i64, i64, i64)> {
        let conn = self.conn()?;
        conn.query_row(
            &sql("benchmark_run_live_tokens", &[]),
            params![
                format!("benchmark:{run_id}"),
                format!("benchmark-task:{run_id}%")
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(sqlite_err)
    }

    /// Persist an operator's verdict on a human-review benchmark cell.
    ///
    /// The verdict-derived columns (`status`, `score`, `passed`,
    /// `failure_reason`) are computed by the scoring layer — it owns what a
    /// verdict means — and written here in one statement, so a reader can never
    /// observe a cell half-reviewed.
    #[allow(clippy::too_many_arguments)]
    pub fn record_benchmark_task_review(
        &self,
        run_id: &str,
        task_run_id: &str,
        review_state: &str,
        review_note: Option<&str>,
        reviewed_at: &str,
        status: &str,
        score: f64,
        passed: bool,
        failure_reason: Option<&str>,
    ) -> Result<usize> {
        let conn = self.conn()?;
        conn.execute(
            &sql("update_benchmark_task_review", &[]),
            params![
                run_id,
                task_run_id,
                review_state,
                review_note,
                reviewed_at,
                status,
                score,
                if passed { 1 } else { 0 },
                failure_reason,
                reviewed_at,
            ],
        )
        .map_err(sqlite_err)
    }

    /// Stamp a seeded run's ablation group + arm columns (B2).
    pub fn link_benchmark_run_ablation(
        &self,
        run_id: &str,
        group_id: &str,
        arm_name: &str,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("link_benchmark_run_ablation", &[]),
            params![
                run_id,
                group_id,
                arm_name,
                timestamp_string(&chrono::Utc::now())
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Group membership: (run_id, arm_name) rows in arm-name order.
    pub fn list_benchmark_runs_in_ablation_group(
        &self,
        group_id: &str,
    ) -> Result<Vec<(String, Option<String>)>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_benchmark_runs_in_ablation_group", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![group_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    pub fn get_benchmark_run(&self, run_id: &str) -> Result<Option<BenchmarkRun>> {
        let conn = self.conn()?;
        let mut run = conn
            .query_row(
                &sql("get_benchmark_run", &[]),
                params![run_id],
                row_to_benchmark_run,
            )
            .optional()
            .map_err(sqlite_err)?;
        if let Some(run) = &mut run {
            run.task_runs = read_benchmark_task_runs(&conn, run_id)?;
        }
        Ok(run)
    }

    pub fn list_benchmark_runs(&self, query: &BenchmarkRunQuery) -> Result<Vec<BenchmarkRun>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_benchmark_runs", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(
                params![
                    query.benchmark_id.as_deref(),
                    query.target_agent.as_deref(),
                    query.status.as_deref(),
                    query.limit.clamp(1, 500) as i64,
                    query.offset as i64,
                ],
                row_to_benchmark_run,
            )
            .map_err(sqlite_err)?;
        let mut runs = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)?;
        // Fetch every run's task runs in a single query (bucketed by run_id)
        // instead of one query per run — listing N runs costs 2 queries total.
        let run_ids: Vec<String> = runs.iter().map(|r| r.run_id.clone()).collect();
        let mut grouped = read_benchmark_task_runs_grouped(&conn, &run_ids)?;
        for run in &mut runs {
            run.task_runs = grouped.remove(&run.run_id).unwrap_or_default();
        }
        Ok(runs)
    }

    pub fn upsert_benchmark_scorecard(&self, scorecard: &BenchmarkScorecard) -> Result<()> {
        self.conn()?
            .execute(
                &sql("upsert_benchmark_scorecard", &[]),
                params![
                    &scorecard.scorecard_id,
                    &scorecard.run_id,
                    &scorecard.format,
                    &scorecard.content,
                    json_string(&scorecard.summary_json)?,
                    timestamp_string(&scorecard.created_at),
                    timestamp_string(&scorecard.updated_at),
                ],
            )
            .map_err(sqlite_err)?;
        Ok(())
    }

    pub fn get_benchmark_scorecard(
        &self,
        run_id: &str,
        format: &str,
    ) -> Result<Option<BenchmarkScorecard>> {
        self.conn()?
            .query_row(
                &sql("get_benchmark_scorecard", &[]),
                params![run_id, format],
                row_to_benchmark_scorecard,
            )
            .optional()
            .map_err(sqlite_err)
    }

    /// Delete a benchmark definition, its tasks, all associated runs, task runs,
    /// and scorecards. Uses a transaction so the cascade is atomic. Also
    /// reclaims each run's hidden sessions (`benchmark:<run_id>` +
    /// `benchmark-task:<run_id>:…`, with their messages, agent runs, and flight
    /// receipts — see [`Self::delete_benchmark_run`]).
    pub fn delete_benchmark(&self, benchmark_id: &str) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        // Run ids are needed after the runs are purged, so collect them first.
        let run_ids: Vec<String> = {
            let mut stmt = tx
                .prepare(&sql("benchmark_run_ids_by_benchmark", &[]))
                .map_err(sqlite_err)?;
            let rows = stmt
                .query_map(params![benchmark_id], |row| row.get::<_, String>(0))
                .map_err(sqlite_err)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(sqlite_err)?
        };
        tx.execute(
            &sql("purge_benchmark_scorecards_by_benchmark", &[]),
            params![benchmark_id],
        )
        .map_err(sqlite_err)?;
        tx.execute(
            &sql("purge_benchmark_task_runs_by_benchmark", &[]),
            params![benchmark_id],
        )
        .map_err(sqlite_err)?;
        tx.execute(
            &sql("purge_benchmark_runs_by_benchmark", &[]),
            params![benchmark_id],
        )
        .map_err(sqlite_err)?;
        tx.execute(&sql("delete_benchmark_tasks", &[]), params![benchmark_id])
            .map_err(sqlite_err)?;
        tx.execute(&sql("purge_benchmark", &[]), params![benchmark_id])
            .map_err(sqlite_err)?;
        for run_id in &run_ids {
            Self::purge_benchmark_hidden_sessions(&tx, run_id)?;
        }
        tx.commit().map_err(sqlite_err)
    }

    /// Delete a benchmark run, its task runs, and its scorecard — plus the
    /// runner's hidden sessions (`benchmark:<run_id>` + `benchmark-task:
    /// <run_id>:…`). They hold messages, agent runs, and flight receipts
    /// (with `changes_diff` blobs up to 512 KiB each) that would otherwise
    /// stay stranded in the DB after the run row is gone.
    pub fn delete_benchmark_run(&self, run_id: &str) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        tx.execute(&sql("purge_benchmark_scorecard", &[]), params![run_id])
            .map_err(sqlite_err)?;
        tx.execute(&sql("delete_benchmark_task_runs", &[]), params![run_id])
            .map_err(sqlite_err)?;
        tx.execute(&sql("purge_benchmark_run", &[]), params![run_id])
            .map_err(sqlite_err)?;
        Self::purge_benchmark_hidden_sessions(&tx, run_id)?;
        tx.commit().map_err(sqlite_err)
    }

    /// Drop one cell from a run, and that cell's sessions with it.
    ///
    /// A retry re-executes the cell through the runner's normal resume path,
    /// which skips every `(task_id, target_agent)` still in
    /// `benchmark_task_runs` — so the row must go first. The cell's sessions go
    /// with it because their ids are deterministic
    /// (`benchmark-task:<run>:<target>:<task>`), which would otherwise hand the
    /// retried cell the failed attempt's transcript as opening context. The
    /// caller (runtime `retry_cell`) only reaches this for a terminal run whose
    /// cell is not live, so no worker owns either row.
    pub fn delete_benchmark_cell(&self, run_id: &str, task_run_id: &str) -> Result<usize> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        let removed = tx
            .execute(
                &sql("delete_benchmark_task_run", &[]),
                params![run_id, task_run_id],
            )
            .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(removed)
    }

    /// Delete one cell's sessions (its own plus any `:s<k>` samples). Returns
    /// the number of session rows removed; `0` is normal for a cell that died
    /// before its session existed.
    pub fn delete_benchmark_cell_sessions(
        &self,
        run_id: &str,
        target_ordinal: usize,
        task_ordinal: usize,
    ) -> Result<usize> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        let cell_session = format!("benchmark-task:{run_id}:{target_ordinal}:{task_ordinal}");
        let removed = tx
            .execute(
                &sql("delete_benchmark_cell_sessions", &[]),
                params![cell_session, format!("{cell_session}:s*")],
            )
            .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(removed)
    }

    /// Drop a run's stored scorecard. The scorecard is derived presentation
    /// (`render_scorecard` re-renders it for a terminal run), so the row must
    /// not outlive the measurement it describes — a requeued cell makes it
    /// stale until the run finalizes again.
    pub fn delete_benchmark_scorecard(&self, run_id: &str) -> Result<usize> {
        let conn = self.conn()?;
        conn.execute(&sql("purge_benchmark_scorecard", &[]), params![run_id])
            .map_err(sqlite_err)
    }

    /// Delete every run of one benchmark — run rows, their task runs, and
    /// scorecards (FK cascade) — plus each run's hidden sessions. This is the
    /// unlock for editing: a definition is immutable while runs reference it,
    /// so clearing its run history makes it editable again. Returns the run
    /// count that went.
    pub fn delete_benchmark_runs(&self, benchmark_id: &str) -> Result<usize> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        // Run ids are needed after the runs are purged, so collect them first.
        let run_ids: Vec<String> = {
            let mut stmt = tx
                .prepare(&sql("benchmark_run_ids_by_benchmark", &[]))
                .map_err(sqlite_err)?;
            let rows = stmt
                .query_map(params![benchmark_id], |row| row.get::<_, String>(0))
                .map_err(sqlite_err)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(sqlite_err)?
        };
        let count = run_ids.len();
        tx.execute(
            &sql("purge_benchmark_task_runs_by_benchmark", &[]),
            params![benchmark_id],
        )
        .map_err(sqlite_err)?;
        tx.execute(
            &sql("purge_benchmark_runs_by_benchmark", &[]),
            params![benchmark_id],
        )
        .map_err(sqlite_err)?;
        for run_id in &run_ids {
            Self::purge_benchmark_hidden_sessions(&tx, run_id)?;
        }
        tx.commit().map_err(sqlite_err)?;
        Ok(count)
    }

    /// Terminal benchmark runs (never `queued`/`running` — crash recovery
    /// re-queues those) whose `updated_at` precedes the RFC3339 cutoff,
    /// oldest first. The bulk-purge candidate list behind
    /// `oxagent benchmark purge --older-than-days`; each id is then deleted
    /// through [`Self::delete_benchmark_run`]'s audited cascade.
    pub fn terminal_benchmark_runs_before(&self, cutoff: &str) -> Result<Vec<PurgeCandidateRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("terminal_benchmark_runs_before", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![cutoff], |row| {
                Ok(PurgeCandidateRow {
                    run_id: row.get("run_id")?,
                    benchmark_id: row.get("benchmark_id")?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Terminal runs beyond each benchmark's `keep` newest (per-definition
    /// retention window), oldest first. The count-based bulk-purge candidate
    /// list behind `--keep N`; deletion rides the same audited cascade.
    pub fn terminal_benchmark_runs_beyond_keep(
        &self,
        keep: usize,
    ) -> Result<Vec<PurgeCandidateRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("terminal_benchmark_runs_beyond_keep", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![keep as i64], |row| {
                Ok(PurgeCandidateRow {
                    run_id: row.get("run_id")?,
                    benchmark_id: row.get("benchmark_id")?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Reclaim the runner's hidden sessions for one benchmark run — the run
    /// session (`benchmark:<run_id>`) and its cell sessions
    /// (`benchmark-task:<run_id>:…`). Every `sessions(id)` FK is ON DELETE
    /// CASCADE, so messages, agent runs, and flight receipts (with their
    /// `changes_diff` blobs) are reclaimed with the sessions. Scoped by exact
    /// run-id prefixes (run ids are UUIDs), so operator sessions named
    /// `benchmark:…` are never touched. Runs inside the caller's transaction.
    fn purge_benchmark_hidden_sessions(tx: &Transaction<'_>, run_id: &str) -> Result<()> {
        tx.execute(
            &sql("purge_benchmark_hidden_sessions", &[]),
            params![
                format!("benchmark:{run_id}"),
                format!("benchmark-task:{run_id}:*"),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    // ----- benchmark run leases (cross-process concurrency coordination) -----

    /// Atomically claim a concurrency slot for `run_id`. Returns `true` if the
    /// claim succeeded (a lease row was inserted), `false` if all slots are
    /// occupied by live leases.
    ///
    /// The COUNT guard and the INSERT are a single statement, so they execute
    /// under SQLite's write lock atomically — two processes can never both read
    /// the same live count and both insert.
    pub fn claim_benchmark_lease(
        &self,
        run_id: &str,
        now: &str,
        expires_at: &str,
        max_concurrency: usize,
    ) -> Result<bool> {
        let conn = self.conn()?;
        conn.execute(
            &sql("claim_benchmark_lease", &[]),
            params![run_id, now, expires_at, max_concurrency as i64],
        )
        .map_err(sqlite_err)?;
        Ok(conn.changes() == 1)
    }

    /// Renew a lease: extend `expires_at` and stamp the heartbeat. Returns
    /// `false` if the lease was no longer present (reaped after expiry),
    /// signalling the caller that it has lost its slot and must abort.
    pub fn renew_benchmark_lease(&self, run_id: &str, now: &str, expires_at: &str) -> Result<bool> {
        let conn = self.conn()?;
        conn.execute(
            &sql("renew_benchmark_lease", &[]),
            params![run_id, now, expires_at],
        )
        .map_err(sqlite_err)?;
        Ok(conn.changes() == 1)
    }

    /// Release a lease held for `run_id`. Idempotent — a no-op if the lease
    /// was already reaped or released.
    pub fn release_benchmark_lease(&self, run_id: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(&sql("release_benchmark_lease", &[]), params![run_id])
            .map_err(sqlite_err)?;
        Ok(())
    }

    /// Release a lease only when it was acquired before `acquired_before`
    /// (the recovery sweep's start). A lease claimed after that instant
    /// belongs to a live worker that picked the run up mid-sweep — it must
    /// survive. Returns whether a row was removed.
    pub fn release_stale_benchmark_lease(
        &self,
        run_id: &str,
        acquired_before: &str,
    ) -> Result<bool> {
        let conn = self.conn()?;
        let changed = conn
            .execute(
                &sql("release_stale_benchmark_lease", &[]),
                params![run_id, acquired_before],
            )
            .map_err(sqlite_err)?;
        Ok(changed == 1)
    }

    /// Delete all leases whose deadline has passed. Returns the number reaped.
    pub fn reap_expired_benchmark_leases(&self, now: &str) -> Result<usize> {
        let conn = self.conn()?;
        conn.execute(&sql("reap_expired_benchmark_leases", &[]), params![now])
            .map_err(sqlite_err)?;
        Ok(conn.changes() as usize)
    }

    /// Count leases whose deadline is still in the future.
    pub fn count_live_benchmark_leases(&self, now: &str) -> Result<i64> {
        let conn = self.conn()?;
        let count: i64 = conn
            .query_row(
                &sql("count_live_benchmark_leases", &[]),
                params![now],
                |row| row.get(0),
            )
            .map_err(sqlite_err)?;
        Ok(count)
    }

    /// Run ids whose lease deadline is still in the future. The
    /// abandon-recovery sweep uses this as the authoritative liveness signal:
    /// a run with a live lease is heartbeated by a live process and must not
    /// be reaped regardless of its `updated_at` freshness.
    pub fn list_live_benchmark_lease_run_ids(&self, now: &str) -> Result<Vec<String>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_live_benchmark_lease_run_ids", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![now], |row| row.get(0))
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<String>, _>>()
            .map_err(sqlite_err)
    }
}
