//! Catalogs and integration-state facade: provider connections and
//! profiles, prompt assets/system prompts, recovery-profile
//! selection, and the swarm-child activity/integration tail — the
//! `Memory` view over the SQLite backend's catalog tables.

use super::*;

impl Memory {
    /// Insert or replace a provider connection row. Returns the row count.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_provider_connection(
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
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let id = id.to_string();
        let display_name = display_name.map(String::from);
        let base_url = base_url.to_string();
        let api_key_ref = api_key_ref.map(String::from);
        let provider_type = provider_type.map(String::from);
        let api_mode = api_mode.to_string();
        let auth_mode = auth_mode.to_string();
        let request_options_json = request_options_json.to_string();
        let headers_json = headers_json.to_string();
        let reasoning_effort = reasoning_effort.map(String::from);
        let thinking_style = thinking_style.map(String::from);
        spawn_blocking(move || {
            store.upsert_provider_connection(
                &id,
                display_name.as_deref(),
                &base_url,
                api_key_ref.as_deref(),
                provider_type.as_deref(),
                &api_mode,
                &auth_mode,
                timeout_seconds,
                max_retries,
                &request_options_json,
                &headers_json,
                reasoning_effort.as_deref(),
                thinking_style.as_deref(),
                secret_configured,
            )
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Delete a connection row.
    pub async fn delete_provider_connection(&self, id: &str) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let id = id.to_string();
        spawn_blocking(move || store.delete_provider_connection(&id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// All connections, ordered by id.
    pub async fn list_provider_connections(&self) -> Result<Vec<sqlite::ProviderConnectionRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_provider_connections())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Insert or replace a provider profile row.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_provider_profile(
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
        let Some(store) = self.sqlite_store() else {
            return if insert_only {
                Err(Error::Memory(
                    "Provider registration requires SQLite storage".into(),
                ))
            } else {
                Ok(())
            };
        };
        let id = id.to_string();
        let display_name = display_name.to_string();
        let connection_id = connection_id.map(String::from);
        let base_url = base_url.to_string();
        let api_key_ref = api_key_ref.map(String::from);
        let model = model.to_string();
        let provider_type = provider_type.map(String::from);
        let api_mode = api_mode.to_string();
        let auth_mode = auth_mode.to_string();
        let fallback_providers_json = fallback_providers_json.to_string();
        let request_options_json = request_options_json.to_string();
        let headers_json = headers_json.to_string();
        let reasoning_effort = reasoning_effort.map(String::from);
        let thinking_style = thinking_style.map(String::from);
        let tool_use_policy = tool_use_policy.to_string();
        let system_prompt_ids_json = system_prompt_ids_json.to_string();
        let role = role.to_string();
        spawn_blocking(move || {
            store.upsert_provider_profile(
                insert_only,
                &id,
                &display_name,
                display_name_custom,
                connection_id.as_deref(),
                &base_url,
                api_key_ref.as_deref(),
                &model,
                temperature,
                timeout_seconds,
                max_retries,
                provider_type.as_deref(),
                &api_mode,
                &auth_mode,
                experimental_text_tool_protocol,
                recover_leaked_tool_calls,
                vision,
                &fallback_providers_json,
                &request_options_json,
                &headers_json,
                reasoning_effort.as_deref(),
                thinking_style.as_deref(),
                secret_configured,
                max_iterations,
                max_history_window,
                max_tool_output_chars,
                compact_mode,
                &tool_use_policy,
                inline_images,
                &system_prompt_ids_json,
                &role,
                ordinal,
                context_window_tokens,
                stream_output_char_cap,
                stream_stall_seconds,
                turn_text_char_cap,
            )
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Set one profile's swarm role (the narrow write behind a role switch).
    /// `false` when the id matches no row.
    pub async fn set_provider_profile_role(&self, id: &str, role: &str) -> Result<bool> {
        // No SQLite backend = the in-memory store's writes are no-ops that
        // report success, exactly like the profile upsert beside this.
        let Some(store) = self.sqlite_store() else {
            return Ok(true);
        };
        let id = id.to_string();
        let role = role.to_string();
        spawn_blocking(move || store.set_provider_profile_role(&id, &role))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Set one profile's archived latch (the narrow write behind Archive /
    /// Unarchive). `false` when the id matches no row.
    pub async fn set_provider_profile_archived(&self, id: &str, archived: bool) -> Result<bool> {
        let Some(store) = self.sqlite_store() else {
            return Ok(true);
        };
        let id = id.to_string();
        spawn_blocking(move || store.set_provider_profile_archived(&id, archived))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Ids of every profile riding a connection — the cascade targets for a
    /// connection-level archive/restore. Empty without a SQLite backend.
    pub async fn list_provider_profile_ids_by_connection(
        &self,
        connection_id: &str,
    ) -> Result<Vec<String>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let connection_id = connection_id.to_string();
        spawn_blocking(move || store.list_provider_profile_ids_by_connection(&connection_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Latch every profile on a connection at once (the wholesale write
    /// behind Archive connection / Restore). Returns the number of rows the
    /// write matched — zero for a connection with no profiles, which is a
    /// valid answer, not a miss.
    pub async fn set_provider_profiles_archived_by_connection(
        &self,
        connection_id: &str,
        archived: bool,
    ) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let connection_id = connection_id.to_string();
        spawn_blocking(move || {
            store.set_provider_profiles_archived_by_connection(&connection_id, archived)
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Delete a profile row.
    pub async fn delete_provider_profile(&self, id: &str) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let id = id.to_string();
        spawn_blocking(move || store.delete_provider_profile(&id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// All profiles, ordered by ordinal then id.
    pub async fn list_provider_profiles(&self) -> Result<Vec<sqlite::ProviderProfileRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_provider_profiles())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Insert or update a Crew by name. Payload validation lives in the
    /// runtime service; this is the typed write boundary.
    pub async fn upsert_swarm_preset(
        &self,
        id: &str,
        name: &str,
        payload_json: &str,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let id = id.to_string();
        let name = name.to_string();
        let payload_json = payload_json.to_string();
        spawn_blocking(move || store.upsert_swarm_preset(&id, &name, &payload_json))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Delete a Crew by id, or by name when `name` is supplied (CLI parity).
    pub async fn delete_swarm_preset(&self, id: &str, name: Option<&str>) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let id = id.to_string();
        let name = name.map(String::from);
        spawn_blocking(move || {
            if let Some(name) = name.as_deref() {
                store.delete_swarm_preset_by_name(name)
            } else {
                store.delete_swarm_preset(&id)
            }
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// All Crews, name-sorted.
    pub async fn list_swarm_presets(&self) -> Result<Vec<sqlite::SwarmPresetRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_swarm_presets())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// One Crew by id (or by name when `name` is supplied).
    pub async fn get_swarm_preset(
        &self,
        id: &str,
        name: Option<&str>,
    ) -> Result<Option<sqlite::SwarmPresetRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let id = id.to_string();
        let name = name.map(String::from);
        spawn_blocking(move || {
            if let Some(name) = name.as_deref() {
                store.get_swarm_preset_by_name(name)
            } else {
                store.get_swarm_preset(&id)
            }
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Count of profile rows — the first-run import guard.
    pub async fn count_provider_profiles(&self) -> Result<i64> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.count_provider_profiles())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Resolve the ordinal for a profile insert/update in one round-trip: the
    /// existing row's ordinal if `id` is present, else one past the current
    /// max. Avoids a full-row `list_provider_profiles()` load on every
    /// profile write.
    pub async fn provider_profile_ordinal(&self, id: String) -> Result<i64> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.provider_profile_ordinal(&id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn list_system_prompts(&self) -> Result<Vec<sqlite::PromptAssetRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_system_prompts())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn get_prompt_asset(&self, id: &str) -> Result<Option<sqlite::PromptAssetRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let id = id.to_string();
        spawn_blocking(move || store.get_prompt_asset(&id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn list_recovery_profiles(&self) -> Result<Vec<sqlite::RecoveryProfileRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_recovery_profiles())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn get_recovery_profile(
        &self,
        id: &str,
    ) -> Result<Option<sqlite::RecoveryProfileRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let id = id.to_string();
        spawn_blocking(move || store.get_recovery_profile(&id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn active_recovery_profile_id(&self) -> Result<Option<String>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        spawn_blocking(move || store.get_active_recovery_profile_id())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn set_active_recovery_profile_id(&self, id: &str) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let id = id.to_string();
        spawn_blocking(move || store.set_active_recovery_profile_id(&id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Persist per-child live activity (tool timeline + pending approval card).
    /// Either JSON argument may be `None` to clear the field.
    pub async fn update_swarm_child_activity(
        &self,
        run_id: &str,
        child_index: i64,
        tool_timeline_json: Option<&str>,
        pending_approval_json: Option<&str>,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let run_id = run_id.to_string();
        let tool_timeline_json = tool_timeline_json.map(String::from);
        let pending_approval_json = pending_approval_json.map(String::from);
        spawn_blocking(move || {
            store.update_swarm_child_activity(
                &run_id,
                child_index,
                tool_timeline_json.as_deref(),
                pending_approval_json.as_deref(),
            )
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Flip a child's artifact integration state (`applied` / `conflict` /
    /// `discarded`) so the run snapshot stops reading `pending_review` for
    /// already-integrated work.
    pub async fn update_swarm_child_integration_state(
        &self,
        run_id: &str,
        child_index: i64,
        integration_state: &str,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let run_id = run_id.to_string();
        let integration_state = integration_state.to_string();
        spawn_blocking(move || {
            store.update_swarm_child_integration_state(&run_id, child_index, &integration_state)
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }
}
