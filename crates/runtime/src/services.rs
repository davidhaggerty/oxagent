//! Typed application services owned by [`OxAgentRuntime`].
//!
//! These services contain the stable, transport-neutral use-case boundary.
//! They deliberately own no Axum or CLI types; adapters can depend on these
//! operations without reaching into SQLite or a live runtime generation.

use std::sync::Arc;

pub use crate::canvas::CanvasService;
pub use crate::swarm_presets::SwarmPresetsService;
use agent::AgentPool;
use arc_swap::ArcSwap;
use benchmarks::BenchmarkScheduler;
use config::Config;
use memory::{
    AgentCompressedSummaryRecord, AgentRunRecord, BenchmarkDefinition, BenchmarkRun,
    BenchmarkRunQuery, ContextCheckpoint, FeedbackRating, FlightReceipt, Message, MessageFeedback,
    PromptDraft, PromptDraftInput, SessionFeedback, SessionId, SessionMessageSummary,
    SessionMetadata, SessionWorkState, Store,
};
use shared::error::Result;
use std::collections::HashMap;

/// Session CRUD and per-session metadata operations.
#[derive(Clone)]
pub struct SessionService {
    store: Arc<Store>,
    /// The brief's instruction bounds (`[agent.loop] max_instruction_file_chars`
    /// and `instruction_budget_chars`), resolved once, so the workspace preview
    /// renders exactly what a run in this generation injects.
    instruction_limits: agent::InstructionLimits,
    /// `[agent.loop] workspace_instruction_files` — cached for the same
    /// reason as the limits: the preview must not drift from what a
    /// run actually injects.
    workspace_instruction_files: bool,
    /// `[agent.loop] ancestor_instruction_files` — cached alongside the
    /// tier switch above so the preview's ancestor tier matches a run's.
    ancestor_instruction_files: bool,
    /// `[agent.loop] persona` plus the facade-resolved persona scope roots
    /// — cached for the same reason: the briefing preview resolves the same
    /// persona tier a run resolves, workspace scope shadowing user, then
    /// bundled.
    persona: Option<String>,
    persona_user_root: Option<std::path::PathBuf>,
    persona_bundled_root: Option<std::path::PathBuf>,
}

/// One delegated child session, as the delegation read serves it: the seat's
/// identity (title, specialist, wave) plus the durable facts a child card can
/// still show after a reload — the task preview stamped at creation, the
/// access tier, and the child's own terminal run status.
///
/// Live child activity is NOT here: a running child's phases, tool timeline,
/// and approvals arrive on the live stream. This row is the durable half.
#[derive(Debug, Clone)]
pub struct DelegationChild {
    pub session_id: String,
    pub title: Option<String>,
    pub specialist: Option<String>,
    pub task_preview: Option<String>,
    pub status: Option<String>,
    pub access: Option<String>,
    pub wave_index: Option<i64>,
    pub channel: Option<String>,
    pub created_at: shared::types::Timestamp,
    pub updated_at: shared::types::Timestamp,
}

impl SessionService {
    pub fn from_store(
        store: Arc<Store>,
        instruction_limits: agent::InstructionLimits,
        workspace_instruction_files: bool,
        ancestor_instruction_files: bool,
        persona: Option<String>,
        persona_user_root: Option<std::path::PathBuf>,
        persona_bundled_root: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            store,
            instruction_limits,
            workspace_instruction_files,
            ancestor_instruction_files,
            persona,
            persona_user_root,
            persona_bundled_root,
        }
    }

    pub async fn list(&self) -> Vec<SessionId> {
        self.store.sessions().await
    }

    pub async fn exists(&self, session_id: &SessionId) -> bool {
        self.store.session_exists(session_id).await
    }

    /// Read the persisted goal associated with a session.
    pub async fn goal(&self, session_id: &SessionId) -> Result<Option<shared::goal::SessionGoal>> {
        self.store.session_goal(session_id).await
    }

    /// The delegation children of one session (swarm waves, consults,
    /// `grug_agent` subagents), oldest first — the typed-facade read behind
    /// the approvals surface's family scope (a child's pending approval must
    /// be visible and resolvable from the parent).
    pub async fn child_sessions(&self, parent: &SessionId) -> Vec<SessionId> {
        self.store.child_sessions(parent).await
    }

    /// The visible delegation children, oldest first. A missing parent is
    /// distinct from an empty roster or a storage failure.
    pub async fn delegation_children(
        &self,
        parent: &SessionId,
    ) -> Result<Option<Vec<DelegationChild>>> {
        let Some(rows) = self.store.delegation_child_metadata(parent).await? else {
            return Ok(None);
        };
        Ok(Some(
            rows.into_iter()
                .map(|(session_id, meta)| {
                    let stamp = |key: &str| {
                        meta.metadata
                            .get(key)
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                    };
                    DelegationChild {
                        session_id,
                        specialist: stamp(shared::swarm::SWARM_SPECIALIST_KEY),
                        task_preview: stamp(shared::swarm::SWARM_CHILD_TASK_KEY),
                        status: shared::types::last_run_status(&meta),
                        access: stamp(shared::swarm::SWARM_CHILD_ACCESS_KEY),
                        wave_index: meta.wave_index,
                        channel: meta.channel,
                        title: meta.title,
                        created_at: meta.created_at,
                        updated_at: meta.updated_at,
                    }
                })
                .collect(),
        ))
    }

    pub async fn history(&self, session_id: &SessionId) -> Vec<Message> {
        self.store.get_history(session_id).await
    }

    /// The newest `limit` messages older than `before_id` (`None` bounds =
    /// full history), plus how many messages precede the returned page. Backs
    /// the windowed `?limit=&before_id=` read on
    /// `GET /sessions/:id/history`; the unwindowed call stays the default.
    pub async fn history_page(
        &self,
        session_id: &SessionId,
        limit: Option<usize>,
        before_id: Option<i64>,
        after_id: Option<i64>,
        oldest_first: bool,
    ) -> (Vec<Message>, usize) {
        self.store
            .get_history_page(session_id, limit, before_id, after_id, oldest_first)
            .await
    }

    pub async fn history_length(&self, session_id: &SessionId) -> usize {
        self.store.history_length(session_id).await
    }

    /// Search user/assistant message content across sessions (title/metadata
    /// search doesn't find what was *said*) — the gateway message-search
    /// route's store read, kept behind the typed facade. Newest first, one
    /// hit per session, up to `limit`.
    pub async fn search_messages(
        &self,
        query: &str,
        limit: usize,
    ) -> Vec<memory::MessageSearchHit> {
        self.store.search_messages(query, limit).await
    }

    /// Keyword scan over routing decisions — the sibling surface of
    /// `search_messages` for the gateway session-search route (the v23
    /// `router_runs` decisions were invisible there). Same filter semantics
    /// as the recall path. Newest first, bounded by `limit`.
    pub async fn search_router_decisions(
        &self,
        query: &str,
        limit: usize,
    ) -> Vec<memory::RouterDecisionSearchHit> {
        self.store.search_router_decisions(query, limit).await
    }

    pub async fn latest_context_checkpoint(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<ContextCheckpoint>> {
        self.store.latest_context_checkpoint(session_id).await
    }

    pub async fn record_context_checkpoint(&self, checkpoint: ContextCheckpoint) -> Result<()> {
        self.store.record_context_checkpoint(checkpoint).await
    }

    /// Persist a compressed-summary audit row (compaction analytics parity).
    pub async fn record_agent_compressed_summary(
        &self,
        summary: AgentCompressedSummaryRecord,
    ) -> Result<()> {
        self.store.record_agent_compressed_summary(summary).await
    }

    /// Most-recent compressed-summary audit rows for a session, newest first.
    pub(crate) async fn compressed_summaries(
        &self,
        session_id: &SessionId,
        limit: usize,
    ) -> Vec<AgentCompressedSummaryRecord> {
        self.store
            .get_agent_compressed_summaries(session_id, limit)
            .await
    }

    // ──────────────────────────── Skill overrides ────────────────────────────
    //
    // Thin pass-throughs to the store so the slash surface and gateway can
    // read/write the operator's per-skill enabled state
    // without a direct handle on the store.

    pub async fn set_skill_enabled(&self, scope: &str, name: &str, enabled: bool) -> Result<()> {
        self.store.set_skill_enabled(scope, name, enabled).await
    }

    pub async fn skill_overrides(&self) -> Vec<(String, String, bool)> {
        self.store.skill_overrides().await
    }

    pub async fn truncate_messages_from_index(
        &self,
        session_id: &SessionId,
        message_index: usize,
    ) -> Result<usize> {
        self.store
            .truncate_messages_from_index(session_id, message_index)
            .await
    }

    pub async fn history_window(
        &self,
        session_id: &SessionId,
        max_messages: usize,
    ) -> Vec<Message> {
        self.store
            .get_history_window(session_id, max_messages)
            .await
    }

    pub async fn history_summary(&self, session_id: &SessionId, keep_last: usize) -> String {
        self.store.get_history_summary(session_id, keep_last).await
    }

    pub async fn metadata(&self, session_id: &SessionId) -> Option<SessionMetadata> {
        self.store.get_session_metadata(session_id).await
    }

    /// Live preview of the workspace context a run in this session would pick
    /// Up: the session's selected project root fed through
    /// [`agent::preview_workspace_context`], so the briefing surface can show
    /// AGENTS.md pickup before the first run. The user instruction tier is
    /// resolved with the same default rule the runtime facade pins into the
    /// config (`~/.agents/AGENTS.md`); the per-file instruction cap rides the
    /// generation's config so the preview cannot drift from what a run
    /// injects. `None` when the session has no project root or the directory
    /// is missing.
    pub async fn workspace_context(
        &self,
        session_id: &SessionId,
    ) -> Option<agent::WorkspaceContextPreview> {
        let meta = self.metadata(session_id).await?;
        let root = agent::selected_project_root(Some(&meta))?;
        let user_instructions = crate::facade::default_user_instructions_file();
        let persona = agent::resolve_persona_path(
            std::path::Path::new(&root),
            self.persona.as_deref(),
            self.persona_user_root.as_deref(),
            self.persona_bundled_root.as_deref(),
        );
        agent::preview_workspace_context(
            std::path::Path::new(&root),
            user_instructions.as_deref(),
            persona.as_deref(),
            self.instruction_limits,
            self.workspace_instruction_files,
            self.ancestor_instruction_files,
        )
        .await
    }

    /// Every session's metadata in one round-trip, keyed by session id. The
    /// session-list handler uses this instead of a per-session `metadata()`
    /// loop (which was an N+1 over every session). Errors propagate.
    pub async fn metadata_all(&self) -> Result<HashMap<String, SessionMetadata>> {
        self.store.all_session_metadata().await
    }

    /// Every visible session's metadata in one round-trip — the SQL-side
    /// `hidden = 0` sibling of [`metadata_all`](Self::metadata_all). Errors
    /// propagate.
    pub async fn visible_metadata_all(&self) -> Result<HashMap<String, SessionMetadata>> {
        self.store.all_visible_session_metadata().await
    }

    pub async fn update_metadata<F>(&self, session_id: &SessionId, updater: F) -> Result<()>
    where
        F: FnOnce(&mut SessionMetadata),
    {
        self.store
            .update_session_metadata(session_id, updater)
            .await
    }

    pub async fn message_summary(&self, session_id: &SessionId) -> SessionMessageSummary {
        self.store.session_message_summary(session_id).await
    }

    pub async fn message_summaries(&self) -> HashMap<String, SessionMessageSummary> {
        self.store.session_message_summaries_all().await
    }

    /// Errors propagate (the session list 500s rather than showing empty).
    pub async fn pending_work_counts(&self) -> Result<HashMap<String, usize>> {
        self.store.pending_work_counts_all().await
    }

    /// The list-handler read bundle on a single pool checkout — ids, metadata,
    /// message summaries, and pending-work counts for the archive slice
    /// `include_archived` selects, with the slice filter applied in SQL.
    /// Errors propagate.
    pub async fn session_list_snapshot(
        &self,
        include_archived: bool,
    ) -> Result<memory::SessionListSnapshot> {
        self.store.session_list_snapshot(include_archived).await
    }

    /// All sessions that carry work state — the followup-restart drain scans
    /// this to find sessions with stranded followup inbox items.
    pub async fn work_sessions(&self) -> Vec<SessionId> {
        self.store.work_sessions().await.unwrap_or_default()
    }

    pub async fn work_state(&self, session_id: &SessionId) -> Option<SessionWorkState> {
        self.store.get_work_state(session_id).await
    }

    pub async fn set_work_state(
        &self,
        session_id: &SessionId,
        work_state: SessionWorkState,
    ) -> Result<()> {
        self.store.set_work_state(session_id, work_state).await
    }

    pub async fn update_work_state<F>(
        &self,
        session_id: &SessionId,
        updater: F,
    ) -> Result<SessionWorkState>
    where
        F: FnOnce(&mut SessionWorkState),
    {
        self.store.update_work_state(session_id, updater).await
    }

    pub async fn add_inbox_item(
        &self,
        session_id: &SessionId,
        message: impl Into<String>,
        source: Option<impl Into<String>>,
    ) -> Result<memory::InboxItem> {
        self.store.add_inbox_item(session_id, message, source).await
    }

    /// Channel-carrying variant — see the store's doc comment. The gateway's
    /// steer/followup paths pass the sending client's channel here so the
    /// waiter's spawned run stays visible to that client.
    pub async fn add_inbox_item_with_channel(
        &self,
        session_id: &SessionId,
        message: impl Into<String>,
        source: Option<impl Into<String>>,
        channel: Option<String>,
    ) -> Result<memory::InboxItem> {
        self.store
            .add_inbox_item_with_channel(session_id, message, source, channel)
            .await
    }

    /// Append a plain user message to the session transcript — the
    /// gateway-store-boundary-sanctioned path for mid-run steering
    /// (`delivery: "inject"`), which must not touch the store directly.
    pub async fn append_message(&self, session_id: &SessionId, message: memory::Message) {
        self.store.append_message(session_id, message).await;
    }

    pub async fn delete(&self, session_id: &SessionId) -> Result<()> {
        self.store.delete_session(session_id).await
    }

    /// The session's message-feedback rows, oldest first — the read half of
    /// the message-feedback read surface (desktop hydrates thumbs from it).
    pub async fn list_message_feedback(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<MessageFeedback>> {
        self.store.list_message_feedback(session_id).await
    }

    /// Route-level target check: does `message_id` exist in this session and
    /// is it an assistant turn? Mirrors `exists` for the feedback sub-resource.
    pub async fn message_is_assistant(&self, session_id: &SessionId, message_id: i64) -> bool {
        self.store
            .message_is_assistant(session_id, message_id)
            .await
    }

    /// Rate one assistant message. Re-rating
    /// replaces the rating and note while preserving `created_at`; omitting
    /// the note clears a stored one.
    pub async fn put_message_feedback(
        &self,
        session_id: &SessionId,
        message_id: i64,
        rating: FeedbackRating,
        note: Option<String>,
    ) -> Result<MessageFeedback> {
        self.store
            .put_message_feedback(session_id, message_id, rating, note)
            .await
    }

    /// Remove one feedback row; an absent row is a no-op.
    pub async fn delete_message_feedback(
        &self,
        session_id: &SessionId,
        message_id: i64,
    ) -> Result<()> {
        self.store
            .delete_message_feedback(session_id, message_id)
            .await
    }

    /// Record one session-level feedback entry — the `/feedback` slash
    /// command's write path. Never a model
    /// turn; the text stays out of the model's context.
    pub async fn add_session_feedback(
        &self,
        session_id: &SessionId,
        text: impl Into<String>,
    ) -> Result<SessionFeedback> {
        self.store.add_session_feedback(session_id, text).await
    }

    /// The session's feedback entries, newest first.
    pub async fn list_session_feedback(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<SessionFeedback>> {
        self.store.list_session_feedback(session_id).await
    }

    /// Remove one session-feedback entry; absent rows are a no-op.
    pub async fn delete_session_feedback(
        &self,
        session_id: &SessionId,
        feedback_id: &str,
    ) -> Result<()> {
        self.store
            .delete_session_feedback(session_id, feedback_id)
            .await
    }

    pub async fn archive(&self, session_id: &SessionId) -> Result<bool> {
        super::sessions::archive_session(self.store.as_ref(), session_id).await
    }

    pub async fn unarchive(&self, session_id: &SessionId) -> Result<bool> {
        super::sessions::unarchive_session(self.store.as_ref(), session_id).await
    }

    pub async fn rename(&self, session_id: &SessionId, title: &str) -> Result<bool> {
        super::sessions::rename_session(self.store.as_ref(), session_id, title).await
    }

    pub async fn create(
        &self,
        session_id: &SessionId,
        title: Option<String>,
        channel: &str,
    ) -> Result<()> {
        super::sessions::create_session_core(self.store.as_ref(), session_id, title, channel).await
    }

    /// Create a session with full metadata. Errors propagate so the gateway
    /// can answer 5xx instead of a phantom `created: true` (R35).
    pub async fn create_with_metadata(
        &self,
        session_id: SessionId,
        metadata: SessionMetadata,
    ) -> Result<()> {
        self.store.create_session(session_id, metadata).await
    }

    /// Fork a session at its last completed turn (fork-at-boundary) — new
    /// session, same workspace, transcript up to the last
    /// completed turn, interrupted tail trimmed.
    pub async fn fork(&self, session_id: &SessionId) -> Result<crate::sessions::ForkSession> {
        super::sessions::fork_session(self.store.as_ref(), session_id).await
    }

    pub async fn set_agent(
        &self,
        session_id: &SessionId,
        selected: Option<&str>,
    ) -> Result<crate::SessionFieldUpdate> {
        super::sessions::set_session_agent(self.store.as_ref(), session_id, selected).await
    }

    pub async fn set_project(
        &self,
        session_id: &SessionId,
        project_root: Option<&str>,
    ) -> Result<crate::SessionFieldUpdate> {
        super::sessions::set_session_project(self.store.as_ref(), session_id, project_root).await
    }

    pub async fn set_approval_policy(
        &self,
        session_id: &SessionId,
        selected: Option<&str>,
    ) -> Result<crate::SessionFieldUpdate> {
        super::sessions::set_session_approval_policy(self.store.as_ref(), session_id, selected)
            .await
    }

    pub async fn set_loop_posture(
        &self,
        session_id: &SessionId,
        selected: Option<&str>,
    ) -> Result<crate::SessionFieldUpdate> {
        super::sessions::set_session_loop_posture(self.store.as_ref(), session_id, selected).await
    }

    pub async fn set_sandbox_mode(
        &self,
        session_id: &SessionId,
        selected: Option<&str>,
    ) -> Result<crate::SessionFieldUpdate> {
        super::sessions::set_session_sandbox_mode(self.store.as_ref(), session_id, selected).await
    }

    pub async fn set_system_prompt(
        &self,
        session_id: &SessionId,
        system_prompt: Option<String>,
    ) -> Result<crate::SessionFieldUpdate> {
        super::sessions::set_session_system_prompt(self.store.as_ref(), session_id, system_prompt)
            .await
    }

    pub async fn set_temperature(
        &self,
        session_id: &SessionId,
        temperature: Option<f64>,
    ) -> Result<crate::SessionFieldUpdate<f64>> {
        super::sessions::set_session_temperature(self.store.as_ref(), session_id, temperature).await
    }

    pub async fn set_reasoning_effort(
        &self,
        session_id: &SessionId,
        effort: Option<shared::ReasoningEffort>,
    ) -> Result<crate::SessionFieldUpdate<shared::ReasoningEffort>> {
        super::sessions::set_session_reasoning_effort(self.store.as_ref(), session_id, effort).await
    }

    pub async fn set_send_reasoning(
        &self,
        session_id: &SessionId,
        value: Option<bool>,
    ) -> Result<crate::SessionFieldUpdate<bool>> {
        super::sessions::set_session_send_reasoning(self.store.as_ref(), session_id, value).await
    }

    pub async fn set_reasoning_replay_window(
        &self,
        session_id: &SessionId,
        value: Option<usize>,
    ) -> Result<crate::SessionFieldUpdate<usize>> {
        super::sessions::set_session_reasoning_replay_window(self.store.as_ref(), session_id, value)
            .await
    }

    pub async fn set_compression_threshold(
        &self,
        session_id: &SessionId,
        value: Option<f32>,
    ) -> Result<crate::SessionFieldUpdate<f32>> {
        super::sessions::set_session_compression_threshold(self.store.as_ref(), session_id, value)
            .await
    }

    pub async fn set_compact_mode(
        &self,
        session_id: &SessionId,
        value: Option<bool>,
    ) -> Result<crate::SessionFieldUpdate<bool>> {
        super::sessions::set_session_compact_mode(self.store.as_ref(), session_id, value).await
    }

    pub async fn set_plan_mode(
        &self,
        session_id: &SessionId,
        value: Option<bool>,
    ) -> Result<crate::SessionFieldUpdate<bool>> {
        super::sessions::set_session_plan_mode(self.store.as_ref(), session_id, value).await
    }

    pub async fn set_swarm_tools(
        &self,
        session_id: &SessionId,
        value: Option<bool>,
    ) -> Result<crate::SessionFieldUpdate<bool>> {
        super::sessions::set_session_swarm_tools(self.store.as_ref(), session_id, value).await
    }

    /// Read the session's Grug Agents roster (`oxagent.grug_roster`), `None`
    /// when unset — the cascade falls through to all configured Small Brains.
    pub async fn grug_roster(&self, session_id: &SessionId) -> Option<shared::types::GrugRoster> {
        self.store
            .get_session_metadata(session_id)
            .await
            .as_ref()
            .and_then(shared::types::grug_roster_override)
    }

    pub async fn set_grug_roster(
        &self,
        session_id: &SessionId,
        value: Option<shared::types::GrugRoster>,
    ) -> Result<crate::SessionFieldUpdate<shared::types::GrugRoster>> {
        super::sessions::set_session_grug_roster(self.store.as_ref(), session_id, value).await
    }

    pub async fn set_domain_tools(
        &self,
        session_id: &SessionId,
        value: Option<Vec<String>>,
    ) -> Result<crate::SessionFieldUpdate<Vec<String>>> {
        super::sessions::set_session_domain_tools(self.store.as_ref(), session_id, value).await
    }

    /// The session's current admitted domain-tool list (empty when nothing is
    /// admitted — the gate then falls back to keyword admission).
    pub async fn domain_tools(&self, session_id: &SessionId) -> Vec<String> {
        self.store
            .get_session_metadata(session_id)
            .await
            .as_ref()
            .and_then(shared::types::domain_tools_admission)
            .unwrap_or_default()
    }

    pub async fn set_max_history_window(
        &self,
        session_id: &SessionId,
        value: Option<usize>,
    ) -> Result<crate::SessionFieldUpdate<usize>> {
        super::sessions::set_session_max_history_window(self.store.as_ref(), session_id, value)
            .await
    }

    pub async fn set_max_tool_output_chars(
        &self,
        session_id: &SessionId,
        value: Option<usize>,
    ) -> Result<crate::SessionFieldUpdate<usize>> {
        super::sessions::set_session_max_tool_output_chars(self.store.as_ref(), session_id, value)
            .await
    }

    pub async fn list_runs(
        &self,
        session_id: &SessionId,
        limit: usize,
        include_detail: bool,
    ) -> Result<Vec<AgentRunRecord>> {
        self.store
            .list_agent_runs(session_id, limit, include_detail)
            .await
    }

    pub async fn get_run(&self, run_id: &str) -> Result<Option<AgentRunRecord>> {
        self.store.get_agent_run(run_id).await
    }
}

/// Token rollup for a finished swarm launch (the 3-up plan's Phase 3b —
/// docs/grug-swarm.md): makes the next cost audit a single
/// query instead of a reconstruction across `agent_runs` joins. Planner-side
/// tokens are the runs on the launch session started within the launch;
/// child-side tokens are every run of the launch's child sessions (those
/// sessions exist only for this launch). The hit rate is coverage-gated —
/// `None` when no LLM call reported a cache breakdown — so "n/a" never reads
/// as a measured 0% (`TokenUsage::cache_breakdown_reported` convention).
/// Persisted inside `swarm_runs.result_json` at finalize.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SwarmTokenRollup {
    pub planner_tokens: u64,
    pub child_tokens: u64,
    /// wave_index → child token total for that wave.
    pub per_wave_child_tokens: std::collections::BTreeMap<i64, u64>,
    pub cache_hit_rate_bps: Option<u16>,
    /// Run-wide budget annotation (`[swarm] max_total_tokens`): present only
    /// when the operator configured a limit, computed from the same totals
    /// this rollup sums. `exhausted` is the durable record of the spawn gate
    /// refusing further waves at/over the limit — the audit-side counterpart
    /// of the model-visible wrap-up error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<shared::swarm::SwarmBudgetState>,
    /// Parallelism-quality metric (F-SWARM-08): critical-path steps and
    /// parallel efficiency from the children's final iteration counts plus
    /// the planner's launch-window iterations — the decomposition-balance
    /// signal the OxMark swarm cells tune `swarm-task.md` against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallelism: Option<swarm::RunParallelism>,
}

/// Mechanics rollup for a finished swarm launch (F-SWARM-02's durable
/// block): full-run wave-board uptake and child-outcome totals from the
/// planner's durable ledger (`oxagent.swarm_ledger`, cap-proof
/// `run_totals`), plus the launch's last AIMD flow snapshot
/// (`oxagent.swarm_flow_stats`). Persisted inside `swarm_runs.result_json`
/// at finalize next to the token rollup, so the next mechanics audit is a
/// single read. `None` when the ledger was never written (a launch that
/// died before its first wave drained), its totals are empty, or the
/// session rows can't be read — an infallible finalize never fails over a
/// rollup.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SwarmRunRollup {
    /// Child seats recorded across the whole run — every drained wave,
    /// including waves the 16-entry ledger cap already dropped.
    pub children_recorded: u32,
    /// Children that posted at least one wave-board note (chosen
    /// collaboration).
    pub children_posted: u32,
    pub channel_posts: u32,
    pub channel_reads: u32,
    pub channel_automatic_deliveries: u32,
    pub completed_children: u32,
    pub max_iterations_children: u32,
    pub cancelled_children: u32,
    pub failed_children: u32,
    /// Waves still retained in the planner's ledger (≤
    /// `SWARM_LEDGER_MAX_WAVES`).
    pub waves_retained: usize,
    /// The launch's final AIMD flow snapshot; `None` when no wave settled
    /// with the key present or the metadata predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<shared::swarm::SwarmFlowStatsSnapshot>,
}

/// Durable interactive-run projections. Live ownership remains in the
/// supervisor; this service is the transport-neutral persistence boundary.
#[derive(Clone)]
pub struct RunService {
    store: Arc<Store>,
}

impl RunService {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    /// The replay window: this session's persisted events past a rowid
    /// cursor, in stream order, capped at `limit` — the reattach stream's
    /// durable half. Callers pass `window + 1` and read a full page as
    /// "resync, don't replay".
    pub async fn read_agent_run_events_after(
        &self,
        session_id: &str,
        after_rowid: i64,
        limit: usize,
    ) -> Result<Vec<memory::AgentRunEventRow>> {
        self.store
            .read_agent_run_events_after(session_id, after_rowid, limit)
            .await
    }

    /// Recently ended runs across every session — the durable terminal tail
    /// (`finished_at >= finished_after`, newest finish first, no child
    /// telemetry) the command-center snapshot serves as its "Recently ended"
    /// section. The live supervisor registry only carries active runs, so
    /// this read is the only answer to "what just finished?".
    pub async fn recently_finished_runs(
        &self,
        finished_after: shared::types::Timestamp,
        limit: usize,
    ) -> Result<Vec<AgentRunRecord>> {
        self.store
            .list_recently_finished_agent_runs(finished_after, limit)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_swarm_run(
        &self,
        run_id: &str,
        session_id: &str,
        goal: &str,
        status: &str,
        worker_count: usize,
        approval_policy: &str,
        started_at: &shared::types::Timestamp,
        finished_at: Option<&shared::types::Timestamp>,
        result_json: Option<&str>,
        error: Option<&str>,
    ) -> Result<()> {
        self.store
            .upsert_swarm_run(
                run_id,
                session_id,
                goal,
                status,
                worker_count,
                approval_policy,
                started_at,
                finished_at,
                result_json,
                error,
            )
            .await
    }

    pub async fn update_swarm_run_status(
        &self,
        run_id: &str,
        status: &str,
        finished_at: Option<&shared::types::Timestamp>,
        result_json: Option<&str>,
        error: Option<&str>,
    ) -> Result<()> {
        self.store
            .update_swarm_run_status(run_id, status, finished_at, result_json, error)
            .await
    }

    pub async fn swarm_run(&self, run_id: &str) -> Result<Option<memory::sqlite::SwarmRunRow>> {
        self.store.get_swarm_run(run_id).await
    }

    pub async fn swarm_runs_for_session(
        &self,
        session_id: &str,
        limit: i64,
    ) -> Result<Vec<memory::sqlite::SwarmRunRow>> {
        self.store
            .list_swarm_runs_for_session(session_id, limit)
            .await
    }

    /// Finished swarm runs across every session, newest finish first, with
    /// `result_json` — the Command Center's swarm-uptake trend section
    /// parses the terminal rollup out of it (see [`SwarmRunRollup`]).
    pub async fn list_recent_swarm_runs(
        &self,
        finished_after: shared::types::Timestamp,
        limit: i64,
    ) -> Result<Vec<memory::sqlite::SwarmRunRow>> {
        self.store
            .list_recent_swarm_runs(finished_after, limit)
            .await
    }

    pub async fn swarm_children(&self, run_id: &str) -> Result<Vec<memory::sqlite::SwarmChildRow>> {
        self.store.list_swarm_children(run_id).await
    }

    /// Settle ONE seat whose child run is gone. The wave grid's read path calls
    /// this before serving, so a `started` card cannot outlive the run behind
    /// it; only a `started` row moves (`0` seeded rows when the seat already
    /// reported a terminal status).
    pub async fn settle_swarm_child(
        &self,
        run_id: &str,
        child_index: i64,
        status: &str,
    ) -> Result<usize> {
        self.store
            .settle_swarm_child(run_id, child_index, status)
            .await
    }

    /// Assemble the mechanics rollup for a finished launch (see
    /// [`SwarmRunRollup`]). Read-only and infallible at the call site — an
    /// unreadable row or an absent ledger degrades to `None`, never a
    /// failed finalize. Lives on the typed service (not the transport
    /// adapter) so the gateway never queries the Store directly.
    pub async fn swarm_run_rollup(&self, session_id: &str, run_id: &str) -> Option<SwarmRunRollup> {
        let row = self.swarm_run(run_id).await.ok().flatten()?;
        if row.session_id != session_id {
            return None;
        }
        let session_id = session_id.to_string();
        let meta = self.store.get_session_metadata(&session_id).await?;
        let ledger = shared::swarm::SwarmLedger::load(&meta)?;
        let totals = ledger.run_totals;
        if totals.children == 0 {
            return None;
        }
        Some(SwarmRunRollup {
            children_recorded: totals.children,
            children_posted: totals.children_posted,
            channel_posts: totals.channel_posts,
            channel_reads: totals.channel_reads,
            channel_automatic_deliveries: totals.channel_automatic_deliveries,
            completed_children: totals.completed,
            max_iterations_children: totals.max_iterations,
            cancelled_children: totals.cancelled,
            failed_children: totals.failed,
            waves_retained: ledger.waves.len(),
            flow: shared::swarm::SwarmFlowStatsSnapshot::load(&meta, run_id),
        })
    }

    /// Sum a finished swarm launch's persisted usage into a
    /// [`SwarmTokenRollup`] (the 3-up plan's Phase 3b —
    /// docs/grug-swarm.md): makes the next cost audit a single
    /// call instead of a reconstruction across `agent_runs` joins. The join
    /// shape is exactly the audit's verification queries (Appendix A):
    /// planner = `agent_runs` on the launch session started within the
    /// launch, children = `agent_runs` on the launch's child sessions (those
    /// sessions exist only for this launch). Read-only and infallible at the
    /// call site — an unreadable row degrades to `None`, never a failed
    /// finalize. Lives on the typed service (not the transport adapter) so
    /// the gateway never queries the Store directly.
    ///
    /// `max_total_tokens` is the configured `[swarm]` limit; when set, the
    /// rollup carries the budget annotation (used vs limit, exhausted flag)
    /// computed from these same totals.
    pub async fn swarm_token_rollup(
        &self,
        session_id: &str,
        run_id: &str,
        max_total_tokens: Option<u64>,
    ) -> Option<SwarmTokenRollup> {
        use memory::AgentRunRecord;

        fn accumulate(runs: &[AgentRunRecord], totals: &mut RollupAccumulator) {
            for run in runs {
                totals.prompt += run.prompt_tokens as u64;
                totals.tokens += run.total_tokens as u64;
                totals.cached += run.cached_input_tokens;
                totals.miss += run.cache_miss_tokens;
                totals.breakdown_calls += run.cache_breakdown_calls;
            }
        }

        struct RollupAccumulator {
            tokens: u64,
            prompt: u64,
            cached: u64,
            miss: u64,
            breakdown_calls: u64,
        }

        let row = self.swarm_run(run_id).await.ok().flatten()?;
        let started_at = chrono::DateTime::parse_from_rfc3339(&row.started_at).ok()?;
        let children = self.swarm_children(run_id).await.unwrap_or_default();

        // Child sessions exist only for this launch — every run on them counts.
        let mut child_totals = RollupAccumulator {
            tokens: 0,
            prompt: 0,
            cached: 0,
            miss: 0,
            breakdown_calls: 0,
        };
        let mut per_wave: std::collections::BTreeMap<i64, u64> = std::collections::BTreeMap::new();
        // Parallelism input: per wave, every child's final iteration count
        // (stamped on `swarm_children` from the terminal progress event).
        // Children without one (crash mid-wave) are excluded — the metric
        // measures the decomposition it can see.
        let mut wave_steps: std::collections::BTreeMap<i64, Vec<u64>> =
            std::collections::BTreeMap::new();
        for child in &children {
            if let Some(steps) = child.steps {
                wave_steps
                    .entry(child.wave_index)
                    .or_default()
                    .push(steps.max(0) as u64);
            }
            let Ok(runs) = self
                .store
                .list_agent_runs(&child.child_session_id, 10_000, false)
                .await
            else {
                continue;
            };
            let mut wave_total = 0u64;
            for run in &runs {
                wave_total += run.total_tokens as u64;
            }
            accumulate(&runs, &mut child_totals);
            *per_wave.entry(child.wave_index).or_default() += wave_total;
        }

        // Planner side: the launch session can host other runs (chat, earlier
        // launches) — scope to runs started within this launch.
        let Ok(planner_runs) = self
            .store
            .list_agent_runs(&session_id.to_string(), 10_000, false)
            .await
        else {
            return None;
        };
        let launch_runs: Vec<AgentRunRecord> = planner_runs
            .into_iter()
            .filter(|run| run.started_at >= started_at)
            .collect();
        let mut planner_totals = RollupAccumulator {
            tokens: 0,
            prompt: 0,
            cached: 0,
            miss: 0,
            breakdown_calls: 0,
        };
        accumulate(&launch_runs, &mut planner_totals);

        // Planner-side iterations for the parallelism metric: step counts per
        // run (one grouped query), summed over the launch window only.
        let planner_steps = self
            .store
            .agent_run_step_counts_by_session(&session_id.to_string())
            .await
            .map(|counts| {
                launch_runs
                    .iter()
                    .filter_map(|run| counts.get(&run.run_id).copied())
                    .map(|steps| steps.max(0) as u64)
                    .sum::<u64>()
            })
            .unwrap_or(0);

        // Coverage-gated hit rate (`session_stats` convention): no reported
        // breakdown → None ("n/a"), reported zeros → an honest 0%.
        let cached = planner_totals.cached + child_totals.cached;
        let prompt = planner_totals.prompt + child_totals.prompt;
        let breakdown_calls = planner_totals.breakdown_calls + child_totals.breakdown_calls;
        let cache_hit_rate_bps = (prompt > 0 && breakdown_calls > 0)
            .then(|| ((cached * 10_000) / prompt.max(1)).min(10_000) as u16);

        // Budget annotation from the same totals — the shared state type
        // keeps the finalize annotation and the orchestrator's live spawn
        // gate in agreement about what "exhausted" means.
        let budget = shared::swarm::swarm_budget_state(
            max_total_tokens,
            planner_totals.tokens,
            child_totals.tokens,
        );

        // Parallelism quality (F-SWARM-08): wave balance from the children's
        // final iteration counts, folded with the planner's steps into the
        // run-level critical path and efficiency. The pure core lives in the
        // swarm crate so wave results and durable rows feed the same math.
        let waves: Vec<swarm::WaveParallelism> = wave_steps
            .values()
            .map(|steps| swarm::wave_parallelism_from_step_counts(steps))
            .collect();
        let parallelism = Some(swarm::run_parallelism(planner_steps, &waves));

        Some(SwarmTokenRollup {
            planner_tokens: planner_totals.tokens,
            child_tokens: child_totals.tokens,
            per_wave_child_tokens: per_wave,
            cache_hit_rate_bps,
            budget,
            parallelism,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_swarm_child(
        &self,
        run_id: &str,
        child_session_id: &str,
        wave_index: i64,
        child_index: usize,
        specialist: &str,
        task: &str,
        status: &str,
        artifact_ref: Option<&str>,
        artifact_commit: Option<&str>,
        integration_state: &str,
        steps: Option<i64>,
    ) -> Result<()> {
        self.store
            .upsert_swarm_child(
                run_id,
                child_session_id,
                wave_index,
                child_index,
                specialist,
                task,
                status,
                artifact_ref,
                artifact_commit,
                integration_state,
                steps,
            )
            .await
    }

    pub async fn update_swarm_child_activity(
        &self,
        run_id: &str,
        child_index: i64,
        tool_timeline_json: Option<&str>,
        pending_approval_json: Option<&str>,
    ) -> Result<()> {
        self.store
            .update_swarm_child_activity(
                run_id,
                child_index,
                tool_timeline_json,
                pending_approval_json,
            )
            .await
    }

    /// Flip a child's artifact integration state after an operator
    /// apply/conflict/discard. Keeps the `swarm_children` read projection (run
    /// snapshot, desktop wave grid) in agreement with the flight receipt.
    pub async fn update_swarm_child_integration_state(
        &self,
        run_id: &str,
        child_index: i64,
        integration_state: &str,
    ) -> Result<()> {
        self.store
            .update_swarm_child_integration_state(run_id, child_index, integration_state)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_router_run(
        &self,
        run_id: &str,
        session_id: &str,
        message_excerpt: &str,
        status: &str,
        chosen_agent: Option<&str>,
        chosen_role: Option<&str>,
        strategy: Option<&str>,
        confidence: Option<f64>,
        rationale: Option<&str>,
        router_tokens: Option<i64>,
        router_latency_ms: Option<i64>,
        created_at: &shared::types::Timestamp,
        finished_at: Option<&shared::types::Timestamp>,
    ) -> Result<()> {
        self.store
            .upsert_router_run(
                run_id,
                session_id,
                message_excerpt,
                status,
                chosen_agent,
                chosen_role,
                strategy,
                confidence,
                rationale,
                router_tokens,
                router_latency_ms,
                created_at,
                finished_at,
            )
            .await
    }

    pub async fn update_router_run_status(
        &self,
        run_id: &str,
        status: &str,
        finished_at: Option<&shared::types::Timestamp>,
        run_tokens: Option<i64>,
        run_latency_ms: Option<i64>,
        error: Option<&str>,
    ) -> Result<()> {
        self.store
            .update_router_run_status(
                run_id,
                status,
                finished_at,
                run_tokens,
                run_latency_ms,
                error,
            )
            .await
    }

    pub async fn router_run(&self, run_id: &str) -> Result<Option<memory::sqlite::RouterRunRow>> {
        self.store.get_router_run(run_id).await
    }

    pub async fn router_runs_for_session(
        &self,
        session_id: &str,
        limit: i64,
    ) -> Result<Vec<memory::sqlite::RouterRunRow>> {
        self.store
            .list_router_runs_for_session(session_id, limit)
            .await
    }
}

/// Provider profiles and connections: config-backed read projection plus the
/// SQLite-backed write path the gateway's provider-config handlers use.
///
/// Reads project from the live `Config` (hot-reloaded); writes go to the Store
/// via `crate::provider_config::save_profile`/`save_connection` so the gateway
/// never touches the raw Store.
#[derive(Clone)]
pub struct ProviderService {
    config: Arc<ArcSwap<Config>>,
    store: Option<Arc<Store>>,
}

impl ProviderService {
    pub fn from_config(config: Arc<Config>) -> Self {
        Self::new(config)
    }

    pub(crate) fn new(config: Arc<Config>) -> Self {
        Self {
            config: Arc::new(ArcSwap::from(config)),
            store: None,
        }
    }

    pub(crate) fn with_store(config: Arc<Config>, store: Arc<Store>) -> Self {
        Self {
            config: Arc::new(ArcSwap::from(config)),
            store: Some(store),
        }
    }

    pub(crate) fn replace_config(&self, config: Arc<Config>) {
        self.config.store(config);
    }

    pub fn config(&self) -> Arc<Config> {
        self.config.load_full()
    }

    pub fn rows(&self) -> Vec<super::providers::ProviderRow> {
        super::providers::project_provider_rows(&self.config())
    }

    fn store(&self) -> shared::error::Result<&Store> {
        self.store.as_deref().ok_or_else(|| {
            shared::error::Error::Config(
                "provider store unavailable (config-only ProviderService)".to_string(),
            )
        })
    }

    /// Persist a profile, preserving its list ordinal. Delegates to
    /// `crate::provider_config::save_profile`.
    pub async fn save_profile(
        &self,
        id: &str,
        agent: &llm_providers::AgentConfig,
        ordinal: i64,
    ) -> shared::error::Result<()> {
        crate::provider_config::save_profile(id, agent, ordinal, self.store()?).await
    }

    /// Switch a profile's swarm role in place. Narrow on purpose: the role is
    /// chosen while picking or using a model, so the write must not restate the
    /// profile's other fields. `false` when the id matches no row.
    pub async fn set_profile_role(
        &self,
        id: &str,
        role: llm_providers::AgentRole,
    ) -> shared::error::Result<bool> {
        let role = match role {
            llm_providers::AgentRole::Big => "big",
            llm_providers::AgentRole::Small => "small",
        };
        self.store()?.set_provider_profile_role(id, role).await
    }

    /// Set a profile's archived latch in place. Narrow like the role switch:
    /// the latch is a visibility decision about the profile, so the write must
    /// not restate a name, a model, or a key the row already owns. `false` when
    /// the id matches no row.
    pub async fn set_profile_archived(
        &self,
        id: &str,
        archived: bool,
    ) -> shared::error::Result<bool> {
        self.store()?
            .set_provider_profile_archived(id, archived)
            .await
    }

    /// Archive or restore every profile riding a connection — the wholesale
    /// write behind the Providers screen's connection-level Archive/Restore.
    /// The connection row itself carries no latch: profiles are the offered
    /// units, and each keeps its own latch, so threads pinned to them and
    /// every recorded run keep resolving. `None` when the connection matches
    /// no row; `Some(ids)` lists the profiles the write covered, in stable
    /// list order (possibly empty for a connection with no profiles).
    pub async fn set_connection_profiles_archived(
        &self,
        connection_id: &str,
        archived: bool,
    ) -> shared::error::Result<Option<Vec<String>>> {
        let store = self.store()?;
        let known = store
            .list_provider_connections()
            .await?
            .iter()
            .any(|connection| connection.id == connection_id);
        if !known {
            return Ok(None);
        }
        let ids = store
            .list_provider_profile_ids_by_connection(connection_id)
            .await?;
        store
            .set_provider_profiles_archived_by_connection(connection_id, archived)
            .await?;
        Ok(Some(ids))
    }

    /// Delete a provider profile by id.
    pub async fn delete_profile(&self, id: &str) -> shared::error::Result<()> {
        self.store()?.delete_provider_profile(id).await
    }

    /// Read a profile's current list ordinal (used to preserve order on save).
    pub async fn profile_ordinal(&self, id: &str) -> shared::error::Result<i64> {
        self.store()?.provider_profile_ordinal(id.to_string()).await
    }

    /// Persist a connection.
    pub async fn save_connection(
        &self,
        id: &str,
        conn: &llm_providers::ConnectionConfig,
    ) -> shared::error::Result<()> {
        crate::provider_config::save_connection(id, conn, self.store()?).await
    }

    /// Delete a connection by id.
    pub async fn delete_connection(&self, id: &str) -> shared::error::Result<()> {
        self.store()?.delete_provider_connection(id).await
    }
}

/// System-prompt / prompt-asset catalog service. Wraps the prompt
/// asset CRUD the gateway's `/api/v1/system-prompts*` handlers use, so they
/// never touch the raw Store. Also exposes `list_provider_profiles`, used by
/// the prompt-delete conflict check (a prompt referenced by a profile can't be
/// deleted).
#[derive(Clone)]
pub struct PromptService {
    store: Arc<Store>,
}

impl PromptService {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    pub fn from_store(store: Arc<Store>) -> Self {
        Self::new(store)
    }

    pub async fn list_system_prompts(
        &self,
    ) -> shared::error::Result<Vec<memory::sqlite::PromptAssetRow>> {
        self.store.list_system_prompts().await
    }

    pub async fn get_prompt_asset(
        &self,
        id: &str,
    ) -> shared::error::Result<Option<memory::sqlite::PromptAssetRow>> {
        self.store.get_prompt_asset(id).await
    }

    /// Provider profiles that reference a prompt id — used by the delete
    /// conflict check in the prompt-presets handler.
    pub async fn list_provider_profiles(
        &self,
    ) -> shared::error::Result<Vec<memory::sqlite::ProviderProfileRow>> {
        self.store.list_provider_profiles().await
    }
}

/// Recovery-profile catalog service. Wraps the recovery profile
/// CRUD the gateway's `/api/v1/recovery-settings` + `/recovery-profiles`
/// handlers and the per-session recovery-profile routes use, so they never
/// touch the raw Store.
#[derive(Clone)]
pub struct RecoveryService {
    store: Arc<Store>,
}

impl RecoveryService {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    pub fn from_store(store: Arc<Store>) -> Self {
        Self::new(store)
    }

    pub async fn list_recovery_profiles(
        &self,
    ) -> shared::error::Result<Vec<memory::sqlite::RecoveryProfileRow>> {
        self.store.list_recovery_profiles().await
    }

    pub async fn get_recovery_profile(
        &self,
        id: &str,
    ) -> shared::error::Result<Option<memory::sqlite::RecoveryProfileRow>> {
        self.store.get_recovery_profile(id).await
    }

    pub async fn active_profile_id(&self) -> shared::error::Result<Option<String>> {
        self.store.active_recovery_profile_id().await
    }

    pub async fn set_active_profile_id(&self, id: &str) -> shared::error::Result<()> {
        self.store.set_active_recovery_profile_id(id).await
    }
}

/// Global prompt-draft service — the CRUD behind the `/api/v1/prompt-drafts*`
/// routes and the composer's draft recall (`#` picker + Drafts modal). A thin
/// boundary so handlers never touch the raw Store; validation and
/// id/timestamp stamping happen at the memory write boundary
/// (`PromptDraft::from_input` / `PromptDraftInput::normalized`).
#[derive(Clone)]
pub struct PromptDraftService {
    store: Arc<Store>,
}

impl PromptDraftService {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    pub fn from_store(store: Arc<Store>) -> Self {
        Self::new(store)
    }

    /// Every draft, newest first; `query` filters on title/body/tags
    /// (case-insensitive substring). Global — no session scoping.
    pub async fn list(&self, query: Option<String>) -> Result<Vec<PromptDraft>> {
        self.store.list_prompt_drafts(query).await
    }

    /// One draft by id, or `None` for an unknown id.
    pub async fn get(&self, id: &str) -> Result<Option<PromptDraft>> {
        self.store.get_prompt_draft(id).await
    }

    /// Create a draft from raw input; returns the stored row.
    pub async fn create(&self, input: PromptDraftInput) -> Result<PromptDraft> {
        self.store.create_prompt_draft(input).await
    }

    /// Replace a draft's content; `None` when the id is unknown (the caller
    /// maps that to its not-found response).
    pub async fn update(&self, id: &str, input: PromptDraftInput) -> Result<Option<PromptDraft>> {
        self.store.update_prompt_draft(id, input).await
    }

    /// Remove a draft; absent rows are a no-op.
    pub async fn delete(&self, id: &str) -> Result<()> {
        self.store.delete_prompt_draft(id).await
    }
}

/// Benchmark run state operations that are independent of a scheduler.
#[derive(Clone)]
pub struct BenchmarkService {
    store: Arc<Store>,
    /// Live config handle — the seed path reads the config-gated default
    /// samples (`[gateway.runtime] benchmark_default_samples`) from it, so a
    /// reload takes effect on the next queued run. `ArcSwap` like
    /// `ProviderService`: `RuntimeServices::replace_config` swaps it on every
    /// config reload, so a gateway-settings PATCH is not lost to a stale
    /// snapshot.
    config: Arc<ArcSwap<Config>>,
}

impl BenchmarkService {
    pub(crate) fn new(store: Arc<Store>, config: Arc<Config>) -> Self {
        Self {
            store,
            config: Arc::new(ArcSwap::from(config)),
        }
    }

    pub(crate) fn replace_config(&self, config: Arc<Config>) {
        self.config.store(config);
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    pub async fn list_definitions(&self) -> Result<Vec<BenchmarkDefinition>> {
        self.store.list_benchmarks().await
    }

    pub async fn upsert_definition(
        &self,
        benchmark: BenchmarkDefinition,
    ) -> Result<BenchmarkDefinition> {
        // A suite is born runnable: materialize the fixture its tasks
        // reference when it is absent. Without it every cell fails to
        // resolve its `fixture_ref`, and the run reads as a model failure
        // rather than as a suite that was never runnable. Blocking
        // filesystem work — keep it off the Tokio worker.
        let workspace = self.config.load().agent.workspace.clone();
        let definition = benchmark.clone();
        tokio::task::spawn_blocking(move || {
            benchmarks::materialize_absent_fixtures(&definition, &workspace)
        })
        .await
        .map_err(|error| {
            shared::error::Error::Gateway(format!("fixture materialization task failed: {error}"))
        })?
        .map_err(|error| {
            shared::error::Error::Gateway(format!(
                "failed to materialize the benchmark fixture: {error}"
            ))
        })?;
        self.store.upsert_benchmark(benchmark).await
    }

    pub async fn definition(&self, benchmark_id: &str) -> Result<Option<BenchmarkDefinition>> {
        self.store.get_benchmark(benchmark_id).await
    }

    pub async fn delete_definition(&self, benchmark_id: &str) -> Result<()> {
        self.store.delete_benchmark(benchmark_id).await
    }

    pub async fn run(&self, run_id: &str) -> Result<Option<BenchmarkRun>> {
        self.store.get_benchmark_run(run_id).await
    }

    pub async fn upsert_run(&self, run: BenchmarkRun) -> Result<()> {
        self.store.upsert_benchmark_run(run).await
    }

    /// Stamp a seeded run's ablation group + arm (B2).
    pub async fn link_ablation(&self, run_id: &str, group_id: &str, arm_name: &str) -> Result<()> {
        self.store
            .link_benchmark_run_ablation(
                run_id.to_string(),
                group_id.to_string(),
                arm_name.to_string(),
            )
            .await
    }

    /// Pair an ablation group and compute its delta (B3). Exactly two arms;
    /// baseline = the explicit name, else the override-less arm (an error to
    /// guess between two overridden arms). Refuses a definition-version
    /// mismatch — arms that ran different definitions cannot be paired.
    pub async fn ablation_pair(
        &self,
        group_id: &str,
        baseline: Option<&str>,
    ) -> Result<crate::benchmarks::ablation::AblationOutcome> {
        use shared::error::Error;
        let members = self
            .store
            .list_benchmark_runs_in_ablation_group(group_id.to_string())
            .await?;
        if members.len() != 2 {
            return Err(Error::Gateway(format!(
                "ablation group '{group_id}' has {} run(s); pairing needs exactly 2 (seeded by `benchmark ablate`)",
                members.len()
            )));
        }
        let mut loaded: Vec<(String, memory::BenchmarkRun)> = Vec::new();
        for (run_id, arm_name) in &members {
            let run = self
                .store
                .get_benchmark_run(run_id)
                .await?
                .ok_or_else(|| Error::Gateway(format!("ablation run '{run_id}' not found")))?;
            let arm = arm_name
                .clone()
                .or_else(|| {
                    run.metadata
                        .get("arm_name")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "(unnamed)".to_string());
            loaded.push((arm, run));
        }
        let pick = |want: Option<&str>, runs: &[(String, memory::BenchmarkRun)]| -> Option<usize> {
            match want {
                Some(name) => runs.iter().position(|(arm, _)| arm == name),
                None => runs.iter().position(|(_, run)| {
                    run.metadata
                        .get("arm_overrides")
                        .map(|v| v.as_object().map(|o| o.is_empty()).unwrap_or(true))
                        .unwrap_or(true)
                }),
            }
        };
        let baseline_index = pick(baseline, &loaded).ok_or_else(|| {
            Error::Gateway(format!(
                "cannot choose the baseline arm for '{group_id}'{} — pass the arm name explicitly",
                if let Some(name) = baseline {
                    format!(" (no arm named '{name}')")
                } else {
                    "(neither arm is override-less; both arms changed a lever)".to_string()
                }
            ))
        })?;
        let arm_index = 1 - baseline_index;
        let (baseline_arm, baseline_run) = &loaded[baseline_index];
        let (arm_arm, arm_run) = &loaded[arm_index];
        if baseline_run.definition_version != arm_run.definition_version {
            return Err(Error::Gateway(format!(
                "ablation arms ran different definition versions (baseline {:?} vs arm {:?}) — refusing to pair",
                baseline_run.definition_version, arm_run.definition_version
            )));
        }
        let report = crate::benchmarks::ablation::pair_cells(baseline_run, arm_run);
        Ok(crate::benchmarks::ablation::AblationOutcome {
            group_id: group_id.to_string(),
            baseline_arm: baseline_arm.clone(),
            arm_name: arm_arm.clone(),
            baseline_run_id: baseline_run.run_id.clone(),
            arm_run_id: arm_run.run_id.clone(),
            definition_version: baseline_run.definition_version,
            report,
        })
    }

    pub async fn delete_run(&self, run_id: &str) -> Result<()> {
        self.store.delete_benchmark_run(run_id).await
    }

    /// Delete every run of one benchmark — the edit-unlock: the store keeps a
    /// definition immutable while runs reference it, so clearing its run
    /// history (task runs, scorecards, hidden sessions) makes it editable
    /// again. Returns the deleted run count.
    pub async fn delete_runs_for_benchmark(&self, benchmark_id: &str) -> Result<usize> {
        self.store.delete_benchmark_runs(benchmark_id).await
    }

    /// Terminal runs older than the RFC3339 cutoff, oldest first — the
    /// age-scoped bulk-purge candidate list (`purge --older-than-days`).
    /// Each candidate carries its benchmark id so clients can group the
    /// destructive review by definition.
    pub async fn terminal_runs_before(
        &self,
        cutoff: &str,
    ) -> Result<Vec<memory::sqlite::PurgeCandidateRow>> {
        self.store.terminal_benchmark_runs_before(cutoff).await
    }

    /// Terminal runs beyond each benchmark's `keep` newest, oldest first —
    /// the count-based retention window (`purge --keep N`). Per-definition:
    /// a busy benchmark can never age out a quiet one's only history.
    /// Candidates carry their benchmark id (the partition is per-definition;
    /// the pairing survives the wire now).
    pub async fn terminal_runs_beyond_keep(
        &self,
        keep: usize,
    ) -> Result<Vec<memory::sqlite::PurgeCandidateRow>> {
        self.store.terminal_benchmark_runs_beyond_keep(keep).await
    }

    pub async fn scorecard(
        &self,
        run_id: &str,
        format: &str,
    ) -> Result<Option<memory::BenchmarkScorecard>> {
        // Serve-time re-render (markdown only): the stored artifact records
        // the presentation policy in force at finalize time, but honesty rules
        // like the n=1 "no confidence interval" caveat must apply to old runs
        // too — a user reading yesterday's scorecard should get today's honest
        // rendering, not the finalize-time one. Re-render terminal runs from
        // the live run document + current definition (the run row itself is
        // authoritative; the scorecard is derived presentation), and fall back
        // to the stored artifact when the run or its benchmark definition is
        // gone (e.g. a deleted benchmark).
        if format == "markdown" {
            if let Some(run) = self.store.get_benchmark_run(run_id).await? {
                if benchmarks::is_terminal(&run.status) {
                    if let Some(benchmark) = self.store.get_benchmark(&run.benchmark_id).await? {
                        return Ok(Some(benchmarks::render_scorecard(&run, &benchmark)));
                    }
                }
            }
        }
        self.store.get_benchmark_scorecard(run_id, format).await
    }

    pub async fn list_runs(&self, query: BenchmarkRunQuery) -> Result<Vec<memory::BenchmarkRun>> {
        super::analytics::list_runs_with_recovery(&self.store, query).await
    }

    pub async fn cancel(&self, run_id: &str) -> Result<Option<memory::BenchmarkRun>> {
        super::benchmark_run::cancel_run(self.store.as_ref(), run_id).await
    }

    /// Re-execute one failed cell of a terminal run: drop the cell (and its
    /// sessions + derived scorecard, and any stale lease) and requeue the run
    /// so the drain worker's resume path executes exactly that cell.
    pub async fn retry_cell(
        &self,
        run_id: &str,
        task_run_id: &str,
    ) -> Result<Option<memory::BenchmarkRun>> {
        super::benchmark_run::retry_cell(self.store.as_ref(), run_id, task_run_id).await
    }

    /// Record an operator's verdict on a human-review benchmark cell and
    /// re-derive the run's score from it.
    ///
    /// The cell's verdict triple and the verdict-derived status/score/passed are
    /// written in one statement, then the run row is upserted so the run-level
    /// pass-rate (which drops the pending cell from its denominator) matches the
    /// cells in the same read. Only a cell that opted into `human_review` takes a
    /// verdict — a machine-scored cell's outcome is not negotiable after the fact.
    pub async fn review_task(
        &self,
        run_id: &str,
        task_run_id: &str,
        verdict: &str,
        note: Option<&str>,
    ) -> Result<Option<memory::BenchmarkRun>> {
        let Some(mut run) = self.store.get_benchmark_run(run_id).await? else {
            return Ok(None);
        };
        let reviewed_at = chrono::Utc::now().to_rfc3339();
        benchmarks::apply_review(
            &mut run,
            task_run_id,
            verdict,
            note.map(str::to_string),
            &reviewed_at,
        )
        .map_err(shared::error::Error::Benchmark)?;
        let cell = run
            .task_runs
            .iter()
            .find(|cell| cell.task_run_id == task_run_id)
            .ok_or_else(|| {
                shared::error::Error::Benchmark(format!("run {run_id} has no cell '{task_run_id}'"))
            })?;
        let cell = cell.clone();
        self.store
            .record_benchmark_task_review(
                run_id,
                task_run_id,
                cell.review_state.as_deref().unwrap_or_default(),
                cell.review_note.as_deref(),
                cell.reviewed_at.as_deref().unwrap_or(&reviewed_at),
                &cell.status,
                cell.score,
                cell.passed,
                cell.failure_reason.as_deref(),
            )
            .await?;
        self.store.upsert_benchmark_run(run.clone()).await?;
        Ok(Some(run))
    }

    pub async fn label(
        &self,
        run_id: &str,
        label: Option<&str>,
    ) -> Result<Option<memory::BenchmarkRun>> {
        super::benchmark_run::label_run(self.store.as_ref(), run_id, label).await
    }

    pub async fn resolve_targets(
        &self,
        agents: &AgentPool,
        requested: &[String],
    ) -> anyhow::Result<Vec<String>> {
        let external = self.config.load().benchmark.pier.target_ids();
        super::benchmark_run::resolve_targets(agents, requested, &external).await
    }

    pub async fn resolve_run_id(&self, requested: &str) -> anyhow::Result<String> {
        super::benchmark_run::resolve_run_id(&self.store, requested).await
    }

    pub async fn recover_abandoned(&self) -> Result<()> {
        benchmarks::recover_abandoned_runs(&self.store).await
    }

    #[allow(clippy::too_many_arguments)]
    pub fn seed_queued_run(
        &self,
        benchmark: &BenchmarkDefinition,
        targets: Vec<String>,
        temperature: Option<f32>,
        samples: Option<u32>,
        max_turns: Option<u32>,
        reasoning_effort: Option<&str>,
        cell_concurrency: Option<u32>,
    ) -> Result<BenchmarkRun> {
        // The config-gated default (samples-3 measurement standard); an
        // explicit per-run `samples` always wins inside `seed_queued_run`.
        let default_samples = self
            .config
            .load_full()
            .gateway
            .runtime
            .effective()
            .benchmark_default_samples;
        super::benchmark_run::seed_queued_run(
            benchmark,
            targets,
            temperature,
            samples,
            max_turns,
            reasoning_effort,
            cell_concurrency,
            default_samples,
        )
    }

    pub fn scheduler(&self, max_concurrency: usize) -> BenchmarkScheduler {
        BenchmarkScheduler::new(max_concurrency)
    }
}

/// Durable benchmark analytics projections.
#[derive(Clone)]
pub struct AnalyticsService {
    store: Arc<Store>,
}

impl AnalyticsService {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    pub fn from_store(store: Arc<Store>) -> Self {
        Self::new(store)
    }

    pub async fn list_runs(&self, query: BenchmarkRunQuery) -> Result<Vec<memory::BenchmarkRun>> {
        super::analytics::list_runs_with_recovery(&self.store, query).await
    }

    /// One run's cost drill-down: its identity, the durable cost line the
    /// transcript shows for it, and the per-call rows behind that line.
    pub async fn run_usage_detail(
        &self,
        run_id: &str,
    ) -> Result<Option<super::run_usage::RunUsageDetail>> {
        Ok(super::run_usage::run_usage_detail(&self.store, run_id).await?)
    }

    pub async fn compute(&self, query: BenchmarkRunQuery) -> Result<benchmarks::Analytics> {
        super::analytics::compute_analytics(&self.store, query).await
    }

    /// Rich analytics over ordinary chat, Consult, Swarm, and other durable
    /// agent runs. This is intentionally separate from benchmark scoring:
    /// interactive runs have latency, retry, event, and tool telemetry but no
    /// benchmark task score.
    pub async fn agent_analytics(&self, limit: usize) -> Result<shared::api::AgentAnalytics> {
        super::analytics::compute_agent_analytics(&self.store, limit).await
    }

    /// Exploratory pivot: group task runs by a dimension, reduce to a metric.
    /// Shares the pure `benchmarks::pivot` with the chat-side
    /// `benchmark_query` tool so the two surfaces never drift.
    pub async fn pivot(
        &self,
        run_query: BenchmarkRunQuery,
        pivot_query: &shared::api::BenchmarkPivotQuery,
    ) -> Result<shared::api::BenchmarkPivotResponse> {
        super::analytics::compute_pivot(&self.store, run_query, pivot_query).await
    }

    /// Operator usage-stats rollup: all-time (or windowed) token + cache
    /// spend across the interactive and benchmark surfaces, per model, with
    /// the day-bucketed activity series. Reduces through
    /// `super::usage_stats` — the same single source the CLI usage command
    /// reads. `cost` prices the rows at read time (the caller binds the live
    /// config snapshot).
    pub async fn usage_stats(
        &self,
        since: Option<String>,
        until: Option<String>,
        cost: &config::CostConfig,
    ) -> Result<shared::api::UsageStats> {
        super::usage_stats::usage_stats(&self.store, since, until, cost).await
    }

    pub async fn results(&self, query: BenchmarkRunQuery) -> Result<crate::BenchmarkResults> {
        super::analytics::benchmark_results(&self.store, query).await
    }

    /// The benchmark_ids with at least one run anywhere in the table — the
    /// window-independent lock basis. The results route serves it so the
    /// desktop's Locked badge can't be fooled by a run that fell outside the
    /// response's windowed `runs` (a definition whose only run is older than
    /// the page must still refuse in-place edits — the server rejects them,
    /// so showing an editable definition was a dead end for the operator).
    pub async fn benchmark_ids_with_runs(&self) -> Result<std::collections::HashSet<String>> {
        self.store.benchmark_ids_with_runs().await
    }
}

/// Flight-recorder operations.
#[derive(Clone)]
pub struct ReceiptService {
    store: Arc<Store>,
}

impl ReceiptService {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    pub fn from_store(store: Arc<Store>) -> Self {
        Self::new(store)
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    pub async fn list(&self, query: memory::FlightReceiptQuery) -> Result<Vec<FlightReceipt>> {
        self.store.list_flight_receipts(query).await
    }

    pub async fn get(&self, receipt_id: &str) -> Result<Option<FlightReceipt>> {
        self.store.get_flight_receipt(receipt_id).await
    }

    pub async fn ensure_oxloop(
        &self,
        session_id: &SessionId,
        run_id: &str,
    ) -> Result<Option<memory::FlightReceipt>> {
        super::receipts::ensure_oxloop_receipt(self.store.as_ref(), session_id, run_id).await
    }

    pub async fn child_artifact(
        &self,
        child_session_id: &SessionId,
    ) -> Result<Option<FlightReceipt>> {
        super::receipts::get_child_artifact_receipt(self.store.as_ref(), child_session_id).await
    }

    pub async fn set_child_artifact_integration_state(
        &self,
        receipt: &mut FlightReceipt,
        state: &str,
    ) -> Result<()> {
        super::receipts::set_artifact_integration_state(
            self.store.as_ref(),
            receipt,
            state,
            Vec::new(),
        )
        .await
    }
}

/// Command-approval operations.
#[derive(Clone)]
pub struct ApprovalService {
    store: Arc<Store>,
    /// Session-scoped "always allow" command-prefix grants (command-name
    /// arity). Lives here — in RuntimeServices — so grants survive
    /// config reloads (the Agent-level one-shot `approved_prefix` list does
    /// not) and both the gateway and CLI resolve paths can record them.
    session_grants: Arc<std::sync::RwLock<HashMap<SessionId, Vec<String>>>>,
}

impl ApprovalService {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self {
            store,
            session_grants: Arc::new(std::sync::RwLock::new(HashMap::new())),
        }
    }

    pub fn from_store(store: Arc<Store>) -> Self {
        Self::new(store)
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// Record a session-wide command-prefix grant (the "always allow" case).
    /// Deduplicated; the caller derives the prefix via
    /// [`super::approvals::arity_prefix`] from the approval's command.
    pub fn grant_prefix(&self, session_id: &str, prefix: String) {
        let mut grants = self.session_grants.write().unwrap();
        let entry = grants.entry(SessionId::from(session_id)).or_default();
        if !entry.iter().any(|existing| existing == &prefix) {
            entry.push(prefix);
        }
    }

    /// The session's granted command prefixes (empty when none).
    pub fn session_grants(&self, session_id: &str) -> Vec<String> {
        self.session_grants
            .read()
            .unwrap()
            .get(session_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Drop all grants for a session. Called from `delete_session` — a reused
    /// session id must never inherit the prior conversation's grants.
    pub fn clear_session_grants(&self, session_id: &str) {
        self.session_grants.write().unwrap().remove(session_id);
    }

    /// Pending (unresolved) command-approval rows for a session, oldest
    /// first — the Command Center's per-session approval badge read, kept
    /// behind the typed facade (the gateway must not hold the raw Store).
    pub async fn pending_command_approvals(
        &self,
        session_id: &str,
    ) -> Vec<memory::AgentCommandApproval> {
        let session_id = memory::SessionId::from(session_id);
        self.store.list_pending_command_approvals(&session_id).await
    }

    pub async fn resolve(
        &self,
        session_id: &str,
        approval_id: &str,
        approved: bool,
        resolved_by: Option<String>,
        approved_prefix: Option<String>,
        answer: Option<String>,
    ) -> Result<Option<memory::AgentCommandApproval>> {
        let resolved = super::approvals::resolve_command_approval(
            self.store.as_ref(),
            session_id,
            approval_id,
            approved,
            resolved_by,
            approved_prefix.clone(),
            answer,
        )
        .await?;
        // The CLI's `--approve-prefix` is a session grant too (the desktop
        // "Always allow" flow goes through the gateway handler, which records
        // its own grant); record it so later runs of the session skip the gate.
        if resolved.is_some() {
            if let Some(prefix) = approved_prefix
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                self.grant_prefix(session_id, prefix.to_string());
            }
        }
        Ok(resolved)
    }
}

/// Paired devices (schema v73): the typed surface over the SQLite `devices`
/// table. The gateway's pairing routes and the device registry's durable
/// half read through this service — raw Store access stays a test-fixture
/// capability.
#[derive(Clone)]
pub struct DeviceService {
    store: Arc<Store>,
}

impl DeviceService {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    pub fn from_store(store: Arc<Store>) -> Self {
        Self::new(store)
    }

    /// Persist a freshly claimed device (the claim route, before the registry
    /// warms its in-memory map).
    pub async fn record(&self, device: memory::DeviceRecord) -> Result<()> {
        self.store.record_device(device).await
    }

    /// Every paired device, oldest first — the operator's device list. Token
    /// hashes stay server-side; the gateway maps rows to wire shapes.
    pub async fn list(&self) -> Result<Vec<memory::DeviceRecord>> {
        self.store.list_devices().await
    }

    /// The live device a token hash belongs to, if any — the registry's
    /// cache-miss path, one indexed read per unseen token.
    pub async fn find_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<memory::DeviceRecord>> {
        self.store.find_device_by_token_hash(token_hash).await
    }

    /// Soft-revoke one device; `true` when a live row was revoked (the Kick).
    pub async fn revoke(&self, device_id: &str) -> Result<bool> {
        self.store.revoke_device(device_id).await
    }

    /// Drop every revoked device row; returns how many went away. The
    /// device list's Clear control — kicked rows are history, and history
    /// the operator has cleared must not accumulate forever.
    pub async fn purge_revoked(&self) -> Result<usize> {
        self.store.purge_revoked_devices().await
    }

    /// Best-effort presence stamp; a failed touch never fails the request
    /// that produced it.
    pub async fn touch(&self, device_id: &str, last_ip: Option<&str>) -> Result<()> {
        self.store.touch_device(device_id, last_ip).await
    }
}

/// Web-push subscriptions (schema v74): the typed surface over the SQLite
/// `push_subscriptions` table. The gateway's push sender and the pairing
/// routes' kick cleanup work through this service — raw Store access stays a
/// test-fixture capability.
#[derive(Clone)]
pub struct PushSubscriptionService {
    store: Arc<Store>,
}

impl PushSubscriptionService {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    pub fn from_store(store: Arc<Store>) -> Self {
        Self::new(store)
    }

    /// Store or refresh one browser endpoint (the subscribe route).
    pub async fn upsert(&self, record: memory::PushSubscriptionRecord) -> Result<()> {
        self.store.upsert_push_subscription(record).await
    }

    /// Every live subscription — the send path's fan-out list.
    pub async fn list(&self) -> Result<Vec<memory::PushSubscriptionRecord>> {
        self.store.list_push_subscriptions().await
    }

    /// Drop one endpoint (`Gone` prunes; the browser expired or replaced
    /// it). `true` when a row was removed.
    pub async fn delete_by_endpoint(&self, endpoint: &str) -> Result<bool> {
        self.store.delete_push_subscription(endpoint).await
    }

    /// Best-effort delivery stamp; a failed touch never fails the send that
    /// produced it.
    pub async fn touch(&self, endpoint: &str, pushed_at: shared::types::Timestamp) -> Result<()> {
        self.store
            .touch_push_subscription(endpoint, pushed_at)
            .await
    }

    /// Kick hygiene: one device's subscriptions die with its credential.
    /// Returns the number of rows removed.
    pub async fn delete_for_device(&self, device_id: &str) -> Result<usize> {
        self.store
            .delete_push_subscriptions_for_device(device_id)
            .await
    }
}

/// The stable service set shared by gateway and embedded hosts.
#[derive(Clone)]
pub struct RuntimeServices {
    sessions: SessionService,
    providers: ProviderService,
    prompts: PromptService,
    prompt_drafts: PromptDraftService,
    recovery: RecoveryService,
    benchmarks: BenchmarkService,
    analytics: AnalyticsService,
    receipts: ReceiptService,
    approvals: ApprovalService,
    runs: RunService,
    canvas: CanvasService,
    swarm_presets: SwarmPresetsService,
    devices: DeviceService,
    push_subscriptions: PushSubscriptionService,
}

impl RuntimeServices {
    pub(crate) fn new(store: Arc<Store>, config: Arc<Config>) -> Self {
        Self {
            sessions: SessionService::from_store(
                Arc::clone(&store),
                agent::InstructionLimits::from_config(&config),
                config.agent.loop_config.workspace_instruction_files,
                config.agent.loop_config.ancestor_instruction_files,
                config.agent.loop_config.persona.clone(),
                config.agent.loop_config.persona_user_root.clone(),
                config.agent.loop_config.persona_bundled_root.clone(),
            ),
            providers: ProviderService::with_store(Arc::clone(&config), Arc::clone(&store)),
            prompts: PromptService::new(Arc::clone(&store)),
            prompt_drafts: PromptDraftService::new(Arc::clone(&store)),
            recovery: RecoveryService::new(Arc::clone(&store)),
            benchmarks: BenchmarkService::new(Arc::clone(&store), Arc::clone(&config)),
            analytics: AnalyticsService::new(Arc::clone(&store)),
            receipts: ReceiptService::new(Arc::clone(&store)),
            approvals: ApprovalService::new(Arc::clone(&store)),
            runs: RunService::new(Arc::clone(&store)),
            canvas: CanvasService::new(Arc::clone(&store), Arc::clone(&config)),
            swarm_presets: SwarmPresetsService::new(Arc::clone(&store)),
            devices: DeviceService::new(Arc::clone(&store)),
            push_subscriptions: PushSubscriptionService::new(store),
        }
    }

    pub fn sessions(&self) -> &SessionService {
        &self.sessions
    }

    pub fn providers(&self) -> &ProviderService {
        &self.providers
    }

    pub fn prompts(&self) -> &PromptService {
        &self.prompts
    }

    pub fn prompt_drafts(&self) -> &PromptDraftService {
        &self.prompt_drafts
    }

    pub fn recovery(&self) -> &RecoveryService {
        &self.recovery
    }

    pub fn benchmarks(&self) -> &BenchmarkService {
        &self.benchmarks
    }

    pub fn analytics(&self) -> &AnalyticsService {
        &self.analytics
    }

    pub fn receipts(&self) -> &ReceiptService {
        &self.receipts
    }

    pub fn approvals(&self) -> &ApprovalService {
        &self.approvals
    }

    pub fn runs(&self) -> &RunService {
        &self.runs
    }

    pub fn canvas(&self) -> &CanvasService {
        &self.canvas
    }

    pub fn swarm_presets(&self) -> &SwarmPresetsService {
        &self.swarm_presets
    }

    pub fn devices(&self) -> &DeviceService {
        &self.devices
    }

    pub fn push_subscriptions(&self) -> &PushSubscriptionService {
        &self.push_subscriptions
    }

    pub(crate) fn replace_config(&self, config: Arc<Config>) {
        self.providers.replace_config(config.clone());
        self.benchmarks.replace_config(config.clone());
        self.canvas.replace_config(config);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 3b (docs/grug-swarm.md): the finalize rollup sums
    /// planner-side usage scoped to the launch window and all child-session
    /// usage, per wave — and the cache rate is coverage-gated: breakdown-
    /// reporting rows produce a measured rate; rows without any breakdown
    /// render "n/a" (None), never a fake 0%. Pins the join shape at the
    /// service that owns it (`RunService::swarm_token_rollup`); the gateway
    /// The mechanics rollup maps the planner's durable ledger totals and the
    /// launch's flow snapshot onto the terminal record; a missing ledger, an
    /// empty one, or a foreign session degrades to `None` (an infallible
    /// finalize never fails over a rollup).
    #[tokio::test]
    async fn swarm_run_rollup_maps_ledger_totals_and_flow_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(directory.path().join("runtime.db"))
                .await
                .unwrap(),
        ));
        let services = RuntimeServices::new(store.clone(), Arc::new(Config::default()));

        let activity: std::collections::HashMap<String, shared::swarm::ChannelActivity> = [(
            shared::swarm::worker_author_label(1, "grug"),
            shared::swarm::ChannelActivity {
                posts: 2,
                reads: 3,
                automatic_deliveries: 1,
            },
        )]
        .into_iter()
        .collect();
        let wave = shared::swarm::SwarmLedgerWave::from_results(
            1,
            &[
                shared::swarm::GrubRunResult {
                    session_id: "c-1".to_string(),
                    specialist: "grug".to_string(),
                    task: "task one".to_string(),
                    status: shared::swarm::GrubRunStatus::Completed,
                    final_response: None,
                    final_reasoning: None,
                    error: None,
                    changed_files: vec!["src/a.rs".to_string()],
                    artifact: None,
                    steps: Vec::new(),
                    step_count: 0,
                    prompt_tokens: 10,
                    completion_tokens: 5,
                    total_tokens: 15,
                    blocked: None,
                },
                shared::swarm::GrubRunResult {
                    session_id: "c-2".to_string(),
                    specialist: "grug2".to_string(),
                    task: "task two".to_string(),
                    status: shared::swarm::GrubRunStatus::Failed,
                    final_response: None,
                    final_reasoning: None,
                    error: None,
                    changed_files: Vec::new(),
                    artifact: None,
                    steps: Vec::new(),
                    step_count: 0,
                    prompt_tokens: 10,
                    completion_tokens: 5,
                    total_tokens: 15,
                    blocked: None,
                },
            ],
            &activity,
        );
        let mut meta = SessionMetadata::new();
        shared::swarm::SwarmLedger::record_wave(&mut meta, "run-1", wave).unwrap();
        shared::swarm::SwarmFlowStatsSnapshot::record(
            &mut meta,
            "run-1",
            shared::swarm::SwarmFlowStatsSnapshot {
                width: 2,
                max_width: 3,
                shrinks: 1,
                grows: 0,
                requeues: 1,
            },
        )
        .unwrap();
        store
            .create_session("big-1".to_string(), meta)
            .await
            .unwrap();
        let launch_start = chrono::Utc::now() - chrono::Duration::hours(1);
        store
            .upsert_swarm_run(
                "run-1",
                "big-1",
                "rollup goal",
                "completed",
                2,
                "workspace",
                &launch_start,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        // Foreign session: the run row belongs to big-1, not big-9.
        assert!(
            services
                .runs()
                .swarm_run_rollup("big-9", "run-1")
                .await
                .is_none(),
            "a foreign session must not read another launch's rollup"
        );
        // No ledger on the session: degrade to None.
        store
            .create_session("big-2".to_string(), SessionMetadata::new())
            .await
            .unwrap();
        store
            .upsert_swarm_run(
                "run-2",
                "big-2",
                "no ledger",
                "failed",
                2,
                "workspace",
                &launch_start,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        assert!(services
            .runs()
            .swarm_run_rollup("big-2", "run-2")
            .await
            .is_none());

        let rollup = services
            .runs()
            .swarm_run_rollup("big-1", "run-1")
            .await
            .expect("rollup computed");
        assert_eq!(rollup.children_recorded, 2);
        assert_eq!(rollup.children_posted, 1);
        assert_eq!(rollup.channel_posts, 2);
        assert_eq!(rollup.channel_reads, 3);
        assert_eq!(rollup.channel_automatic_deliveries, 1);
        assert_eq!(rollup.completed_children, 1);
        assert_eq!(rollup.failed_children, 1);
        assert_eq!(rollup.max_iterations_children, 0);
        assert_eq!(rollup.cancelled_children, 0);
        assert_eq!(rollup.waves_retained, 1);
        let flow = rollup.flow.expect("flow snapshot present");
        assert_eq!(flow.width, 2);
        assert_eq!(flow.shrinks, 1);
        assert_eq!(flow.requeues, 1);
    }

    /// adapter only delegates.
    #[tokio::test]
    async fn swarm_token_rollup_scopes_the_launch_window_and_gates_the_hit_rate() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(directory.path().join("runtime.db"))
                .await
                .unwrap(),
        ));
        let services = RuntimeServices::new(store.clone(), Arc::new(Config::default()));
        let meta = SessionMetadata::new();
        store
            .create_session("big-1".to_string(), meta.clone())
            .await
            .unwrap();
        for child in ["c-1", "c-2", "c-3"] {
            store
                .create_session(child.to_string(), meta.clone())
                .await
                .unwrap();
        }
        let launch_start = chrono::Utc::now() - chrono::Duration::hours(1);
        store
            .upsert_swarm_run(
                "run-1",
                "big-1",
                "rollup goal",
                "completed",
                3,
                "workspace",
                &launch_start,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        store
            .upsert_swarm_child(
                "run-1",
                "c-1",
                1,
                1,
                "grug",
                "task one",
                "completed",
                None,
                None,
                "pending_review",
                Some(4),
            )
            .await
            .unwrap();
        store
            .upsert_swarm_child(
                "run-1",
                "c-2",
                2,
                2,
                "grug",
                "task two",
                "completed",
                None,
                None,
                "pending_review",
                Some(6),
            )
            .await
            .unwrap();
        store
            .upsert_swarm_child(
                "run-1",
                "c-3",
                1,
                3,
                "grug",
                "task three",
                "completed",
                None,
                None,
                "pending_review",
                Some(4),
            )
            .await
            .unwrap();

        let run = |run_id: &str,
                   session: &str,
                   started: chrono::DateTime<chrono::Utc>,
                   total: usize,
                   prompt: usize,
                   cached: u64,
                   miss: u64,
                   breakdown: u64| memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.to_string(),
            session_id: session.to_string(),
            channel: "api".to_string(),
            user_id: None,
            model: "m".to_string(),
            thread_id: session.to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "completed".to_string(),
            started_at: started,
            finished_at: Some(started),
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: prompt,
            completion_tokens: total - prompt,
            total_tokens: total,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: false,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: false,
            cached_input_tokens: cached,
            cache_write_tokens: 0,
            cache_miss_tokens: miss,
            cache_breakdown_calls: breakdown,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        };
        // Planner-side: one run inside the launch window (counts, two OxLoop
        // iterations for the parallelism metric's planner steps), one older
        // pre-launch run (must be excluded by the started_at scope).
        let mut planner_run = run(
            "pr-new",
            "big-1",
            launch_start + chrono::Duration::minutes(1),
            50_000,
            40_000,
            36_000,
            4_000,
            2,
        );
        planner_run.steps = (0..2)
            .map(|iteration| memory::AgentRunStepRecord {
                iteration,
                llm_content: String::new(),
                llm_reasoning: None,
                finish_reason: None,
                tool_calls: Vec::new(),
                tool_results: Vec::new(),
                started_at: launch_start,
                finished_at: None,
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                reasoning_tokens: None,
                reasoning_tokens_estimate: None,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                stream_open_ms: None,
                first_token_ms: None,
                stream_decode_ms: None,
                reasoning_decode_ms: None,
                content_decode_ms: None,
            })
            .collect();
        store.record_agent_run(planner_run).await.unwrap();
        store
            .record_agent_run(run(
                "pr-old",
                "big-1",
                launch_start - chrono::Duration::hours(2),
                999_999,
                900_000,
                0,
                900_000,
                1,
            ))
            .await
            .unwrap();
        // Children: wave 1 = 12K, wave 2 = 8K; both report breakdowns.
        store
            .record_agent_run(run(
                "cr-1",
                "c-1",
                launch_start + chrono::Duration::minutes(2),
                12_000,
                10_000,
                9_000,
                1_000,
                1,
            ))
            .await
            .unwrap();
        store
            .record_agent_run(run(
                "cr-2",
                "c-2",
                launch_start + chrono::Duration::minutes(3),
                8_000,
                7_000,
                0,
                7_000,
                1,
            ))
            .await
            .unwrap();

        let rollup = services
            .runs()
            .swarm_token_rollup("big-1", "run-1", None)
            .await
            .expect("rollup computed");
        assert_eq!(rollup.planner_tokens, 50_000, "pre-launch runs excluded");
        assert_eq!(rollup.child_tokens, 20_000);
        assert_eq!(rollup.per_wave_child_tokens.get(&1), Some(&12_000));
        assert_eq!(rollup.per_wave_child_tokens.get(&2), Some(&8_000));
        // cached 45K of 57K prompt across breakdown-reporting calls.
        assert_eq!(rollup.cache_hit_rate_bps, Some(7_894));
        assert!(
            rollup.budget.is_none(),
            "no configured limit: unbudgeted runs carry no annotation"
        );

        // Budget annotation (F-SWARM-06): with a limit configured, the
        // rollup records used-vs-limit and the exhausted flag from these same
        // totals — the durable counterpart of the spawn gate. 70K used vs a
        // 70K limit is the at-the-limit boundary the gate treats as
        // exhausted.
        let rollup = services
            .runs()
            .swarm_token_rollup("big-1", "run-1", Some(70_000))
            .await
            .expect("rollup computed");
        let budget = rollup.budget.expect("budget annotation present");
        assert_eq!(budget.used, 70_000);
        assert_eq!(budget.limit, 70_000);
        assert!(budget.exhausted());
        let rollup = services
            .runs()
            .swarm_token_rollup("big-1", "run-1", Some(1_000_000))
            .await
            .expect("rollup computed");
        let budget = rollup.budget.expect("budget annotation present");
        assert_eq!(budget.used, 70_000);
        assert!(!budget.exhausted(), "under the limit: not exhausted");

        // Parallelism metric (F-SWARM-08): wave 1 is a balanced pair (4/4,
        // critical 4, perfect efficiency), wave 2 a single 6-step child;
        // planner ran 2 iterations inside the window (the pre-launch run's
        // steps are excluded with its tokens). Critical path = 2 + 4 + 6;
        // run efficiency = 14 / (2×4 + 1×6) = 10_000 bps.
        let parallelism = rollup.parallelism.expect("parallelism present");
        assert_eq!(parallelism.wave_count, 2);
        assert_eq!(parallelism.planner_steps, 2);
        assert_eq!(parallelism.total_child_steps, 14);
        assert_eq!(parallelism.critical_path_steps, 12);
        assert_eq!(parallelism.parallel_efficiency_bps, Some(10_000));

        // Coverage gate: with no breakdown-reporting rows, the rate is None
        // ("n/a"), never a measured 0%.
        store
            .create_session("big-2".to_string(), SessionMetadata::new())
            .await
            .unwrap();
        store
            .upsert_swarm_run(
                "run-2",
                "big-2",
                "rollup goal",
                "completed",
                3,
                "workspace",
                &(chrono::Utc::now() - chrono::Duration::hours(1)),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        store
            .record_agent_run(run(
                "pr-3",
                "big-2",
                chrono::Utc::now(),
                5_000,
                4_000,
                0,
                0,
                0,
            ))
            .await
            .unwrap();
        let rollup = services
            .runs()
            .swarm_token_rollup("big-2", "run-2", None)
            .await
            .expect("rollup computed");
        assert_eq!(rollup.planner_tokens, 5_000);
        assert_eq!(
            rollup.cache_hit_rate_bps, None,
            "no reported breakdown must read n/a, never 0%"
        );
    }

    #[tokio::test]
    async fn gateway_and_embedded_hosts_share_typed_session_and_benchmark_services() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(directory.path().join("runtime.db"))
                .await
                .unwrap(),
        ));
        let services = RuntimeServices::new(store, Arc::new(Config::default()));

        let session_id = "service-parity".to_string();
        let mut metadata = SessionMetadata::new();
        metadata.title = Some("Parity session".to_string());
        services
            .sessions()
            .create_with_metadata(session_id.clone(), metadata)
            .await
            .unwrap();
        assert!(services.sessions().exists(&session_id).await);
        assert_eq!(
            services
                .sessions()
                .metadata(&session_id)
                .await
                .and_then(|metadata| metadata.title),
            Some("Parity session".to_string())
        );

        let benchmark = benchmarks::default_benchmark();
        let benchmark_id = benchmark.benchmark_id.clone();
        services
            .benchmarks()
            .upsert_definition(benchmark)
            .await
            .unwrap();
        assert_eq!(
            services
                .benchmarks()
                .definition(&benchmark_id)
                .await
                .unwrap()
                .map(|definition| definition.benchmark_id),
            Some(benchmark_id)
        );
    }

    /// The briefing preview resolves the session's project root
    /// and reads the real workspace — instruction files surface by name, and
    /// a session with no root previews as None.
    #[tokio::test]
    async fn session_workspace_context_previews_the_attached_root() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(directory.path().join("runtime.db"))
                .await
                .unwrap(),
        ));
        let services = RuntimeServices::new(store, Arc::new(Config::default()));

        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("AGENTS.md"), "# conventions\n").unwrap();

        let session_id = "briefing-preview".to_string();
        services
            .sessions()
            .create_with_metadata(session_id.clone(), SessionMetadata::new())
            .await
            .unwrap();
        assert!(services
            .sessions()
            .workspace_context(&session_id)
            .await
            .is_none());

        services
            .sessions()
            .update_metadata(&session_id, |meta| {
                shared::types::apply_project_root(meta, Some(&workspace.path().to_string_lossy()));
            })
            .await
            .unwrap();

        let preview = services
            .sessions()
            .workspace_context(&session_id)
            .await
            .expect("project root set");
        // The user instruction tier (`~/.agents/AGENTS.md`) prepends when the
        // host has one — assert the workspace-scoped files as the tail, not
        // an exact list, so the test is machine-independent.
        let user_tier_count =
            usize::from(crate::facade::default_user_instructions_file().is_some());
        assert_eq!(
            preview.instructions.len(),
            1 + user_tier_count,
            "instructions: {:?}",
            preview.instructions
        );
        assert_eq!(
            preview.instructions.last().map(String::as_str),
            Some("AGENTS.md")
        );
        assert!(preview
            .rendered
            .as_deref()
            .unwrap_or_default()
            .contains("Instructions from AGENTS.md:"));
    }

    /// Regression: the seed path reads the config-gated default samples live —
    /// `replace_config` must reach `BenchmarkService` — a forward that skips
    /// it leaves the seed's `Arc<Config>` a stale snapshot after a
    /// gateway-settings PATCH reload.
    #[tokio::test]
    async fn benchmark_seed_follows_config_reload_default_samples() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(directory.path().join("runtime.db"))
                .await
                .unwrap(),
        ));
        let mut config = Config::default();
        config.gateway.runtime.benchmark_default_samples = 3;
        let services = RuntimeServices::new(store, Arc::new(config));
        let benchmark = benchmarks::default_benchmark();

        let run = services
            .benchmarks()
            .seed_queued_run(
                &benchmark,
                vec!["local".to_string()],
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(run.metadata["samples"], serde_json::json!(3));

        // Reload with a different default — the next queued run must see it.
        let mut next = Config::default();
        next.gateway.runtime.benchmark_default_samples = 1;
        services.replace_config(Arc::new(next));

        let run = services
            .benchmarks()
            .seed_queued_run(
                &benchmark,
                vec!["local".to_string()],
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(run.metadata["samples"], serde_json::json!(1));
    }

    /// The provider service is the other config-holding member of
    /// `RuntimeServices::replace_config` — its live config view must follow a
    /// reload too (the gateway-settings PATCH path swaps configs; nothing is
    /// rebuilt). Pins the audit contract: exactly the config-holding services
    /// (providers + benchmarks) are reachable from `replace_config`.
    #[tokio::test]
    async fn provider_service_follows_config_reload() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(directory.path().join("runtime.db"))
                .await
                .unwrap(),
        ));
        let mut config = Config::default();
        config.gateway.runtime.background_refresh_seconds = 60;
        let services = RuntimeServices::new(store, Arc::new(config));

        assert_eq!(
            services
                .providers()
                .config()
                .gateway
                .runtime
                .background_refresh_seconds,
            60
        );

        let mut next = Config::default();
        next.gateway.runtime.background_refresh_seconds = 5;
        services.replace_config(Arc::new(next));

        assert_eq!(
            services
                .providers()
                .config()
                .gateway
                .runtime
                .background_refresh_seconds,
            5
        );
    }

    /// `set_sandbox_mode` round-trips through session metadata: set, read back,
    /// clear. Mirrors the approval-policy setter behavior. Verifies the per-session
    /// override (`oxagent.sandbox_mode`) persists and clears correctly so the
    /// runner's `session_sandbox_mode_override` resolver sees the right value.
    #[tokio::test]
    async fn set_session_sandbox_mode_round_trips_and_clears() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(directory.path().join("sandbox.db"))
                .await
                .unwrap(),
        ));
        let services = RuntimeServices::new(store, Arc::new(Config::default()));

        let session_id = "sandbox-session".to_string();
        services
            .sessions()
            .create_with_metadata(session_id.clone(), SessionMetadata::new())
            .await
            .unwrap();

        // No override initially.
        let metadata = services.sessions().metadata(&session_id).await.unwrap();
        assert!(shared::types::sandbox_mode_override(&metadata).is_none());

        // Set full-access (network policy is on in the default test config via
        // the service constructor's Config::default — the runner-level check is
        // tested separately; this test covers the pure metadata round-trip).
        let update = services
            .sessions()
            .set_sandbox_mode(&session_id, Some("full-access"))
            .await
            .unwrap();
        assert!(update.updated);
        assert_eq!(update.current.as_deref(), Some("full-access"));
        assert_eq!(update.previous, None);
        let metadata = services.sessions().metadata(&session_id).await.unwrap();
        assert_eq!(
            shared::types::sandbox_mode_override(&metadata),
            Some("full-access")
        );

        // Setting again tracks the previous value.
        let update = services
            .sessions()
            .set_sandbox_mode(&session_id, Some("non-main"))
            .await
            .unwrap();
        assert_eq!(update.previous.as_deref(), Some("full-access"));
        assert_eq!(update.current.as_deref(), Some("non-main"));

        // Clearing (None) removes the override entirely.
        let update = services
            .sessions()
            .set_sandbox_mode(&session_id, None)
            .await
            .unwrap();
        assert_eq!(update.current, None);
        assert_eq!(update.previous.as_deref(), Some("non-main"));
        let metadata = services.sessions().metadata(&session_id).await.unwrap();
        assert!(shared::types::sandbox_mode_override(&metadata).is_none());
    }

    #[tokio::test]
    async fn session_grants_round_trip_and_clear() {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(directory.path().join("runtime.db"))
                .await
                .unwrap(),
        ));
        let services = ApprovalService::new(store);

        assert!(services.session_grants("s1").is_empty());
        services.grant_prefix("s1", "npm test *".to_string());
        services.grant_prefix("s1", "npm test *".to_string()); // dedup
        services.grant_prefix("s1", "cargo check *".to_string());
        services.grant_prefix("s2", "git status *".to_string());

        assert_eq!(
            services.session_grants("s1"),
            vec!["npm test *".to_string(), "cargo check *".to_string()]
        );
        assert_eq!(
            services.session_grants("s2"),
            vec!["git status *".to_string()]
        );

        // A reused session id must never inherit the prior conversation's
        // grants.
        services.clear_session_grants("s1");
        assert!(services.session_grants("s1").is_empty());
        assert_eq!(
            services.session_grants("s2"),
            vec!["git status *".to_string()]
        );
    }

    fn terminal_run(run_id: &str, benchmark: &BenchmarkDefinition) -> BenchmarkRun {
        let now = chrono::Utc::now();
        let task = &benchmark.tasks[0];
        let mut run = benchmarks::new_run(&benchmark.benchmark_id, vec!["local".to_string()]);
        run.run_id = run_id.to_string();
        run.status = "complete".to_string();
        run.started_at = now;
        run.finished_at = Some(now);
        run.updated_at = now;
        run.score = 0.5;
        run.passed = 1;
        run.metadata["samples"] = serde_json::json!(1);
        run.metadata["score_ci"] = serde_json::json!({"low": 0.1, "high": 0.9, "samples": 1});
        run.task_runs = vec![memory::BenchmarkTaskRun {
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
            estimated_cost_usd: None,
            pricing_revision: None,

            task_run_id: format!("{run_id}:{}", task.task_id),
            run_id: run_id.to_string(),
            task_id: task.task_id.clone(),
            target_agent: "local".to_string(),
            requested_agent: None,
            selected_agent: Some("local".to_string()),
            model: Some("m1".to_string()),
            provider_type: None,
            receipt_id: None,
            status: "passed".to_string(),
            score: 1.0,
            passed: true,
            duration_ms: Some(1000),
            tool_call_count: 0,
            disallowed_tool_attempt_count: 0,
            verification_count: 0,
            verification_failed_count: 0,
            changed_file_count: 0,
            failure_reason: None,
            failure_category: None,
            prompt_tokens: 10,
            completion_tokens: 10,
            total_tokens: 20,
            scoring_details: serde_json::json!({}),
            review_state: None,
            review_note: None,
            reviewed_at: None,
            created_at: now,
            updated_at: now,
        }];
        run
    }

    #[tokio::test]
    async fn scorecard_serves_the_current_honesty_policy_for_old_runs() {
        // A stored scorecard finalized under the old policy presented the
        // bootstrap CI over cells for a single-execution run. Serving must
        // re-render from the run document so the n=1 "no confidence interval"
        // caveat applies to old runs too — not just newly-finalized ones.
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(directory.path().join("runtime.db"))
                .await
                .unwrap(),
        ));
        let services = RuntimeServices::new(store.clone(), Arc::new(Config::default()));

        let benchmark = benchmarks::default_benchmark();
        services
            .benchmarks()
            .upsert_definition(benchmark.clone())
            .await
            .unwrap();
        let run = terminal_run("rerender-1", &benchmark);
        services.benchmarks().upsert_run(run.clone()).await.unwrap();
        // Simulate the old finalized artifact: a scorecard that shows the CI
        // with no caveat.
        let stale = memory::BenchmarkScorecard {
            scorecard_id: format!("scorecard:{}:markdown", run.run_id),
            run_id: run.run_id.clone(),
            format: "markdown".to_string(),
            content: "# Benchmark Scorecard\n\nScore: 0.50\n95% CI: [0.10, 0.90]\n".to_string(),
            summary_json: serde_json::json!({"score": 0.5}),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        store.upsert_benchmark_scorecard(stale).await.unwrap();

        let served = services
            .benchmarks()
            .scorecard(&run.run_id, "markdown")
            .await
            .unwrap()
            .expect("scorecard is served");
        assert!(
            served
                .content
                .contains("Samples per task: 1 — point score only, no confidence interval"),
            "old single-execution run must render the n=1 caveat"
        );
        assert!(
            !served.content.contains("95% CI"),
            "the masquerading bootstrap CI must not be served"
        );
        // The summary is re-rendered from the run document too.
        assert_eq!(
            served.summary_json.get("samples").and_then(|v| v.as_u64()),
            Some(1)
        );
    }

    #[tokio::test]
    async fn scorecard_serves_stored_for_non_terminal_runs() {
        // In-flight runs have no final numbers: serving must behave as before
        // (stored artifact — normally absent → not found) rather than
        // re-rendering a partial scorecard.
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(directory.path().join("runtime.db"))
                .await
                .unwrap(),
        ));
        let services = RuntimeServices::new(store.clone(), Arc::new(Config::default()));

        let benchmark = benchmarks::default_benchmark();
        services
            .benchmarks()
            .upsert_definition(benchmark.clone())
            .await
            .unwrap();
        let mut run = terminal_run("rerender-3", &benchmark);
        run.status = "running".to_string();
        services.benchmarks().upsert_run(run.clone()).await.unwrap();

        let served = services
            .benchmarks()
            .scorecard(&run.run_id, "markdown")
            .await
            .unwrap();
        assert!(
            served.is_none(),
            "a running run has no scorecard (re-render is terminal-only)"
        );
    }
}
