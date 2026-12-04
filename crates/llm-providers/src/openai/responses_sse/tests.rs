//! Wire-shape tests for the Responses SSE translator.
//!
//! Every fixture here is a synthetic event stream written from the documented
//! event schemas. That is deliberate: nothing in this suite needs a live
//! account, and a fixture is what lets a change to the translation be reviewed
//! by reading the expected event sequence.

use super::*;
use serde_json::json;

fn line(event: Value) -> String {
    format!("data: {event}")
}

/// Run an event sequence, returning every chunk the translator produced.
fn run(events: Vec<Value>) -> Vec<Result<ChatChunk>> {
    let mut state = ResponsesEventState::default();
    let mut chunks = Vec::new();
    for event in events {
        if let Some(chunk) = parse_responses_data_line(&line(event), &mut state) {
            chunks.push(chunk);
        }
    }
    if let Some(terminal) = state.finish() {
        chunks.push(terminal);
    }
    chunks
}

fn text_of(chunks: &[Result<ChatChunk>]) -> String {
    chunks
        .iter()
        .filter_map(|chunk| chunk.as_ref().ok())
        .filter_map(|chunk| chunk.delta.content.as_deref())
        .collect()
}

fn reasoning_of(chunks: &[Result<ChatChunk>]) -> String {
    chunks
        .iter()
        .filter_map(|chunk| chunk.as_ref().ok())
        .filter_map(|chunk| chunk.delta.reasoning_content.as_deref())
        .collect()
}

fn last_ok(chunks: &[Result<ChatChunk>]) -> &ChatChunk {
    chunks
        .iter()
        .rev()
        .find_map(|chunk| chunk.as_ref().ok())
        .expect("a chunk should have been produced")
}

#[test]
fn text_deltas_assemble_and_lifecycle_events_carry_no_output() {
    let chunks = run(vec![
        json!({"type": "response.created", "response": {"id": "resp_1"}}),
        json!({"type": "response.in_progress"}),
        json!({"type": "response.output_item.added", "output_index": 0,
               "item": {"type": "message", "id": "msg_1", "role": "assistant", "content": []}}),
        json!({"type": "response.content_part.added", "output_index": 0, "content_index": 0,
               "part": {"type": "output_text", "text": ""}}),
        json!({"type": "response.output_text.delta", "output_index": 0, "delta": "Hello"}),
        json!({"type": "response.output_text.delta", "output_index": 0, "delta": ", world"}),
        json!({"type": "response.output_text.done", "output_index": 0, "text": "Hello, world"}),
        json!({"type": "response.completed", "response": {"id": "resp_1",
               "usage": {"input_tokens": 10, "output_tokens": 3, "total_tokens": 13}}}),
    ]);

    assert_eq!(text_of(&chunks), "Hello, world");

    // A lifecycle event must not look like model output: it is what
    // `serialize` and the timing layer use to decide whether generation has
    // started, and counting `response.created` as output would report the
    // time-to-first-token as a connect latency.
    let mut state = ResponsesEventState::default();
    for event in [
        json!({"type": "response.created"}),
        json!({"type": "response.in_progress"}),
        json!({"type": "response.output_text.done", "text": "x"}),
    ] {
        let rendered = event.to_string();
        let chunk = parse_responses_data_line(&line(event), &mut state);
        assert!(
            chunk.is_none(),
            "lifecycle event produced a chunk: {rendered}"
        );
    }

    let terminal = last_ok(&chunks);
    assert_eq!(terminal.finish_reason.as_deref(), Some("stop"));
    // The completed event must not repeat the text: the deltas already carried
    // it, and re-emitting it would double the answer.
    assert!(terminal.delta.content.is_none());
}

#[test]
fn the_terminal_chunk_carries_the_provider_usage_verbatim() {
    let chunks = run(vec![json!({
        "type": "response.completed",
        "response": {
            "id": "resp_1",
            "usage": {
                "input_tokens": 1200,
                "output_tokens": 300,
                "total_tokens": 1500,
                "output_tokens_details": {"reasoning_tokens": 128},
                "input_tokens_details": {"cached_tokens": 1024, "cache_write_tokens": 64}
            }
        }
    })]);

    let usage = &last_ok(&chunks).usage;
    assert_eq!(usage.prompt_tokens, 1200);
    assert_eq!(usage.completion_tokens, 300);
    assert_eq!(usage.total_tokens, 1500);
    assert_eq!(usage.reasoning_tokens, Some(128));
    // The Responses wire nests the cache breakdown under `input_tokens_details`.
    // Missing it would mean the run reports "provider sent no breakdown" while
    // the provider did — the one failure mode that silently loses a real number.
    assert_eq!(usage.cached_input_tokens, Some(1024));
    assert_eq!(usage.cache_write_tokens, Some(64));
    assert!(usage.cache_breakdown_reported());
    assert_eq!(usage.raw_usage.as_ref().unwrap()["input_tokens"], 1200);
}

#[test]
fn reasoning_summary_deltas_land_in_the_reasoning_channel() {
    let chunks = run(vec![
        json!({"type": "response.reasoning_summary_part.added",
               "item_id": "rs_1", "output_index": 0, "summary_index": 0,
               "part": {"type": "summary_text", "text": ""}}),
        json!({"type": "response.reasoning_summary_text.delta", "delta": "Considering "}),
        json!({"type": "response.reasoning_summary_text.delta", "delta": "the options."}),
        json!({"type": "response.output_text.delta", "delta": "Answer."}),
        json!({"type": "response.completed", "response": {"usage": {"input_tokens": 5}}}),
    ]);

    assert_eq!(reasoning_of(&chunks), "Considering the options.");
    assert_eq!(text_of(&chunks), "Answer.");
    // A reasoning delta is real output: it starts the generation clock and must
    // reset the silence watchdog.
    assert!(chunks
        .iter()
        .filter_map(|chunk| chunk.as_ref().ok())
        .any(|chunk| chunk.delta.reasoning_content.is_some() && chunk.carries_output()));
}

#[test]
fn raw_reasoning_text_uses_the_same_channel_as_a_summary() {
    // Which flavour arrives is the provider's choice; there is one reasoning
    // channel, so neither can be silently dropped.
    let chunks = run(vec![
        json!({"type": "response.reasoning_text.delta", "delta": "raw thought"}),
        json!({"type": "response.completed", "response": {}}),
    ]);
    assert_eq!(reasoning_of(&chunks), "raw thought");
}

#[test]
fn a_refusal_is_visible_rather_than_an_empty_answer() {
    let chunks = run(vec![
        json!({"type": "response.refusal.delta", "delta": "I cannot help with that."}),
        json!({"type": "response.completed", "response": {}}),
    ]);
    assert_eq!(text_of(&chunks), "I cannot help with that.");
}

#[test]
fn a_tool_call_is_exposed_only_once_its_arguments_are_whole() {
    let mut state = ResponsesEventState::default();
    for event in [
        json!({"type": "response.output_item.added", "output_index": 0,
               "item": {"type": "function_call", "id": "fc_1", "call_id": "call_abc",
                        "name": "read_file", "arguments": ""}}),
        // Fragments: feeding either to the loop would be an invalid call.
        json!({"type": "response.function_call_arguments.delta", "output_index": 0,
               "delta": "{\"pa"}),
        json!({"type": "response.function_call_arguments.delta", "output_index": 0,
               "delta": "th\":\"README.md\"}"}),
    ] {
        assert!(
            parse_responses_data_line(&line(event), &mut state).is_none(),
            "an in-flight call produced a chunk"
        );
    }

    let chunk = parse_responses_data_line(
        &line(
            json!({"type": "response.output_item.done", "output_index": 0,
               "item": {"type": "function_call", "id": "fc_1", "call_id": "call_abc",
                        "name": "read_file", "arguments": "{\"path\":\"README.md\"}"}}),
        ),
        &mut state,
    )
    .expect("the completed call should produce a chunk")
    .expect("the completed call should be Ok");

    let calls = chunk.tool_calls.expect("the chunk should carry the call");
    assert_eq!(calls.len(), 1);
    // `call_id` is what a `function_call_output` item addresses, so it must be
    // the id the loop carries, not the item id.
    assert_eq!(calls[0].id, "call_abc");
    assert_eq!(calls[0].name, "read_file");
    assert_eq!(calls[0].arguments["path"], "README.md");
}

#[test]
fn a_completed_turn_with_a_tool_call_names_the_tool_calls_finish_reason() {
    let chunks = run(vec![
        json!({"type": "response.output_item.done", "output_index": 0,
               "item": {"type": "function_call", "id": "fc_1", "call_id": "call_abc",
                        "name": "read_file", "arguments": "{\"path\":\"a\"}"}}),
        json!({"type": "response.completed", "response": {"usage": {"input_tokens": 7}}}),
    ]);
    let terminal = last_ok(&chunks);
    assert_eq!(terminal.finish_reason.as_deref(), Some("tool_calls"));
}

#[test]
fn a_call_whose_done_event_never_arrives_is_still_surfaced() {
    // A requested action must not be dropped because the stream ended early;
    // the loop would otherwise end the turn as if the model asked for nothing.
    let chunks = run(vec![
        json!({"type": "response.output_item.added", "output_index": 0,
               "item": {"type": "function_call", "id": "fc_1", "call_id": "call_abc",
                        "name": "read_file", "arguments": ""}}),
        json!({"type": "response.function_call_arguments.delta", "output_index": 0,
               "delta": "{\"path\":\"a\"}"}),
        json!({"type": "response.completed", "response": {}}),
    ]);
    let terminal = last_ok(&chunks);
    assert_eq!(terminal.finish_reason.as_deref(), Some("tool_calls"));
    let calls = terminal
        .tool_calls
        .as_ref()
        .expect("the call should be carried");
    assert_eq!(calls[0].id, "call_abc");
    assert_eq!(calls[0].arguments["path"], "a");
}

#[test]
fn several_calls_are_tracked_by_output_index_not_by_arrival_order() {
    let chunks = run(vec![
        json!({"type": "response.output_item.added", "output_index": 1,
               "item": {"type": "function_call", "id": "fc_b", "call_id": "call_b",
                        "name": "grep", "arguments": "{\"q\":\"b\"}"}}),
        json!({"type": "response.output_item.added", "output_index": 0,
               "item": {"type": "function_call", "id": "fc_a", "call_id": "call_a",
                        "name": "read", "arguments": "{\"p\":\"a\"}"}}),
        json!({"type": "response.output_item.done", "output_index": 1,
               "item": {"type": "function_call", "id": "fc_b", "call_id": "call_b",
                        "name": "grep", "arguments": "{\"q\":\"b\"}"}}),
        json!({"type": "response.output_item.done", "output_index": 0,
               "item": {"type": "function_call", "id": "fc_a", "call_id": "call_a",
                        "name": "read", "arguments": "{\"p\":\"a\"}"}}),
        json!({"type": "response.completed", "response": {}}),
    ]);
    let names: Vec<&str> = chunks
        .iter()
        .filter_map(|chunk| chunk.as_ref().ok())
        .filter_map(|chunk| chunk.tool_calls.as_ref())
        .flatten()
        .map(|call| call.name.as_str())
        .collect();
    assert_eq!(names, vec!["grep", "read"]);
}

#[test]
fn a_no_argument_call_is_not_an_error() {
    let chunks = run(vec![
        json!({"type": "response.output_item.added", "output_index": 0,
               "item": {"type": "function_call", "id": "fc_1", "call_id": "call_1",
                        "name": "list_todos", "arguments": ""}}),
        json!({"type": "response.output_item.done", "output_index": 0,
               "item": {"type": "function_call", "id": "fc_1", "call_id": "call_1",
                        "name": "list_todos", "arguments": ""}}),
        json!({"type": "response.completed", "response": {}}),
    ]);
    // The call is exposed on its `done` event; the terminal chunk then names
    // the finish reason without repeating it, which is what keeps the loop from
    // executing the same call twice.
    let call = chunks
        .iter()
        .filter_map(|chunk| chunk.as_ref().ok())
        .filter_map(|chunk| chunk.tool_calls.as_ref())
        .flatten()
        .next()
        .expect("the call should be carried");
    assert_eq!(call.arguments, json!({}));
    assert_eq!(
        last_ok(&chunks).finish_reason.as_deref(),
        Some("tool_calls")
    );
}

#[test]
fn malformed_tool_arguments_fail_the_stream_instead_of_degrading_to_prose() {
    let chunks = run(vec![
        json!({"type": "response.output_item.added", "output_index": 0,
               "item": {"type": "function_call", "id": "fc_1", "call_id": "call_1",
                        "name": "read_file", "arguments": ""}}),
        json!({"type": "response.function_call_arguments.delta", "output_index": 0,
               "delta": "{\"path\": "}),
        json!({"type": "response.output_item.done", "output_index": 0,
               "item": {"type": "function_call", "id": "fc_1", "call_id": "call_1",
                        "name": "read_file", "arguments": "{\"path\": "}}),
    ]);
    let error = chunks
        .iter()
        .filter_map(|chunk| chunk.as_ref().err())
        .next()
        .expect("a truncated call must fail the stream");
    assert!(
        error.to_string().contains("tool arguments"),
        "unexpected error: {error}"
    );
}

#[test]
fn response_failed_names_the_code_and_param() {
    let chunks = run(vec![json!({
        "type": "response.failed",
        "response": {
            "id": "resp_9",
            "error": {
                "code": "subscription_sharing_usage_limit_exceeded",
                "param": "model",
                "message": "plan usage limit reached"
            }
        }
    })]);
    let error = chunks
        .last()
        .unwrap()
        .as_ref()
        .expect_err("a failed response is a failure");
    let message = error.to_string();
    // The code is what an operator (and the recovery guidance) keys on, so it
    // must survive into the error text.
    assert!(
        message.contains("subscription_sharing_usage_limit_exceeded"),
        "{message}"
    );
    assert!(message.contains("on 'model'"), "{message}");
    assert!(message.contains("resp_9"), "{message}");
}

#[test]
fn response_incomplete_is_reported_as_truncation_not_as_a_clean_stop() {
    let chunks = run(vec![json!({
        "type": "response.incomplete",
        "response": {"id": "resp_2", "incomplete_details": {"reason": "max_output_tokens"}}
    })]);
    let error = chunks
        .last()
        .unwrap()
        .as_ref()
        .expect_err("an incomplete response must not read as complete");
    assert!(error.to_string().contains("max_output_tokens"), "{error}");
}

#[test]
fn a_stream_that_ends_without_completion_is_a_failure() {
    // `response.output_text.delta` then nothing: the bytes stopped. Treating
    // this as a finished answer is how a truncated turn gets scored as a pass.
    let chunks = run(vec![
        json!({"type": "response.output_text.delta", "delta": "half an ans"}),
    ]);
    let error = chunks
        .last()
        .expect("the text delta plus the terminal failure")
        .as_ref()
        .expect_err("an uncompleted stream is a failure");
    assert!(error.to_string().contains("response.completed"), "{error}");
}

#[test]
fn a_completed_stream_finishes_cleanly() {
    let mut state = ResponsesEventState::default();
    let chunk = parse_responses_data_line(
        &line(json!({"type": "response.completed", "response": {}})),
        &mut state,
    )
    .unwrap()
    .unwrap();
    assert_eq!(chunk.finish_reason.as_deref(), Some("stop"));
    assert!(state.finish().is_none());
}

#[test]
fn a_top_level_error_event_is_a_failure() {
    let chunks = run(vec![json!({
        "type": "error",
        "code": "server_error",
        "message": "upstream exploded"
    })]);
    let error = chunks
        .last()
        .unwrap()
        .as_ref()
        .expect_err("an error event is a failure");
    assert!(error.to_string().contains("server_error"), "{error}");
}

#[test]
fn a_top_level_usage_cap_error_names_the_operators_options() {
    let chunks = run(vec![json!({
        "type": "error",
        "code": "subscription_sharing_usage_limit_exceeded",
        "message": "The ChatGPT user has reached their Subscription Sharing usage limit. Ask the user to try again after their usage limit resets or use an API key instead."
    })]);
    let error = chunks
        .last()
        .unwrap()
        .as_ref()
        .expect_err("an error event is a failure");
    let message = error.to_string();
    // The bare provider sentence leaves "try again after the reset" as the
    // only visible option; the suffix must name both real ones.
    assert!(message.contains("usage cap reached"), "{message}");
    assert!(message.contains("API-key profile"), "{message}");
    // Other error codes must not inherit the cap guidance.
    let other = run(vec![json!({
        "type": "error",
        "code": "server_error",
        "message": "upstream exploded"
    })]);
    let other = other
        .last()
        .unwrap()
        .as_ref()
        .expect_err("an error event is a failure");
    assert!(!other.to_string().contains("usage cap"), "{other}");
}

#[test]
fn unknown_event_types_and_non_data_lines_are_ignored() {
    let mut state = ResponsesEventState::default();
    for raw in [
        "",
        ": keep-alive comment",
        "event: response.created",
        "id: 42",
        "data: [DONE]",
        "data: ",
        "data: not-json",
        // A type this translator does not know must not break a run.
        "data: {\"type\":\"response.some_future_event\",\"x\":1}",
    ] {
        assert!(
            parse_responses_data_line(raw, &mut state).is_none(),
            "line produced a chunk: {raw:?}"
        );
    }
    // And the stream can still complete afterwards.
    assert!(parse_responses_data_line(
        &line(json!({"type": "response.completed", "response": {"usage": {"input_tokens": 1}}})),
        &mut state
    )
    .is_some());
}

#[test]
fn an_empty_delta_produces_no_chunk() {
    let mut state = ResponsesEventState::default();
    assert!(parse_responses_data_line(
        &line(json!({"type": "response.output_text.delta", "delta": ""})),
        &mut state
    )
    .is_none());
}

#[test]
fn usage_absent_on_a_completed_response_reads_as_unreported_not_zero() {
    // A completed response with no usage object must leave the counts
    // unreported. Reporting a measured zero would corrupt every aggregate that
    // sums these rows.
    let chunks = run(vec![
        json!({"type": "response.completed", "response": {"id": "resp_3"}}),
    ]);
    let usage = &last_ok(&chunks).usage;
    assert_eq!(usage.total_tokens_source, TokenCountSource::Unknown);
    assert!(usage.reasoning_tokens.is_none());
    assert!(!usage.cache_breakdown_reported());
}

#[test]
fn a_genuine_zero_reasoning_count_is_kept_distinct_from_unreported() {
    let chunks = run(vec![json!({
        "type": "response.completed",
        "response": {"usage": {"input_tokens": 10, "output_tokens": 5, "total_tokens": 15,
                               "output_tokens_details": {"reasoning_tokens": 0}}}
    })]);
    // Reported-as-zero and not-reported must not collapse into the same value.
    assert_eq!(last_ok(&chunks).usage.reasoning_tokens, Some(0));
}

/// A raw Responses byte stream, end to end through the shared SSE engine.
///
/// This is the integration the line-level tests cannot cover: frame splitting,
/// the `event:` framing lines the wire emits alongside `data:`, and the engine
/// handing each line to the Responses translator.
#[tokio::test]
async fn a_responses_byte_stream_becomes_the_chunk_stream_the_loop_consumes() {
    use futures::StreamExt as _;

    const FRAMES: &str = concat!(
        "event: response.created\n",
        "data: {\"type\":\"response.created\"}\n",
        "\n",
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":",
        "{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_abc\",",
        "\"name\":\"read_file\",\"arguments\":\"\"}}\n",
        "\n",
        "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,",
        "\"delta\":\"{\\\"path\\\":\"}\n",
        "\n",
        "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,",
        "\"delta\":\"\\\"a\\\"}\"}\n",
        "\n",
        "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":",
        "{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_abc\",",
        "\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a\\\"}\"}}\n",
        "\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"done\"}\n",
        "\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":",
        "{\"input_tokens\":9,\"output_tokens\":2,\"total_tokens\":11}}}\n",
        "\n",
    );

    let bytes = futures::stream::iter(vec![Ok::<_, String>(bytes::Bytes::from_static(
        FRAMES.as_bytes(),
    ))]);
    let chunks: Vec<_> = parse_responses_chunk_stream(bytes)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .map(|chunk| chunk.expect("the fixture stream should not fail"))
        .collect();

    assert_eq!(chunks.len(), 3, "chunks were {chunks:#?}");

    // The argument fragments were reassembled before the call was exposed.
    let call = &chunks[0]
        .tool_calls
        .as_ref()
        .expect("the call should be carried")[0];
    assert_eq!(call.id, "call_abc");
    assert_eq!(call.arguments["path"], "a");

    assert_eq!(chunks[1].delta.content.as_deref(), Some("done"));
    assert_eq!(chunks[2].finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(chunks[2].usage.prompt_tokens, 9);
    assert_eq!(chunks[2].usage.total_tokens, 11);
}

/// The engine's terminal path runs once. A byte stream that reports end and is
/// polled again must not repeat the terminal chunk.
#[tokio::test]
async fn a_completed_responses_stream_does_not_repeat_its_terminal_chunk() {
    use futures::StreamExt as _;

    const FRAMES: &str = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n",
        "\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":",
        "{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n",
        "\n",
    );
    let bytes = futures::stream::iter(vec![Ok::<_, String>(bytes::Bytes::from_static(
        FRAMES.as_bytes(),
    ))]);
    let chunks: Vec<_> = parse_responses_chunk_stream(bytes)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .map(|chunk| chunk.expect("the fixture stream should not fail"))
        .collect();

    let terminal_count = chunks
        .iter()
        .filter(|chunk| chunk.finish_reason.is_some())
        .count();
    assert_eq!(terminal_count, 1, "chunks were {chunks:#?}");
}

/// A Responses stream that stops mid-answer fails rather than passing the
/// partial text off as a complete turn.
#[tokio::test]
async fn a_truncated_responses_byte_stream_fails_the_stream() {
    use futures::StreamExt as _;

    const FRAMES: &str = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"half\"}\n",
        "\n",
    );
    let bytes = futures::stream::iter(vec![Ok::<_, String>(bytes::Bytes::from_static(
        FRAMES.as_bytes(),
    ))]);
    let results: Vec<_> = parse_responses_chunk_stream(bytes).collect().await;

    let error = results
        .last()
        .expect("the text delta plus the failure")
        .as_ref()
        .expect_err("an unterminated stream must fail");
    assert!(error.to_string().contains("response.completed"), "{error}");
}
