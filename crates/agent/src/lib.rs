//! Agent runtime for OxAgent.
//! Implements the reasoning loop with LLM and tool execution.
//!
//! ## Model experience
//!
//! Each turn the model receives an assembled brief plus persisted history: the
//! workspace brief and manifests, project memory, the skill catalog, the repo
//! map, and instruction files in precedence order (user < ancestors < root <
//! nested) — then the immutable tool catalog for the run. Turns stream through
//! `chat_stream_with_tool_choice`, so the tool-selection policy is pinned per
//! request. A hold is a checkpoint turn the model reads as a nudge message; a
//! compaction replaces older history with a summary and says so in the prompt.
//! Every refusal it can act on (a denied approval, a truncated result, a
//! rejected mutation in plan mode) comes back as a tool result it can read.
//!
//! ## Known limitations
//!
//! - One workspace per session plus declared additional roots; paths outside
//!   them are readable by the file tools but never writable.
//! - The tool surface is frozen for a run: a catalog change needs a new run,
//!   and changing a description bumps `WORKSPACE_TOOL_SURFACE_VERSION`.
//! - Context pressure is measured from the live run prompt, not from the
//!   provider's own tokenizer, so a model that tokenizes differently can
//!   compact earlier or later than its true window.
//! - A hold persists and bills the turn it held.
//! - `OXAGENT_RECORD_CASSETTE` records what the provider was sent; replaying a
//!   cassette through the loop is not wired yet (the recorded provider exists,
//!   the run driver does not).

use base64::Engine;
use chrono::Utc;
use shared::activity::AgentActivity;
use shared::error::{Error, Result};
use shared::types::{
    prefix_matches_command, AgentCommandApproval, AgentCommandApprovalStatus, AgentResponse,
    AttachmentKind, ContextCheckpoint, ContextCheckpointDetails, GrugSurface, Message,
    MessageAttachment, MessageRole, SessionId, Timestamp, ToolCall, ToolResult,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::RwLock;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use llm_providers::{
    ChatMessage, ContentPart, ImageUrl, InputAudio, LLMProvider, MessageContent, ToolChoice,
    ToolSchema, ToolUsePolicy,
};
use memory::{
    pair_safe_history_window, AgentCompressedSummaryRecord, AgentRunEventRecord, AgentRunRecord,
    AgentRunStepRecord, ChecklistStatus, Memory, SessionGuidance, Store, WorkerStatus,
};
use tools::{ToolApprovalBroker, ToolContext};

const MAX_CONTEXT_ACTIONS: usize = 2;
const MAX_CONTEXT_SKILLS: usize = 2;
const MAX_CONTEXT_OUTCOMES: usize = 2;
const MAX_WORKSPACE_MANIFESTS: usize = 12;
pub const OXLOOP_RUNTIME: &str = "oxloop";

// Re-export the shared project-root helpers so existing `agent::` imports keep
// working. The canonical definitions now live in `shared::types`.
pub use shared::types::{
    apply_approval_policy, apply_objective, apply_project_root, apply_sandbox_mode,
    approval_policy_override, sandbox_mode_override, session_objective, CompactionCursor,
    APPROVAL_POLICY_KEY, SANDBOX_MODE_KEY, SESSION_COMPACTION_KEY, SESSION_OBJECTIVE_KEY,
    SESSION_PROJECT_ROOT_KEY,
};

mod types;
pub use types::*;

mod harness_snapshot;
mod prefix_fingerprint;

mod tool_kernel;

mod activity;
pub use activity::{ActivityContext, ActivityEmitter, ActivitySink};

mod fleet;
mod resolve;
mod routing;
pub use fleet::{
    apply_selected_agent, selected_agent, selected_project_root, AgentPool, AgentSeat,
    FleetAgentStatus, AUTO_AGENT_ID, SESSION_AGENT_KEY,
};

mod context;
pub(crate) use context::*;

mod listeners;
// The `/goal` document bridge (runtime::slash) reads `@`-mentioned text
// attachments through the same bounded excerpt the prompt build uses.
pub use context::text_attachment_excerpt;
// Pre-run workspace-context preview — the runtime briefing
// surface serves it so an operator can see AGENTS.md pickup before the
// first run.
pub use context::{
    delete_user_persona, list_persona_entries, materialize_bundled_personas,
    preview_workspace_context, resolve_persona_path, write_user_persona, InstructionLimits,
    PersonaEntry, WorkspaceContextPreview,
};

mod compaction;
pub(crate) use compaction::{
    format_preview_digest, resolve_auto_summary_budget, summarize_history_llm,
    summarize_history_llm_outcome, CachedSummary, SummaryKind, AUTO_SUMMARY_BUDGET_CEILING,
    MANUAL_SUMMARY_TIMEOUT,
};

/// The base OxAgent preamble and assembled-prompt preview. Re-exported so the
/// gateway (and CLI) can serve the preview without reaching into private
/// modules. The named preset catalog itself lives in
/// `memory::prompt_assets` (the single source that seeds SQLite).
pub mod prompts;
pub use prompts::{base_preamble, preview_system_prompt, PromptPreview};

/// The canonical per-session swarm-gate name set (see `runner::SWARM_TOOL_NAMES`).
/// Exported so the runtime can drift-guard it against `swarm::swarm_tools()`'s
/// registration set — the lists went stale once (`swarm_channel` shipped its
/// Schema to every chat session) because "keep in sync" was prose.
pub fn swarm_delegation_tool_names() -> &'static [&'static str] {
    runner::SWARM_TOOL_NAMES
}

/// The single-subagent face of the Grug delegation family (see
/// `runner::GRUG_CORE_TOOL_NAMES`): registered, admitted by the same explicit
/// enables as the wave pair (not a member of the swarm-gate name set), so the
/// runtime drift guard can pin registration = gate list ∪ core list with no
/// third category a future tool could fall into.
pub fn grug_core_tool_names() -> &'static [&'static str] {
    runner::GRUG_CORE_TOOL_NAMES
}

/// Model-facing context-management tools (`get_context_remaining`,
/// `compact_context`). Registered by the runtime facade alongside the builtins
/// when `[agent.loop] context_tools` is enabled.
pub mod context_tools;

/// Session-recall tool.
/// Registered by the runtime facade when `[agent.loop] recall_tool` is enabled.
pub mod recall_tools;

/// Memory-query tool (`memory_query`): one read-only SQL statement or a
/// curated rollup over this instance's own store — runs, steps, events,
/// approvals, benchmark cells. The sanctioned read path for analytics an agent
/// would otherwise reach for `sqlite3` to get, which the masked state dir
/// refuses. Registered by the runtime facade; `tools.disabled` holds it out.
pub mod memory_query_tools;

/// Goal-read tool: the model inspects
/// its session goal's objective, lifecycle status, budget usage, and latest
/// verification. Read-only — the goal stays operator-owned. Registered by
/// the runtime facade when `[goal] enabled`.
pub mod goal_tools;

/// Canvas tool (`canvas` — the operator-facing
/// panel): the agent opens a loopback browser tab, a generated HTML document,
/// or a workspace file in the desktop Canvas panel. Registered by the runtime
/// facade when `[canvas] enabled` AND `[agent.loop] canvas_tool`.
pub mod canvas_tools;

/// Model-driven file-summarization tool (`summarize_paths`). Registered by
/// the runtime facade when
/// `[agent.loop] summarize_tool` is enabled.
pub mod summarize_tools;

/// Web-search provider trait + DTOs, consumed and implemented solely by
/// [`web_search_tools`].
pub mod web_search;

/// Web-search tool (`web_search`) + DuckDuckGo keyless provider. Parity
/// gap-closer — every other active harness ships a search tool. Registered by
/// the runtime facade when `[web_search] enabled` AND `features.web_search`.
pub mod web_search_tools;

/// `question` — ask the operator a clarifying question and block on the
/// answer, routed through the same approval broker as shell/plan. Registered
/// by the facade when `features.question`.
pub mod question_tools;

/// Workspace checkpoint tools (`workspace_snapshot` / `workspace_restore`,
/// ). Registered by the runtime facade when
/// `[agent.loop] checkpoint_tools` is enabled.
pub mod checkpoint_tools;

/// Project-memory tool. Registered by the runtime facade when
/// `[agent.loop] project_memory` is enabled.
pub mod project_memory_tools;

/// Repository map: a ranked symbol index of
/// the workspace injected into the workspace brief.
pub mod repo_map;

/// Terminal provider-failure triage for chat runs: classify the error that
/// failed the run, leave the operator a transcript-visible hint naming the
/// lever, and self-heal the deterministic reasoning-replay 400 class.
mod provider_health;

pub(crate) mod runner;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
mod text_tool_calls;
mod turn_source;
