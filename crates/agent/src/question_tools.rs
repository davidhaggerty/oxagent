//! `question` — ask the operator clarifying questions and block on the answers.
//!
//! `question` accepts a single question or a `{questions: [...]}` batch;
//! asks hold the run until the operator answers. Without
//! this, the model emits questions as prose and there's no clean intent signal,
//! no structured option buttons, and no bounded round-trip — the question just
//! sits in the transcript hoping the next user message answers it.
//!
//! This tool routes through the **existing** [`ToolApprovalBroker`] — the same
//! DB-poll / pause-resume / cancel / 30-min-timeout machinery shell commands
//! and plan-mode entry use. A `question` is modeled as an approval request
//! with `tool_name = "question"`; the desktop floater branches on that name to
//! render an input box (and optional option buttons) instead of an approve/
//! deny pair. Resolution reuses the existing `resolve-oxloop` /
//! `POST /api/v1/sessions/:id/oxloop/approvals/:id` endpoint — no new
//! persistence, no new route, no new SSE event.
//!
//! Multi-question (`questions: [...]`) creates one approval row per question
//! (sharing the tool call id) and requests them through the broker's batch
//! path, so every floater card appears at once; each answer rides in its own
//! row's `resolved_by`. The user's free-text answer rides in the approval's
//! `resolved_by` field (the only free-text slot the existing schema carries).
//! Under `Unattended` policy the tool auto-resolves with an empty answer
//! rather than hanging, so unattended runs aren't blocked on a human who
//! isn't there.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use shared::error::{Error, Result};
use shared::types::{AgentCommandApproval, AgentCommandApprovalStatus as Status, ToolResult};
use std::sync::Arc;
use tools::{invalid_params, Tool, ToolContext, ToolSchema};

/// Min/max number of optional multiple-choice options. Below 2 an option list
/// is pointless; above ~5 the model should usually just ask an open question.
const MIN_OPTIONS: usize = 2;
const MAX_OPTIONS: usize = 5;
/// Cap on the batch form — bounds the number of simultaneous floater cards /
/// pending approval rows one tool call can mint.
const MAX_QUESTIONS: usize = 5;

/// The result text when an auto-approve broker denies with the unattended
/// marker (`shared::types::UNATTENDED_QUESTION_RESOLVED_BY`): nobody is
/// watching, so the model states its assumption and proceeds instead of
/// getting a fabricated operator answer or a hard error.
const UNATTENDED_GUIDANCE: &str = "No operator is available on this unattended run — state your assumption, choose the most conservative option, and proceed.";

#[derive(Debug)]
pub struct QuestionTool;

/// One multiple-choice option: a bare string (`"Docker"`) or an object
/// (`{"label": "Docker", "description": "containers on this host"}`) —
/// AskUserQuestion parity. The label is the pickable answer; the description
/// is one line of why/what rendered under it in the desktop floater (via the
/// approval's `arguments_json`, not the text preview).
#[derive(Debug, Clone)]
struct QuestionOption {
    label: String,
    description: Option<String>,
}

impl<'de> Deserialize<'de> for QuestionOption {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct Vtor;
        impl<'de> serde::de::Visitor<'de> for Vtor {
            type Value = QuestionOption;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a string or a {label, description?} object")
            }
            fn visit_str<E: serde::de::Error>(
                self,
                s: &str,
            ) -> std::result::Result<Self::Value, E> {
                Ok(QuestionOption {
                    label: s.to_string(),
                    description: None,
                })
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut label = None;
                let mut description = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "label" => label = Some(map.next_value::<String>()?),
                        "description" => description = Some(map.next_value::<String>()?),
                        // Lenient like the rest of the params: unknown keys
                        // are ignored, not rejected.
                        _ => {
                            let _ = map.next_value::<serde_json::Value>()?;
                        }
                    }
                }
                let label = label.ok_or_else(|| serde::de::Error::missing_field("label"))?;
                Ok(QuestionOption { label, description })
            }
        }
        deserializer.deserialize_any(Vtor)
    }
}

#[derive(Debug, Deserialize)]
struct QuestionItem {
    question: String,
    #[serde(default)]
    options: Option<Vec<QuestionOption>>,
    /// Let the operator pick several answers at once (joined ", " in the
    /// answer). Requires `options`.
    #[serde(default)]
    multi_select: bool,
}

#[derive(Debug, Deserialize)]
struct QuestionParams {
    /// Single-question form (backward compatible).
    #[serde(default)]
    question: Option<String>,
    /// batch form: `[{question, options?, multi_select?}, …]`.
    /// Exactly one of `question` or `questions` must be set.
    #[serde(default)]
    questions: Option<Vec<QuestionItem>>,
    /// Optional multiple-choice answers for the single-question form.
    #[serde(default)]
    options: Option<Vec<QuestionOption>>,
    #[serde(default)]
    multi_select: bool,
}

#[async_trait]
impl Tool for QuestionTool {
    fn name(&self) -> &str {
        "question"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            "Ask the operator a clarifying question (or a batch) and wait for the answer, \
             instead of ending the turn with a question in prose — the reply resumes the turn. \
             Set `question` (optionally `options` for a known finite set, `multi_select` if \
             several may apply), or `questions` for up to 5 at once. Under an unattended \
             approval policy the tool returns immediately with no answer rather than blocking.",
            json!({
                "type": "object",
                "properties": {
                    "question": {
                        "type": "string",
                        "description": "The question to ask. Be specific and self-contained."
                    },
                    "options": {
                        "type": "array",
                        "minItems": MIN_OPTIONS,
                        "maxItems": MAX_OPTIONS,
                        "description": "Optional 2-5 choices; each a string or {label, description}. The operator picks one (or several with multi_select) or types their own.",
                        "items": {
                            "anyOf": [
                                { "type": "string" },
                                {
                                    "type": "object",
                                    "properties": {
                                        "label": { "type": "string" },
                                        "description": { "type": "string" }
                                    },
                                    "required": ["label"],
                                    "additionalProperties": false
                                }
                            ]
                        }
                    },
                    "multi_select": {
                        "type": "boolean",
                        "description": "Set true only with `options`: several answers may be picked (arrive joined with ', ')."
                    },
                    "questions": {
                        "type": "array",
                        "maxItems": MAX_QUESTIONS,
                        "description": "Optional batch of questions to ask at once. Each item: {question, options?, multi_select?}.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": { "type": "string" },
                                "multi_select": { "type": "boolean" },
                                "options": {
                                    "type": "array",
                                    "description": "Same shape as the top-level `options`."
                                }
                            },
                            "required": ["question"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": [],
                "additionalProperties": false
            }),
        )
        .with_short_description("Ask the operator a question and wait for the answer.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: QuestionParams =
            serde_json::from_value(params).map_err(|e| invalid_params("question", &e))?;
        match (params.question, params.questions) {
            (Some(question), None) => {
                self.execute_single(ctx, question, params.options, params.multi_select)
                    .await
            }
            (None, Some(items)) => self.execute_many(ctx, items).await,
            (Some(_), Some(_)) => Err(Error::Tool(
                "question: set exactly one of `question` (single) or `questions` (batch)"
                    .to_string(),
            )),
            (None, None) => Err(Error::Tool(
                "question: set exactly one of `question` (single) or `questions` (batch)"
                    .to_string(),
            )),
        }
    }
}

impl QuestionTool {
    async fn execute_single(
        &self,
        ctx: ToolContext,
        question: String,
        options: Option<Vec<QuestionOption>>,
        multi_select: bool,
    ) -> Result<ToolResult> {
        let question = question.trim().to_string();
        if question.is_empty() {
            return Err(Error::Tool(
                "question: `question` must not be empty".to_string(),
            ));
        }
        let options = clean_options(options, multi_select)?;

        // Build a compact preview the floater renders: the question, plus the
        // numbered option list when present. The `command` field is the
        // one-line summary; the full question goes in `reason` so the floater
        // can show it in full.
        let preview = match &options {
            Some(opts) => {
                let list = opts
                    .iter()
                    .enumerate()
                    .map(|(i, o)| format!("  {}. {}", i + 1, o.label))
                    .collect::<Vec<_>>()
                    .join("\n");
                format!("{question}\n{list}")
            }
            None => question.clone(),
        };

        let broker = ctx.approval_broker.as_ref().ok_or_else(|| {
            Error::Tool(
                "question requires an approval broker (none wired) — set approval_policy to prompt/workspace, or run via the gateway"
                    .to_string(),
            )
        })?;

        let mut approval = AgentCommandApproval::pending(
            ctx.session_id.clone(),
            ctx.run_id.clone().unwrap_or_else(|| "unknown".to_string()),
            ctx.tool_call_id
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            self.name().to_string(),
            // `command` = one-line summary for the approval list; `reason` =
            // the full question + options the floater renders.
            question.chars().take(120).collect::<String>(),
            preview,
        );
        // Structured payload rides `arguments_json` (the same channel file
        // writes use): labels + descriptions + multi_select, so the floater
        // renders rich option cards without parsing the text preview. The
        // text `reason` stays the fallback for surfaces that don't read it.
        approval.arguments_json =
            Some(question_payload(&question, options.as_deref(), multi_select).to_string());
        let resolved = broker.request_command_approval(approval).await?;

        use Status as S;
        match resolved.status {
            S::Approved => {
                // The answer's home is the structured `arguments_json`
                // "answer" slot (gateway-audit P9) — `resolved_by` holds
                // actors only. Rows resolved before the slot existed keep
                // their answer in `resolved_by`; that legacy read is the
                // fallback, never the primary.
                let answer = resolved
                    .structured_answer()
                    .or_else(|| resolved.resolved_by.clone())
                    .unwrap_or_default();
                let output = if answer.trim().is_empty() {
                    "Operator approved.".to_string()
                } else {
                    format!("Operator answered: {answer}")
                };
                Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output,
                    error: None,
                    data: Some(json!({ "answer": answer })),
                })
            }
            S::Denied => {
                // An auto-approve broker (`-y` / `--full-access`) denies with
                // the unattended marker instead of fabricating an operator
                // answer. That is not an error: tell the model nobody is
                // watching and let it proceed conservatively.
                if resolved.resolved_by.as_deref()
                    == Some(shared::types::UNATTENDED_QUESTION_RESOLVED_BY)
                {
                    return Ok(ToolResult {
                        tool_name: self.name().to_string(),
                        output: UNATTENDED_GUIDANCE.to_string(),
                        error: None,
                        data: Some(json!({ "answer": null, "unattended": true })),
                    });
                }
                Err(Error::Tool(
                    "question: operator declined to answer".to_string(),
                ))
            }
            S::TimedOut => Err(Error::Tool(
                "question: operator did not answer within the timeout".to_string(),
            )),
            // Still pending after the call returns — only happens with a broker
            // that doesn't block. Treat as a denial so the agent can continue.
            S::Pending => Err(Error::Tool(
                "question: approval returned still-pending (broker did not block)".to_string(),
            )),
        }
    }

    async fn execute_many(&self, ctx: ToolContext, items: Vec<QuestionItem>) -> Result<ToolResult> {
        if items.is_empty() {
            return Err(Error::Tool(
                "question: `questions` must contain at least one item".to_string(),
            ));
        }
        if items.len() > MAX_QUESTIONS {
            return Err(Error::Tool(format!(
                "question: `questions` supports at most {MAX_QUESTIONS} items, got {}",
                items.len()
            )));
        }
        let tool_call_id = ctx
            .tool_call_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut approvals = Vec::with_capacity(items.len());
        for (index, item) in items.into_iter().enumerate() {
            let question = item.question.trim().to_string();
            if question.is_empty() {
                return Err(Error::Tool(format!(
                    "question: question {} is empty",
                    index + 1
                )));
            }
            let options = clean_options(item.options, item.multi_select)?;
            let preview = match &options {
                Some(opts) => {
                    let list = opts
                        .iter()
                        .enumerate()
                        .map(|(i, o)| format!("  {}. {}", i + 1, o.label))
                        .collect::<Vec<_>>()
                        .join("\n");
                    format!("{question}\n{list}")
                }
                None => question.clone(),
            };
            let mut approval = AgentCommandApproval::pending(
                ctx.session_id.clone(),
                ctx.run_id.clone().unwrap_or_else(|| "unknown".to_string()),
                tool_call_id.clone(),
                self.name().to_string(),
                // `command` = one-line summary per row; the floater card for
                // question N carries its own question + options.
                format!(
                    "{}: {}",
                    index + 1,
                    question.chars().take(110).collect::<String>()
                ),
                preview,
            );
            approval.arguments_json = Some(
                question_payload(&question, options.as_deref(), item.multi_select).to_string(),
            );
            approvals.push(approval);
        }

        let broker = ctx.approval_broker.as_ref().ok_or_else(|| {
            Error::Tool(
                "question requires an approval broker (none wired) — set approval_policy to prompt/workspace, or run via the gateway"
                    .to_string(),
            )
        })?;
        let resolved = broker.request_command_approvals(approvals).await?;

        use Status as S;
        let mut answers = Vec::with_capacity(resolved.len());
        let mut unattended = false;
        for (index, row) in resolved.iter().enumerate() {
            match row.status {
                S::Approved => answers.push(
                    row.structured_answer()
                        .or_else(|| row.resolved_by.clone())
                        .unwrap_or_default(),
                ),
                S::Denied => {
                    if row.resolved_by.as_deref()
                        == Some(shared::types::UNATTENDED_QUESTION_RESOLVED_BY)
                    {
                        unattended = true;
                        answers.push(String::new());
                        continue;
                    }
                    return Err(Error::Tool(format!(
                        "question: operator declined question {} of {}",
                        index + 1,
                        resolved.len()
                    )));
                }
                S::TimedOut => {
                    return Err(Error::Tool(format!(
                        "question: operator did not answer question {} of {} within the timeout",
                        index + 1,
                        resolved.len()
                    )))
                }
                S::Pending => {
                    return Err(Error::Tool(format!(
                        "question: question {} of {} returned still-pending (broker did not block)",
                        index + 1,
                        resolved.len()
                    )))
                }
            }
        }
        if unattended {
            // An auto-approve broker denied with the unattended marker —
            // never render this as an operator approval; hand back the same
            // proceed-conservatively guidance the single form gives.
            return Ok(ToolResult {
                tool_name: self.name().to_string(),
                output: UNATTENDED_GUIDANCE.to_string(),
                error: None,
                data: Some(json!({ "answers": answers, "unattended": true })),
            });
        }
        let output = if answers.iter().all(|answer| answer.trim().is_empty()) {
            format!("Operator approved all {} questions.", answers.len())
        } else {
            answers
                .iter()
                .enumerate()
                .map(|(index, answer)| {
                    let answer = answer.trim();
                    if answer.is_empty() {
                        format!("{}. (no answer)", index + 1)
                    } else {
                        format!("{}. {answer}", index + 1)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: Some(json!({ "answers": answers })),
        })
    }
}

/// Validate the optional 2-5 option list (shared by the single and batch
/// forms): trims labels/descriptions, drops empties; an empty result
/// collapses to no options. `multi_select` without options is a loud error —
/// there is nothing to pick from.
fn clean_options(
    options: Option<Vec<QuestionOption>>,
    multi_select: bool,
) -> Result<Option<Vec<QuestionOption>>> {
    match options {
        None => {
            if multi_select {
                return Err(Error::Tool(
                    "question: `multi_select` requires `options`".to_string(),
                ));
            }
            Ok(None)
        }
        Some(opts) => {
            let cleaned: Vec<QuestionOption> = opts
                .into_iter()
                .map(|o| QuestionOption {
                    label: o.label.trim().to_string(),
                    description: o
                        .description
                        .map(|d| d.trim().to_string())
                        .filter(|d| !d.is_empty()),
                })
                .filter(|o| !o.label.is_empty())
                .collect();
            if cleaned.is_empty() {
                if multi_select {
                    return Err(Error::Tool(
                        "question: `multi_select` requires `options`".to_string(),
                    ));
                }
                Ok(None)
            } else if !(MIN_OPTIONS..=MAX_OPTIONS).contains(&cleaned.len()) {
                Err(Error::Tool(format!(
                    "question: `options` must have {MIN_OPTIONS}-{MAX_OPTIONS} non-empty items, got {}",
                    cleaned.len()
                )))
            } else {
                Ok(Some(cleaned))
            }
        }
    }
}

/// The structured option payload for `arguments_json`: labels, descriptions,
/// and the multi_select flag. The desktop floater parses this to render
/// description cards and toggle-style picks; surfaces that don't read it keep
/// the text preview in `reason`.
fn question_payload(
    question: &str,
    options: Option<&[QuestionOption]>,
    multi_select: bool,
) -> serde_json::Value {
    json!({
        "question": question,
        "options": options.map(|opts| {
            opts.iter()
                .map(|o| json!({
                    "label": o.label,
                    "description": o.description,
                }))
                .collect::<Vec<_>>()
        }),
        "multi_select": multi_select,
    })
}

/// Runtime-generation factory. The tool is stateless, so the factory is a pure
/// feature/config gate. Registered by the facade when `features.question` is on.
pub fn question_tools(config: &config::Config) -> Vec<Arc<dyn Tool>> {
    if config.features.question {
        vec![Arc::new(QuestionTool)]
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::types::{AgentCommandApproval, AgentCommandApprovalStatus};
    use tools::ToolApprovalBroker;

    fn ctx_with_broker(status: AgentCommandApprovalStatus, answer: Option<String>) -> ToolContext {
        #[derive(Debug)]
        struct StubBroker {
            status: AgentCommandApprovalStatus,
            answer: Option<String>,
        }
        #[async_trait]
        impl ToolApprovalBroker for StubBroker {
            async fn request_command_approval(
                &self,
                mut approval: AgentCommandApproval,
            ) -> shared::error::Result<AgentCommandApproval> {
                approval.status = self.status;
                approval.resolved_by = self.answer.clone();
                approval.resolved_at = Some(chrono::Utc::now());
                Ok(approval)
            }
        }
        ToolContext {
            session_id: "s".to_string(),
            user_id: None,
            channel: "test".to_string(),
            workspace: std::env::temp_dir(),
            config: Arc::new(config::Config::default()),
            run_id: Some("run-1".to_string()),
            tool_call_id: Some("call-1".to_string()),
            approval_broker: Some(
                Arc::new(StubBroker { status, answer }) as Arc<dyn ToolApprovalBroker>
            ),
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
        }
    }

    /// Stub that answers a batch of questions in order — records that the
    /// batch path was taken and maps each row's `resolved_by` to the
    /// corresponding answer.
    fn ctx_with_batch_broker(answers: Vec<Option<String>>) -> ToolContext {
        #[derive(Debug)]
        struct BatchStubBroker {
            answers: Vec<Option<String>>,
        }
        #[async_trait]
        impl ToolApprovalBroker for BatchStubBroker {
            async fn request_command_approval(
                &self,
                _approval: AgentCommandApproval,
            ) -> shared::error::Result<AgentCommandApproval> {
                unreachable!("batch form must take the batch broker path")
            }
            async fn request_command_approvals(
                &self,
                approvals: Vec<AgentCommandApproval>,
            ) -> shared::error::Result<Vec<AgentCommandApproval>> {
                assert_eq!(approvals.len(), self.answers.len());
                Ok(approvals
                    .into_iter()
                    .zip(&self.answers)
                    .map(|(mut approval, answer)| {
                        approval.status = AgentCommandApprovalStatus::Approved;
                        approval.resolved_by = answer.clone();
                        approval.resolved_at = Some(chrono::Utc::now());
                        approval
                    })
                    .collect())
            }
        }
        let broker = BatchStubBroker { answers };
        ToolContext {
            session_id: "s".to_string(),
            user_id: None,
            channel: "test".to_string(),
            workspace: std::env::temp_dir(),
            config: Arc::new(config::Config::default()),
            run_id: Some("run-1".to_string()),
            tool_call_id: Some("call-1".to_string()),
            approval_broker: Some(Arc::new(broker) as Arc<dyn ToolApprovalBroker>),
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
        }
    }

    fn ctx_no_broker() -> ToolContext {
        ToolContext {
            session_id: "s".to_string(),
            user_id: None,
            channel: "test".to_string(),
            workspace: std::env::temp_dir(),
            config: Arc::new(config::Config::default()),
            run_id: Some("run-1".to_string()),
            tool_call_id: Some("call-1".to_string()),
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
        }
    }

    /// Stub that approves AND records the pending row so tests can assert
    /// the structured `arguments_json` payload.
    fn ctx_with_recording_broker() -> (
        ToolContext,
        Arc<std::sync::Mutex<Option<AgentCommandApproval>>>,
    ) {
        #[derive(Debug)]
        struct RecordingBroker {
            last: Arc<std::sync::Mutex<Option<AgentCommandApproval>>>,
        }
        #[async_trait]
        impl ToolApprovalBroker for RecordingBroker {
            async fn request_command_approval(
                &self,
                mut approval: AgentCommandApproval,
            ) -> shared::error::Result<AgentCommandApproval> {
                *self.last.lock().unwrap() = Some(approval.clone());
                approval.status = AgentCommandApprovalStatus::Approved;
                approval.resolved_by = Some("Docker".to_string());
                approval.resolved_at = Some(chrono::Utc::now());
                Ok(approval)
            }
        }
        let last: Arc<std::sync::Mutex<Option<AgentCommandApproval>>> =
            Arc::new(std::sync::Mutex::new(None));
        let ctx = ToolContext {
            session_id: "s".to_string(),
            user_id: None,
            channel: "test".to_string(),
            workspace: std::env::temp_dir(),
            config: Arc::new(config::Config::default()),
            run_id: Some("run-1".to_string()),
            tool_call_id: Some("call-1".to_string()),
            approval_broker: Some(Arc::new(RecordingBroker {
                last: Arc::clone(&last),
            }) as Arc<dyn ToolApprovalBroker>),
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
        (ctx, last)
    }

    #[tokio::test]
    async fn returns_answer_on_approval() {
        let ctx = ctx_with_broker(
            AgentCommandApprovalStatus::Approved,
            Some("Use PostgreSQL".to_string()),
        );
        let out = QuestionTool
            .execute(ctx, json!({ "question": "Which database?" }))
            .await
            .unwrap();
        assert_eq!(out.tool_name, "question");
        assert!(out.output.contains("Use PostgreSQL"));
        assert_eq!(out.data.unwrap()["answer"], "Use PostgreSQL");
    }

    #[tokio::test]
    async fn approved_question_prefers_the_structured_answer_slot() {
        // Gateway-audit P9: the operator's answer is a dedicated payload key
        // in the approval row's `arguments_json` — `resolved_by` holds actors
        // only ("operator", "device:<id>", the unattended marker). The reader
        // falls back to `resolved_by` for rows resolved before the slot
        // existed, never the other way around.
        let mut resolved_row = AgentCommandApproval::pending(
            "s".to_string(),
            "run-1".to_string(),
            "call-1",
            "question",
            "Which database?",
            "Which database?",
        );
        resolved_row.status = AgentCommandApprovalStatus::Approved;
        resolved_row.resolved_by = Some("operator".to_string());
        resolved_row.resolved_at = Some(chrono::Utc::now());
        resolved_row.arguments_json = Some(
            json!({
                "question": "Which database?",
                "answer": "2 3 and 4 full daw vibes",
            })
            .to_string(),
        );
        #[derive(Debug)]
        struct StructuredBroker {
            row: AgentCommandApproval,
        }
        #[async_trait]
        impl ToolApprovalBroker for StructuredBroker {
            async fn request_command_approval(
                &self,
                _approval: AgentCommandApproval,
            ) -> shared::error::Result<AgentCommandApproval> {
                Ok(self.row.clone())
            }
        }
        let ctx = ToolContext {
            approval_broker: Some(
                Arc::new(StructuredBroker { row: resolved_row }) as Arc<dyn ToolApprovalBroker>
            ),
            ..ctx_with_broker(AgentCommandApprovalStatus::Approved, None)
        };
        let out = QuestionTool
            .execute(ctx, json!({ "question": "Which database?" }))
            .await
            .unwrap();
        assert!(
            out.output.contains("2 3 and 4 full daw vibes"),
            "the structured answer must reach the model, got: {}",
            out.output
        );
        assert_eq!(out.data.unwrap()["answer"], "2 3 and 4 full daw vibes");
    }

    #[tokio::test]
    async fn bare_approval_with_no_answer_text() {
        let ctx = ctx_with_broker(AgentCommandApprovalStatus::Approved, None);
        let out = QuestionTool
            .execute(ctx, json!({ "question": "Proceed?" }))
            .await
            .unwrap();
        assert!(out.output.contains("Operator approved."));
    }

    #[tokio::test]
    async fn unattended_denial_becomes_guidance_not_a_fabricated_answer() {
        // The auto-approve broker (`-y` / `--full-access`) denies `question`
        // with the unattended marker. The tool must return proceed-conservatively
        // guidance — never an error, and never the marker echoed as if it were
        // the operator's reply.
        let ctx = ctx_with_broker(
            AgentCommandApprovalStatus::Denied,
            Some(shared::types::UNATTENDED_QUESTION_RESOLVED_BY.to_string()),
        );
        let out = QuestionTool
            .execute(ctx, json!({ "question": "Which database?" }))
            .await
            .unwrap();
        assert!(out.error.is_none());
        assert!(
            out.output
                .contains("No operator is available on this unattended run"),
            "{}",
            out.output
        );
        assert!(!out.output.contains("cli --yes"));
        assert!(
            !out.output
                .contains(shared::types::UNATTENDED_QUESTION_RESOLVED_BY),
            "the internal marker must not leak into the model-visible output"
        );
        assert!(!out.output.contains("declined"));
        assert_eq!(out.data.unwrap()["unattended"], true);
    }

    #[tokio::test]
    async fn unattended_batch_denial_becomes_guidance_not_an_approval() {
        // The batch form with every row auto-denied must read as guidance —
        // the historical all-empty rendering ("Operator approved all N
        // questions") would fabricate an approval nobody made.
        #[derive(Debug)]
        struct UnattendedBatchBroker;
        #[async_trait]
        impl ToolApprovalBroker for UnattendedBatchBroker {
            async fn request_command_approval(
                &self,
                mut approval: AgentCommandApproval,
            ) -> shared::error::Result<AgentCommandApproval> {
                approval.status = AgentCommandApprovalStatus::Denied;
                approval.resolved_by =
                    Some(shared::types::UNATTENDED_QUESTION_RESOLVED_BY.to_string());
                Ok(approval)
            }
        }
        let mut ctx = ctx_with_batch_broker(vec![None]);
        ctx.approval_broker = Some(Arc::new(UnattendedBatchBroker) as Arc<dyn ToolApprovalBroker>);
        let out = QuestionTool
            .execute(
                ctx,
                json!({ "questions": [{ "question": "A?" }, { "question": "B?" }] }),
            )
            .await
            .unwrap();
        assert!(out.error.is_none());
        assert!(
            out.output
                .contains("No operator is available on this unattended run"),
            "{}",
            out.output
        );
        assert!(!out.output.contains("approved"));
        assert_eq!(out.data.unwrap()["unattended"], true);
    }

    #[tokio::test]
    async fn genuine_operator_denial_still_errors() {
        // A real operator denial keeps today's error whether or not the
        // operator typed an answer — the unattended guidance must not
        // swallow either shape.
        for resolved_by in [None, Some("no".to_string())] {
            let ctx = ctx_with_broker(AgentCommandApprovalStatus::Denied, resolved_by);
            let err = QuestionTool
                .execute(ctx, json!({ "question": "Proceed?" }))
                .await
                .unwrap_err();
            assert!(err.to_string().contains("declined"));
        }
    }

    #[tokio::test]
    async fn timeout_errors() {
        let ctx = ctx_with_broker(AgentCommandApprovalStatus::TimedOut, None);
        let err = QuestionTool
            .execute(ctx, json!({ "question": "Proceed?" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("timeout"));
    }

    #[tokio::test]
    async fn errors_without_broker() {
        let err = QuestionTool
            .execute(ctx_no_broker(), json!({ "question": "Proceed?" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("approval broker"));
    }

    #[tokio::test]
    async fn rejects_empty_question() {
        let ctx = ctx_with_broker(AgentCommandApprovalStatus::Approved, None);
        let err = QuestionTool
            .execute(ctx, json!({ "question": "   " }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("must not be empty"));
    }

    #[tokio::test]
    async fn rejects_too_few_options() {
        let ctx = ctx_with_broker(AgentCommandApprovalStatus::Approved, None);
        let err = QuestionTool
            .execute(ctx, json!({ "question": "Pick", "options": ["only one"] }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("2-5"));
    }

    #[tokio::test]
    async fn rejects_too_many_options() {
        let ctx = ctx_with_broker(AgentCommandApprovalStatus::Approved, None);
        let opts = json!(["a", "b", "c", "d", "e", "f"]);
        let err = QuestionTool
            .execute(ctx, json!({ "question": "Pick", "options": opts }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("2-5"));
    }

    #[tokio::test]
    async fn accepts_valid_options() {
        let ctx = ctx_with_broker(AgentCommandApprovalStatus::Approved, Some("b".into()));
        let out = QuestionTool
            .execute(
                ctx,
                json!({ "question": "Which?", "options": ["a", "b", "c"] }),
            )
            .await
            .unwrap();
        assert!(out.output.contains("Operator answered: b"));
    }

    #[tokio::test]
    async fn multi_questions_route_through_batch_broker() {
        let ctx = ctx_with_batch_broker(vec![
            Some("PostgreSQL".to_string()),
            Some("Docker".to_string()),
        ]);
        let out = QuestionTool
            .execute(
                ctx,
                json!({
                    "questions": [
                        { "question": "Which database?" },
                        { "question": "Which runtime?", "options": ["Docker", "bare metal"] }
                    ]
                }),
            )
            .await
            .unwrap();
        assert!(out.output.contains("1. PostgreSQL"), "{}", out.output);
        assert!(out.output.contains("2. Docker"), "{}", out.output);
        let answers = out.data.unwrap()["answers"].clone();
        assert_eq!(answers, json!(["PostgreSQL", "Docker"]));
    }

    #[tokio::test]
    async fn multi_questions_all_bare_approvals() {
        let ctx = ctx_with_batch_broker(vec![None, None]);
        let out = QuestionTool
            .execute(
                ctx,
                json!({ "questions": [{ "question": "A?" }, { "question": "B?" }] }),
            )
            .await
            .unwrap();
        assert!(
            out.output.contains("approved all 2 questions"),
            "{}",
            out.output
        );
    }

    #[tokio::test]
    async fn multi_questions_rejects_both_or_neither_form() {
        let ctx = ctx_with_broker(AgentCommandApprovalStatus::Approved, None);
        let err = QuestionTool
            .execute(
                ctx.clone(),
                json!({ "question": "A?", "questions": [{ "question": "B?" }] }),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("exactly one"));

        let err = QuestionTool.execute(ctx, json!({})).await.unwrap_err();
        assert!(err.to_string().contains("exactly one"));
    }

    #[tokio::test]
    async fn multi_questions_caps_at_five() {
        let ctx = ctx_with_broker(AgentCommandApprovalStatus::Approved, None);
        let questions: Vec<serde_json::Value> = (0..6)
            .map(|i| json!({ "question": format!("Q{i}") }))
            .collect();
        let err = QuestionTool
            .execute(ctx, json!({ "questions": questions }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("at most 5"));
    }

    #[tokio::test]
    async fn multi_questions_rejects_empty_items() {
        let ctx = ctx_with_broker(AgentCommandApprovalStatus::Approved, None);
        let err = QuestionTool
            .execute(ctx, json!({ "questions": [] }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("at least one"));

        let ctx = ctx_with_broker(AgentCommandApprovalStatus::Approved, None);
        let err = QuestionTool
            .execute(ctx, json!({ "questions": [{ "question": "  " }] }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("question 1 is empty"));
    }

    #[tokio::test]
    async fn object_options_parse_and_ride_arguments_json() {
        let (ctx, recorded) = ctx_with_recording_broker();
        let out = QuestionTool
            .execute(
                ctx,
                json!({
                    "question": "Where should this run?",
                    "options": [
                        "bare metal",
                        { "label": "Docker", "description": "containers on this host" },
                        { "label": "  " }
                    ]
                }),
            )
            .await
            .unwrap();
        assert!(out.output.contains("Operator answered: Docker"));
        let approval = recorded.lock().unwrap().clone().unwrap();
        let payload: serde_json::Value =
            serde_json::from_str(approval.arguments_json.as_deref().unwrap()).unwrap();
        assert_eq!(payload["question"], "Where should this run?");
        // The blank-label object is dropped by cleaning; the bare string and
        // the labeled object both survive (description null when absent).
        let options = payload["options"].as_array().unwrap();
        assert_eq!(options.len(), 2, "{payload}");
        assert_eq!(options[0]["label"], "bare metal");
        assert!(options[0]["description"].is_null());
        assert_eq!(options[1]["label"], "Docker");
        assert_eq!(options[1]["description"], "containers on this host");
        assert_eq!(payload["multi_select"], false);
        // The text preview stays label-only — surfaces that don't read the
        // structured payload see exactly what they saw before.
        assert!(
            approval.reason.contains("1. bare metal"),
            "{}",
            approval.reason
        );
        assert!(approval.reason.contains("2. Docker"), "{}", approval.reason);
        assert!(
            !approval.reason.contains("containers"),
            "{}",
            approval.reason
        );
    }

    #[tokio::test]
    async fn multi_select_flag_rides_payload() {
        let (ctx, recorded) = ctx_with_recording_broker();
        QuestionTool
            .execute(
                ctx,
                json!({
                    "question": "Which suites?",
                    "multi_select": true,
                    "options": ["unit", "integration"]
                }),
            )
            .await
            .unwrap();
        let approval = recorded.lock().unwrap().clone().unwrap();
        let payload: serde_json::Value =
            serde_json::from_str(approval.arguments_json.as_deref().unwrap()).unwrap();
        assert_eq!(payload["multi_select"], true);
    }

    #[tokio::test]
    async fn multi_select_requires_options() {
        let ctx = ctx_with_broker(AgentCommandApprovalStatus::Approved, None);
        let err = QuestionTool
            .execute(ctx, json!({ "question": "Pick", "multi_select": true }))
            .await
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("`multi_select` requires `options`"));
    }

    #[test]
    fn factory_gates_on_feature_flag() {
        assert_eq!(question_tools(&config::Config::default()).len(), 1);
        let mut cfg = config::Config::default();
        cfg.features.question = false;
        assert!(question_tools(&cfg).is_empty());
    }

    #[test]
    fn schema_has_short_description() {
        crate::test_support::assert_schema_has_short_description(&QuestionTool.schema());
    }
}
