//! Storage compaction for agent-run rows.
//!
//! `agent_run_steps` is run telemetry, not a transcript: the `messages` table
//! already persists every turn's authoritative content, reasoning, tool
//! arguments, and tool outputs. Writing the same bytes a second time made the
//! steps table roughly a second transcript per session (and the second-largest
//! table in long-lived databases). Every writer funnels through
//! [`compact_step_for_storage`] at persist time, so the stored shape is:
//!
//! - `llm_content` / `llm_reasoning`: a bounded head (nothing reads these back
//!   from the DB for behavior — swarm/consult summaries consume the in-memory
//!   trajectory; the head exists for debugging).
//! - tool-call `arguments`: structure preserved, individual string values
//!   elided past a small bound (full arguments live on the messages row).
//! - tool-result `output`: a bounded head sized above the flight-receipt
//!   compaction (4,000 chars), so receipt backfill from run rows keeps full
//!   fidelity.
//! - tool-result `data`: replaced with `{"storage_elided": <serialized size>}`
//!   past a bound — the fat payloads here are embedded trajectory JSONs whose
//!   digest is already in `output`.
//!
//! The v56 migration rewrote existing rows to the same shape; the string
//! markers here and in `55_to_56_step_storage_compaction.sql` must stay
//! textually identical so pre- and post-migration rows are indistinguishable.

use crate::{AgentRunRecord, AgentRunStepRecord};
use shared::types::{ToolCall, ToolResult};

/// Head kept for step `llm_content` / `llm_reasoning` / the run row's
/// `final_reasoning` (a duplicate of `messages.reasoning_content`).
pub const STEP_TEXT_HEAD_CHARS: usize = 2_000;
/// Head kept for a tool result's `output` — above the flight-receipt
/// compaction bound (4,000 chars) so backfilled receipts lose nothing.
pub const STEP_RESULT_OUTPUT_HEAD_CHARS: usize = 4_200;
/// Per-string bound inside serialized tool-call arguments.
pub const STEP_ARGUMENT_CHARS: usize = 400;
/// Serialized-size bound for a tool result's `data` payload.
pub const STEP_RESULT_DATA_CHARS: usize = 4_096;
/// Head kept for a flight verification's captured `output`.
pub const VERIFICATION_OUTPUT_HEAD_CHARS: usize = 4_000;
/// Elision suffix; keep in sync with `55_to_56_step_storage_compaction.sql`.
pub const ELISION_MARKER: &str = " …[storage-elided]";

/// Return the storage-compacted copy of a step. Pure — the caller's trajectory
/// keeps the full payloads; only the persisted row is bounded.
pub fn compact_step_for_storage(step: &AgentRunStepRecord) -> AgentRunStepRecord {
    let mut compacted = step.clone();
    if compacted.llm_content.chars().count() > STEP_TEXT_HEAD_CHARS {
        compacted.llm_content = elide_head(&compacted.llm_content, STEP_TEXT_HEAD_CHARS);
    }
    if let Some(reasoning) = compacted.llm_reasoning.as_ref() {
        if reasoning.chars().count() > STEP_TEXT_HEAD_CHARS {
            compacted.llm_reasoning = Some(elide_head(reasoning, STEP_TEXT_HEAD_CHARS));
        }
    }
    compacted.tool_calls = compacted.tool_calls.iter().map(compact_tool_call).collect();
    compacted.tool_results = compacted
        .tool_results
        .iter()
        .map(compact_tool_result)
        .collect();
    compacted
}

/// Compact the payload columns of a run row in place before persist.
/// `final_response` is deliberately untouched — consult digests and swarm
/// results feed it to models verbatim — while `final_reasoning` (duplicated on
/// the messages row) is bounded like the step reasoning columns.
pub(crate) fn compact_run_for_storage(run: &mut AgentRunRecord) {
    run.steps = run.steps.iter().map(compact_step_for_storage).collect();
    if let Some(reasoning) = run.final_reasoning.as_ref() {
        if reasoning.chars().count() > STEP_TEXT_HEAD_CHARS {
            run.final_reasoning = Some(elide_head(reasoning, STEP_TEXT_HEAD_CHARS));
        }
    }
}

fn compact_tool_call(call: &ToolCall) -> ToolCall {
    let mut compacted = call.clone();
    compacted.arguments = compact_json_strings(&call.arguments, STEP_ARGUMENT_CHARS);
    compacted
}

/// Storage-compacted copy of a single tool result — the same bounds the step
/// compaction applies, exposed for the transcript writer that persists one
/// result per messages row (oversized `data` payloads — embedded consult
/// trajectories — become `{"storage_elided": <size>}` markers).
pub fn compact_tool_result_for_storage(result: &ToolResult) -> ToolResult {
    compact_tool_result(result)
}

fn compact_tool_result(result: &ToolResult) -> ToolResult {
    let mut compacted = result.clone();
    if compacted.output.chars().count() > STEP_RESULT_OUTPUT_HEAD_CHARS {
        compacted.output = elide_head(&compacted.output, STEP_RESULT_OUTPUT_HEAD_CHARS);
    }
    if let Some(data) = compacted.data.as_ref() {
        let serialized = serde_json::to_string(data).unwrap_or_default();
        if serialized.len() > STEP_RESULT_DATA_CHARS {
            compacted.data = Some(serde_json::json!({
                "storage_elided": serialized.len(),
            }));
        }
    }
    compacted
}

/// Storage-compacted copy of a flight verification's captured output. Every
/// `FlightVerification` construction site funnels through this bound — the
/// probe measured verification outputs at 8% of receipt payload with polite
/// 4 KB outputs, and test-runner output in the wild is unbounded.
pub fn bound_verification_output(output: String) -> String {
    if output.chars().count() > VERIFICATION_OUTPUT_HEAD_CHARS {
        elide_head(&output, VERIFICATION_OUTPUT_HEAD_CHARS)
    } else {
        output
    }
}

fn elide_head(text: &str, head_chars: usize) -> String {
    let mut head: String = text.chars().take(head_chars).collect();
    head.push_str(ELISION_MARKER);
    head
}

fn compact_json_strings(value: &serde_json::Value, max_chars: usize) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) => {
            if text.chars().count() > max_chars {
                serde_json::Value::String(elide_head(text, max_chars))
            } else {
                value.clone()
            }
        }
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .map(|item| compact_json_strings(item, max_chars))
                .collect(),
        ),
        serde_json::Value::Object(fields) => serde_json::Value::Object(
            fields
                .iter()
                .map(|(key, item)| (key.clone(), compact_json_strings(item, max_chars)))
                .collect(),
        ),
        _ => value.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::types::Timestamp;

    fn step_with(content: &str, output: &str, arguments: serde_json::Value) -> AgentRunStepRecord {
        AgentRunStepRecord {
            iteration: 1,
            llm_content: content.to_string(),
            llm_reasoning: None,
            finish_reason: Some("tool_calls".to_string()),
            tool_calls: vec![ToolCall {
                id: "call-1".to_string(),
                name: "write".to_string(),
                arguments,
            }],
            tool_results: vec![ToolResult {
                tool_name: "write".to_string(),
                output: output.to_string(),
                error: None,
                data: None,
            }],
            started_at: Timestamp::UNIX_EPOCH,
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
        }
    }

    #[test]
    fn oversized_payloads_are_elided_with_structure_preserved() {
        let long_file = "x".repeat(50_000);
        let step = step_with(
            &"answer ".repeat(2_000),
            &long_file,
            serde_json::json!({ "path": "src/main.rs", "content": long_file }),
        );
        let compacted = compact_step_for_storage(&step);
        assert!(compacted.llm_content.chars().count() < 2_100);
        assert!(compacted.llm_content.ends_with(ELISION_MARKER));
        // Structure survives; only the long string value is elided.
        let arguments = &compacted.tool_calls[0].arguments;
        assert_eq!(arguments["path"], "src/main.rs");
        let content = arguments["content"].as_str().unwrap();
        assert!(content.starts_with("xxx"));
        assert!(content.ends_with(ELISION_MARKER));
        assert!(compacted.tool_results[0].output.ends_with(ELISION_MARKER));
        // The original trajectory is untouched.
        assert_eq!(step.tool_results[0].output.len(), 50_000);
    }

    #[test]
    fn oversized_result_data_is_replaced_with_a_size_marker() {
        let mut step = step_with("ok", "ok", serde_json::json!({}));
        step.tool_results[0].data = Some(serde_json::json!({ "trajectory": "y".repeat(20_000) }));
        let compacted = compact_step_for_storage(&step);
        let data = compacted.tool_results[0].data.as_ref().unwrap();
        assert!(data.get("storage_elided").is_some());
    }

    #[test]
    fn verification_output_is_elided_past_the_head() {
        let long = "x".repeat(VERIFICATION_OUTPUT_HEAD_CHARS + 500);
        let bounded = bound_verification_output(long);
        assert!(bounded.ends_with(ELISION_MARKER));
        assert_eq!(
            bounded.chars().count(),
            VERIFICATION_OUTPUT_HEAD_CHARS + ELISION_MARKER.chars().count()
        );

        // At or under the bound the output passes through untouched.
        let short = "test result: ok".to_string();
        assert_eq!(bound_verification_output(short.clone()), short);
    }

    #[test]
    fn bounded_payloads_pass_through_unchanged() {
        let step = step_with(
            "short answer",
            "short output",
            serde_json::json!({ "path": "a.rs" }),
        );
        let compacted = compact_step_for_storage(&step);
        assert_eq!(compacted.llm_content, "short answer");
        assert_eq!(compacted.tool_results[0].output, "short output");
        assert_eq!(
            compacted.tool_calls[0].arguments,
            step.tool_calls[0].arguments
        );
    }

    #[test]
    fn run_compaction_bounds_final_reasoning_but_not_final_response() {
        let mut run = AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: "run".to_string(),
            session_id: "session".to_string(),
            channel: "chat".to_string(),
            user_id: None,
            model: "m".to_string(),
            thread_id: "thread".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "completed".to_string(),
            started_at: Timestamp::UNIX_EPOCH,
            finished_at: None,
            final_response: Some("z".repeat(30_000)),
            final_reasoning: Some("r".repeat(30_000)),
            error: None,
            total_tool_calls: 0,
            steps: vec![step_with("c", "o", serde_json::json!({}))],
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: true,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: true,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
        };
        compact_run_for_storage(&mut run);
        assert_eq!(run.final_response.as_ref().unwrap().len(), 30_000);
        assert!(run
            .final_reasoning
            .as_ref()
            .unwrap()
            .ends_with(ELISION_MARKER));
        assert!(run.steps[0].llm_content == "c");
    }
}
