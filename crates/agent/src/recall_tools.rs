//! Session-recall tool.
//!
//! `recall_sessions` lets the agent consult its own past sessions: keyword
//! search across persisted messages, or load a session's first/last few
//! messages as an excerpt. OxAgent persists everything in SQLite already; this
//! is the missing read path that turns the store into cross-session memory
//! ("when the user expects some memory or context"). Pure
//! read — no broker, no approval gate, no session mutation.

use async_trait::async_trait;
use serde_json::json;
use shared::error::{Error, Result};
use shared::types::{Message, ToolResult};
use std::sync::Arc;
use tools::{Tool, ToolContext, ToolSchema};

/// Cap on search hits and excerpt messages, so a recall call stays cheap even
/// on a long-lived store.
const MAX_RECALL_RESULTS: usize = 5;
const EXCERPT_MESSAGES: usize = 3;
const SNIPPET_CHARS: usize = 200;

/// `recall_sessions` — read-only. Keyword search over persisted messages or a
/// session excerpt (first/last few messages).
#[derive(Debug)]
pub struct RecallSessionsTool {
    store: Arc<memory::Store>,
}

impl RecallSessionsTool {
    pub fn new(store: Arc<memory::Store>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl Tool for RecallSessionsTool {
    fn name(&self) -> &str {
        "recall_sessions"
    }

    fn concurrency(&self) -> tools::ToolConcurrency {
        tools::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            "Search past sessions by keywords, or load a session's first/last few messages. Use when the user expects some memory or context from earlier work — e.g. 'what did we decide about X?' — before asking them to repeat it. Provide exactly one of `query` (keyword search) or `session_id` (excerpt).",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "session_id": {"type": "string"}
                },
                "additionalProperties": false
            }),
        )
    }

    async fn execute(&self, _ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let query = params
            .get("query")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string);
        let session_id = params
            .get("session_id")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string);
        let output = match (query, session_id) {
            (Some(query), None) => self.search(&query).await?,
            (None, Some(session_id)) => self.excerpt(&session_id).await?,
            (Some(_), Some(_)) => {
                return Err(Error::Tool(
                    "recall_sessions accepts exactly one of `query` or `session_id`".to_string(),
                ))
            }
            (None, None) => return Err(Error::Tool(
                "recall_sessions needs either `query` (keyword search) or `session_id` (excerpt)"
                    .to_string(),
            )),
        };
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: None,
        })
    }
}

impl RecallSessionsTool {
    /// Keyword search across all sessions' persisted messages, case-insensitive
    /// (unicode61 via the FTS5 index), relevance-ranked (bm25), capped at
    /// [`MAX_RECALL_RESULTS`] hits. FTS5 backend —
    /// the previous implementation linearly scanned every session's full
    /// history in Rust, loading each message to lowercase-compare it.
    async fn search(&self, query: &str) -> Result<String> {
        let hits = self
            .store
            .search_messages_ranked(query, MAX_RECALL_RESULTS)
            .await;
        let decisions = self
            .store
            .search_router_decisions(query, MAX_RECALL_RESULTS)
            .await;
        if hits.is_empty() && decisions.is_empty() {
            return Ok(format!(
                "No past-session messages match '{query}'. The user may be referring to something not in this store."
            ));
        }
        let mut lines = Vec::with_capacity(hits.len() + decisions.len() + 1);
        lines.push(format!(
            "Matches for '{query}' ({}):",
            hits.len() + decisions.len()
        ));
        for hit in hits {
            let snippet: String = hit.snippet.chars().take(SNIPPET_CHARS).collect();
            // A consult child (the Big-Brain answer behind a `consult`
            // reach-up) renders with its channel + parent session: the label
            // says what the hit IS, and the parent id points back at the
            // Small-Brain thread that asked — the origin jump for the model.
            if hit.channel.as_deref() == Some("consult") {
                let origin = hit.parent_session_id.as_deref().unwrap_or("unknown origin");
                lines.push(format!(
                    "- {} [Consult → {origin}] {snippet}",
                    hit.session_id
                ));
                continue;
            }
            // The FTS hit carries the role as a wire string; render it with
            // the same labels the transcript uses.
            let role = match hit.role.as_str() {
                "user" => "User",
                "assistant" => "Asst",
                "tool" => "Tool",
                _ => "Sys",
            };
            lines.push(format!("- {} [{role}] {snippet}", hit.session_id));
        }
        // Routing decisions live in `router_runs`, never `messages` — the
        // Auto-tab read proved that in #763/#765 — so a keyword match on the
        // rationale/excerpt/agent/strategy renders as a labeled hit instead
        // of vanishing from the session's searchable record.
        for decision in decisions {
            let role = match decision.chosen_role.as_deref() {
                Some("small") => "Small Brain",
                Some("big") => "Big Brain",
                _ => "?",
            };
            let agent = decision.chosen_agent.as_deref().unwrap_or("?");
            let strategy = decision.strategy.as_deref().unwrap_or("?");
            let confidence = decision
                .confidence
                .map(|value| format!(" · {:.0}%", value * 100.0))
                .unwrap_or_default();
            let rationale = decision
                .rationale
                .as_deref()
                .filter(|text| !text.is_empty());
            let detail = match rationale {
                Some(text) => format!(" — {text}"),
                None => String::new(),
            };
            let excerpt: String = decision
                .message_excerpt
                .chars()
                .take(SNIPPET_CHARS)
                .collect();
            lines.push(format!(
                "- {} [Auto → {agent}] ({role}) · {strategy}{confidence}{detail} — {excerpt}",
                decision.session_id
            ));
        }
        // One line, every result: the full usage footer once ran ~500 chars
        // and appeared six times in a single session — a per-call tax on every
        // read. The `[Consult → origin]` / `[Auto → brain]` labels already say
        // what those hits ARE; the line keeps only the two actions worth
        // teaching (read the hit's session; jump to a consult's origin).
        lines.push(
            "Pass a hit's session_id to recall_sessions to read it ([Consult → origin] hits: \
             pass the origin to read the thread that asked)."
                .to_string(),
        );
        Ok(lines.join("\n"))
    }

    /// A session's first/last few messages as an excerpt.
    async fn excerpt(&self, session_id: &str) -> Result<String> {
        let history = self.store.get_history(&session_id.to_string()).await;
        if history.is_empty() {
            return Ok(format!(
                "Session '{session_id}' has no messages (or does not exist)."
            ));
        }
        let total = history.len();
        let first: Vec<&Message> = history.iter().take(EXCERPT_MESSAGES).collect();
        let last: Vec<&Message> = history
            .iter()
            .rev()
            .take(EXCERPT_MESSAGES)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let mut lines = Vec::new();
        lines.push(format!(
            "Session {session_id} ({total} messages) — First Few Messages:"
        ));
        for message in &first {
            lines.push(format!(
                "[{}] {}",
                role_label(&message.role),
                snippet(message)
            ));
        }
        lines.push("— Last Few Messages:".to_string());
        for message in &last {
            lines.push(format!(
                "[{}] {}",
                role_label(&message.role),
                snippet(message)
            ));
        }
        Ok(lines.join("\n"))
    }
}

fn role_label(role: &shared::types::MessageRole) -> &'static str {
    shared::compaction::role_label(*role)
}

fn snippet(message: &Message) -> String {
    message.content.chars().take(SNIPPET_CHARS).collect()
}

/// Factory for the session-recall tool. Registered by the runtime facade when
/// `[agent.loop] recall_tool` is enabled (the default).
pub fn recall_tools(store: Arc<memory::Store>) -> Vec<Arc<dyn Tool>> {
    vec![Arc::new(RecallSessionsTool::new(store))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::types::MessageRole;
    use tempfile::tempdir;

    async fn seeded_store() -> Arc<memory::Store> {
        let dir = tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(dir.path().join("recall.db"))
                .await
                .unwrap(),
        ));
        for (session, texts) in [
            (
                "alpha",
                vec!["We chose the axum gateway", "Port 18789 is fixed"],
            ),
            (
                "beta",
                vec![
                    "The DeepSeek provider caches automatically",
                    "Unrelated note",
                ],
            ),
        ] {
            store
                .create_session(session.to_string(), shared::types::SessionMetadata::new())
                .await
                .unwrap();
            for text in texts {
                store
                    .append_message(
                        &session.to_string(),
                        Message {
                            reasoning_ms: None,
                            id: None,
                            role: MessageRole::User,
                            content: text.to_string(),
                            timestamp: chrono::Utc::now(),
                            tool_calls: None,
                            tool_results: None,
                            attachments: Vec::new(),
                            tool_call_id: None,
                            reasoning_content: None,
                            model: None,
                            held: false,
                            origin: None,
                        },
                    )
                    .await;
            }
        }
        store
    }

    #[tokio::test]
    async fn search_finds_matching_messages_across_sessions() {
        let store = seeded_store().await;
        let tool = RecallSessionsTool::new(store);
        let result = tool
            .execute(
                tools::ToolContext {
                    session_id: "s".to_string(),
                    user_id: None,
                    channel: "api".to_string(),
                    workspace: std::path::PathBuf::from("/tmp"),
                    config: Arc::new(config::Config::default()),
                    run_id: None,
                    tool_call_id: None,
                    approval_broker: None,
                    approved_command_prefixes: Vec::new(),
                    command_policy: None,
                    orchestrator: None,
                    consult_broker: None,
                    router_probe: None,
                    benchmark_broker: None,
                    benchmark_control: None,
                    wave_channel: None,
                    approval_policy_override: None,
                    sandbox_mode_override: None,
                    additional_workspaces: Vec::new(),
                    context_window: None,
                    context_pressure: Default::default(),
                    plan_mode: false,
                    process_jobs: None,
                },
                json!({"query": "axum"}),
            )
            .await
            .unwrap();
        let output = result.output;
        assert!(output.contains("Matches for 'axum' (1)"), "{output}");
        assert!(output.contains("alpha"), "{output}");
        assert!(output.contains("We chose the axum gateway"), "{output}");
    }

    #[tokio::test]
    async fn search_with_no_matches_says_so() {
        let store = seeded_store().await;
        let tool = RecallSessionsTool::new(store);
        let result = tool
            .execute(
                tools::ToolContext {
                    session_id: "s".to_string(),
                    user_id: None,
                    channel: "api".to_string(),
                    workspace: std::path::PathBuf::from("/tmp"),
                    config: Arc::new(config::Config::default()),
                    run_id: None,
                    tool_call_id: None,
                    approval_broker: None,
                    approved_command_prefixes: Vec::new(),
                    command_policy: None,
                    orchestrator: None,
                    consult_broker: None,
                    router_probe: None,
                    benchmark_broker: None,
                    benchmark_control: None,
                    wave_channel: None,
                    approval_policy_override: None,
                    sandbox_mode_override: None,
                    additional_workspaces: Vec::new(),
                    context_window: None,
                    context_pressure: Default::default(),
                    plan_mode: false,
                    process_jobs: None,
                },
                json!({"query": "nonexistent-topic"}),
            )
            .await
            .unwrap();
        assert!(
            result.output.contains("No past-session messages match"),
            "{}",
            result.output
        );
    }

    /// A consult child is stamped `channel: "consult"` + `parent_session_id`;
    /// a hit on its answer must render as a labeled Consult hit pointing back
    /// at the Small-Brain thread that asked — not as an anonymous `[Asst]`.
    #[tokio::test]
    async fn search_labels_consult_hits_with_their_origin() {
        let dir = tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(dir.path().join("recall.db"))
                .await
                .unwrap(),
        ));
        store
            .create_session("alpha".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        store
            .append_message(
                &"alpha".to_string(),
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::User,
                    content: "We chose the axum gateway".to_string(),
                    timestamp: chrono::Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: None,
                    model: None,
                    held: false,
                    origin: None,
                },
            )
            .await;
        let mut consult_meta = shared::types::SessionMetadata::new();
        consult_meta.channel = Some("consult".to_string());
        consult_meta.parent_session_id = Some("alpha".to_string());
        store
            .create_session("consult-child".to_string(), consult_meta)
            .await
            .unwrap();
        store
            .append_message(
                &"consult-child".to_string(),
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::User,
                    content: "the big brain recommends exponential backoff with jitter".to_string(),
                    timestamp: chrono::Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: None,
                    model: None,
                    held: false,
                    origin: None,
                },
            )
            .await;

        let tool = RecallSessionsTool::new(store);
        let context = tools::ToolContext {
            session_id: "s".to_string(),
            user_id: None,
            channel: "api".to_string(),
            workspace: std::path::PathBuf::from("/tmp"),
            config: Arc::new(config::Config::default()),
            run_id: None,
            tool_call_id: None,
            approval_broker: None,
            approved_command_prefixes: Vec::new(),
            command_policy: None,
            orchestrator: None,
            consult_broker: None,
            router_probe: None,
            benchmark_broker: None,
            benchmark_control: None,
            wave_channel: None,
            approval_policy_override: None,
            sandbox_mode_override: None,
            additional_workspaces: Vec::new(),
            context_window: None,
            context_pressure: Default::default(),
            plan_mode: false,
            process_jobs: None,
        };

        let consult_hit = tool
            .execute(context.clone(), json!({"query": "backoff"}))
            .await
            .unwrap();
        assert!(
            consult_hit
                .output
                .contains("consult-child [Consult → alpha]"),
            "consult hit must be labeled with its origin: {}",
            consult_hit.output
        );
        assert!(
            consult_hit
                .output
                .contains("exponential backoff with jitter"),
            "snippet must render: {}",
            consult_hit.output
        );

        let normal_hit = tool
            .execute(context, json!({"query": "axum"}))
            .await
            .unwrap();
        assert!(
            normal_hit.output.contains("alpha [User]"),
            "non-consult hits keep the role label: {}",
            normal_hit.output
        );

        assert!(
            consult_hit
                .output
                .contains("pass the origin to read the thread that asked"),
            "the one-line footer must still teach the origin jump: {}",
            consult_hit.output
        );
    }

    #[tokio::test]
    async fn search_renders_auto_decision_hits_with_the_brain_label() {
        // Router decisions live in `router_runs`, never `messages` — a recall
        // keyword that matches a decision's rationale must surface it as a
        // labeled `[Auto → <brain>]` hit (the #750 consult-label precedent
        // applied to the routing story).
        let store = seeded_store().await;
        let now = chrono::Utc::now();
        store
            .upsert_router_run(
                "router-1",
                "alpha",
                "tune the exponential backoff caps",
                "completed",
                Some("big-1"),
                Some("big"),
                Some("prompt"),
                Some(0.87),
                Some("backoff tuning needs the big brain"),
                None,
                None,
                &now,
                None,
            )
            .await
            .unwrap();
        let tool = RecallSessionsTool::new(store);
        let result = tool
            .execute(
                tools::ToolContext {
                    session_id: "s".to_string(),
                    user_id: None,
                    channel: "api".to_string(),
                    workspace: std::path::PathBuf::from("/tmp"),
                    config: Arc::new(config::Config::default()),
                    run_id: None,
                    tool_call_id: None,
                    approval_broker: None,
                    approved_command_prefixes: Vec::new(),
                    command_policy: None,
                    orchestrator: None,
                    consult_broker: None,
                    router_probe: None,
                    benchmark_broker: None,
                    benchmark_control: None,
                    wave_channel: None,
                    approval_policy_override: None,
                    sandbox_mode_override: None,
                    additional_workspaces: Vec::new(),
                    context_window: None,
                    context_pressure: Default::default(),
                    plan_mode: false,
                    process_jobs: None,
                },
                json!({"query": "backoff tuning"}),
            )
            .await
            .unwrap();
        assert!(
            result
                .output
                .contains("alpha [Auto → big-1] (Big Brain) · prompt · 87% — backoff tuning needs the big brain"),
            "decision hits must render the labeled routing line: {}",
            result.output
        );
        assert!(
            result.output.contains("tune the exponential backoff caps"),
            "the excerpt rides the line: {}",
            result.output
        );
        assert!(
            result.output.contains("read it ([Consult → origin] hits:"),
            "the one-line footer must remain (strategy and confidence ride the hit itself): {}",
            result.output
        );
    }

    #[tokio::test]
    async fn excerpt_renders_first_and_last_messages() {
        let store = seeded_store().await;
        let tool = RecallSessionsTool::new(store);
        let result = tool
            .execute(
                tools::ToolContext {
                    session_id: "s".to_string(),
                    user_id: None,
                    channel: "api".to_string(),
                    workspace: std::path::PathBuf::from("/tmp"),
                    config: Arc::new(config::Config::default()),
                    run_id: None,
                    tool_call_id: None,
                    approval_broker: None,
                    approved_command_prefixes: Vec::new(),
                    command_policy: None,
                    orchestrator: None,
                    consult_broker: None,
                    router_probe: None,
                    benchmark_broker: None,
                    benchmark_control: None,
                    wave_channel: None,
                    approval_policy_override: None,
                    sandbox_mode_override: None,
                    additional_workspaces: Vec::new(),
                    context_window: None,
                    context_pressure: Default::default(),
                    plan_mode: false,
                    process_jobs: None,
                },
                json!({"session_id": "alpha"}),
            )
            .await
            .unwrap();
        let output = result.output;
        assert!(output.contains("Session alpha (2 messages)"), "{output}");
        assert!(output.contains("First Few Messages"), "{output}");
        assert!(output.contains("Last Few Messages"), "{output}");
        assert!(output.contains("We chose the axum gateway"), "{output}");
        assert!(output.contains("Port 18789 is fixed"), "{output}");
    }

    #[tokio::test]
    async fn requires_exactly_one_of_query_or_session_id() {
        let store = seeded_store().await;
        let tool = RecallSessionsTool::new(store);
        let ctx = tools::ToolContext {
            session_id: "s".to_string(),
            user_id: None,
            channel: "api".to_string(),
            workspace: std::path::PathBuf::from("/tmp"),
            config: Arc::new(config::Config::default()),
            run_id: None,
            tool_call_id: None,
            approval_broker: None,
            approved_command_prefixes: Vec::new(),
            command_policy: None,
            orchestrator: None,
            consult_broker: None,
            router_probe: None,
            benchmark_broker: None,
            benchmark_control: None,
            wave_channel: None,
            approval_policy_override: None,
            sandbox_mode_override: None,
            additional_workspaces: Vec::new(),
            context_window: None,
            context_pressure: Default::default(),
            plan_mode: false,
            process_jobs: None,
        };
        assert!(tool.execute(ctx.clone(), json!({})).await.is_err());
        assert!(tool
            .execute(ctx.clone(), json!({"query": "a", "session_id": "b"}))
            .await
            .is_err());
    }
}
