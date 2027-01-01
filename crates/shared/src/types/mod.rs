pub use crate::session_work::{
    ChecklistItem, ChecklistStatus, InboxItem, InboxStatus, SessionGuidance, SessionWorkState,
    SessionWorkerState, WorkerStatus,
};
pub use crate::verification::VerificationResult;
use crate::Error;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// Session ID type
pub type SessionId = String;

/// User ID type (channel-specific)
pub type UserId = String;

/// Timestamp type
pub type Timestamp = chrono::DateTime<chrono::Utc>;

/// Message role for conversation history
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    User,
    Assistant,
    Tool,
    System,
}

/// Supported attachment kinds stored alongside a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Image,
    /// A text file referenced for context (an `@`-mention picked from the
    /// workspace, or a text file from the attach dialog). Content is read
    /// fresh at prompt-build time and injected as a bounded excerpt.
    Text,
    /// An audio file sent to the model as an inline `input_audio` part. The
    /// bytes are read at prompt-build time and base64-encoded onto the wire;
    /// the workspace-relative `path` stays the durable reference.
    Audio,
}

/// A file attachment associated with a message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageAttachment {
    pub kind: AttachmentKind,
    pub name: String,
    /// Workspace-relative path so tools can access the file safely later.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// A compact extracted text excerpt supplied with an image upload, used to
    /// give the agent additional context without re-parsing the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_excerpt: Option<String>,
}

/// A single message in conversation history
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    /// The persisted row id, for operator-side references to a specific
    /// message (the desktop rates a message by id, not by transcript
    /// position). `None` on messages that have not been
    /// persisted yet (constructors, in-flight turns).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub role: MessageRole,
    pub content: String,
    pub timestamp: Timestamp,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub tool_results: Option<Vec<ToolResult>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<MessageAttachment>,
    /// The loop held this turn (an explicit gate asked the model to finish)
    /// — the transcript renders a muted held note instead of letting the
    /// turn read as an ordinary answer. `false` on everything else, and on
    /// every row persisted before v75.
    #[serde(default)]
    pub held: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    /// Wall-clock duration of the reasoning phase (first→last reasoning
    /// delta), for the transcript's "thought for Ns" line. `None` on
    /// non-assistant messages, turns without reasoning text, and rows
    /// persisted before the column existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_ms: Option<u64>,
    /// The model that produced an assistant message, for per-turn attribution.
    /// `None` on user/tool/system messages and legacy rows. Populated by the
    /// agent runner from the active provider's `model()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Send provenance for user rows: `Some("continue")` marks a
    /// client-initiated continuation nudge (a Continue button / retry
    /// fallback), so a transcript renders it as a nudge chip instead of a
    /// bubble wearing the operator's words. `None` = the operator's own
    /// send; non-user rows and every pre-v85 row carry `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

/// One cross-session message-content search hit: the session that matched,
/// plus the most recent matching user/assistant message so a client can show
/// *why* the session matched (snippet) without loading the whole thread.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageSearchHit {
    pub session_id: String,
    pub title: Option<String>,
    pub role: String,
    /// A bounded window of the matching message around the first occurrence
    /// of the query term (never the full content — messages can be long).
    pub snippet: String,
    pub timestamp: Timestamp,
    /// The matching session's `channel` (e.g. `"consult"` for a Big-Brain
    /// consult child). Lets a client label the hit's family without a second
    /// lookup. `None` (serialized out) for ordinary sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// The matching session's `parent_session_id` — for a consult child, the
    /// Small-Brain session that reached up, so a hit can point back to the
    /// origin thread. `None` for root sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
}

/// The operator's durable rating of one assistant message. One row per
/// replaces the rating and note but preserves `created_at`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageFeedback {
    pub session_id: String,
    pub message_id: i64,
    pub rating: FeedbackRating,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// One durable session-level feedback entry:
/// recorded via `/feedback <text>` with no model turn, listed by the
/// operator surfaces, and never fed back into the model's context.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionFeedback {
    pub id: String,
    pub session_id: String,
    /// The operator's verbatim text (whitespace-trimmed around the edges,
    /// otherwise unparsed — no truncation, case folding, or control words).
    pub text: String,
    pub created_at: Timestamp,
}

/// One saved prompt draft — a global, operator-authored reusable prompt
/// snippet recalled from the composer (the `#`-triggered picker or the
/// Drafts modal) and inserted as message text. Not session-scoped; tags are
/// free-form labels reserved for the planned group-by-project menu.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PromptDraft {
    pub id: String,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// The operator-supplied fields of a create/update request, before the store
/// stamps id and timestamps.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PromptDraftInput {
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Title cap for a prompt draft — a recall label, not a document.
pub const PROMPT_DRAFT_MAX_TITLE_CHARS: usize = 200;
/// Body cap for a prompt draft — generous for a prompt, small for a paste-dump.
pub const PROMPT_DRAFT_MAX_BODY_CHARS: usize = 100_000;
/// Tag count cap; tags are grouping labels, not a taxonomy.
pub const PROMPT_DRAFT_MAX_TAGS: usize = 16;
/// Per-tag length cap.
pub const PROMPT_DRAFT_MAX_TAG_CHARS: usize = 64;

impl PromptDraftInput {
    /// Edge-trim title/body, trim + de-duplicate tags in order dropping
    /// empties, and enforce the size bounds. Violations are `Error::Config`
    /// (client-shaped). One normalization point so every write surface
    /// (gateway, future CLI) stores the same shape.
    pub fn normalized(self) -> crate::error::Result<Self> {
        let title = self.title.trim().to_string();
        if title.is_empty() {
            return Err(crate::Error::Config(
                "prompt draft title must not be empty".into(),
            ));
        }
        if title.chars().count() > PROMPT_DRAFT_MAX_TITLE_CHARS {
            return Err(crate::Error::Config(format!(
                "prompt draft title exceeds {PROMPT_DRAFT_MAX_TITLE_CHARS} chars"
            )));
        }
        let body = self.body.trim().to_string();
        if body.is_empty() {
            return Err(crate::Error::Config(
                "prompt draft body must not be empty".into(),
            ));
        }
        if body.chars().count() > PROMPT_DRAFT_MAX_BODY_CHARS {
            return Err(crate::Error::Config(format!(
                "prompt draft body exceeds {PROMPT_DRAFT_MAX_BODY_CHARS} chars"
            )));
        }
        let mut tags: Vec<String> = Vec::new();
        for tag in self.tags {
            let tag = tag.trim();
            if tag.is_empty() {
                continue;
            }
            if tag.chars().count() > PROMPT_DRAFT_MAX_TAG_CHARS {
                return Err(crate::Error::Config(format!(
                    "prompt draft tag exceeds {PROMPT_DRAFT_MAX_TAG_CHARS} chars: {tag}"
                )));
            }
            if !tags.iter().any(|existing| existing == tag) {
                tags.push(tag.to_string());
            }
            if tags.len() > PROMPT_DRAFT_MAX_TAGS {
                return Err(crate::Error::Config(format!(
                    "prompt draft exceeds {PROMPT_DRAFT_MAX_TAGS} tags"
                )));
            }
        }
        Ok(Self { title, body, tags })
    }
}

impl PromptDraft {
    /// New draft row from raw input: normalize + validate, then stamp a
    /// fresh id with `created_at == updated_at == now`.
    pub fn from_input(input: PromptDraftInput) -> crate::error::Result<Self> {
        let input = input.normalized()?;
        let now = chrono::Utc::now();
        Ok(Self {
            id: Uuid::new_v4().to_string(),
            title: input.title,
            body: input.body,
            tags: input.tags,
            created_at: now,
            updated_at: now,
        })
    }

    /// Replace this row's content from raw input: `id` and `created_at`
    /// survive, `updated_at` bumps to now.
    pub fn updated_with(self, input: PromptDraftInput) -> crate::error::Result<Self> {
        let input = input.normalized()?;
        Ok(Self {
            id: self.id,
            title: input.title,
            body: input.body,
            tags: input.tags,
            created_at: self.created_at,
            updated_at: chrono::Utc::now(),
        })
    }
}

/// The two-valued rating vocabulary of `MessageFeedback`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FeedbackRating {
    Positive,
    Negative,
}

impl Message {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            id: None,
            role: MessageRole::User,
            content: content.into(),
            timestamp: chrono::Utc::now(),
            tool_calls: None,
            tool_results: None,
            attachments: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            reasoning_ms: None,
            model: None,
            held: false,
            origin: None,
        }
    }

    pub fn user_with_attachments(
        content: impl Into<String>,
        attachments: Vec<MessageAttachment>,
    ) -> Self {
        Self {
            id: None,
            role: MessageRole::User,
            content: content.into(),
            timestamp: chrono::Utc::now(),
            tool_calls: None,
            tool_results: None,
            attachments,
            tool_call_id: None,
            reasoning_content: None,
            reasoning_ms: None,
            model: None,
            held: false,
            origin: None,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            id: None,
            role: MessageRole::Assistant,
            content: content.into(),
            timestamp: chrono::Utc::now(),
            tool_calls: None,
            tool_results: None,
            attachments: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            reasoning_ms: None,
            model: None,
            held: false,
            origin: None,
        }
    }

    pub fn tool(content: impl Into<String>, tool_name: impl Into<String>) -> Self {
        let content = content.into();
        Self {
            id: None,
            role: MessageRole::Tool,
            content: content.clone(),
            timestamp: chrono::Utc::now(),
            tool_calls: None,
            tool_results: Some(vec![ToolResult {
                tool_name: tool_name.into(),
                output: content,
                error: None,
                data: None,
            }]),
            attachments: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            reasoning_ms: None,
            model: None,
            held: false,
            origin: None,
        }
    }

    pub fn system(content: impl Into<String>) -> Self {
        Self {
            id: None,
            role: MessageRole::System,
            content: content.into(),
            timestamp: chrono::Utc::now(),
            tool_calls: None,
            tool_results: None,
            attachments: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            reasoning_ms: None,
            model: None,
            held: false,
            origin: None,
        }
    }
}

/// A tool call from the LLM
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

/// A tool execution result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    pub tool_name: String,
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

/// One tool call's own dispatch window, measured at execution.
///
/// A step's `started_at`/`finished_at` bracket the whole iteration — the
/// provider turn plus every call in it — so a per-call row stamped from
/// them charges model time to whichever tool happened to run. This is the
/// call's own cost, keyed by the `ToolCall.id` the step carries.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallTiming {
    pub tool_call_id: String,
    pub started_at: Timestamp,
    pub finished_at: Timestamp,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolContract {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub output_schema: serde_json::Value,
}

impl ToolContract {
    pub fn new(
        name: &str,
        description: &str,
        input_schema: serde_json::Value,
        output_schema: serde_json::Value,
    ) -> Self {
        Self {
            name: name.to_string(),
            description: description.to_string(),
            input_schema,
            output_schema,
        }
    }
}

/// A tool description is measured INTO the core wire surface (the budget
/// guard sums `{name, description, parameters}` per tool), so changing one is
/// a tool-surface change and the contract moves with it.
pub const WORKSPACE_TOOL_SURFACE_VERSION: &str = "workspace.v65";

/// Ceiling on how many independent read-only tool calls one model response may
/// run at once. `[agent.loop] parallel_tool_call_width` clamps into
/// `1..=MAX_PARALLEL_TOOL_CALLS`; four is the audited 4-up sweet spot the
/// benchmark cell fan-out already uses.
pub const MAX_PARALLEL_TOOL_CALLS: usize = 4;

pub fn workspace_tool_contracts() -> Vec<ToolContract> {
    vec![
        ToolContract::new(
            "render_check",
            include_str!("../../../../prompts/render-check-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "screenshot": {"type": "boolean"}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "ok": {"type": "boolean"},
                    "rendered": {"type": "boolean"},
                    "blank": {"type": "boolean"},
                    "browser_available": {"type": "boolean"},
                    "syntax_error": {"type": "string"},
                    "console_errors": {"type": "array", "items": {"type": "string"}},
                    "screenshot": {"type": "string"}
                }
            }),
        ),
        ToolContract::new(
            "read",
            include_str!("../../../../prompts/read-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "start_line": {"type": "integer", "minimum": 1},
                    "end_line": {"type": "integer", "minimum": 1}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
            serde_json::json!({"type": "object", "properties": {"content": {"type": "string"}}}),
        ),
        ToolContract::new(
            "repo_context",
            include_str!("../../../../prompts/repo-context-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "path": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 20},
                    "compact": {"type": "boolean"}
                },
                "required": ["query"],
                "additionalProperties": false
            }),
            serde_json::json!({"type": "object", "properties": {"matches": {"type": "array"}}}),
        ),
        ToolContract::new(
            "repo_symbols",
            include_str!("../../../../prompts/repo-symbols-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "path": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100}
                },
                "required": ["query"],
                "additionalProperties": false
            }),
            serde_json::json!({"type": "object", "properties": {"matches": {"type": "array"}}}),
        ),
        ToolContract::new(
            "repo_map",
            include_str!("../../../../prompts/repo-map-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 200}
                },
                "additionalProperties": false
            }),
            serde_json::json!({"type": "object", "properties": {"files": {"type": "array"}}}),
        ),
        ToolContract::new(
            "grep",
            include_str!("../../../../prompts/grep-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "path": {"type": "string"},
                    "extensions": {"type": "array", "items": {"type": "string"}},
                    "case_sensitive": {"type": "boolean"},
                    "literal": {"type": "boolean"},
                    "max_results": {"type": "integer", "minimum": 1, "maximum": 200}
                },
                "required": ["query"],
                "additionalProperties": false
            }),
            serde_json::json!({"type": "object", "properties": {"matches": {"type": "array"}}}),
        ),
        ToolContract::new(
            "glob",
            include_str!("../../../../prompts/glob-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string"},
                    "include_hidden": {"type": "boolean"},
                    "max_depth": {"type": "integer", "minimum": 1, "maximum": 20},
                    "max_results": {"type": "integer", "minimum": 1, "maximum": 2000}
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
            serde_json::json!({"type": "object", "properties": {"entries": {"type": "array"}}}),
        ),
        ToolContract::new(
            "workspace_patch",
            include_str!("../../../../prompts/workspace-patch-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "operations": {"type": "array"},
                    "dry_run": {"type": "boolean"}
                },
                "required": ["operations"]
            }),
            serde_json::json!({"type": "object", "properties": {"applied": {"type": "boolean"}}}),
        ),
        ToolContract::new(
            "apply_patch",
            include_str!("../../../../prompts/apply-patch-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {"patch": {"type": "string"}},
                "required": ["patch"]
            }),
            serde_json::json!({"type": "object", "properties": {"applied": {"type": "boolean"}}}),
        ),
        ToolContract::new(
            "edit",
            include_str!("../../../../prompts/edit-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"},
                    "replace_all": {"type": "boolean"}
                },
                "required": ["path", "old_string", "new_string"],
                "additionalProperties": false
            }),
            serde_json::json!({"type": "object", "properties": {"applied": {"type": "boolean"}}}),
        ),
        ToolContract::new(
            "write",
            include_str!("../../../../prompts/write-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"}
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
            serde_json::json!({"type": "object", "properties": {"applied": {"type": "boolean"}}}),
        ),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentCommandApprovalStatus {
    Pending,
    Approved,
    Denied,
    TimedOut,
}

/// Hard ceiling on how long a tool waits for a command decision before it
/// times out and the run continues with the approval denied. Single source of
/// truth for the broker's poll deadline (agent crate) **and** the
/// pending-approval list surface (gateway REST + CLI), which report each
/// row's age and remaining lifetime from it — a 30-minute expiry the operator
/// can actually see.
pub const APPROVAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCommandApproval {
    pub id: String,
    pub session_id: SessionId,
    pub run_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub command: String,
    pub reason: String,
    pub status: AgentCommandApprovalStatus,
    pub requested_at: Timestamp,
    pub resolved_at: Option<Timestamp>,
    pub resolved_by: Option<String>,
    /// The raw tool-call arguments JSON, when the gate can carry them (file
    /// writes attach the full patch so the approver sees the actual content,
    /// not just the one-line `command` summary). `None` for approvals whose
    /// `command` already is the full payload (shell).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments_json: Option<String>,
}

impl AgentCommandApproval {
    /// Merge an operator's free-text answer into the structured
    /// `arguments_json` slot ("answer" key) — gateway-audit P9: the answer
    /// is payload data, never the actor field (`resolved_by` holds actors
    /// only). Preserves the rest of the pending row's structured payload
    /// (the question tool's question/options shape); a non-object payload
    /// is replaced with an answer-only object rather than corrupting JSON.
    pub fn set_answer(&mut self, answer: &str) {
        let mut payload = self
            .arguments_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .filter(|value| value.is_object())
            .unwrap_or_else(|| serde_json::json!({}));
        payload["answer"] = serde_json::Value::String(answer.to_string());
        self.arguments_json = Some(payload.to_string());
    }

    /// The structured answer from [`Self::set_answer`], when the row
    /// carries one. `resolved_by` is deliberately NOT consulted here —
    /// pre-P9 rows keep their answer there, and callers that need the
    /// legacy read do the fallback themselves.
    pub fn structured_answer(&self) -> Option<String> {
        self.arguments_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .and_then(|payload| {
                payload
                    .get("answer")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            })
    }

    pub fn pending(
        session_id: impl Into<SessionId>,
        run_id: impl Into<String>,
        tool_call_id: impl Into<String>,
        tool_name: impl Into<String>,
        command: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            session_id: session_id.into(),
            run_id: run_id.into(),
            tool_call_id: tool_call_id.into(),
            tool_name: tool_name.into(),
            command: command.into(),
            reason: reason.into(),
            status: AgentCommandApprovalStatus::Pending,
            requested_at: chrono::Utc::now(),
            resolved_at: None,
            resolved_by: None,
            arguments_json: None,
        }
    }

    /// Attach the raw tool-call arguments (e.g. the full `workspace_patch`
    /// payload) so approval surfaces can show what will actually happen.
    pub fn with_arguments_json(mut self, arguments_json: impl Into<String>) -> Self {
        self.arguments_json = Some(arguments_json.into());
        self
    }
}

/// Session metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMetadata {
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub title: Option<String>,
    pub channel: Option<String>,
    pub metadata: HashMap<String, serde_json::Value>,
    /// Grug Swarm hierarchy link (schema v20). Set on small-Brain sessions
    /// spawned by a Big Brain's `swarm_spawn` tool; `None` for every other
    /// session. See `docs/grug-swarm.md` §2.6 (flat persistence
    /// decision: one column link instead of nested trajectories).
    pub parent_session_id: Option<String>,
    /// Which wave of the parent run spawned this small-Brain session. `None`
    /// unless `parent_session_id` is set.
    pub wave_index: Option<i64>,
}

impl SessionMetadata {
    pub fn new() -> Self {
        let now = chrono::Utc::now();
        Self {
            created_at: now,
            updated_at: now,
            title: None,
            channel: None,
            metadata: HashMap::new(),
            parent_session_id: None,
            wave_index: None,
        }
    }
}

impl Default for SessionMetadata {
    fn default() -> Self {
        Self::new()
    }
}

/// Metadata key for the per-session project root override. Set by
/// `apply_project_root`; read by the agent and gateway to scope file tools.
pub const SESSION_PROJECT_ROOT_KEY: &str = "oxagent.project_root";

/// Metadata key marking a session as archived. Toggled by the gateway and CLI;
/// read by list views to hide archived sessions.
pub const SESSION_ARCHIVED_KEY: &str = "oxagent.archived";

/// Metadata key carrying a fork's source session id. Written once by
/// `runtime::sessions::fork_session`; read by `SessionInfo` so the desktop
/// thread list can surface lineage.
pub const SESSION_FORKED_FROM_KEY: &str = "oxagent.forked_from";

/// Metadata key carrying the fork source's title snapshot at fork time —
/// survives renames of either thread, so provenance can never be orphaned.
pub const SESSION_FORKED_FROM_TITLE_KEY: &str = "oxagent.forked_from_title";

/// Metadata key the gateway stamps when it auto-derives a session workspace
/// from the session title. Stamped by the gateway on create; cleared by
/// `apply_project_root` (via the service layer) on an explicit override so the
/// session truly returns to the default workspace rather than a stale auto
/// value. Lives here as the single source of truth so the writer (gateway) and
/// the reader/clearer (service) cannot drift.
pub const AUTO_SESSION_WORKSPACE_KEY: &str = "oxagent.auto_workspace";

/// Metadata key for the per-session approval-policy override. Set by the client
/// (e.g. the desktop UI's policy picker) to `prompt` / `workspace` / `unattended`
/// — the wire format of [`config::ApprovalPolicy`]. When present, the agent's
/// approval enforcers read this instead of `config.security.approval_policy`,
/// so a dogfooding session pinned to the OxAgent repo can dial the policy per
/// session without touching global config. `None` (or an unrecognized value)
/// means "fall back to the configured policy". See [`approval_policy_override`].
pub const APPROVAL_POLICY_KEY: &str = "oxagent.approval_policy";

/// Metadata key for the per-session sandbox-mode override. The value is a bare
/// string — the wire format of [`config::SandboxMode`] (`"off"` / `"non-main"`
/// / `"all"` / `"full-access"`). When present, the process-exec sandbox builder
/// reads this instead of `config.security.sandbox_mode`, so a dogfooding session
/// can run `full-access` (host git/ssh/auth, direct exec) without loosening the
/// global default for every other session. `None` (or an unrecognized value)
/// means "fall back to the configured mode". Mirrors [`APPROVAL_POLICY_KEY`].
pub const SANDBOX_MODE_KEY: &str = "oxagent.sandbox_mode";

/// Metadata key for the per-session additional-workspace roots — the write
/// jail's declared extra roots. The value is a JSON array of absolute-path
/// strings. When present
/// (possibly empty), it replaces `[agent] additional_workspaces` for this
/// session; `null` (or unset) clears the override and the session falls back
/// to the configured list. Validated with the same rules as the config knob
/// (`config::normalize_additional_workspaces`) at resolve time.
pub const ADDITIONAL_WORKSPACES_KEY: &str = "oxagent.additional_workspaces";

/// The `resolved_by` marker an auto-approving broker writes when it denies a
/// `question` approval because no operator is present (`oxagent agent -y` /
/// `--full-access` runs). `question` reads this marker to distinguish "the
/// broker auto-denied because nobody is watching" — which must become guidance
/// to proceed with a stated assumption — from a genuine operator denial, and
/// never echoes it as if it were the operator's answer. Lives here as the
/// single source so the writer (runtime's `AutoApproveBroker`) and the reader
/// (agent's `question` tool) cannot drift.
pub const UNATTENDED_QUESTION_RESOLVED_BY: &str = "unattended: no operator available";

/// Metadata key for the per-session generation-temperature override. Set by the
/// client (e.g. the desktop UI) when the user wants a different temperature for
/// this session than the selected agent's configured default — lower =
/// deterministic tool calling, higher = exploratory prose. Stored as a JSON
/// number; read by the gateway which applies it via `provider.with_temperature()`
/// for each turn on this session. Removed (falling back to the agent default)
/// when the value is null or outside `[0.0, 2.0]`.
pub const TEMPERATURE_OVERRIDE_KEY: &str = "oxagent.temperature";

/// Metadata key marking a session as autonomous: the operator is not
/// attending, and the dispatch ladder may reorder for availability — a
/// tripped primary moves to the back of the roster for the breaker's TTL,
/// and the cache re-bill a provider switch costs is accepted by enabling the
/// mode. Stored as a JSON bool.
pub const AUTONOMOUS_KEY: &str = "oxagent.autonomous";

/// Metadata key carrying the session's autonomous failover roster: an ordered
/// JSON array of provider-profile names. When the session is autonomous and
/// this key holds a non-empty roster, the roster replaces the selected
/// profile's configured `fallback_providers` chain for that session's
/// dispatch ladder; unknown names are skipped at dispatch time with a warning.
pub const ROSTER_KEY: &str = "oxagent.roster";

/// The outbound reasoning ("thinking") effort level, stored on provider
/// profiles/connections (the configured default) and on session metadata (the
/// per-session override). Every wire style maps this enum independently —
/// see `llm_providers`' thinking-style matrix — so no provider-specific enum
/// ever leaks into storage.
///
/// `Off` is a real level, not the absence of one: it pins the style's
/// off-shape (the disabled toggle payload, the non-thinking sibling model) so
/// a session can suppress a profile-level default. The *unset* case (`None`
/// everywhere) is what keeps today's request bodies byte-identical — nothing
/// is emitted unless a level is configured or overridden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    #[default]
    Off,
    Minimal,
    Low,
    Medium,
    High,
    /// DeepSeek's vendor tier above `high` (the API's `thinking.reasoning_effort`
    /// accepts it; OpenRouter forwards it verbatim on the `reasoning.effort`
    /// wire). Dialects without a max shape clamp: the OpenAI-style effort wire
    /// sends `high`, the numeric scale sends 100.
    Max,
}

impl ReasoningEffort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        }
    }

    /// Parse the stored/wire string form. The inverse of [`Self::as_str`].
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    /// The value the OpenAI-style `reasoning_effort` wire key accepts. `Off`
    /// never reaches the wire (effort styles express off as absence), so the
    /// caller maps it before calling.
    pub fn effort_wire_value(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            // The OpenAI-style effort surface has no max tier — strict
            // endpoints 400 on unknown values, so the vendor tier clamps to
            // the ceiling here. The dialects with a real max shape
            // (OpenRouter's `reasoning.effort`, DeepSeek's `thinking`
            // object) special-case it before reaching this map.
            Self::Max => "high",
            Self::Off => "low",
        }
    }
}

impl std::str::FromStr for ReasoningEffort {
    type Err = ReasoningEffortParseError;
    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| ReasoningEffortParseError(value.to_string()))
    }
}

/// Error for an unrecognized reasoning-effort string (`FromStr` round-trips).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReasoningEffortParseError(pub String);

impl std::fmt::Display for ReasoningEffortParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "unknown reasoning effort '{}' (expected off|minimal|low|medium|high)",
            self.0
        )
    }
}

impl std::error::Error for ReasoningEffortParseError {}

/// Metadata key for the per-session reasoning-effort override. Set by the
/// client (the composer's thinking picker) when the user wants a different
/// outbound thinking level for this session than the selected agent's
/// configured default. Stored as a JSON string (`off|minimal|low|medium|high`);
/// read by the gateway which applies it via `provider.with_reasoning_effort()`
/// for each turn on this session. Removed (falling back to the profile or
/// connection default) when null or unrecognized. Re-expressed on the freshly
/// selected profile's dialect when the session's model pin switches
/// (`remap_effort_pin_for_style_change`): a pin capping the old dialect's
/// ladder follows the new dialect's ceiling, so a model switch never silently
/// drops the session's thinking intensity.
pub const REASONING_EFFORT_OVERRIDE_KEY: &str = "oxagent.reasoning_effort";

/// Metadata key for the per-session `send_reasoning_in_history` override. Set
/// by the client (the Session Settings modal) to toggle whether the assistant's
/// prior-turn reasoning/chain-of-thought is re-sent on subsequent turns.
/// `true` keeps reasoning in context (better continuity, more tokens); `false`
/// strips it (cheaper, and the escape hatch for a strict provider that rejects
/// `reasoning_content` on input). Stored as a JSON bool; read by the runner's
/// `compile_history` instead of `config.agent.send_reasoning_in_history`.
/// Removed (falling back to the agent default) when null.
pub const SEND_REASONING_OVERRIDE_KEY: &str = "oxagent.send_reasoning_in_history";

/// Metadata key for the per-session reasoning-replay window. Set by a client
/// (or the goal drain, when `[goal] autonomous_reasoning_replay_window` is
/// configured) to cap reasoning replay to the LAST N assistant turns.
/// Stored as a JSON number (`0` = replay nothing); read by the runner's
/// `compile_history`. Removed (falling back to the agent default) when null.
pub const REASONING_REPLAY_WINDOW_OVERRIDE_KEY: &str = "oxagent.reasoning_replay_window";

/// Metadata key for the per-session auto-compaction level
/// (`oxagent.compression_threshold`). Stored as a JSON number; read by the
/// runner's `build_context` and the pressure meter in place of
/// `[agent.loop] compression_threshold`, so one session can push its own
/// context further than the machine-wide default. Removed (falling back to
/// the agent default) when null.
pub const COMPRESSION_THRESHOLD_OVERRIDE_KEY: &str = "oxagent.compression_threshold";

/// Metadata key for the per-session Tiny model mode override (`compact_mode`).
/// `true` uses the short system prompt + schemas tuned for weak local models;
/// `false` uses the full prompt. This is separate from context compaction.
/// Stored as a JSON bool; read by the runner's `build_system_prompt` /
/// tool-list heading instead of `config.agent.compact_mode`. Removed (falling
/// back to the agent default) when null.
pub const COMPACT_MODE_OVERRIDE_KEY: &str = "oxagent.compact_mode";

/// Metadata key for the per-session **plan mode** override. When `true`, the
/// agent runs with a read-only tool surface (reads/search/plan tooling only —
/// no writes, no shell, no apply steps) and its first no-tool-call final
/// answer is treated as a *proposed plan* that must be **approved** before
/// execution. Approval clears this override and the run continues with the
/// full toolset; denial ends the run. Stored as a JSON bool; removed (falling
/// back to the agent default of `false`) when null. Orthogonal to composer
/// mode (Chat/Auto/Swarm) — it layers on whichever dispatch path is active.
pub const PLAN_MODE_OVERRIDE_KEY: &str = "oxagent.plan_mode";

/// Metadata key for the per-session loop-posture override
/// (`oxagent.loop_posture`): one of `handholding` / `balanced` /
/// `trusted`. Cascade: session override → `[agent.loop] posture` → the
/// built-in default; `null`/removal clears the override. Stored as its
/// lowercase JSON name — the agent parses it against `config::Posture`,
/// so an unknown value defers to the config tier (the API surface
/// rejects unknown names before they ever reach metadata).
pub const LOOP_POSTURE_OVERRIDE_KEY: &str = "oxagent.loop_posture";

/// Admissible ablation-arm levers (short name -> full session-override key):
/// the loop-shaping overrides that alter what a cell measures WITHOUT touching
/// hermeticity — sandbox/approval/domain gates stay benchmark-pinned no matter
/// what an arm says (scoped_benchmark_config wins for everything not listed).
pub const ABLATION_ARM_LEVERS: &[(&str, &str)] = &[
    ("loop_posture", LOOP_POSTURE_OVERRIDE_KEY),
    ("compact_mode", COMPACT_MODE_OVERRIDE_KEY),
    ("max_history_window", MAX_HISTORY_WINDOW_OVERRIDE_KEY),
    ("max_tool_output_chars", MAX_TOOL_OUTPUT_CHARS_OVERRIDE_KEY),
    (
        "reasoning_replay_window",
        REASONING_REPLAY_WINDOW_OVERRIDE_KEY,
    ),
    ("send_reasoning_in_history", SEND_REASONING_OVERRIDE_KEY),
    ("system_prompt", SYSTEM_PROMPT_OVERRIDE_KEY),
];

/// Resolve an ablation lever name (short or full `oxagent.*` key) to the
/// session-override key it injects. `None` = not an admissible lever.
pub fn ablation_arm_key(short_or_full: &str) -> Option<&'static str> {
    ABLATION_ARM_LEVERS
        .iter()
        .find(|(short, full)| *short == short_or_full || *full == short_or_full)
        .map(|(_, full)| *full)
}

/// Metadata key for the per-session swarm-tools override. When set (JSON
/// `true`), the Big Brain's run surface includes `swarm_spawn`/`swarm_apply`
/// — otherwise they are held out of the wire `tools` array, the system-prompt
/// tool index, and dispatch, so a normal chat's cached prefix never carries
/// the swarm schemas. The swarm launch (`POST /sessions/:id/swarm`) stamps
/// this key automatically; `PATCH /sessions/:id/swarm-tools` is the operator
/// toggle for opt-in delegation from a normal chat. Scoped child runs
/// (benchmark/consult/swarm children) build explicit catalog allowlists and
/// bypass this gate entirely.
pub const SWARM_TOOLS_OVERRIDE_KEY: &str = "oxagent.swarm_tools";

/// Metadata key for the per-session `max_history_window` override — how many
/// recent messages are kept verbatim before older history is summarized. Stored
/// as a JSON number; read by `build_context` instead of
/// `config.agent.max_history_window`. Must be `>= 1`; a smaller/out-of-range
/// value reads back as `None` (fall back to the agent default), not clamped.
pub const MAX_HISTORY_WINDOW_OVERRIDE_KEY: &str = "oxagent.max_history_window";

/// Metadata key for the per-session `max_tool_output_chars` override — the
/// truncation limit applied to tool results before they're shown to the model.
/// Stored as a JSON number; read by `compile_history` and the per-iteration
/// output trimmer instead of `config.agent.max_tool_output_chars`. Must be
/// `>= 128`; an out-of-range value reads back as `None` (fall back), not clamped.
pub const MAX_TOOL_OUTPUT_CHARS_OVERRIDE_KEY: &str = "oxagent.max_tool_output_chars";

/// Metadata key for an operator-triggered manual context compaction. Set by
/// `POST /api/v1/sessions/:id/compact`; read by the agent's `build_context` so
/// the next run honors the pinned window/summary rather than recomputing from
/// the full (uncompacted) history. The value is a serialized [`CompactionCursor`].
/// A stale cursor (history grew past `summarized_up_to` since the compact) is
/// ignored — live recomputation takes over, so a stale pin can never corrupt
/// context.
pub const SESSION_COMPACTION_KEY: &str = "oxagent.compaction";

/// A durable, append-only projection of a session's context. The message log
/// remains authoritative; this checkpoint lets the agent rebuild the prompt
/// without replaying the entire history after every compaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextCheckpoint {
    pub checkpoint_id: String,
    pub session_id: SessionId,
    /// Number of persisted messages represented by `summary` plus the retained
    /// tail at checkpoint creation time.
    pub source_message_count: usize,
    pub summary: String,
    pub retained_tail: Vec<Message>,
    pub details: ContextCheckpointDetails,
    pub tokens_before: usize,
    pub model_context_window: usize,
    pub created_at: Timestamp,
}

/// Structured facts that survive a context projection. These are intentionally
/// small and provider-neutral: full tool output stays in the message/audit log.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextCheckpointDetails {
    pub tool_names: Vec<String>,
    pub successful_tools: Vec<String>,
    pub failed_tools: Vec<String>,
    pub files: Vec<String>,
    pub read_files: Vec<String>,
    pub modified_files: Vec<String>,
    pub commands: Vec<String>,
    pub errors: Vec<String>,
}

/// A pinned manual compaction, stored under [`SESSION_COMPACTION_KEY`] in
/// session metadata. `window` is the number of recent messages kept verbatim;
/// `summarized_up_to` is the total message count at compact time (the staleness
/// check); `summary` is the one-line-preview digest of the older prefix. Built
/// by `runtime::compact_session` — the one core behind the `/compact` command,
/// the gateway's `POST /sessions/:id/compact`, and a goal-boundary compaction —
/// and consumed by the agent's `build_context`. `compacted_at` is the durable
/// answer to "when did this session last compact", served on
/// `GET /sessions/:id/context`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CompactionCursor {
    /// Messages kept verbatim (the protected recent window).
    pub window: usize,
    /// Total message count at compact time. If the live history has grown past
    /// this, the cursor is stale and ignored.
    pub summarized_up_to: usize,
    /// The summary text of the older (pre-window) prefix.
    pub summary: String,
    /// ISO timestamp of the compaction (for display/audit).
    pub compacted_at: String,
}

/// Metadata key for the session's pinned objective — the original task the
/// agent was asked to complete. Stored on first message (the heuristic: a fresh
/// session's first user message becomes the objective) and re-injected as a
/// system message at the top of every turn's session brief, so the objective
/// survives context compaction instead of scrolling out of the history window.
/// This is the long-horizon goal-pinning mechanism: the agent never loses sight
/// of what it was asked to build, even after N turns push the original message
/// out of the 20-message window. Set/cleared via [`apply_objective`].
pub const SESSION_OBJECTIVE_KEY: &str = "oxagent.objective";

/// Metadata key stamped `true` when the session title was auto-generated. An
/// Auto title refreshes as the conversation grows (a title
/// frozen at the first task mislabeled every later cycle); an operator rename
/// clears the flag so a generated title can never overwrite it.
pub const TITLE_AUTO_KEY: &str = "oxagent.title_auto";

/// Message count of the transcript when the title was last auto-generated;
/// the refresh trigger waits for this plus a growth threshold.
pub const TITLE_AT_MESSAGES_KEY: &str = "oxagent.title_at_messages";

/// Clear the auto-title markers — the operator named this session themselves.
pub fn clear_auto_title(meta: &mut SessionMetadata) {
    meta.metadata.remove(TITLE_AUTO_KEY);
    meta.metadata.remove(TITLE_AT_MESSAGES_KEY);
}

/// Read the pinned session objective, if set. `None` when unset, null, empty,
/// or not a string — a malformed value is treated as "no objective" so the
/// agent's brief skips the line rather than injecting garbage.
pub fn session_objective(meta: &SessionMetadata) -> Option<String> {
    meta.metadata
        .get(SESSION_OBJECTIVE_KEY)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

/// Set or clear the pinned session objective. Stored as a string under
/// [`SESSION_OBJECTIVE_KEY`]. Passing `None` (or an empty/whitespace string)
/// removes the objective so the session brief stops injecting it.
pub fn apply_objective(meta: &mut SessionMetadata, selected: Option<&str>) {
    match selected.map(str::trim).filter(|value| !value.is_empty()) {
        Some(objective) => {
            meta.metadata.insert(
                SESSION_OBJECTIVE_KEY.to_string(),
                serde_json::Value::String(objective.to_string()),
            );
        }
        None => {
            meta.metadata.remove(SESSION_OBJECTIVE_KEY);
        }
    }
}

/// Metadata key marking the objective as operator-set. `/goal` and
/// `PATCH /objective` are the only writers and both set it, so the flag is
/// what the session brief's render split keys on (locked ⇒ pre-history
/// stable half).
pub const SESSION_OBJECTIVE_LOCKED_KEY: &str = "oxagent.objective_locked";

/// Whether the objective was operator-set. `false` when unset (the default).
pub fn objective_is_locked(meta: &SessionMetadata) -> bool {
    meta.metadata
        .get(SESSION_OBJECTIVE_LOCKED_KEY)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// Mark or unmark the objective as operator-set. Called by the objective
/// writers (`/goal`, the PATCH handler): setting an objective locks it;
/// clearing (`None`) clears the lock too.
pub fn set_objective_locked(meta: &mut SessionMetadata, locked: bool) {
    if locked {
        meta.metadata.insert(
            SESSION_OBJECTIVE_LOCKED_KEY.to_string(),
            serde_json::Value::Bool(true),
        );
    } else {
        meta.metadata.remove(SESSION_OBJECTIVE_LOCKED_KEY);
    }
}

/// Metadata key for the agent-maintained todo list. The `todo` tool writes the
/// full updated list here each call; the session brief reads it each turn so the
/// model sees its own progress (pending, in-progress, done) re-injected as a
/// system message. This gives the agent an external scratchpad that survives
/// context compaction — on a 30-step task, the plan survives outside the
/// model's shrinking context window. Stored as a JSON array of [`TodoItem`].
pub const SESSION_TODOS_KEY: &str = "oxagent.todos";

/// One entry in the agent-maintained todo list. Status is a lowercase string
/// (`"pending"` / `"in_progress"` / `"done"`) rather than an enum so it
/// round-trips through JSON metadata without a shared enum definition; the
/// `todo` tool validates the value at write time.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TodoItem {
    /// Short imperative title, e.g. "Add retry logic to the auth client".
    pub title: String,
    /// `"pending"`, `"in_progress"`, or `"done"`. Validated by the tool.
    pub status: String,
    /// Optional note (e.g. a blocker reason, a file path, an outcome). Omitted
    /// from serialization when empty to keep the stored list compact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Read the agent-maintained todo list, if set. Returns an empty `Vec` when
/// unset, null, or malformed — a corrupt stored value is treated as "no todos"
/// so the agent's brief skips the list rather than injecting an error.
pub fn session_todos(meta: &SessionMetadata) -> Vec<TodoItem> {
    meta.metadata
        .get(SESSION_TODOS_KEY)
        .and_then(|value| serde_json::from_value::<Vec<TodoItem>>(value.clone()).ok())
        .unwrap_or_default()
}

/// Replace the agent-maintained todo list with `items`. Pass an empty `Vec` to
/// clear it (removes the metadata key). The caller (the `todo` tool) is
/// responsible for validation; this helper serializes whatever it's given so it
/// round-trips verbatim.
pub fn apply_todos(meta: &mut SessionMetadata, items: &[TodoItem]) {
    if items.is_empty() {
        meta.metadata.remove(SESSION_TODOS_KEY);
    } else {
        meta.metadata.insert(
            SESSION_TODOS_KEY.to_string(),
            serde_json::to_value(items).unwrap_or(serde_json::Value::Null),
        );
    }
}

/// Session metadata key for the verification evidence a session accumulates:
/// the suite commands some run in this session actually executed, plus the
/// content hash each touched source file had at that moment. The verification
/// hold reads it so a follow-up send that changed nothing does not re-run a
/// suite the session already ran green.
pub const SESSION_SUITE_EVIDENCE_KEY: &str = "oxagent.suite_evidence";

/// What a session's suite runs covered. `files` maps a workspace-relative
/// source path to the content hash it had when the suite ran, which is what
/// separates "this exact code was already verified" from "edited since".
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SuiteEvidence {
    /// Suite commands executed in this session, oldest first.
    #[serde(default)]
    pub commands: Vec<String>,
    /// Workspace-relative source path → content hash at verification time.
    #[serde(default)]
    pub files: std::collections::BTreeMap<String, u64>,
}

impl SuiteEvidence {
    /// Per-key bounds, so a long session cannot grow the metadata row without
    /// limit: the most recent commands survive (the vector is oldest-first),
    /// and the file map drops its lexicographically first keys once it
    /// overflows — a bounded record, not a per-file audit trail.
    pub const MAX_COMMANDS: usize = 8;
    pub const MAX_FILES: usize = 32;
}

/// Read the session's suite evidence. An unset or malformed value reads as
/// "nothing verified yet" — the direction a self-suppressing gate must err in.
pub fn session_suite_evidence(meta: &SessionMetadata) -> SuiteEvidence {
    meta.metadata
        .get(SESSION_SUITE_EVIDENCE_KEY)
        .and_then(|value| serde_json::from_value::<SuiteEvidence>(value.clone()).ok())
        .unwrap_or_default()
}

/// Replace the session's suite evidence, trimming it to its per-key bounds.
pub fn apply_suite_evidence(meta: &mut SessionMetadata, evidence: &SuiteEvidence) {
    let mut bounded = evidence.clone();
    if bounded.commands.len() > SuiteEvidence::MAX_COMMANDS {
        let excess = bounded.commands.len() - SuiteEvidence::MAX_COMMANDS;
        bounded.commands.drain(..excess);
    }
    while bounded.files.len() > SuiteEvidence::MAX_FILES {
        let Some(oldest) = bounded.files.keys().next().cloned() else {
            break;
        };
        bounded.files.remove(&oldest);
    }
    meta.metadata.insert(
        SESSION_SUITE_EVIDENCE_KEY.to_string(),
        serde_json::to_value(&bounded).unwrap_or(serde_json::Value::Null),
    );
}

/// Session metadata key carrying the goal's originating context — the
/// transcript slice a deictic objective ("this plan", "that document")
/// pointed at when the operator pinned it. The completion verifier reads it
/// so the objective's referent is gradeable, not just its literal text.
pub const SESSION_GOAL_CONTEXT_KEY: &str = "oxagent.goal_context";

/// Read the goal's originating context, when one was captured at set time.
pub fn session_goal_context(meta: &SessionMetadata) -> Option<String> {
    meta.metadata
        .get(SESSION_GOAL_CONTEXT_KEY)
        .and_then(|value| value.as_str())
        .map(ToString::to_string)
}

/// Set (or clear, on `None`/empty) the goal's originating context.
pub fn apply_goal_context(meta: &mut SessionMetadata, context: Option<&str>) {
    let context = context.map(str::trim).filter(|text| !text.is_empty());
    match context {
        Some(text) => {
            meta.metadata.insert(
                SESSION_GOAL_CONTEXT_KEY.to_string(),
                serde_json::Value::String(text.to_string()),
            );
        }
        None => {
            meta.metadata.remove(SESSION_GOAL_CONTEXT_KEY);
        }
    }
}

/// The behavioral kind of a session, derived from its `channel` and metadata
/// rather than stored as a column (no schema migration — the discriminator
/// already lives in `channel` + `SESSION_PROJECT_ROOT_KEY` metadata).
///
/// Derivation order: the runner-set task channels (`benchmark`, `benchmark-
/// task`, `swarm-task`) win first, then a session with a project root is a
/// `Project`, otherwise `Chat`. See [`session_kind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// A standard chat session against the configured or auto-derived workspace.
    Chat,
    /// A session pointing at a user repo via `SESSION_PROJECT_ROOT_KEY`. The
    /// workspace brief enriches these sessions with repo instructions + git
    /// status, and ordinary local turns may continue over existing changes.
    Project,
    /// A benchmark run's parent session (`channel == "benchmark"`).
    Benchmark,
    /// A per-task benchmark execution session (`channel == "benchmark-task"`).
    BenchmarkTask,
    /// A small-Brain session spawned by a Big Brain's `swarm_spawn` tool
    /// (`channel == "swarm-task"`). Carries a `parent_session_id` linking back
    /// to the Big Brain's session.
    SwarmTask,
}

/// Derive a session's [`SessionKind`] from its channel and metadata.
///
/// Runner-set task channels (`benchmark`, `benchmark-task`, `swarm-task`) are
/// checked first — they're set authoritatively by the runners and override any
/// project-root metadata a cell may carry. A session with
/// `SESSION_PROJECT_ROOT_KEY` set and a plain channel is a `Project` session;
/// everything else is `Chat`.
pub fn session_kind(meta: &SessionMetadata) -> SessionKind {
    match meta.channel.as_deref() {
        Some("benchmark") => SessionKind::Benchmark,
        Some("benchmark-task") => SessionKind::BenchmarkTask,
        Some("swarm-task") => SessionKind::SwarmTask,
        _ => {
            if meta
                .metadata
                .get(SESSION_PROJECT_ROOT_KEY)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .is_some_and(|v| !v.is_empty())
            {
                SessionKind::Project
            } else {
                SessionKind::Chat
            }
        }
    }
}

/// Read the per-session approval-policy override from session metadata. Returns
/// the lowercase policy name (`"prompt"` / `"workspace"` / `"unattended"`) when
/// the key is present and a string, else `None` so the caller falls back to the
/// configured policy. Stored as a bare string (the wire format of
/// [`config::ApprovalPolicy`]) so it deserializes cleanly via serde when the
/// enforcer resolves it; an unrecognized value is ignored rather than crashing
/// a run — the caller logs and falls back.
pub fn approval_policy_override(meta: &SessionMetadata) -> Option<&str> {
    meta.metadata
        .get(APPROVAL_POLICY_KEY)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Read the per-session sandbox-mode override. Returns the bare wire-format
/// string (`"off"` / `"non-main"` / `"all"` / `"full-access"`) so the caller can
/// deserialize it into [`config::SandboxMode`] via the same serde path the config
/// loader uses. `None` when unset, null, non-string, empty, or unrecognized —
/// the caller falls back to `config.security.sandbox_mode`. An unrecognized value
/// is ignored rather than crashing a run; the caller logs and falls back.
pub fn sandbox_mode_override(meta: &SessionMetadata) -> Option<&str> {
    meta.metadata
        .get(SANDBOX_MODE_KEY)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Read the per-session additional-workspace roots override. `None` when the
/// key is unset, `null`, or not an array — the caller falls back to
/// `[agent] additional_workspaces`. A present array (possibly empty) is the
/// override; non-string members are dropped here and entry-level validation
/// (absolute paths, masked-dir overlap, the 8-root cap) runs at resolve time
/// via `config::normalize_additional_workspaces`.
pub fn additional_workspaces_override(meta: &SessionMetadata) -> Option<Vec<String>> {
    match meta.metadata.get(ADDITIONAL_WORKSPACES_KEY) {
        Some(serde_json::Value::Array(values)) => Some(
            values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect(),
        ),
        _ => None,
    }
}

/// Set or clear the per-session project root. The value is stored under
/// [`SESSION_PROJECT_ROOT_KEY`] in session metadata. Passing `None` (or an
/// empty/whitespace string) removes the override so the session falls back to
/// the configured workspace.
pub fn apply_project_root(meta: &mut SessionMetadata, selected: Option<&str>) {
    match selected.map(str::trim).filter(|value| !value.is_empty()) {
        Some(project_root) => {
            meta.metadata.insert(
                SESSION_PROJECT_ROOT_KEY.to_string(),
                serde_json::Value::String(project_root.to_string()),
            );
        }
        None => {
            meta.metadata.remove(SESSION_PROJECT_ROOT_KEY);
        }
    }
}

/// Set or clear the per-session approval-policy override. The value is stored
/// as a lowercase string under [`APPROVAL_POLICY_KEY`] — the wire format of
/// `config::ApprovalPolicy` (`"prompt"` / `"workspace"` / `"unattended"`).
/// Passing `None` (or an empty/whitespace string) removes the override so the
/// session falls back to `config.security.approval_policy`. The caller is
/// responsible for validating the value against the policy enum; this helper
/// stores whatever string it's given so it round-trips verbatim.
pub fn apply_approval_policy(meta: &mut SessionMetadata, selected: Option<&str>) {
    match selected.map(str::trim).filter(|value| !value.is_empty()) {
        Some(policy) => {
            meta.metadata.insert(
                APPROVAL_POLICY_KEY.to_string(),
                serde_json::Value::String(policy.to_string()),
            );
        }
        None => {
            meta.metadata.remove(APPROVAL_POLICY_KEY);
        }
    }
}

/// Set or clear the per-session sandbox-mode override. The value is stored as a
/// bare string under [`SANDBOX_MODE_KEY`] — the wire format of
/// `config::SandboxMode` (`"off"` / `"non-main"` / `"all"` / `"full-access"`).
/// Passing `None` (or an empty/whitespace string) removes the override so the
/// session falls back to `config.security.sandbox_mode`. The caller is
/// responsible for validating the value against the enum (and for the
/// FullAccess-requires-network-policy check, which the config-load validator
/// enforces but a per-session override bypasses); this helper stores whatever
/// string it's given so it round-trips verbatim. Mirrors [`apply_approval_policy`].
pub fn apply_sandbox_mode(meta: &mut SessionMetadata, selected: Option<&str>) {
    match selected.map(str::trim).filter(|value| !value.is_empty()) {
        Some(mode) => {
            meta.metadata.insert(
                SANDBOX_MODE_KEY.to_string(),
                serde_json::Value::String(mode.to_string()),
            );
        }
        None => {
            meta.metadata.remove(SANDBOX_MODE_KEY);
        }
    }
}

/// Read the per-session temperature override. Returns `None` when unset, null,
/// non-numeric, or outside the valid `[0.0, 2.0]` range (the bounds the config
/// validator enforces for `agent.temperature`). An out-of-range stored value is
/// treated as "no override" rather than clamped, so a stale or typo'd value
/// falls back to the agent default instead of silently pinning generation.
///
/// f64 throughout the storage/wire path: an f32 would widen on re-serialization
/// (`json!(0.4f32)` → `0.4000000059604645`) and the noise would leak onto the
/// GET payload. Consumers that need f32 (the provider's `with_temperature`)
/// narrow at the call site.
pub fn temperature_override(meta: &SessionMetadata) -> Option<f64> {
    let value = meta.metadata.get(TEMPERATURE_OVERRIDE_KEY)?;
    let temperature = value.as_f64()?;
    if (0.0..=2.0).contains(&temperature) {
        Some(temperature)
    } else {
        None
    }
}

/// Round a temperature for a wire payload. serde_json serializes an f32 as
/// its f64 expansion (`json!(0.7f32)` → `0.699999988079071`), which the
/// desktop renders verbatim (Session Settings, provider connection form) —
/// 4 decimals kills the noise while keeping any realistic configured value
/// intact (config step is 0.1). The agent loop and stored metadata keep the
/// exact value; only the wire surface rounds. Operates on f64: rounding the
/// f32 first would still re-expand on serialize.
pub fn wire_temperature(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

/// Read the session's autonomous flag. Only an explicit JSON `true` enables
/// the mode — any other stored shape (absent, null, false, a string) reads as
/// attended, so a typo'd value can never silently unlock failover reordering.
pub fn autonomous_mode(meta: &SessionMetadata) -> bool {
    meta.metadata
        .get(AUTONOMOUS_KEY)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// Set or clear the session's autonomous flag under [`AUTONOMOUS_KEY`].
pub fn apply_autonomous(meta: &mut SessionMetadata, autonomous: bool) {
    if autonomous {
        meta.metadata
            .insert(AUTONOMOUS_KEY.to_string(), serde_json::Value::Bool(true));
    } else {
        meta.metadata.remove(AUTONOMOUS_KEY);
    }
}

/// Read the session's autonomous failover roster. Returns `None` when the key
/// is absent or holds no usable entries; otherwise the names in stored order,
/// deduplicated (first occurrence wins — order is the operator's intent).
/// Empty and all-invalid shapes both read as "no roster" so a stale value
/// falls back to the profile's configured `fallback_providers` chain instead
/// of dispatching a single-candidate ladder.
pub fn session_roster(meta: &SessionMetadata) -> Option<Vec<String>> {
    let values = meta.metadata.get(ROSTER_KEY)?.as_array()?;
    let mut seen = std::collections::HashSet::new();
    let roster: Vec<String> = values
        .iter()
        .filter_map(serde_json::Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .filter(|name| seen.insert((*name).to_string()))
        .map(ToString::to_string)
        .collect();
    if roster.is_empty() {
        None
    } else {
        Some(roster)
    }
}

/// Set or clear the session's failover roster under [`ROSTER_KEY`]. Passing
/// `None` or an empty slice removes the key so the session falls back to the
/// profile's configured chain.
pub fn apply_session_roster(meta: &mut SessionMetadata, roster: Option<&[String]>) {
    let names: Vec<String> = roster
        .unwrap_or(&[])
        .iter()
        .filter(|name| !name.trim().is_empty())
        .cloned()
        .collect();
    if names.is_empty() {
        meta.metadata.remove(ROSTER_KEY);
    } else {
        meta.metadata.insert(
            ROSTER_KEY.to_string(),
            serde_json::Value::Array(names.into_iter().map(serde_json::Value::String).collect()),
        );
    }
}

/// Set or clear the per-session temperature override. Stored as a JSON number
/// under [`TEMPERATURE_OVERRIDE_KEY`]. Passing `None` removes the override so
/// the session falls back to the selected agent's configured temperature. An
/// out-of-range value is ignored (not stored) — the caller should validate;
/// `temperature_override` would reject it on read anyway.
pub fn apply_temperature(meta: &mut SessionMetadata, selected: Option<f64>) {
    match selected.filter(|value| (0.0..=2.0).contains(value)) {
        Some(temperature) => {
            meta.metadata.insert(
                TEMPERATURE_OVERRIDE_KEY.to_string(),
                serde_json::json!(temperature),
            );
        }
        None => {
            meta.metadata.remove(TEMPERATURE_OVERRIDE_KEY);
        }
    }
}

/// Read the per-session reasoning-effort override. Returns `None` when unset,
/// null, or not one of the recognized level strings — the session then uses
/// the selected agent's configured default (`off` IS a recognized level: it
/// pins the style's off-shape, suppressing a profile-level default).
pub fn reasoning_effort_override(meta: &SessionMetadata) -> Option<ReasoningEffort> {
    let value = meta.metadata.get(REASONING_EFFORT_OVERRIDE_KEY)?;
    ReasoningEffort::parse(value.as_str()?)
}

/// Set or clear the per-session reasoning-effort override. Stored as a JSON
/// string under [`REASONING_EFFORT_OVERRIDE_KEY`]. Passing `None` removes the
/// override so the session falls back to the selected agent's configured
/// default.
pub fn apply_reasoning_effort(meta: &mut SessionMetadata, selected: Option<ReasoningEffort>) {
    match selected {
        Some(effort) => {
            meta.metadata.insert(
                REASONING_EFFORT_OVERRIDE_KEY.to_string(),
                serde_json::json!(effort.as_str()),
            );
        }
        None => {
            meta.metadata.remove(REASONING_EFFORT_OVERRIDE_KEY);
        }
    }
}

/// The metadata key for the per-session system-prompt override: a full
/// replacement for the system prompt of this session's
/// agent, read live by the runner on the next turn. `null`/absent clears.
pub const SYSTEM_PROMPT_OVERRIDE_KEY: &str = "oxagent.system_prompt";
/// Read the per-session system-prompt override. Returns `None` when unset,
/// null, or non-string so the runner falls back to the selected agent's
/// configured system prompt.
pub fn system_prompt_override(meta: &SessionMetadata) -> Option<String> {
    meta.metadata
        .get(SYSTEM_PROMPT_OVERRIDE_KEY)
        .and_then(|value| value.as_str())
        .map(|text| text.to_string())
}

/// Set or clear the per-session system-prompt override. Passing `None`
/// removes the key so the session falls back to the agent's configured
/// prompt; a blank string is stored as-is (the runner decides whether blank
/// means "no prompt").
pub fn apply_system_prompt_override(meta: &mut SessionMetadata, selected: Option<&str>) {
    match selected {
        Some(text) => {
            meta.metadata.insert(
                SYSTEM_PROMPT_OVERRIDE_KEY.to_string(),
                serde_json::json!(text),
            );
        }
        None => {
            meta.metadata.remove(SYSTEM_PROMPT_OVERRIDE_KEY);
        }
    }
}

/// The metadata key arming one-shot Auto routing for the next message send
/// (`/auto-pick-model-for-turn`): the gateway's send paths consume the flag —
/// the armed message runs through the Brain Router (decision, pin, turn on
/// the chosen model), then the flag clears. Absent/false = normal send.
pub const ROUTE_NEXT_KEY: &str = "oxagent.route_next";

/// Read the one-shot Auto-routing arm. Returns `false` when unset, null, or
/// non-bool so the send path takes the normal dispatch.
pub fn route_next_armed(meta: &SessionMetadata) -> bool {
    meta.metadata
        .get(ROUTE_NEXT_KEY)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// Arm or disarm one-shot Auto routing. `false` removes the key.
pub fn apply_route_next(meta: &mut SessionMetadata, armed: bool) {
    if armed {
        meta.metadata
            .insert(ROUTE_NEXT_KEY.to_string(), serde_json::Value::Bool(true));
    } else {
        meta.metadata.remove(ROUTE_NEXT_KEY);
    }
}

/// Read the per-session `send_reasoning_in_history` override. Returns `None`
/// when unset, null, or non-bool so the runner falls back to
/// `config.agent.send_reasoning_in_history`.
pub fn send_reasoning_in_history_override(meta: &SessionMetadata) -> Option<bool> {
    meta.metadata
        .get(SEND_REASONING_OVERRIDE_KEY)
        .and_then(serde_json::Value::as_bool)
}

/// Set or clear the per-session `send_reasoning_in_history` override. `None`
/// removes the key so the session falls back to the agent default.
pub fn apply_send_reasoning_in_history(meta: &mut SessionMetadata, selected: Option<bool>) {
    match selected {
        Some(value) => {
            meta.metadata.insert(
                SEND_REASONING_OVERRIDE_KEY.to_string(),
                serde_json::Value::Bool(value),
            );
        }
        None => {
            meta.metadata.remove(SEND_REASONING_OVERRIDE_KEY);
        }
    }
}

/// Read the per-session reasoning-replay window. Returns `None` when unset,
/// null, or non-numeric so the runner falls back to the agent default
/// (unlimited replay).
pub fn reasoning_replay_window_override(meta: &SessionMetadata) -> Option<usize> {
    meta.metadata
        .get(REASONING_REPLAY_WINDOW_OVERRIDE_KEY)
        .and_then(serde_json::Value::as_u64)
        .map(|value| value as usize)
}

/// Set or clear the per-session reasoning-replay window. `None` removes the
/// key so the session falls back to the agent default.
pub fn apply_reasoning_replay_window(meta: &mut SessionMetadata, selected: Option<usize>) {
    match selected {
        Some(value) => {
            meta.metadata.insert(
                REASONING_REPLAY_WINDOW_OVERRIDE_KEY.to_string(),
                serde_json::Value::from(value),
            );
        }
        None => {
            meta.metadata.remove(REASONING_REPLAY_WINDOW_OVERRIDE_KEY);
        }
    }
}

/// Read the per-session auto-compaction level. Returns `None` when unset,
/// null, non-numeric, or outside the range `Config::validate` accepts for
/// `[agent.loop] compression_threshold` (> 0.0 and <= 1.0) — a hand-edited
/// session falls back to the agent default rather than failing a build.
pub fn compression_threshold_override(meta: &SessionMetadata) -> Option<f32> {
    let value = meta
        .metadata
        .get(COMPRESSION_THRESHOLD_OVERRIDE_KEY)
        .and_then(serde_json::Value::as_f64)? as f32;
    (value > 0.0 && value <= 1.0).then_some(value)
}

/// Set or clear the per-session auto-compaction level. `None` removes the key
/// so the session falls back to the agent default.
pub fn apply_compression_threshold(meta: &mut SessionMetadata, selected: Option<f32>) {
    match selected {
        Some(value) => {
            meta.metadata.insert(
                COMPRESSION_THRESHOLD_OVERRIDE_KEY.to_string(),
                serde_json::Value::from(value),
            );
        }
        None => {
            meta.metadata.remove(COMPRESSION_THRESHOLD_OVERRIDE_KEY);
        }
    }
}

/// Read the per-session `compact_mode` override. Returns `None` when unset,
/// null, or non-bool so the runner falls back to `config.agent.compact_mode`.
pub fn compact_mode_override(meta: &SessionMetadata) -> Option<bool> {
    meta.metadata
        .get(COMPACT_MODE_OVERRIDE_KEY)
        .and_then(serde_json::Value::as_bool)
}

/// Read the per-session loop-posture override (`oxagent.loop_posture`)
/// as its raw lowercase name. `None` when unset or non-string; the agent
/// parses the name against `config::Posture`.
pub fn loop_posture_override(meta: &SessionMetadata) -> Option<String> {
    meta.metadata
        .get(LOOP_POSTURE_OVERRIDE_KEY)
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// Set or clear the per-session loop-posture override. `None` removes the key.
pub fn apply_loop_posture_override(meta: &mut SessionMetadata, selected: Option<&str>) {
    match selected.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => {
            meta.metadata.insert(
                LOOP_POSTURE_OVERRIDE_KEY.to_string(),
                serde_json::Value::String(value.to_string()),
            );
        }
        None => {
            meta.metadata.remove(LOOP_POSTURE_OVERRIDE_KEY);
        }
    }
}

/// Metadata key for the applied compile-time prune cap (D1
/// prune-before-compact): the char cap a session's compiled tool rows
/// render at once a pruned wire view cleared the compaction budget
/// without a summary. Absent = the ordinary wire cap.
pub const COMPACTION_PRUNED_CAP_KEY: &str = "oxagent.compaction_pruned";

/// Read the applied prune cap. `None` when unset, null, or not a number —
/// same silent-default contract as the other override readers.
pub fn compaction_pruned_cap(meta: &SessionMetadata) -> Option<usize> {
    meta.metadata
        .get(COMPACTION_PRUNED_CAP_KEY)?
        .as_u64()
        .map(|cap| cap as usize)
}

/// Set or clear the applied prune cap. `None` removes the key.
pub fn apply_compaction_pruned_cap(meta: &mut SessionMetadata, cap: Option<usize>) {
    match cap {
        Some(cap) => {
            meta.metadata.insert(
                COMPACTION_PRUNED_CAP_KEY.to_string(),
                serde_json::json!(cap as u64),
            );
        }
        None => {
            meta.metadata.remove(COMPACTION_PRUNED_CAP_KEY);
        }
    }
}

/// Set or clear the per-session `compact_mode` override. `None` removes the key.
pub fn apply_compact_mode(meta: &mut SessionMetadata, selected: Option<bool>) {
    match selected {
        Some(value) => {
            meta.metadata.insert(
                COMPACT_MODE_OVERRIDE_KEY.to_string(),
                serde_json::Value::Bool(value),
            );
        }
        None => {
            meta.metadata.remove(COMPACT_MODE_OVERRIDE_KEY);
        }
    }
}

/// The session's most recent terminal run status (`oxagent.last_run_status`):
/// `completed`, `failed`, `interrupted`, … — whatever the runner settled.
///
/// The sessions list already loads this metadata, so a child row's quiet status
/// (Done / Failed / Stopped) costs no extra query and cannot disagree with the
/// run record: it is written by the same terminal path that settles the run.
pub const LAST_RUN_STATUS_KEY: &str = "oxagent.last_run_status";

/// Read the session's last terminal run status. `None` when unset or not a
/// non-empty string (a session that has never finished a run).
pub fn last_run_status(meta: &SessionMetadata) -> Option<String> {
    meta.metadata
        .get(LAST_RUN_STATUS_KEY)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|status| !status.is_empty())
        .map(str::to_string)
}

/// Record (or clear, with `None`) the session's last terminal run status.
pub fn apply_last_run_status(meta: &mut SessionMetadata, status: Option<&str>) {
    match status.map(str::trim).filter(|status| !status.is_empty()) {
        Some(status) => {
            meta.metadata.insert(
                LAST_RUN_STATUS_KEY.to_string(),
                serde_json::Value::String(status.to_string()),
            );
        }
        None => {
            meta.metadata.remove(LAST_RUN_STATUS_KEY);
        }
    }
}

/// Read the per-session plan-mode override. Returns `None` when unset, null, or
/// non-bool so the runner treats plan mode as off (the agent default).
pub fn plan_mode_override(meta: &SessionMetadata) -> Option<bool> {
    meta.metadata
        .get(PLAN_MODE_OVERRIDE_KEY)
        .and_then(serde_json::Value::as_bool)
}

/// Set or clear the per-session plan-mode override. `None` (or `Some(false)`)
/// removes the key so the session falls back to the agent default (plan mode
/// off); `Some(true)` enables it. The plan-approval gate itself clears this
/// key on approval so the post-approval run sees the full tool surface.
pub fn apply_plan_mode(meta: &mut SessionMetadata, enabled: Option<bool>) {
    match enabled {
        Some(true) => {
            meta.metadata.insert(
                PLAN_MODE_OVERRIDE_KEY.to_string(),
                serde_json::Value::Bool(true),
            );
        }
        // `Some(false)` and `None` both mean "off" — store nothing so the key
        // doesn't linger and the override reads back as the default.
        Some(false) | None => {
            meta.metadata.remove(PLAN_MODE_OVERRIDE_KEY);
        }
    }
}

/// Read the per-session swarm-tools override. Returns `None` when unset, null,
/// or non-bool so the runner treats the swarm tools as held out (the default).
pub fn swarm_tools_override(meta: &SessionMetadata) -> Option<bool> {
    meta.metadata
        .get(SWARM_TOOLS_OVERRIDE_KEY)
        .and_then(serde_json::Value::as_bool)
}

/// Set or clear the per-session swarm-tools override. `None` (or `Some(false)`)
/// removes the key so the session falls back to the default (swarm tools held
/// out of the surface); `Some(true)` enables them for the session.
pub fn apply_swarm_tools(meta: &mut SessionMetadata, enabled: Option<bool>) {
    match enabled {
        Some(true) => {
            meta.metadata.insert(
                SWARM_TOOLS_OVERRIDE_KEY.to_string(),
                serde_json::Value::Bool(true),
            );
        }
        // `Some(false)` and `None` both mean "held out" — store nothing so the
        // key doesn't linger and the override reads back as the default.
        Some(false) | None => {
            meta.metadata.remove(SWARM_TOOLS_OVERRIDE_KEY);
        }
    }
}

/// One domain-scoped tool held out of the default wire surface, with the
/// message keywords that admit it for a run. A domain tool is registered in
/// the catalog (dispatch and execution both work) but stays out of the wire
/// `tools` array, the system-prompt tool index, and the dispatch allowlist
/// until the session admits it — by a keyword match on the send, or by a prior
/// admission stamped in [`DOMAIN_TOOLS_ADMISSION_KEY`]. Core tools
/// (read/grep/edit/exec/…) are never gated. An empty `triggers` slice marks a
/// mode-gated entry: it lives in the table for hold-out/listing purposes but no
/// message can admit it — only the mechanism that owns it (the swarm gate for
/// the wave pair, `/benchmark-mode on` for the benchmark trio).
pub struct DomainTool {
    pub name: &'static str,
    /// Case-insensitive substrings of the user message that admit the tool.
    /// Keep these deliberately narrow: a false positive costs wire bytes on
    /// unrelated turns (the admission persists for the session), while a miss
    /// costs the operator a stamp or a follow-up send.
    pub triggers: &'static [&'static str],
}

/// The domain-scoped surface. Everything here is niche tooling irrelevant to
/// the median coding turn; shipping it by default was ~21 KB of serialized
/// schema on every request. Admission is deliberately keyword-driven and
/// session-sticky: a per-turn flip would churn the provider's prefix cache,
/// and a miss costs a follow-up send rather than a permanently absent tool.
pub const DOMAIN_TOOLS: &[DomainTool] = &[
    // The benchmark trio is mode-gated (empty triggers): generic words like
    // "benchmark" appear in ordinary messages constantly, and the admission
    // persists for the session — a passing mention put three heavy schemas on
    // every later turn's wire. The operator surfaces own admission:
    // `/benchmark-mode on` (the session pill) or the operator toggle.
    DomainTool {
        name: "benchmark_control",
        triggers: &[],
    },
    DomainTool {
        name: "benchmark_inspect",
        triggers: &[],
    },
    DomainTool {
        name: "benchmark_query",
        triggers: &[],
    },
    DomainTool {
        name: "router_probe",
        triggers: &["brain router", "router", "auto mode", "route next"],
    },
    DomainTool {
        name: "canvas",
        triggers: &["canvas"],
    },
    DomainTool {
        name: "recall_sessions",
        triggers: &[
            "recall",
            "previous session",
            "earlier session",
            "past session",
            "last session",
        ],
    },
    DomainTool {
        name: "summarize_paths",
        triggers: &["summarize"],
    },
    // `render_check` — headless-render a local HTML file and report whether
    // it actually renders (opt-in screenshot). A validation move, not a
    // coding move: it rode the DEFAULT chat wire as a registered builtin and
    // its schema reached every request for a check most sessions never run.
    // Held out to keyword admission; benchmark cells unaffected — a task's
    // allowlist names it and scored cells run with the domain gate off.
    DomainTool {
        name: "render_check",
        triggers: &[
            "render_check",
            "render check",
            "does it render",
            "visual check",
            "check render",
        ],
    },
    // `provider_setup` — register a model server that runs on this machine.
    // Off the default wire (a setup move, not a coding move) and admitted by
    // the endpoints an operator actually names, plus "provider" for the
    // "add a provider for me" ask this tool exists to answer. A cloud
    // provider is never in reach: the tool refuses anything but loopback.
    DomainTool {
        name: "provider_setup",
        triggers: &[
            "provider",
            "model server",
            "local model",
            "local endpoint",
            "ollama",
            "lm studio",
            "llama.cpp",
            "llamacpp",
            "vllm",
            "mlx",
        ],
    },
    // `project_memory` — the durable memory read/write tool. Rarely wanted
    // mid-task (it is a "remember this / what do we know" move, not a
    // coding move) and one of the heavier schemas on the core wire, so it
    // leaves the default surface and returns on a keyword or the operator's
    // stamp. `save_machine` writes are unaffected — that is the operator
    // setting machine facts from chat, not a tool call.
    DomainTool {
        name: "project_memory",
        triggers: &["project memory", "remember this", "what do we know"],
    },
    // The Grug wave family. Mode-gated: entries stay in the table so the
    // scoped-config hold-out and `/benchmark-mode`'s whole-table
    // admission cover them, but they carry NO keyword triggers —
    // the surface admits the family only on an explicit enable (the swarm
    // launch's `oxagent.swarm_tools` stamp or the Subagents pill's On; the
    // runner's swarm gate is the single authority). Generic message phrases
    // must never land these heavy schemas on an unrelated turn's wire; a
    // scored harness task that needs them lists them in its allowlist and
    // runs with the domain gate off.
    DomainTool {
        name: "swarm_spawn",
        triggers: &[],
    },
    DomainTool {
        name: "swarm_apply",
        triggers: &[],
    },
    DomainTool {
        name: "swarm_status",
        triggers: &[],
    },
    DomainTool {
        name: "swarm_steer",
        triggers: &[],
    },
    // Deferred core dupes: registered builtins held off the DEFAULT chat
    // wire. `edit` + `write` are the chat write pair; `workspace_patch` and
    // `apply_patch` are the same engine's raw surfaces (the scored/harness
    // vocabulary — scoped allowlists reach them with the domain gate off);
    // `update_plan` is the checklist metadata's second name (`todo` is the
    // one checklist tool on the default wire — one equivalent tool is enough
    // wire, and the unknown-tool path's did-you-mean corrects a model
    // reaching for this one), and `enter_plan_mode` rides beside it off the
    // median turn. All stay operator-admittable (the domain-tools toggle,
    // `/benchmark-mode on`'s whole-table stamp) and scoped-allowlist
    // reachable (benchmarks, swarm children run with the domain gate off).
    DomainTool {
        name: "workspace_patch",
        triggers: &[],
    },
    DomainTool {
        name: "apply_patch",
        triggers: &[],
    },
    DomainTool {
        name: "update_plan",
        triggers: &[],
    },
    DomainTool {
        name: "enter_plan_mode",
        triggers: &[],
    },
];

/// Metadata key holding the session's admitted domain-tool names (a JSON array
/// of strings). Admissions persist so the run-start surface stays stable
/// across a session's runs — a keyword admitted once is not flapped off the
/// next time the message doesn't mention it (that would churn the provider's
/// prefix cache). Written by the run-start resolver and `/benchmark-mode on`.
pub const DOMAIN_TOOLS_ADMISSION_KEY: &str = "oxagent.domain_tools";

/// Every domain-tool name, for callers that admit the whole table
/// (`/benchmark-mode on`, the gate-off config path).
pub fn all_domain_tool_names() -> Vec<String> {
    DOMAIN_TOOLS
        .iter()
        .map(|tool| tool.name.to_string())
        .collect()
}

/// Domain-tool names admitted by keyword match on `message`. Pure; the
/// run-start resolver unions this with the persisted admission set.
pub fn domain_tools_for_message(message: &str) -> Vec<&'static str> {
    let lower = message.to_lowercase();
    DOMAIN_TOOLS
        .iter()
        .filter(|tool| tool.triggers.iter().any(|trigger| lower.contains(trigger)))
        .map(|tool| tool.name)
        .collect()
}

/// Read the persisted domain-tool admission set. Returns `None` when unset,
/// null, or not an array of strings.
pub fn domain_tools_admission(meta: &SessionMetadata) -> Option<Vec<String>> {
    let value = meta.metadata.get(DOMAIN_TOOLS_ADMISSION_KEY)?;
    value
        .as_array()?
        .iter()
        .map(|entry| entry.as_str().map(str::to_string))
        .collect()
}

/// Persist `names` as the session's domain-tool admission set. An empty slice
/// removes the key so the session reads back as the default (nothing
/// admitted).
pub fn apply_domain_tools_admission(meta: &mut SessionMetadata, names: &[String]) {
    if names.is_empty() {
        meta.metadata.remove(DOMAIN_TOOLS_ADMISSION_KEY);
        return;
    }
    meta.metadata.insert(
        DOMAIN_TOOLS_ADMISSION_KEY.to_string(),
        serde_json::Value::Array(
            names
                .iter()
                .map(|name| serde_json::Value::String(name.clone()))
                .collect(),
        ),
    );
}

/// The submitted names that are not in the [`DOMAIN_TOOLS`] table — the
/// operator-toggle write path rejects with this list (a typo'd name would
/// otherwise be admitted silently and do nothing).
pub fn unknown_domain_tool_names(names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|name| !DOMAIN_TOOLS.iter().any(|tool| tool.name == name.as_str()))
        .cloned()
        .collect()
}

/// Metadata key holding the session's Grug Agents roster
/// (`oxagent.grug_roster`): which Small Brains accept delegated work, their
/// per-profile thinking levels, the Subagents surface state, and the P2
/// direct-writes arm. One server-side roster governs every delegation call
/// shape — a `grug_agent` subagent and a `swarm_spawn` wave alike — so the
/// operator tunes eligibility once.
pub const GRUG_ROSTER_KEY: &str = "oxagent.grug_roster";

/// The Subagents surface state (`oxagent.grug_roster.surface`). The
/// delegation family (`grug_agent`, wave pair) rides the wire only when
/// explicitly enabled: `On` admits the family every turn, the swarm launch's
/// `oxagent.swarm_tools` stamp admits it for the launched session, and a
/// scored harness run whose scoped config owns the surface carries what its
/// task allowlist names. `Auto` (the default) and `Off` both leave the family
/// off an ordinary chat's wire — the schemas are heavy and delegation is a
/// mode, not an ambient surface; the stamp still outranks an Off so a
/// launched swarm is never de-armed mid-flight. `On` additionally puts the
/// family's entry tools (`grug_agent`, `swarm_apply`) on the wire with their
/// FULL descriptions — an armed-but-unlaunched chat has no planner brief, so
/// the wire is where the model learns what the family is for; the launch
/// stamp keeps the distilled wire (the planner brief teaches there).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GrugSurface {
    #[default]
    Auto,
    On,
    Off,
}

impl GrugSurface {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

/// The session's Grug Agents roster payload. Every field is optional: in a
/// PATCH, carried fields replace that axis and absent fields keep the stored
/// value (the per-session setter merges); at run start, an absent axis falls
/// through the cascade (roster members default to all configured Small
/// Brains, thinking levels to each profile's configured effort,
/// `direct_writes` to `false`, `worker_count` to `[swarm] default_workers`).
/// `worker_reasoning` is a `BTreeMap` so the stored key — and with it the
/// run-start resolution — serializes deterministically.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GrugRoster {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_reasoning: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_writes: Option<bool>,
    /// Whether the session's `grug_agent` calls may request
    /// `access: "full_access"` (default `false`). The arm alone is not
    /// enough: the chat binding resolves it against the parent session's
    /// Full Access posture (unattended + full-access), so a stored `true`
    /// under a prompt-approval session stays inert.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_access_children: Option<bool>,
    /// Worker slots this session's delegated waves may run at once. Unset
    /// falls back to `[swarm] default_workers`; every delegation path
    /// (`for_chat_run` and the launch route) clamps it to `[swarm]
    /// max_workers`. This is the per-session dial the UI's worker-slot
    /// stepper persists so the knob matches what a chat-path wave does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_count: Option<u32>,
}

impl GrugRoster {
    /// Whether the payload carries no override on any axis (such a value is
    /// stored as nothing — the key is removed so the session reads back as
    /// the default).
    pub fn is_empty(&self) -> bool {
        self.surface.is_none()
            && self.workers.is_none()
            && self.worker_reasoning.is_none()
            && self.direct_writes.is_none()
            && self.full_access_children.is_none()
            && self.worker_count.is_none()
    }

    /// The resolved Subagents surface: the stored string parsed, `Auto` when
    /// unset or unparseable (an unparseable value can only arrive via direct
    /// metadata writes — the route validates at the boundary).
    pub fn surface(&self) -> GrugSurface {
        self.surface
            .as_deref()
            .and_then(GrugSurface::parse)
            .unwrap_or(GrugSurface::Auto)
    }
}

/// Read the session's Grug Agents roster. Returns `None` when unset, null, or
/// not an object, so callers fall through the cascade.
pub fn grug_roster_override(meta: &SessionMetadata) -> Option<GrugRoster> {
    serde_json::from_value(meta.metadata.get(GRUG_ROSTER_KEY)?.clone()).ok()
}

/// Set or clear the session's Grug Agents roster. `None` (or an all-empty
/// payload) removes the key so the session reads back as the default on every
/// axis.
///
/// An explicit surface of `Off` also retires the swarm-launch stamp
/// (`oxagent.swarm_tools`) in the same write. The stamp outranks the surface
/// at the tool gate so a launched wave is never de-armed mid-flight, which
/// means a session launched once would otherwise keep the delegation family on
/// its ordinary sends forever — an explicit Off has to win over that stale
/// launch metadata, and the write path is where both keys are known.
pub fn apply_grug_roster(meta: &mut SessionMetadata, roster: Option<GrugRoster>) {
    match roster {
        Some(roster) if !roster.is_empty() => {
            if roster.surface() == GrugSurface::Off {
                apply_swarm_tools(meta, None);
            }
            let Ok(value) = serde_json::to_value(&roster) else {
                return;
            };
            meta.metadata.insert(GRUG_ROSTER_KEY.to_string(), value);
        }
        _ => {
            meta.metadata.remove(GRUG_ROSTER_KEY);
        }
    }
}

/// Read the per-session `max_history_window` override. Returns `None` when
/// unset, null, non-numeric, or `< 1` (an out-of-range value is treated as "no
/// override" rather than clamped, matching `temperature_override`).
pub fn max_history_window_override(meta: &SessionMetadata) -> Option<usize> {
    let value = meta.metadata.get(MAX_HISTORY_WINDOW_OVERRIDE_KEY)?;
    let window = value.as_u64()?;
    if window >= 1 {
        Some(window as usize)
    } else {
        None
    }
}

/// Set or clear the per-session `max_history_window` override. A value `< 1` is
/// ignored (a no-op — the existing override is left intact, not cleared); `None`
/// removes the key so the session falls back to the agent default. A `< 1` value
/// is the caller's bug to surface (the gateway rejects it with a 400 first),
/// but this helper stays safe rather than wiping a valid override on a bad input.
pub fn apply_max_history_window(meta: &mut SessionMetadata, selected: Option<usize>) {
    match selected {
        Some(window) if window >= 1 => {
            meta.metadata.insert(
                MAX_HISTORY_WINDOW_OVERRIDE_KEY.to_string(),
                serde_json::json!(window),
            );
        }
        Some(_) => { /* below floor: no-op, leave the existing override */ }
        None => {
            meta.metadata.remove(MAX_HISTORY_WINDOW_OVERRIDE_KEY);
        }
    }
}

/// Read the per-session `max_tool_output_chars` override. Returns `None` when
/// unset, null, non-numeric, or `< 128` (out-of-range → fall back, not clamped).
pub fn max_tool_output_chars_override(meta: &SessionMetadata) -> Option<usize> {
    let value = meta.metadata.get(MAX_TOOL_OUTPUT_CHARS_OVERRIDE_KEY)?;
    let chars = value.as_u64()?;
    if chars >= 128 {
        Some(chars as usize)
    } else {
        None
    }
}

/// Set or clear the per-session `max_tool_output_chars` override. A value
/// `< 128` is ignored (a no-op — the existing override is left intact, not
/// cleared); `None` removes the key. See [`apply_max_history_window`] for the
/// no-op-vs-clear rationale.
pub fn apply_max_tool_output_chars(meta: &mut SessionMetadata, selected: Option<usize>) {
    match selected {
        Some(chars) if chars >= 128 => {
            meta.metadata.insert(
                MAX_TOOL_OUTPUT_CHARS_OVERRIDE_KEY.to_string(),
                serde_json::json!(chars),
            );
        }
        Some(_) => { /* below floor: no-op, leave the existing override */ }
        None => {
            meta.metadata.remove(MAX_TOOL_OUTPUT_CHARS_OVERRIDE_KEY);
        }
    }
}

/// `true` if `prefix` is the command, or a leading prefix of it followed by a
/// word boundary (so `git` matches `git status` but not `github`). Used to
/// validate a runtime command-prefix approval against the approval's command.
///
/// A trailing `*` on the prefix is the session-grant wildcard (the shape
/// `runtime::approvals::arity_prefix` derives for the desktop "Always allow"
/// button: `npm test *`): it matches the command and any remaining
/// arguments. Without this, a grant could only match a command containing a
/// literal asterisk — every Always-allow click recorded a grant that could
/// never fire, and the operator was re-prompted on the very next command.
///
/// Lives in `shared` (not `service` or `agent`) so both the agent loop and the
/// service-layer approval resolver can call it without creating a dependency
/// cycle between those two crates.
pub fn prefix_matches_command(prefix: &str, command: &str) -> bool {
    let prefix = prefix.trim();
    let head = match prefix.strip_suffix('*') {
        Some(head) => head.trim_end(),
        None => {
            return command == prefix
                || command
                    .strip_prefix(prefix)
                    .is_some_and(|suffix| suffix.starts_with(' '));
        }
    };
    command == head
        || command
            .strip_prefix(head)
            .is_some_and(|suffix| suffix.starts_with(' '))
}

/// Agent response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentResponse {
    pub content: String,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub tokens_used: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    /// Workspace-relative paths this run's patch tools actually changed
    /// (deduplicated, capped at 12 entries). The honest "what did this run
    /// touch" signal a confident wrong-task answer hides — a run that edited
    /// Nothing reports an empty list, not prose. `None` when the
    /// surface doesn't track it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_changed: Option<Vec<String>>,
    /// Commits the run landed via `git commit` ("<sha> <subject>", capped at
    /// 12). The landing is a first-class fact beside the files it changed —
    /// an unrequested commit must be visible in the transcript, not buried in
    /// Command output. `None` when the run landed nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits: Option<Vec<String>>,
    /// Test suites the workspace owns that this run never exercised, set when
    /// The run died at the iteration budget with source edits (
    /// A mid-migration budget death left the tree unbootable while
    /// the terminal summary read as a normal stop). The honest "this tree is
    /// unverified" flag on the terminal summary. `None` when it doesn't
    /// apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_unverified_suites: Option<Vec<String>>,
}

/// Shared result type used by protocol helpers.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
#[cfg(test)]
mod tests;
