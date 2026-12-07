//! Provider catalog persistence: API connections (endpoint + secret
//! reference) and model profiles that ride on them.

use super::*;

impl SqliteMemoryStore {
    /// Read the provider catalog and referenced prompts from one SQLite snapshot.
    pub fn read_provider_catalog(path: &Path) -> Result<super::ProviderCatalogRows> {
        let mut conn =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(sqlite_err)?;
        let snapshot = conn.transaction().map_err(sqlite_err)?;
        Ok(super::ProviderCatalogRows {
            connections: Self::list_provider_connections_on(&snapshot)?,
            profiles: Self::list_provider_profiles_on(&snapshot)?,
            prompts: Self::list_system_prompts_on(&snapshot)?,
        })
    }

    /// Insert or replace a provider connection row. The `api_key_ref` is a
    /// pointer into the secrets.json file store (e.g. `file:connection/<id>/api_key`)
    /// — never the key value itself. `request_options_json` / `headers_json`
    /// are the caller's responsibility to serialize.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_provider_connection(
        &self,
        id: &str,
        display_name: Option<&str>,
        base_url: &str,
        api_key_ref: Option<&str>,
        provider_type: Option<&str>,
        api_mode: &str,
        auth_mode: &str,
        timeout_seconds: i64,
        max_retries: i64,
        request_options_json: &str,
        headers_json: &str,
        reasoning_effort: Option<&str>,
        thinking_style: Option<&str>,
        secret_configured: bool,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("upsert_provider_connection", &[]),
            params![
                id,
                display_name,
                base_url,
                api_key_ref,
                provider_type,
                api_mode,
                auth_mode,
                timeout_seconds,
                max_retries,
                request_options_json,
                headers_json,
                reasoning_effort,
                thinking_style,
                secret_configured as i64,
                timestamp_string(&chrono::Utc::now()),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Delete a connection row. Callers must check no profiles reference it
    /// first (the gateway handler enforces this) — the FK is ON DELETE SET NULL
    /// at the DB level so a missed check won't cascade-delete profiles, but it
    /// would orphan them.
    pub fn delete_provider_connection(&self, id: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(&sql("delete_provider_connection", &[]), params![id])
            .map_err(sqlite_err)?;
        Ok(())
    }

    /// All connections, ordered by id. Used by the runtime hydrator.
    pub fn list_provider_connections(&self) -> Result<Vec<ProviderConnectionRow>> {
        let conn = self.conn()?;
        Self::list_provider_connections_on(&conn)
    }

    pub(super) fn list_provider_connections_on(
        conn: &Connection,
    ) -> Result<Vec<ProviderConnectionRow>> {
        let mut stmt = conn
            .prepare(&sql("list_provider_connections", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt.query_map([], |row| {
            Ok(ProviderConnectionRow {
                id: row.get("id")?,
                display_name: row.get("display_name")?,
                base_url: row.get("base_url")?,
                api_key_ref: row.get("api_key_ref")?,
                provider_type: row.get("provider_type")?,
                api_mode: row.get("api_mode")?,
                auth_mode: row.get("auth_mode")?,
                timeout_seconds: row.get("timeout_seconds")?,
                max_retries: row.get("max_retries")?,
                request_options_json: row.get("request_options_json")?,
                headers_json: row.get("headers_json")?,
                reasoning_effort: row.get("reasoning_effort")?,
                thinking_style: row.get("thinking_style")?,
                secret_configured: row.get("secret_configured")?,
            })
        });
        let mut out = Vec::new();
        for row in rows.map_err(sqlite_err)? {
            out.push(row.map_err(sqlite_err)?);
        }
        Ok(out)
    }

    /// Insert or replace a provider profile row. The full column set mirrors
    /// `AgentConfig`; `ordinal` preserves list order across reloads.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_provider_profile(
        &self,
        insert_only: bool,
        id: &str,
        display_name: &str,
        display_name_custom: bool,
        connection_id: Option<&str>,
        base_url: &str,
        api_key_ref: Option<&str>,
        model: &str,
        temperature: f64,
        timeout_seconds: i64,
        max_retries: i64,
        provider_type: Option<&str>,
        api_mode: &str,
        auth_mode: &str,
        experimental_text_tool_protocol: bool,
        recover_leaked_tool_calls: bool,
        vision: bool,
        fallback_providers_json: &str,
        request_options_json: &str,
        headers_json: &str,
        reasoning_effort: Option<&str>,
        thinking_style: Option<&str>,
        secret_configured: bool,
        max_iterations: i64,
        max_history_window: i64,
        max_tool_output_chars: i64,
        compact_mode: bool,
        tool_use_policy: &str,
        inline_images: bool,
        system_prompt_ids_json: &str,
        role: &str,
        ordinal: i64,
        context_window_tokens: Option<i64>,
        stream_output_char_cap: Option<i64>,
        stream_stall_seconds: Option<i64>,
        turn_text_char_cap: Option<i64>,
    ) -> Result<()> {
        let conn = self.conn()?;
        let insert = sql("insert_provider_profile", &[]);
        let statement = if insert_only {
            insert
        } else {
            format!(
                "{insert} {}",
                sql("update_conflicting_provider_profile", &[])
            )
            .into()
        };
        conn.execute(
            &statement,
            params![
                id,
                display_name,
                display_name_custom as i64,
                connection_id,
                base_url,
                api_key_ref,
                model,
                temperature,
                timeout_seconds,
                max_retries,
                provider_type,
                api_mode,
                auth_mode,
                experimental_text_tool_protocol as i64,
                recover_leaked_tool_calls as i64,
                vision as i64,
                fallback_providers_json,
                request_options_json,
                headers_json,
                reasoning_effort,
                thinking_style,
                secret_configured as i64,
                max_iterations,
                max_history_window,
                max_tool_output_chars,
                compact_mode as i64,
                tool_use_policy,
                inline_images as i64,
                system_prompt_ids_json,
                role,
                ordinal,
                context_window_tokens,
                stream_output_char_cap,
                stream_stall_seconds,
                turn_text_char_cap,
                timestamp_string(&chrono::Utc::now()),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Set one profile's swarm role, leaving every other column alone. Returns
    /// `false` when no row carries the id (the caller reports the miss rather
    /// than silently succeeding on nothing).
    pub fn set_provider_profile_role(&self, id: &str, role: &str) -> Result<bool> {
        let conn = self.conn()?;
        let updated = conn
            .execute(
                &sql("set_provider_profile_role", &[]),
                params![role, timestamp_string(&chrono::Utc::now()), id],
            )
            .map_err(sqlite_err)?;
        Ok(updated > 0)
    }

    /// Set one profile's archived latch, leaving every other column alone —
    /// including `model`, which the run history and artifact rows resolve
    /// through. Returns `false` when no row carries the id.
    pub fn set_provider_profile_archived(&self, id: &str, archived: bool) -> Result<bool> {
        let conn = self.conn()?;
        let updated = conn
            .execute(
                &sql("set_provider_profile_archived", &[]),
                params![archived as i64, timestamp_string(&chrono::Utc::now()), id],
            )
            .map_err(sqlite_err)?;
        Ok(updated > 0)
    }

    /// Ids of every profile riding a connection, in stable list order — the
    /// cascade targets for a connection-level archive/restore.
    pub fn list_provider_profile_ids_by_connection(
        &self,
        connection_id: &str,
    ) -> Result<Vec<String>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_provider_profile_ids_by_connection", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt.query_map(params![connection_id], |row| row.get(0));
        let mut out = Vec::new();
        for row in rows.map_err(sqlite_err)? {
            out.push(row.map_err(sqlite_err)?);
        }
        Ok(out)
    }

    /// Latch every profile on a connection at once — the wholesale write
    /// behind a canceled provider subscription. Like the per-profile write,
    /// it touches only the latch and the timestamp. Returns the number of
    /// rows matched; zero is a valid answer for a connection with no
    /// profiles, not an error.
    pub fn set_provider_profiles_archived_by_connection(
        &self,
        connection_id: &str,
        archived: bool,
    ) -> Result<usize> {
        let conn = self.conn()?;
        let updated = conn
            .execute(
                &sql("set_provider_profiles_archived_by_connection", &[]),
                params![
                    archived as i64,
                    timestamp_string(&chrono::Utc::now()),
                    connection_id
                ],
            )
            .map_err(sqlite_err)?;
        Ok(updated)
    }

    /// Delete a profile row.
    pub fn delete_provider_profile(&self, id: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(&sql("delete_provider_profile", &[]), params![id])
            .map_err(sqlite_err)?;
        Ok(())
    }

    /// All profiles, ordered by ordinal then id (stable list order). Used by
    /// the runtime hydrator.
    pub fn list_provider_profiles(&self) -> Result<Vec<ProviderProfileRow>> {
        let conn = self.conn()?;
        Self::list_provider_profiles_on(&conn)
    }

    pub(super) fn list_provider_profiles_on(conn: &Connection) -> Result<Vec<ProviderProfileRow>> {
        let mut stmt = conn
            .prepare(&sql("list_provider_profiles", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt.query_map([], |row| {
            Ok(ProviderProfileRow {
                id: row.get("id")?,
                display_name: row.get("display_name")?,
                display_name_custom: row.get("display_name_custom")?,
                connection_id: row.get("connection_id")?,
                base_url: row.get("base_url")?,
                api_key_ref: row.get("api_key_ref")?,
                model: row.get("model")?,
                temperature: row.get("temperature")?,
                timeout_seconds: row.get("timeout_seconds")?,
                max_retries: row.get("max_retries")?,
                provider_type: row.get("provider_type")?,
                api_mode: row.get("api_mode")?,
                auth_mode: row.get("auth_mode")?,
                experimental_text_tool_protocol: row.get("experimental_text_tool_protocol")?,
                recover_leaked_tool_calls: row.get("recover_leaked_tool_calls")?,
                vision: row.get("vision")?,
                fallback_providers_json: row.get("fallback_providers_json")?,
                request_options_json: row.get("request_options_json")?,
                headers_json: row.get("headers_json")?,
                reasoning_effort: row.get("reasoning_effort")?,
                thinking_style: row.get("thinking_style")?,
                secret_configured: row.get("secret_configured")?,
                max_iterations: row.get("max_iterations")?,
                max_history_window: row.get("max_history_window")?,
                max_tool_output_chars: row.get("max_tool_output_chars")?,
                compact_mode: row.get("compact_mode")?,
                tool_use_policy: row.get("tool_use_policy")?,
                inline_images: row.get("inline_images")?,
                system_prompt_ids_json: row.get("system_prompt_ids_json")?,
                role: row.get("role")?,
                ordinal: row.get("ordinal")?,
                archived: row.get("archived")?,
                context_window_tokens: row.get("context_window_tokens")?,
                stream_output_char_cap: row.get("stream_output_char_cap")?,
                stream_stall_seconds: row.get("stream_stall_seconds")?,
                turn_text_char_cap: row.get("turn_text_char_cap")?,
            })
        });
        let mut out = Vec::new();
        for row in rows.map_err(sqlite_err)? {
            out.push(row.map_err(sqlite_err)?);
        }
        Ok(out)
    }

    /// Count of profile rows — the first-run import guard.
    pub fn count_provider_profiles(&self) -> Result<i64> {
        let conn = self.conn()?;
        let count: i64 = conn
            .query_row(&sql("count_provider_profiles", &[]), [], |row| row.get(0))
            .map_err(sqlite_err)?;
        Ok(count)
    }

    /// Resolve the ordinal for a profile insert/update in one round-trip: the
    /// existing row's ordinal if `id` is present, else one past the current
    /// max. Replaces a full `list_provider_profiles()` load + Rust max() scan.
    pub fn provider_profile_ordinal(&self, id: &str) -> Result<i64> {
        let conn = self.conn()?;
        let (existing, max_ordinal): (Option<i64>, i64) = conn
            .query_row(&sql("provider_profile_ordinal", &[]), params![id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .map_err(sqlite_err)?;
        Ok(existing.unwrap_or(max_ordinal + 1))
    }
}
