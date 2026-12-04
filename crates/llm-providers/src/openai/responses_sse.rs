//! Responses-wire SSE translation.
//!
//! The Responses endpoint streams *semantic* events — `response.created`,
//! `response.output_item.added`, `response.output_text.delta`, … — rather than
//! the Chat Completions wire's uniform `choices[].delta` envelope. This module
//! turns those events back into the same [`ChatChunk`] stream every other
//! provider produces, so the loop, the stall watchdog, the heartbeat schedule,
//! the runaway guard and the stream-phase timing all apply unchanged.
//!
//! Two properties are load-bearing:
//!
//! - **Success is `response.completed` and nothing else.** `response.failed`
//!   can arrive *after* text has streamed, and a stream that simply ends has
//!   not succeeded. Both are surfaced as terminal errors rather than as a short
//!   answer, so a truncated turn can never be scored or presented as complete.
//! - **A tool call is only exposed once its arguments are whole.** Fragments
//!   arrive as `response.function_call_arguments.delta`; an unparseable result
//!   fails the stream (which the runner retries) instead of degrading into
//!   prose, matching the Chat Completions path.
//!
//! Reasoning text is routed to `reasoning_content`, the one reasoning channel
//! the provider layer has. Which flavour a provider sends — a summary, or raw
//! thinking — is a property of the provider, exactly as it already is for
//! DeepSeek's `reasoning_content` and OpenRouter's `reasoning` alias; the
//! ChatGPT route sends summaries, and the UI names them as such.

use super::*;

/// In-flight function call, keyed by the event's `output_index`.
#[derive(Debug, Default, Clone)]
pub(crate) struct PendingCall {
    call_id: Option<String>,
    item_id: Option<String>,
    name: Option<String>,
    arguments: String,
}

/// Cross-event state for one Responses stream.
#[derive(Debug, Default)]
pub(crate) struct ResponsesEventState {
    calls: BTreeMap<usize, PendingCall>,
    /// Set by `response.completed`, `response.failed` or `response.incomplete`.
    terminal_seen: bool,
    /// Whether any tool call was exposed, so the terminal chunk can name
    /// `tool_calls` as the finish reason instead of `stop`.
    emitted_calls: bool,
}

impl ResponsesEventState {
    /// Terminal chunk once the byte stream ends.
    ///
    /// A stream that ends without a terminal event has not succeeded: the
    /// documentation's rule is that inference counts as successful only after
    /// `response.completed`, so an interrupted stream is reported rather than
    /// being allowed to look like a finished answer.
    pub(crate) fn finish(&mut self) -> Option<Result<ChatChunk>> {
        if self.terminal_seen {
            return None;
        }
        self.terminal_seen = true;
        Some(Err(Error::Llm(
            "The Responses stream ended without response.completed — treating the turn \
             as failed rather than as a complete answer"
                .to_string(),
        )))
    }
}

/// Translate one SSE line of a Responses stream.
///
/// Returns `None` for lines that carry no chunk: blank lines, keep-alives,
/// `event:` framing lines, lifecycle events that carry no output, and content
/// lifecycle events whose payload arrives via their own delta events.
pub(crate) fn parse_responses_data_line(
    line: &str,
    state: &mut ResponsesEventState,
) -> Option<Result<ChatChunk>> {
    let data = line.strip_prefix("data: ")?;
    let data = data.trim();
    if data.is_empty() || data == "[DONE]" {
        return None;
    }
    let event: Value = match serde_json::from_str(data) {
        Ok(event) => event,
        // A stray keep-alive comment or a partial frame must not kill the
        // stream; the terminal-state rule above is what guards correctness.
        Err(_) => return None,
    };

    match event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "response.output_text.delta" | "response.refusal.delta" => {
            // A refusal is visible model output: emitting it as content shows
            // the operator what the model said instead of an empty answer.
            delta_text(&event).map(|text| Ok(content_chunk(text)))
        }
        // Reasoning text, under whichever of the two event families the model
        // emits. Both land in the one reasoning channel.
        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
            delta_text(&event).map(|text| Ok(reasoning_chunk(text)))
        }
        "response.output_item.added" => {
            state.record_added_item(&event);
            None
        }
        "response.function_call_arguments.delta" => {
            if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                state
                    .calls
                    .entry(output_index(&event))
                    .or_default()
                    .arguments
                    .push_str(delta);
            }
            None
        }
        // The `done` event carries the whole argument string, so it replaces
        // whatever was accumulated from fragments.
        "response.function_call_arguments.done" => {
            if let Some(arguments) = event.get("arguments").and_then(Value::as_str) {
                state
                    .calls
                    .entry(output_index(&event))
                    .or_default()
                    .arguments = arguments.to_string();
            }
            None
        }
        "response.output_item.done" => match state.take_completed_call(&event) {
            Some(Ok(call)) => Some(Ok(completed_chunk(vec![call]))),
            Some(Err(error)) => Some(Err(error)),
            None => None,
        },
        "response.completed" => Some(state.complete(&event)),
        "response.failed" => {
            state.terminal_seen = true;
            Some(Err(failed_error(&event)))
        }
        "response.incomplete" => {
            state.terminal_seen = true;
            Some(Err(incomplete_error(&event)))
        }
        "error" => {
            state.terminal_seen = true;
            Some(Err(stream_error(&event)))
        }
        // Lifecycle and content-part events carry no text of their own
        // (`response.created`, `response.in_progress`, `response.content_part.*`,
        // `response.output_text.done`, …), and an unrecognized type is ignored
        // so a wire that grows an event does not break a run.
        _ => None,
    }
}

impl ResponsesEventState {
    fn record_added_item(&mut self, event: &Value) {
        let Some(item) = event.get("item") else {
            return;
        };
        if item.get("type").and_then(Value::as_str) != Some("function_call") {
            return;
        }
        let index = output_index(event);
        let entry = self.calls.entry(index).or_default();
        entry.call_id = item
            .get("call_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| entry.call_id.take());
        entry.item_id = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| entry.item_id.take());
        entry.name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| entry.name.take());
        // Some wires seed arguments on the `added` event; keep them when the
        // delta stream does not repeat them.
        if let Some(seed) = item.get("arguments").and_then(Value::as_str) {
            if !seed.is_empty() && entry.arguments.is_empty() {
                entry.arguments.push_str(seed);
            }
        }
    }

    /// Build the tool call for a `response.output_item.done` event, falling
    /// back to the item body when no `added` event was seen.
    fn take_completed_call(&mut self, event: &Value) -> Option<Result<ToolCall>> {
        let index = output_index(event);
        let item = event.get("item");
        if let Some(item) = item {
            if item.get("type").and_then(Value::as_str) != Some("function_call") {
                return None;
            }
        } else if !self.calls.contains_key(&index) {
            return None;
        }

        let mut pending = self.calls.remove(&index).unwrap_or_default();
        if let Some(item) = item {
            if pending.call_id.is_none() {
                pending.call_id = item
                    .get("call_id")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            if pending.item_id.is_none() {
                pending.item_id = item.get("id").and_then(Value::as_str).map(str::to_string);
            }
            if pending.name.is_none() {
                pending.name = item.get("name").and_then(Value::as_str).map(str::to_string);
            }
            if pending.arguments.is_empty() {
                if let Some(arguments) = item.get("arguments").and_then(Value::as_str) {
                    pending.arguments.push_str(arguments);
                }
            }
        }

        match build_call(index, pending) {
            Ok(Some(call)) => {
                self.emitted_calls = true;
                Some(Ok(call))
            }
            Ok(None) => None,
            // Arguments that never formed JSON fail the stream rather than
            // being dropped: a call the loop cannot address is worse than a
            // retry, and degrading to prose would hide a requested action.
            Err(error) => Some(Err(error)),
        }
    }

    fn complete(&mut self, event: &Value) -> Result<ChatChunk> {
        self.terminal_seen = true;
        let response = event.get("response");
        let usage = response
            .and_then(|response| response.get("usage"))
            .map(parse_responses_usage)
            .unwrap_or_default();

        // Defensive: a call whose `output_item.done` never arrived is still
        // surfaced, so a requested action is not silently dropped.
        let mut calls: Vec<ToolCall> = Vec::new();
        let leftover: Vec<usize> = self.calls.keys().copied().collect();
        for index in leftover {
            let pending = self.calls.remove(&index).unwrap_or_default();
            if let Some(call) = build_call(index, pending)? {
                calls.push(call);
            }
        }
        if !calls.is_empty() {
            self.emitted_calls = true;
        }

        let finish_reason = if self.emitted_calls {
            "tool_calls"
        } else {
            "stop"
        };
        Ok(terminal_chunk(finish_reason, usage, calls))
    }
}

/// Turn a pending call into a [`ToolCall`].
///
/// `Ok(None)` means the event described something that was not a usable call
/// (no name, or no identity to address it by); `Err` means the arguments never
/// formed JSON, which the caller surfaces as a failed stream.
fn build_call(index: usize, pending: PendingCall) -> Result<Option<ToolCall>> {
    let Some(name) = pending.name.filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    let id = pending
        .call_id
        .filter(|id| !id.is_empty())
        .or_else(|| pending.item_id.filter(|id| !id.is_empty()))
        // A call with no provider id is still addressable; the loop keys tool
        // results on the id it was given, and a missing one would strand them.
        .unwrap_or_else(|| format!("call_{index}"));

    let raw = pending.arguments.trim();
    let arguments = if raw.is_empty() {
        // A no-argument call is legitimate and must not read as malformed.
        Value::Object(Default::default())
    } else {
        parse_arguments_value(Some(&Value::String(raw.to_string())))?
    };

    Ok(Some(ToolCall {
        id,
        name,
        arguments,
    }))
}

fn output_index(event: &Value) -> usize {
    event
        .get("output_index")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize
}

/// The `delta` string of an event, when it carries text.
///
/// An empty delta produces no chunk: a chunk with a `None` payload is noise
/// that every consumer would have to filter, and it would make an empty event
/// look like generation progress.
fn delta_text(event: &Value) -> Option<&str> {
    event
        .get("delta")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn content_chunk(text: &str) -> ChatChunk {
    ChatChunk {
        delta: ChatDelta {
            content: Some(text.to_string()),
            tool_calls: None,
            role: None,
            reasoning_content: None,
        },
        finish_reason: None,
        tool_calls: None,
        reasoning_content: None,
        usage: TokenUsage::default(),
    }
}

fn reasoning_chunk(text: &str) -> ChatChunk {
    ChatChunk {
        delta: ChatDelta {
            content: None,
            tool_calls: None,
            role: None,
            reasoning_content: Some(text.to_string()),
        },
        finish_reason: None,
        tool_calls: None,
        reasoning_content: Some(text.to_string()),
        usage: TokenUsage::default(),
    }
}

fn completed_chunk(calls: Vec<ToolCall>) -> ChatChunk {
    ChatChunk {
        delta: ChatDelta {
            content: None,
            tool_calls: Some(calls.clone()),
            role: Some("assistant".to_string()),
            reasoning_content: None,
        },
        finish_reason: None,
        tool_calls: Some(calls),
        reasoning_content: None,
        usage: TokenUsage::default(),
    }
}

fn terminal_chunk(finish_reason: &str, usage: TokenUsage, calls: Vec<ToolCall>) -> ChatChunk {
    let calls = (!calls.is_empty()).then_some(calls);
    ChatChunk {
        delta: ChatDelta {
            content: None,
            tool_calls: calls.clone(),
            role: Some("assistant".to_string()),
            reasoning_content: None,
        },
        finish_reason: Some(finish_reason.to_string()),
        tool_calls: calls,
        reasoning_content: None,
        usage,
    }
}

/// The provider's error object, flattened for a message that names the cause.
fn error_fields(response: Option<&Value>) -> (Option<String>, Option<String>, Option<String>) {
    let error = response.and_then(|response| response.get("error"));
    let code = error
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let param = error
        .and_then(|error| error.get("param"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let message = error
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(str::to_string);
    (code, param, message)
}

fn response_id(response: Option<&Value>) -> Option<String> {
    response
        .and_then(|response| response.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn failed_error(event: &Value) -> Error {
    let response = event.get("response");
    let (code, param, message) = error_fields(response);
    Error::Llm(format!(
        "ChatGPT Responses request failed{}{}{}{} — the plan's usage limits and \
         eligibility are reported through this error's code",
        code.as_deref()
            .map(|code| format!(" [{code}]"))
            .unwrap_or_default(),
        param
            .as_deref()
            .map(|param| format!(" on '{param}'"))
            .unwrap_or_default(),
        message
            .as_deref()
            .map(|message| format!(": {message}"))
            .unwrap_or_default(),
        response_id(response)
            .map(|id| format!(" (response {id})"))
            .unwrap_or_default(),
    ))
}

fn incomplete_error(event: &Value) -> Error {
    let response = event.get("response");
    let reason = response
        .and_then(|response| response.get("incomplete_details"))
        .and_then(|details| details.get("reason"))
        .and_then(Value::as_str)
        .unwrap_or("unspecified");
    Error::Llm(format!(
        "ChatGPT Responses request ended incomplete ({reason}){} — the answer is \
         truncated, not complete",
        response_id(response)
            .map(|id| format!(" (response {id})"))
            .unwrap_or_default(),
    ))
}

fn stream_error(event: &Value) -> Error {
    // A top-level `error` event carries its fields directly; a nested error
    // object is accepted too, so both shapes are diagnosed the same way.
    let error = event.get("error").unwrap_or(event);
    let code = error.get("code").and_then(Value::as_str);
    let param = error.get("param").and_then(Value::as_str);
    let message = error.get("message").and_then(Value::as_str);
    let mut rendered = format!(
        "ChatGPT Responses stream reported an error{}{}{}",
        code.map(|code| format!(" [{code}]")).unwrap_or_default(),
        param
            .map(|param| format!(" on '{param}'"))
            .unwrap_or_default(),
        message
            .map(|message| format!(": {message}"))
            .unwrap_or_default(),
    );
    // The usage cap's own body already says "try again after their usage
    // limit resets" — name the operator's actual options instead of leaving
    // a bare provider sentence as the run's epitaph.
    if super::retry::is_chatgpt_usage_limit(&rendered) {
        rendered.push_str(
            " — ChatGPT-plan usage cap reached: the window resets on the \
             provider's clock and no retry can outlive it; wait for the \
             reset or send with an API-key profile.",
        );
    }
    Error::Llm(rendered)
}

/// Turn a Responses byte stream into the chunk stream the loop consumes.
///
/// Shares the SSE engine with the Chat Completions path, supplying the
/// Responses event translator instead of the delta-envelope one.
pub(crate) fn parse_responses_chunk_stream<S, E>(
    byte_stream: S,
) -> impl Stream<Item = Result<ChatChunk>>
where
    S: Stream<Item = std::result::Result<bytes::Bytes, E>> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    super::sse::parse_sse_chunk_stream_wire(
        byte_stream,
        super::sse::HeartbeatSchedule::production(),
        super::sse::SseWire::responses(),
    )
}

#[cfg(test)]
mod tests;
