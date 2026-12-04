//! Context-compaction helpers shared across the agent (LLM summarizer) and
//! memory (preview digest) crates.
//!
//! Two summary strategies back the compaction subsystems:
//!
//! - [`format_preview_digest`]: the cheap, lossy one-line-preview digest
//!   (`[Role] <80 chars>`, tool messages skipped), bounded to
//!   [`PREVIEW_DIGEST_MAX_CHARS`] with the oldest and newest lines kept and
//!   the middle elided. This is the historical
//!   behavior and the always-safe fallback for the LLM path. It lives here
//!   (rather than in `memory`) so both `memory::get_history_summary` and the
//!   agent's LLM fallback share one source of truth and can never drift.
//!
//! - [`render_for_summarizer`]: the richer renderer that feeds an LLM
//!   summarization call (includes tool messages, truncates per-message so the
//!   prompt stays bounded). The actual LLM call lives in the `agent` crate;
//!   only the prompt-side rendering is here so it is unit-testable without a
//!   provider.
//!
//! See [`crate::types::CompactionCursor`] for the pinned-manual-compaction
//! shape, [`SUMMARIZER_SYSTEM_PROMPT`] for the recap instructions, and
//! [`compaction_receipt_text`] / [`is_compaction_receipt`] for the durable
//! transcript row a landed compaction leaves behind.

use std::collections::BTreeSet;

use crate::types::{
    AttachmentKind, ContextCheckpointDetails, Message, MessageAttachment, MessageRole,
};

/// The opening of the transcript row a landed compaction leaves behind.
///
/// Written by `runtime::compact_session`, so every entry point — the
/// `/compact` command, the gateway's `POST /sessions/:id/compact`, and a
/// goal-boundary compaction — leaves the same durable trace in the thread. The
/// desktop renders it as the transcript's centered system box: the app's own
/// voice, never a fabricated operator turn.
///
/// [`is_compaction_receipt`] is the reader half, and the two share this prefix
/// so the row's shape cannot drift from the filter that recognizes it.
pub const COMPACTION_RECEIPT_PREFIX: &str = "Compacted:";

/// The receipt text both the persisted row and the `/compact` command's reply
/// carry, so the typed command and the board's button report the same numbers
/// in the same words.
pub fn compaction_receipt_text(
    before_tokens: usize,
    after_tokens: usize,
    strategy: &str,
    summarized_messages: usize,
    summary_chars: usize,
    read_files: usize,
    modified_files: usize,
) -> String {
    format!(
        "{COMPACTION_RECEIPT_PREFIX} ~{before_tokens} → ~{after_tokens} estimated tokens \
         ({strategy}; {summarized_messages} messages summarized into {summary_chars} chars; \
         {read_files} files read, {modified_files} modified)."
    )
}

/// True when this row is a compaction receipt.
///
/// `build_context` drops these from the prompt: the row documents a change to
/// the context, so replaying it into the context is meta-noise that also
/// re-keys the provider's cached prefix. It stays in the transcript, where it
/// is the operator's record that the compaction landed.
pub fn is_compaction_receipt(role: MessageRole, content: &str) -> bool {
    matches!(role, MessageRole::System)
        && content.trim_start().starts_with(COMPACTION_RECEIPT_PREFIX)
}

/// Maximum characters of each message's content retained in the preview digest.
pub const PREVIEW_CHARS_PER_MESSAGE: usize = 80;

/// Maximum characters of a tool call's JSON arguments retained in the
/// preview digest (the digest must show
/// which tools ran and with what arguments).
pub const PREVIEW_TOOL_ARGS_CHARS: usize = 120;

/// Upper bound on the rendered preview digest body. The digest is the
/// compaction fallback, so it must always shed context: an unbounded digest
/// of a very long older prefix grows toward the size of the history it
/// replaced and the "compacted" projection stays near the pressure that
/// triggered compaction. 24K chars ≈ 6K tokens — a small slice of any
/// window the digest would ever serve.
pub const PREVIEW_DIGEST_MAX_CHARS: usize = 24_000;

/// Fixed char reserve for the elision marker inside [`bound_digest_lines`]:
/// its variable part is the elided line count, at most seven digits for any
/// transcript that fits memory.
const ELISION_MARKER_RESERVE_CHARS: usize = 128;

/// Join rendered digest `lines` under [`PREVIEW_DIGEST_MAX_CHARS`]. Under
/// budget the join is the plain concatenation; over budget the head (oldest,
/// a third of the budget — the original task and early decisions) and the
/// tail (newest, filling the rest — the current state) survive and the
/// middle collapses into a self-describing elision marker. Lines are
/// individually capped (per-message preview + tool-args caps), so the
/// result overshoots the bound by at most one line.
fn bound_digest_lines(lines: &[String]) -> String {
    let total: usize = lines.iter().map(|line| line.chars().count()).sum();
    if total <= PREVIEW_DIGEST_MAX_CHARS {
        return lines.concat();
    }
    let mut head_chars = 0usize;
    let mut head_end = 0usize;
    for (index, line) in lines.iter().enumerate() {
        head_chars += line.chars().count();
        head_end = index + 1;
        if head_chars >= PREVIEW_DIGEST_MAX_CHARS / 3 {
            break;
        }
    }
    let mut tail: Vec<&str> = Vec::new();
    let mut tail_chars = 0usize;
    for line in lines[head_end..].iter().rev() {
        let len = line.chars().count();
        if head_chars + tail_chars + len + ELISION_MARKER_RESERVE_CHARS > PREVIEW_DIGEST_MAX_CHARS {
            break;
        }
        tail_chars += len;
        tail.push(line.as_str());
    }
    tail.reverse();
    let elided = lines.len() - head_end - tail.len();
    let mut out = String::with_capacity(PREVIEW_DIGEST_MAX_CHARS + ELISION_MARKER_RESERVE_CHARS);
    for line in &lines[..head_end] {
        out.push_str(line);
    }
    out.push_str(&format!(
        "[… {elided} lines elided — preview digest bounded to \
         {PREVIEW_DIGEST_MAX_CHARS} chars …]\n"
    ));
    for line in tail {
        out.push_str(line);
    }
    out
}

/// Maximum characters of each message's content fed to the LLM summarizer.
/// Larger than the preview digest because the summarizer needs real signal, but
/// still bounded so a very long older prefix doesn't blow the prompt budget.
pub const SUMMARIZER_CHARS_PER_MESSAGE: usize = 500;

/// Upper bound on the rendered summarizer input (the concatenated transcript
/// passed to the model). The summarizer is asked for a short recap, so capping
/// the input keeps the call cheap even when the older prefix is huge.
pub const SUMMARIZER_INPUT_CHAR_BUDGET: usize = 12_000;

/// Baseline context window used by the provider-neutral pressure estimator.
/// A provider can still enforce a smaller limit; keeping this value in the
/// shared compaction module keeps the estimator, the runner, and the gateway
/// on one definition of pressure. `config::AgentLoopConfig::default()` reads
/// this constant, so an operator's unset `context_window_tokens` and the
/// estimator baseline cannot disagree; a config key overrides it.
pub const DEFAULT_CONTEXT_WINDOW_TOKENS: usize = 32_000;

/// The token budget at which auto-compaction fires: `context_window_tokens *
/// compression_threshold`. Callers pass the configured window — which defaults
/// to [`DEFAULT_CONTEXT_WINDOW_TOKENS`] when the key is absent — so the budget
/// tracks the actual model's context limit rather than a hardcoded 32k.
pub fn compression_budget_tokens(context_window_tokens: usize, threshold: f32) -> usize {
    (context_window_tokens as f32 * threshold) as usize
}

/// The effective context window after reserving the fallback buffer.
/// model's real window and continues to drive the context meter and window
/// reports; the auto-compaction budget and pressure meter compute against
/// this reduced window so the accumulated context always fits a
/// smaller-window fallback provider that may take over mid-conversation.
/// `None` (the default) reserves nothing.
pub fn effective_window_tokens(
    context_window_tokens: usize,
    fallback_buffer_tokens: Option<usize>,
) -> usize {
    context_window_tokens.saturating_sub(fallback_buffer_tokens.unwrap_or(0))
}

/// Headroom the auto-compaction trigger reserves inside the effective window.
/// The trigger fires when the projected prompt crosses
/// `effective_window − reserve`, so the prune/summarize tier acts *before*
/// the provider's hard wall instead of at it: a wall-triggered compaction has
/// no room to work (the summarizer call itself must fit the window it is
/// trying to shed). 32,768 ≈ the output reserve (21–32K) plus a small
/// decision buffer the upstream harnesses hold — a wall-adjacent trigger
/// with room for one compact+rebuild to land. The default also covers the
/// wire's default completion cap (4096); a profile raising its cap past
/// this reserve should raise the reserve to match.
pub const DEFAULT_COMPACTION_RESERVE_TOKENS: usize = 32_768;

/// The projected-prompt total at which auto-compaction fires: the effective
/// window minus the configured reserve, where the reserve never exceeds
/// half the window — a reserve at or above the window (the 32k default
/// against a 32k window) would saturate the trigger at zero and compact
/// every turn. A reserve of 0 restores the at-the-wall trigger.
pub fn compaction_trigger_tokens(effective_window_tokens: usize, reserve_tokens: usize) -> usize {
    let reserve = reserve_tokens.min(effective_window_tokens / 2);
    effective_window_tokens.saturating_sub(reserve)
}

/// The projected-prompt total at which the micro-compact tier fires: a
/// fraction of the compaction trigger, so tool-row stubbing lands before
/// full compaction is ever needed. A ratio of 0 disables the tier (the
/// caller guards).
pub fn microcompact_trigger_tokens(compaction_trigger_tokens: usize, ratio: f32) -> usize {
    (compaction_trigger_tokens as f32 * ratio) as usize
}

/// The projected-prompt total at which the mid-run FORCED-compaction tier
/// fires: a fraction of the compression budget (`window × threshold`), so the
/// deterministic compact+rebuild lands while the meter is still amber instead
/// of waiting for the model to react to the wrap-up nudges (or for the
/// effective-window wall). A ratio of 0 disables the tier (the caller
/// guards).
pub fn compaction_force_trigger_tokens(budget_tokens: usize, ratio: f32) -> usize {
    (budget_tokens as f32 * ratio) as usize
}

/// System prompt for the LLM summarizer. Asks for a terse, factual recap that
/// preserves the signal the next turn needs (goals, decisions, files/commands
/// touched + outcomes, errors + resolutions, current state) and nothing else.
pub const SUMMARIZER_SYSTEM_PROMPT: &str =
    include_str!("../../../prompts/compaction-summarizer.md");

/// Instruction for the cache-warm summarizer request shape: the recap
/// contract rides as the final user message after the replayed request
/// prefix (system prompt + briefs + older history as wire messages), so the
/// prefix tokens are byte-identical to the run's prior requests and the
/// provider's automatic KV prefix cache serves everything up to the
/// instruction. Same contract as [`SUMMARIZER_SYSTEM_PROMPT`]; only the
/// carrier position differs.
pub fn compaction_instruction() -> String {
    format!(
        "{SUMMARIZER_SYSTEM_PROMPT}\n\nSummarize the older conversation history above \
         (most recent at the bottom). Reply with the recap only:"
    )
}

/// Role label used in both the preview digest and the summarizer render.
pub fn role_label(role: MessageRole) -> &'static str {
    match role {
        MessageRole::User => "User",
        MessageRole::Assistant => "Asst",
        MessageRole::Tool => "Tool",
        MessageRole::System => "Sys",
    }
}

/// Named placeholder lines for a message's image attachments. Compaction
/// drops the summarized prefix's images from the wire wholesale — these
/// markers are the only trace they leave in the digest or the summarizer's
/// input, and the recap is the only carrier the attachments keep.
/// Mirrors the dsh compaction-image-offload contract: an image that leaves
/// context is announced, never silently dropped.
fn image_marker_lines(role: MessageRole, attachments: &[MessageAttachment]) -> Vec<String> {
    attachments
        .iter()
        .filter(|attachment| attachment.kind == AttachmentKind::Image)
        .map(|attachment| {
            let name: String = attachment
                .name
                .chars()
                .take(PREVIEW_CHARS_PER_MESSAGE)
                .collect();
            format!("[{} image omitted: {name}]\n", role_label(role))
        })
        .collect()
}

/// Append a pre-rendered line under the summarizer's char budget, with the
/// same truncation contract as [`push_summarizer_line`] for content that is
/// already in its final `[label] value` form.
fn push_raw_summarizer_line(out: &mut String, budget: &mut usize, line: &str) -> bool {
    let line_chars = line.chars().count();
    if line_chars > *budget {
        out.push_str("[…truncated]\n");
        return false;
    }
    *budget = (*budget).saturating_sub(line_chars);
    out.push_str(line);
    true
}

/// Extract bounded, queryable facts from the messages represented by a
/// checkpoint. The full transcript remains in SQLite; this is the durable
/// high-signal index that survives repeated context projections.
pub fn collect_checkpoint_details(messages: &[Message]) -> ContextCheckpointDetails {
    let mut tool_names = BTreeSet::new();
    let mut successful_tools = BTreeSet::new();
    let mut failed_tools = BTreeSet::new();
    let mut files = BTreeSet::new();
    let mut read_files = BTreeSet::new();
    let mut modified_files = BTreeSet::new();
    let mut commands = BTreeSet::new();
    let mut errors = BTreeSet::new();

    for message in messages {
        if let Some(tool_calls) = &message.tool_calls {
            for call in tool_calls {
                tool_names.insert(call.name.clone());
                collect_argument_strings(
                    &call.name,
                    &call.arguments,
                    &mut files,
                    &mut read_files,
                    &mut modified_files,
                    &mut commands,
                );
            }
        }
        if let Some(tool_results) = &message.tool_results {
            for result in tool_results {
                tool_names.insert(result.tool_name.clone());
                if let Some(error) = result.error.as_deref().filter(|error| !error.is_empty()) {
                    failed_tools.insert(result.tool_name.clone());
                    errors.insert(compact_fact(error));
                } else {
                    successful_tools.insert(result.tool_name.clone());
                }
            }
        }
    }

    ContextCheckpointDetails {
        tool_names: tool_names.into_iter().take(64).collect(),
        successful_tools: successful_tools.into_iter().take(64).collect(),
        failed_tools: failed_tools.into_iter().take(64).collect(),
        files: files.into_iter().take(128).collect(),
        read_files: read_files.into_iter().take(128).collect(),
        modified_files: modified_files.into_iter().take(128).collect(),
        commands: commands.into_iter().take(64).collect(),
        errors: errors.into_iter().take(64).collect(),
    }
}

fn collect_argument_strings(
    tool_name: &str,
    arguments: &serde_json::Value,
    files: &mut BTreeSet<String>,
    read_files: &mut BTreeSet<String>,
    modified_files: &mut BTreeSet<String>,
    commands: &mut BTreeSet<String>,
) {
    let Some(object) = arguments.as_object() else {
        return;
    };
    for (key, value) in object {
        let Some(value) = value.as_str().filter(|value| !value.is_empty()) else {
            continue;
        };
        let value = compact_fact(value);
        match key.as_str() {
            "path" | "file" | "filename" | "file_path" | "target" => {
                let is_modified = tool_name.contains("write")
                    || tool_name.contains("edit")
                    || tool_name.contains("patch")
                    || tool_name.contains("create")
                    || tool_name.contains("append")
                    || tool_name.contains("delete")
                    || tool_name.contains("remove");
                let is_read = tool_name.contains("read")
                    || tool_name.contains("grep")
                    || tool_name.contains("glob")
                    || tool_name.contains("search")
                    || tool_name.contains("inspect");
                files.insert(value.clone());
                if is_modified {
                    modified_files.insert(value);
                } else if is_read {
                    read_files.insert(value);
                }
            }
            "command" | "cmd" => {
                commands.insert(value);
            }
            _ => {}
        }
    }
}

/// Render the durable, bounded facts from a checkpoint into a provider-neutral
/// context section. The message log remains authoritative; this projection is
/// the cheap cumulative memory that survives repeated compactions.
pub fn render_checkpoint_details(details: &ContextCheckpointDetails) -> String {
    let mut sections = Vec::new();
    push_fact_section(&mut sections, "Tools used", &details.tool_names);
    push_fact_section(&mut sections, "Tools succeeded", &details.successful_tools);
    push_fact_section(&mut sections, "Tools failed", &details.failed_tools);
    push_fact_section(&mut sections, "Files read", &details.read_files);
    push_fact_section(&mut sections, "Files modified", &details.modified_files);
    push_fact_section(&mut sections, "Files referenced", &details.files);
    push_fact_section(&mut sections, "Commands", &details.commands);
    push_fact_section(&mut sections, "Errors", &details.errors);
    if sections.is_empty() {
        return String::new();
    }
    format!(
        "Durable context facts from earlier work:\n{}",
        sections.join("\n")
    )
}

fn push_fact_section(sections: &mut Vec<String>, label: &str, values: &[String]) {
    if values.is_empty() {
        return;
    }
    sections.push(format!(
        "{label}:\n{}",
        values
            .iter()
            .map(|value| format!("- {value}"))
            .collect::<Vec<_>>()
            .join("\n")
    ));
}

fn compact_fact(value: &str) -> String {
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    value.chars().take(400).collect()
}

/// Build the lossy one-line-preview digest of `older` (the pre-window message
/// prefix). Each non-tool message becomes `[Role] <first 80 chars>`. Tool
/// messages are skipped (too verbose for a digest). Returns an empty string
/// when `older` is empty or contains no renderable messages.
///
/// The rendered body is bounded to [`PREVIEW_DIGEST_MAX_CHARS`] — the oldest
/// and newest lines survive and the middle elides into a marker — so the
/// fallback sheds context even when it stands in for the LLM recap on a very
/// long prefix.
///
/// This is the historical compaction summary and the always-safe fallback for
/// the LLM path — it never fails and never awaits.
/// The cheap, lossy one-line-preview digest, enriched with the execution
/// trace: assistant tool calls render as
/// `[Asst tool] name(args-excerpt)` lines and tool outcomes as `[Tool]`
/// lines, so a resumed model knows which tools ran, with what arguments, and
/// what they returned — the only signal a long-horizon run produces between
/// user turns. Unlike
/// [`format_preview_digest_from`] (the row-based UI-preview path), this
/// Message-based variant has access to `tool_calls` and uses them.
pub fn format_preview_digest(older: &[Message]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for message in older {
        match message.role {
            MessageRole::Assistant => {
                if let Some(tool_calls) = &message.tool_calls {
                    for call in tool_calls {
                        let arguments = serde_json::to_string(&call.arguments).unwrap_or_default();
                        let mut line = String::from("[Asst tool] ");
                        line.push_str(&call.name);
                        line.push('(');
                        line.push_str(
                            &arguments
                                .chars()
                                .take(PREVIEW_TOOL_ARGS_CHARS)
                                .collect::<String>(),
                        );
                        line.push_str(")\n");
                        lines.push(line);
                    }
                }
                let preview: String = message
                    .content
                    .chars()
                    .take(PREVIEW_CHARS_PER_MESSAGE)
                    .collect();
                lines.push(format!("[Asst] {preview}\n"));
            }
            MessageRole::Tool => {
                let preview: String = message
                    .content
                    .chars()
                    .take(PREVIEW_CHARS_PER_MESSAGE)
                    .collect();
                lines.push(format!("[Tool] {preview}\n"));
            }
            MessageRole::User | MessageRole::System => {
                let preview: String = message
                    .content
                    .chars()
                    .take(PREVIEW_CHARS_PER_MESSAGE)
                    .collect();
                lines.push(format!("[{}] {preview}\n", role_label(message.role)));
            }
        }
        lines.extend(image_marker_lines(message.role, &message.attachments));
    }
    // A transcript with nothing but tool outcomes (or system rows) is not a
    // conversation summary — return empty to match the "nothing to
    // summarize" contract callers expect. Tool-CALL lines count as signal.
    // Checked over the FULL line list: the bounding step may elide the
    // middle, and signal that only ever lived there must not void the digest.
    if !lines.iter().any(|line| {
        line.starts_with("[User]") || line.starts_with("[Asst] ") || line.starts_with("[Asst tool]")
    }) {
        return String::new();
    }
    format!(
        "Earlier conversation summary:\n{}",
        bound_digest_lines(&lines)
    )
}

/// Same as [`format_preview_digest`] but takes raw `(role, content)` pairs.
/// Used by the SQLite backend, which reads `(role, content)` rows directly and
/// avoids materializing full `Message` structs just to format a digest.
pub fn format_preview_digest_from<'a, I>(entries: I) -> String
where
    I: IntoIterator<Item = (MessageRole, &'a str)>,
{
    let mut lines: Vec<String> = Vec::new();
    for (role, content) in entries {
        if matches!(role, MessageRole::Tool) {
            continue;
        }
        let preview: String = content.chars().take(PREVIEW_CHARS_PER_MESSAGE).collect();
        lines.push(format!("[{}] {preview}\n", role_label(role)));
    }
    // If every message was a tool message, the header is misleading — return
    // empty to match the "nothing to summarize" contract callers expect.
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "Earlier conversation summary:\n{}",
        bound_digest_lines(&lines)
    )
}

/// Render `older` into a transcript for the LLM summarizer. Unlike the preview
/// digest this INCLUDES tool messages (their outcomes are high-signal) and
/// truncates each message to [`SUMMARIZER_CHARS_PER_MESSAGE`]. The whole output
/// is capped at [`SUMMARIZER_INPUT_CHAR_BUDGET`] so the summarizer call stays
/// cheap regardless of how long the older prefix grew.
pub fn render_for_summarizer(older: &[Message]) -> String {
    let mut out = String::new();
    let mut budget = SUMMARIZER_INPUT_CHAR_BUDGET;
    for msg in older {
        if msg.role == MessageRole::Assistant {
            if let Some(reasoning) = msg.reasoning_content.as_deref() {
                if !push_summarizer_line(&mut out, &mut budget, "Assistant thinking", reasoning) {
                    break;
                }
            }
            if let Some(tool_calls) = &msg.tool_calls {
                for call in tool_calls {
                    let arguments = serde_json::to_string(&call.arguments).unwrap_or_default();
                    let line = format!("{}({})", call.name, arguments);
                    if !push_summarizer_line(&mut out, &mut budget, "Assistant tool call", &line) {
                        return out;
                    }
                }
            }
        }

        let label = match msg.role {
            MessageRole::Tool => msg
                .tool_results
                .as_ref()
                .and_then(|results| results.first())
                .map(|result| format!("Tool result: {}", result.tool_name))
                .unwrap_or_else(|| "Tool".to_string()),
            role => role_label(role).to_string(),
        };
        if !msg.content.is_empty()
            && !push_summarizer_line(&mut out, &mut budget, &label, &msg.content)
        {
            break;
        }
        if let Some(tool_results) = &msg.tool_results {
            for result in tool_results {
                if let Some(error) = result.error.as_deref() {
                    let line = format!("{}: {}", result.tool_name, error);
                    if !push_summarizer_line(&mut out, &mut budget, "Tool error", &line) {
                        return out;
                    }
                }
            }
        }
        for line in image_marker_lines(msg.role, &msg.attachments) {
            if !push_raw_summarizer_line(&mut out, &mut budget, &line) {
                return out;
            }
        }
    }
    out
}

fn push_summarizer_line(out: &mut String, budget: &mut usize, label: &str, value: &str) -> bool {
    let content: String = value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(SUMMARIZER_CHARS_PER_MESSAGE)
        .collect();
    let line_chars = label.len() + 4 + content.chars().count();
    if line_chars > *budget {
        out.push_str("[…truncated]\n");
        return false;
    }
    *budget = (*budget).saturating_sub(line_chars);
    out.push('[');
    out.push_str(label);
    out.push_str("] ");
    out.push_str(&content);
    out.push('\n');
    true
}

/// The context-pressure tier a tool call may scale its output to. The three
/// levels mirror the OxLoop pressure meter exactly (amber at or above 80% of
/// the compaction budget, red at or above 100%), which is what the runner
/// reads and stamps onto [`crate::types`]-side surfaces; `Normal` is the
/// default everywhere a call happens outside a live run.
///
/// Lives here (rather than in the agent crate) because tool crates need it to
/// size their output and the agent crate needs it to populate it — the same
/// leaf-crate arrangement as [`crate::command_policy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextPressure {
    /// Below the amber threshold — the full static bounds apply.
    #[default]
    Normal,
    /// At or above the amber threshold: roughly half the rows and a tighter
    /// excerpt window.
    Amber,
    /// At or above the critical threshold: bare path/symbol/line rows, no
    /// content bodies.
    Red,
}

impl ContextPressure {
    /// The model-visible tier label every pressure-reactive response carries,
    /// so a scaled-down answer is auditable rather than mysterious.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Amber => "amber",
            Self::Red => "red",
        }
    }

    /// Map a raw pressure fraction (0.0 = empty, 1.0 = at the compaction
    /// budget) onto a tier. The thresholds are the runner's: amber at 0.8,
    /// red at 1.0 — the same boundaries the pressure meter and the desktop
    /// ring render, so a tool's tier can never disagree with the meter.
    pub fn from_fraction(pressure: f32) -> Self {
        if pressure >= 1.0 {
            Self::Red
        } else if pressure >= 0.8 {
            Self::Amber
        } else {
            Self::Normal
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Message, MessageRole};

    #[test]
    fn compaction_triggers_reserve_headroom_inside_the_window() {
        // The trigger sits the reserve inside the window: a 1.05M profile
        // compacts at ~1.017M, not at the wall.
        assert_eq!(compaction_trigger_tokens(1_050_000, 32_768), 1_017_232);
        // A reserve of 0 restores the at-the-wall trigger.
        assert_eq!(compaction_trigger_tokens(1_050_000, 0), 1_050_000);
        // The reserve never exceeds half the window: a 32k reserve against
        // the 32k default window saturates at half, never at zero (a zero
        // trigger would compact every turn).
        assert_eq!(compaction_trigger_tokens(32_000, 32_768), 16_000);
        assert_eq!(compaction_trigger_tokens(1_000, 5_000), 500);
        // The micro tier is a fraction of the compaction trigger.
        assert_eq!(microcompact_trigger_tokens(1_017_232, 0.9), 915_508);
        assert_eq!(microcompact_trigger_tokens(1_017_232, 0.0), 0);
        // The forced tier is a fraction of the compression budget.
        assert_eq!(compaction_force_trigger_tokens(20_000, 0.9), 18_000);
        assert_eq!(compaction_force_trigger_tokens(20_000, 0.0), 0);
    }

    #[test]
    fn context_pressure_tiers_match_the_meter_thresholds() {
        assert_eq!(ContextPressure::from_fraction(0.0), ContextPressure::Normal);
        assert_eq!(
            ContextPressure::from_fraction(0.79),
            ContextPressure::Normal
        );
        assert_eq!(ContextPressure::from_fraction(0.8), ContextPressure::Amber);
        assert_eq!(ContextPressure::from_fraction(0.99), ContextPressure::Amber);
        assert_eq!(ContextPressure::from_fraction(1.0), ContextPressure::Red);
        assert_eq!(ContextPressure::from_fraction(1.4), ContextPressure::Red);
    }

    #[test]
    fn context_pressure_defaults_normal_and_labels_lower_case() {
        // `Normal` is the default so every bare `ToolContext` (tests, child
        // harnesses, non-OxLoop callers) gets full-size output.
        assert_eq!(ContextPressure::default(), ContextPressure::Normal);
        assert_eq!(ContextPressure::Normal.as_str(), "normal");
        assert_eq!(ContextPressure::Amber.as_str(), "amber");
        assert_eq!(ContextPressure::Red.as_str(), "red");
        assert_eq!(
            serde_json::to_string(&ContextPressure::Amber).expect("serializes"),
            "\"amber\""
        );
        let parsed: ContextPressure =
            serde_json::from_str("\"red\"").expect("lower-case tier parses");
        assert_eq!(parsed, ContextPressure::Red);
    }

    fn msg(role: MessageRole, content: &str) -> Message {
        Message {
            reasoning_ms: None,
            id: None,
            role,
            content: content.to_string(),
            timestamp: chrono::Utc::now(),
            tool_calls: None,
            tool_results: None,
            attachments: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            model: None,
            held: false,
            origin: None,
        }
    }

    fn image_msg(role: MessageRole, content: &str, name: &str) -> Message {
        let mut message = msg(role, content);
        message.attachments = vec![crate::types::MessageAttachment {
            kind: crate::types::AttachmentKind::Image,
            name: name.to_string(),
            path: name.to_string(),
            mime_type: Some("image/png".to_string()),
            text_excerpt: None,
        }];
        message
    }

    #[test]
    fn preview_digest_marks_image_attachments() {
        // an image that leaves context with its summarized prefix
        // must leave a named placeholder in the digest — never vanish
        // silently (dsh compaction-image-offload parity). An image-only
        // turn (empty text) renders an empty preview line otherwise.
        let older = vec![
            msg(MessageRole::User, "what changed in the layout?"),
            image_msg(MessageRole::User, "", "fixtures/pagoda.png"),
            msg(MessageRole::Assistant, "the pagoda mesh is unchanged"),
        ];
        let digest = format_preview_digest(&older);
        assert!(
            digest.contains("[User image omitted: fixtures/pagoda.png]"),
            "{digest}"
        );
    }

    #[test]
    fn summarizer_render_marks_image_attachments() {
        let older = vec![
            msg(MessageRole::User, "look at this"),
            image_msg(MessageRole::User, "", "fixtures/pagoda.png"),
        ];
        let render = render_for_summarizer(&older);
        assert!(
            render.contains("[User image omitted: fixtures/pagoda.png]"),
            "{render}"
        );
    }

    #[test]
    fn preview_digest_includes_tool_calls_and_outcomes() {
        // The deterministic digest must
        // preserve the execution trace — which tools ran, with what
        // arguments, and what they returned — so a resumed model can pick up
        // where the run left off.
        let mut with_call = msg(MessageRole::Assistant, "checking the layout");
        with_call.tool_calls = Some(vec![crate::types::ToolCall {
            id: "call-1".to_string(),
            name: "read".to_string(),
            arguments: serde_json::json!({ "path": "src/lib.rs", "limit": 40 }),
        }]);
        let older = [
            msg(MessageRole::User, "set up the auth module"),
            with_call,
            msg(
                MessageRole::Tool,
                "src/lib.rs: the auth module lives at line 8",
            ),
            msg(MessageRole::Assistant, "added jwt signing"),
        ];
        let out = format_preview_digest(&older);
        assert!(out.starts_with("Earlier conversation summary:\n"));
        assert!(out.contains("[User] set up the auth module"));
        assert!(
            out.contains("[Asst tool] read(")
                && out.contains("src/lib.rs")
                && out.contains("limit"),
            "tool calls must render with their arguments: {out}"
        );
        assert!(
            out.contains("[Tool] src/lib.rs: the auth module lives at line 8"),
            "tool outcomes must be preserved: {out}"
        );
        assert!(out.contains("[Asst] added jwt signing"));
    }

    #[test]
    fn preview_digest_caps_tool_arguments() {
        let mut assistant = msg(MessageRole::Assistant, "");
        assistant.tool_calls = Some(vec![crate::types::ToolCall {
            id: "call-1".to_string(),
            name: "write".to_string(),
            arguments: serde_json::json!({ "content": "x".repeat(1_000) }),
        }]);
        let out = format_preview_digest(&[
            msg(MessageRole::User, "start"),
            assistant,
            msg(MessageRole::Tool, "ok"),
        ]);
        assert!(
            out.len() < 500,
            "the digest must stay bounded with huge tool arguments: {} chars",
            out.len()
        );
    }

    #[test]
    fn preview_digest_from_row_path_keeps_skipping_tools() {
        // The row-based variant (memory UI previews) has no tool-call data
        // and keeps the historical skip contract.
        let out = format_preview_digest_from([
            (MessageRole::User, "hello"),
            (MessageRole::Tool, "{verbose output}"),
        ]);
        assert!(out.contains("[User] hello"));
        assert!(!out.contains("verbose output"));
    }

    #[test]
    fn summarizer_prompt_pins_the_continuation_state_schema() {
        // (`compaction.md`): the LLM recap must be a machine-
        // readable JSON continuation-state, not prose — a resumed run acts on
        // user_intent / files / verbatim errors / pending_tasks / next_step.
        let prompt = SUMMARIZER_SYSTEM_PROMPT;
        for key in [
            "user_intent",
            "files",
            "errors_and_fixes",
            "pending_tasks",
            "current_work",
            "next_step",
        ] {
            assert!(
                prompt.contains(&format!("\"{key}\"")),
                "summarizer prompt must pin the `{key}` continuation-state key"
            );
        }
        assert!(
            prompt.contains("VERBATIM"),
            "the prompt must demand verbatim error text"
        );
        assert!(
            prompt.contains("no code fence"),
            "the recap must be plain JSON, not a fenced block"
        );
    }

    #[test]
    fn compaction_instruction_carries_the_same_recap_contract() {
        // The cache-warm shape moves the contract from a system prompt into
        // the trailing instruction user message — the JSON continuation-state
        // schema must survive the move byte-for-byte.
        let instruction = compaction_instruction();
        assert!(
            instruction.starts_with(SUMMARIZER_SYSTEM_PROMPT),
            "the instruction embeds the full summarizer contract"
        );
        assert!(
            instruction.contains("Reply with the recap only"),
            "the instruction names the expected output form"
        );
    }

    #[test]
    fn preview_digest_truncates_to_80_chars() {
        let long = "x".repeat(200);
        let out = format_preview_digest(&[msg(MessageRole::User, &long)]);
        // Header line + one [User] line; the [User] content is capped at 80.
        let user_line = out.lines().nth(1).unwrap();
        assert!(user_line.starts_with("[User] "));
        assert_eq!(user_line.len(), "[User] ".len() + 80);
    }

    #[test]
    fn preview_digest_empty_when_only_tool_messages() {
        let older = [msg(MessageRole::Tool, "a"), msg(MessageRole::Tool, "b")];
        assert_eq!(format_preview_digest(&older), "");
    }

    #[test]
    fn preview_digest_empty_for_empty_input() {
        assert_eq!(format_preview_digest(&[]), "");
    }

    #[test]
    fn summarizer_render_includes_tool_messages() {
        let older = [
            msg(MessageRole::User, "fix the flaky test"),
            msg(MessageRole::Tool, "test_auth FAILED: timeout after 30s"),
            msg(MessageRole::Assistant, "bumped the timeout"),
        ];
        let out = render_for_summarizer(&older);
        assert!(out.contains("[User] fix the flaky test"));
        assert!(
            out.contains("[Tool] test_auth FAILED"),
            "summarizer render must include tool messages"
        );
        assert!(out.contains("[Asst] bumped the timeout"));
    }

    #[test]
    fn summarizer_render_truncates_long_messages() {
        let long = "y".repeat(1000);
        let out = render_for_summarizer(&[msg(MessageRole::User, &long)]);
        let user_line = out.lines().next().unwrap();
        assert!(user_line.starts_with("[User] "));
        // Capped at SUMMARIZER_CHARS_PER_MESSAGE (500).
        assert_eq!(
            user_line.len(),
            "[User] ".len() + SUMMARIZER_CHARS_PER_MESSAGE
        );
    }

    #[test]
    fn effective_window_reserves_fallback_buffer() {
        // No buffer → the window is unchanged.
        assert_eq!(effective_window_tokens(32_000, None), 32_000);
        assert_eq!(effective_window_tokens(200_000, Some(0)), 200_000);
        // A buffer lowers the effective window for the compaction budget.
        assert_eq!(effective_window_tokens(200_000, Some(168_000)), 32_000);
        assert_eq!(effective_window_tokens(32_000, Some(8_000)), 24_000);
        // A buffer at/over the window saturates to zero (config validation
        // rejects this, but the math must never underflow).
        assert_eq!(effective_window_tokens(32_000, Some(32_000)), 0);
        assert_eq!(effective_window_tokens(32_000, Some(40_000)), 0);
    }

    #[test]
    fn summarizer_render_caps_total_input_budget() {
        // 40 messages × 500 chars each = 20_000 chars of content, well over the
        // 12_000 budget. The render must truncate and emit the sentinel.
        let older: Vec<Message> = (0..40)
            .map(|_| msg(MessageRole::User, &"z".repeat(SUMMARIZER_CHARS_PER_MESSAGE)))
            .collect();
        let out = render_for_summarizer(&older);
        assert!(
            out.contains("[…truncated]"),
            "expected the budget sentinel, got {} chars",
            out.chars().count()
        );
        assert!(out.chars().count() < SUMMARIZER_INPUT_CHAR_BUDGET + 256);
    }

    #[test]
    fn checkpoint_details_preserve_tool_and_file_facts() {
        let mut edited = msg(MessageRole::Assistant, "");
        edited.tool_calls = Some(vec![crate::types::ToolCall {
            id: "1".to_string(),
            name: "workspace_patch".to_string(),
            arguments: serde_json::json!({"path": "src/lib.rs"}),
        }]);
        let mut read = msg(MessageRole::Tool, "ok");
        read.tool_results = Some(vec![crate::types::ToolResult {
            tool_name: "read_file".to_string(),
            output: "ok".to_string(),
            error: None,
            data: None,
        }]);
        let details = collect_checkpoint_details(&[edited, read]);
        assert_eq!(details.modified_files, ["src/lib.rs"]);
        assert_eq!(details.tool_names, ["read_file", "workspace_patch"]);
        assert!(render_checkpoint_details(&details).contains("Files modified"));
    }

    #[test]
    fn preview_digest_bounds_a_huge_history_with_head_and_tail_intact() {
        // The long-horizon regression: a transcript of thousands of messages
        // must digest to a bounded summary that sheds context, not to a
        // near-copy of the history it replaces. Oldest and newest lines
        // survive; the middle elides with a self-describing marker.
        let older: Vec<Message> = (0..3_900)
            .map(|i| msg(MessageRole::User, &format!("message {i} of the long run")))
            .collect();
        let out = format_preview_digest(&older);
        assert!(
            out.chars().count() <= PREVIEW_DIGEST_MAX_CHARS + 256,
            "digest must stay at the bound: {} chars",
            out.chars().count()
        );
        assert!(
            out.contains("[User] message 0 of the long run"),
            "the oldest line (original task) must survive: {out}"
        );
        assert!(
            out.contains("[User] message 3899 of the long run"),
            "the newest line (current state) must survive: {out}"
        );
        assert!(
            out.contains("lines elided — preview digest bounded to"),
            "the elision marker must name the bound: {out}"
        );
        assert!(
            !out.contains("[User] message 2000 of the long run"),
            "middle lines must elide: {out}"
        );
    }

    #[test]
    fn preview_digest_under_budget_carries_no_marker() {
        let older = [
            msg(MessageRole::User, "hello"),
            msg(MessageRole::Assistant, "hi there"),
        ];
        let out = format_preview_digest(&older);
        assert!(!out.contains("elided"), "small inputs render unbounded");
        assert_eq!(out.lines().count(), 3, "header + one line per message");
    }

    #[test]
    fn preview_digest_from_row_path_bounds_too() {
        let rows: Vec<String> = (0..3_900)
            .map(|i| format!("row {i} of the long run"))
            .collect();
        let entries = rows.iter().map(|row| (MessageRole::User, row.as_str()));
        let out = format_preview_digest_from(entries);
        assert!(
            out.chars().count() <= PREVIEW_DIGEST_MAX_CHARS + 256,
            "row digest must stay at the bound: {} chars",
            out.chars().count()
        );
        assert!(out.contains("[User] row 0 of the long run"));
        assert!(out.contains("[User] row 3899 of the long run"));
        assert!(out.contains("lines elided — preview digest bounded to"));
        assert!(!out.contains("[User] row 2000 of the long run"));
    }

    #[test]
    fn bound_digest_lines_budget_split_keeps_head_under_a_third() {
        // One marker-char-sized check on the split: the head stays near a
        // third of the budget, so the tail (the model's current state) keeps
        // the larger share.
        let older: Vec<Message> = (0..3_900)
            .map(|i| msg(MessageRole::User, &format!("message {i} of the long run")))
            .collect();
        let out = format_preview_digest(&older);
        let head_end = out
            .find("lines elided")
            .expect("marker present on a bounded digest");
        let head_chars = out[..head_end].chars().count();
        assert!(
            head_chars <= PREVIEW_DIGEST_MAX_CHARS / 3 + 256,
            "head must stay near a third of the budget: {head_chars} chars"
        );
    }
}
