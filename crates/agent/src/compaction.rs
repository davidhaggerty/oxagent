//! LLM-backed context compaction.
//!
//! The cheap, lossy preview digest and the summarizer prompt renderer live in
//! [`shared::compaction`] (pure, no provider dependency) so the `memory` crate
//! can reuse the digest without a circular dependency. This module adds the one
//! piece that needs a provider: [`summarize_history_llm`], the one-shot
//! non-streaming LLM call that produces a semantic recap of the older
//! (pre-window) history.
//!
//! Both compaction subsystems call this helper:
//!
//! - **Auto** (mid-turn, under context pressure) — in the agent's streaming
//!   hot path, via [`AUTO_SUMMARY_TIMEOUT`], throttled by a per-session
//!   [`CachedSummary`] so a long-horizon run doesn't re-summarize every turn.
//! - **Manual** (operator-triggered Compact button) — via
//!   [`MANUAL_SUMMARY_TIMEOUT`], always fresh (no throttle).
//!
//! Every call falls back to [`shared::compaction::format_preview_digest`] on
//! any provider error or timeout, so a summarization failure can never break a
//! run — worst case it degrades to today's lossy behavior.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use llm_providers::{ChatMessage, LLMProvider, ToolSchema};
use sha2::{Digest, Sha256};
use shared::compaction::{render_for_summarizer, SUMMARIZER_SYSTEM_PROMPT};
use shared::types::Message;
use tracing::warn;

// Re-export the shared preview digest so callers that reach the agent crate
// (notably `runner.rs` via `use super::*`) get one canonical symbol for the
// lossy fallback. `shared::compaction` remains the source of truth.
pub(crate) use shared::compaction::format_preview_digest;

/// Timeout for the auto-compaction LLM call. Tight because it runs in the
/// streaming hot path — a stuck summarizer must not stall a whole turn. On
/// timeout the call falls back to the preview digest. This is the FLOOR and
/// the no-data default: [`resolve_auto_summary_budget`] widens it from the
/// provider's observed call latency.
pub(crate) const AUTO_SUMMARY_TIMEOUT: Duration = Duration::from_secs(20);

/// Hard ceiling on the latency-derived auto budget. Beyond this the observed
/// tail says the recap cannot land inside anything a run may wait for — the
/// attempt is skipped and the compaction carries the digest (spending a call
/// that cannot succeed only queues more work on the provider that is already
/// the bottleneck).
pub(crate) const AUTO_SUMMARY_BUDGET_CEILING: Duration = Duration::from_secs(90);

/// Headroom multiplied onto the observed call tail when deriving the budget:
/// the summarizer's cache-warm replay prices like the run's own model calls,
/// but recap output adds generation time on top of the prefix pass.
const SUMMARY_TAIL_HEADROOM: u32 = 3;

/// Timeout for the manual (operator-triggered) compaction LLM call. Matches
/// the gateway's title-generation timeout; the operator has accepted the wait.
pub(crate) const MANUAL_SUMMARY_TIMEOUT: Duration = Duration::from_secs(45);

/// Cap on the generated summary length. The summarizer prompt asks for a terse
/// recap; this is a backstop against a model that ignores it.
pub(crate) const MAX_SUMMARY_CHARS: usize = 4_000;

/// Output-token ceiling for the summary request itself. The summary's content
/// is clamped to [`MAX_SUMMARY_CHARS`] after the call, so the wire cap only
/// needs to cover that clamp's worst case (one token per character) — 4,096
/// does, with envelope headroom. Without it the request inherits the profile's
/// full `request_options` budget (a 64K-class profile would let a runaway
/// summary stream for minutes before the clamp trims it). ZCode's
/// `MAX_OUTPUT_TOKENS_FOR_SUMMARY = 20_000` caps at the budget level instead;
/// this tree clamps post-hoc, so the tighter ceiling is the honest match.
pub(crate) const MAX_SUMMARY_OUTPUT_TOKENS: u64 = 4_096;

/// Observed durations of the run's own model calls — the predictor for the
/// cache-warm summarizer's latency (same provider, prompt of the same scale,
/// same cache mechanics). A small recent window; the tail of the window is
/// the honest estimate of "how long does this provider take". Unknown until
/// the first call lands, at which point budgets derive from data instead of
/// the constant.
#[derive(Default)]
pub(crate) struct SummaryLatency(std::sync::Mutex<VecDeque<Duration>>);

impl SummaryLatency {
    /// Recent-window size. Small by design: latency profiles shift (a
    /// provider's tail grows with context size), so stale samples must age
    /// out quickly.
    const WINDOW: usize = 8;

    pub(crate) fn observe(&self, duration: Duration) {
        if let Ok(mut samples) = self.0.lock() {
            if samples.len() >= Self::WINDOW {
                samples.pop_front();
            }
            samples.push_back(duration);
        }
    }

    /// The largest recent sample — with a window this small, the max IS the
    /// observed tail. `None` before the first completed call.
    pub(crate) fn tail(&self) -> Option<Duration> {
        self.0
            .lock()
            .ok()
            .and_then(|samples| samples.iter().max().copied())
    }
}

/// Resolve the auto-path summarizer budget from the provider's observed call
/// tail. `None` means "hopeless": the tail already exceeds the ceiling, so
/// the caller should spend no call and degrade straight to the digest.
/// Otherwise the budget is the tail widened by [`SUMMARY_TAIL_HEADROOM`],
/// floored at the constant (a fast provider keeps the tight hot-path budget)
/// and capped at [`AUTO_SUMMARY_BUDGET_CEILING`].
pub(crate) fn resolve_auto_summary_budget(observed_tail: Option<Duration>) -> Option<Duration> {
    let Some(tail) = observed_tail else {
        return Some(AUTO_SUMMARY_TIMEOUT);
    };
    let derived = tail
        .checked_mul(SUMMARY_TAIL_HEADROOM)
        .unwrap_or(AUTO_SUMMARY_BUDGET_CEILING);
    if derived > AUTO_SUMMARY_BUDGET_CEILING {
        return None;
    }
    Some(derived.max(AUTO_SUMMARY_TIMEOUT))
}

/// Which summary a compaction actually carried forward — a semantic LLM
/// recap, or the lossy preview digest (attempt skipped, timed out, errored,
/// or returned empty). Surfaced so the degradation is observable instead of
/// silent. `OverflowRefused` is the provider rejecting the request for
/// exceeding ITS context limit — distinct because it is deterministic in the
/// history's size: an identically-sized retry fails identically, which the
/// caller uses to stop re-attempting until the history shrinks (a
/// 1.82M-token session otherwise re-fires the doomed 3 MB summarizer
/// request on every re-summary delta).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SummaryKind {
    Recap,
    Digest,
    OverflowRefused,
}

/// Whether a provider error is the "your request exceeds my context limit"
/// refusal — this summarizer's size-determinism test. The marker list is
/// [`shared::error::is_context_overflow_text`], the same one the runner's
/// overflow recovery classifies on, so the two verdicts cannot split. A
/// generic 400 matches none of the markers, which is what keeps a non-size
/// failure from counting as one (skipping retries on it would be wrong).
pub(crate) fn is_context_overflow_refusal(rendered_error: &str) -> bool {
    shared::error::is_context_overflow_text(rendered_error)
}

/// Replayed request-prefix sections for the **cache-warm** summarizer shape
/// . When present,
/// [`summarize_history_llm`] sends `[prefix messages…, instruction]` instead
/// of the cold `[summarizer prompt, transcript blob]` pair: the prefix is
/// byte-identical to sections of the run's own requests (system prompt,
/// autonomy preamble, briefs, then the older history compiled through the
/// same `compile_history`), so the provider's automatic KV prefix cache
/// serves everything up to the instruction — only the instruction and the
/// output are uncached. First compaction of a session gets full parity (no
/// checkpoint summary note existed in prior requests); re-compactions
/// diverge at the cursor note and hit a shorter prefix. The tool surface is
/// replayed too, since providers key the cache on the serialized request.
#[derive(Debug, Clone)]
pub(crate) struct WarmPrefix {
    /// System-role sections plus the compiled older history, in the run's
    /// request order.
    pub messages: Vec<ChatMessage>,
    /// The run's wire tool surface.
    pub tool_schemas: Vec<ToolSchema>,
}

/// Produce a semantic LLM recap of `older` (the pre-window message prefix).
///
/// Mirrors the one-shot pattern in `gateway/http/session_title.rs` and the
/// degrade-to-fallback pattern in `brain_router/prompt.rs`: builds the
/// request, calls `provider.chat(...)` inside a [`tokio::time::timeout`] of
/// `timeout`, clamps the result to [`MAX_SUMMARY_CHARS`], and on ANY error or
/// timeout falls back to [`format_preview_digest`] (today's lossy behavior).
/// The returned `String` is therefore always non-empty when `older` is
/// non-empty (the fallback is a pure function over the same slice), and empty
/// when `older` is empty.
///
/// Two request shapes:
/// - `warm: Some(_)` — replay the run's request prefix + trailing
///   [`shared::compaction::compaction_instruction`] (cache-warm; see
///   [`WarmPrefix`]). Usage (incl. cached input tokens) is logged so the
///   cache hit is observable.
/// - `warm: None` — the cold `[system, user(transcript)]` pair. Used when no
///   run prefix is composable (e.g. operator compaction outside a run).
///
/// This function never returns an error — compaction is best-effort, and the
/// caller ([`crate::runner`] context assembly) is on the critical run path.
pub(crate) async fn summarize_history_llm(
    provider: &Arc<dyn LLMProvider>,
    older: &[Message],
    timeout: Duration,
    warm: Option<&WarmPrefix>,
) -> String {
    summarize_history_llm_outcome(provider, older, timeout, warm)
        .await
        .0
}

/// [`summarize_history_llm`] with the outcome reported: `(summary, kind)` —
/// `kind` distinguishes a semantic recap from the lossy preview digest so
/// callers can surface the degradation instead of letting it ride silently.
pub(crate) async fn summarize_history_llm_outcome(
    provider: &Arc<dyn LLMProvider>,
    older: &[Message],
    timeout: Duration,
    warm: Option<&WarmPrefix>,
) -> (String, SummaryKind) {
    if older.is_empty() {
        return (String::new(), SummaryKind::Digest);
    }

    let (messages, tools): (Vec<ChatMessage>, Vec<ToolSchema>) = match warm {
        Some(prefix) => {
            let mut messages = prefix.messages.clone();
            messages.push(ChatMessage::text(
                "user",
                shared::compaction::compaction_instruction(),
            ));
            (messages, prefix.tool_schemas.clone())
        }
        None => {
            let transcript = render_for_summarizer(older);
            if transcript.is_empty() {
                return (format_preview_digest(older), SummaryKind::Digest);
            }
            (
                vec![
                    ChatMessage::text("system", SUMMARIZER_SYSTEM_PROMPT),
                    ChatMessage::text(
                        "user",
                        include_str!("../../../prompts/compaction-user.md")
                            .replace("{transcript}", &transcript),
                    ),
                ],
                Vec::new(),
            )
        }
    };

    let llm_result = tokio::time::timeout(
        timeout,
        provider.chat_with_output_cap(&messages, &tools, MAX_SUMMARY_OUTPUT_TOKENS),
    )
    .await;
    match llm_result {
        Ok(Ok(response)) => {
            if let Some(cached) = response.usage.cached_input_tokens {
                tracing::info!(
                    cached_input_tokens = cached,
                    prompt_tokens = response.usage.prompt_tokens,
                    "compaction LLM summary usage (cache-warm replay)"
                );
            }
            let mut summary = response.content;
            if summary.trim().is_empty() {
                warn!("compaction LLM returned empty content; falling back to preview digest");
                return (format_preview_digest(older), SummaryKind::Digest);
            }
            // Clamp to the char budget (on grapheme-ish boundaries via chars()).
            if summary.chars().count() > MAX_SUMMARY_CHARS {
                let truncated: String = summary.chars().take(MAX_SUMMARY_CHARS).collect();
                summary = truncated;
            }
            return (summary, SummaryKind::Recap);
        }
        Ok(Err(error)) => {
            if is_context_overflow_refusal(&error.to_string()) {
                warn!(
                    %error,
                    older_messages = older.len(),
                    "compaction LLM refused the oversized history (provider \
                     context limit); falling back to preview digest"
                );
                return (format_preview_digest(older), SummaryKind::OverflowRefused);
            }
            warn!(
                %error,
                "compaction LLM call failed; falling back to preview digest"
            )
        }
        Err(_elapsed) => {
            warn!(
                timeout_secs = timeout.as_secs(),
                "compaction LLM call timed out; falling back to preview digest"
            )
        }
    }
    (format_preview_digest(older), SummaryKind::Digest)
}

/// A cached auto-compaction summary, keyed per session. The auto path
/// re-enters compaction every turn once context pressure is sustained; without
/// a throttle, that would fire a full-prefix LLM summary call on every
/// iteration. [`CachedSummary`] records the older-prefix length the summary was
/// built from so the runner can reuse it until the prefix has grown by
/// `compaction_resummary_delta` messages.
#[derive(Debug, Clone)]
pub(crate) struct CachedSummary {
    /// Older-prefix message count the cached `summary` was generated from.
    pub older_count: usize,
    /// The summary text (LLM recap, or preview digest on fallback).
    pub summary: String,
}

// ---------------------------------------------------------------------------
// Context archives (compaction_strategy = "archive")
//
// The archive strategy replaces the paid summarizer with a lossless on-disk
// copy: the older prefix is rendered verbatim into the session workspace and
// the in-context summary becomes a pointer plus the preview digest. The
// session workspace (not the memory DB) is the destination because the
// agent's own read/grep tools are jailed to the workspace — SQLite history
// already holds the bytes, but only a workspace file is reachable by the
// model that needs it.

/// What a written context archive reports back to the compaction paths.
#[derive(Debug, Clone)]
pub struct WrittenArchive {
    /// Workspace-relative path of the archive file — the form the pointer
    /// names and the agent's file tools accept.
    pub relative_path: String,
    /// The preview digest of the archived prefix: the bounded table of
    /// contents that rides in context next to the pointer.
    pub digest: String,
}

/// Write `older` verbatim into the session workspace's archive directory and
/// return what the pointer summary needs. The file name is derived from the
/// content hash, so re-compacting an unchanged prefix rewrites the same path
/// instead of accumulating near-duplicates; the rewrite is idempotent and
/// refreshes mtime, which retention pruning ranks. Fails only on filesystem
/// errors — callers degrade to the preview digest, never fail the run.
pub fn write_context_archive(
    workspace_root: &Path,
    session_id: &str,
    older: &[Message],
    retention: usize,
) -> std::io::Result<WrittenArchive> {
    if older.is_empty() {
        return Ok(WrittenArchive {
            relative_path: String::new(),
            digest: String::new(),
        });
    }
    let stable_body = render_archive_stable_body(older);
    // The hash covers only the deterministic sections (index + transcript):
    // the header carries a creation timestamp, and hashing it would give an
    // unchanged prefix a new file name on every compaction.
    let hash = archive_content_hash(&stable_body);
    let archive_dir = workspace_root
        .join(".oxagent")
        .join("compaction")
        .join(session_id);
    std::fs::create_dir_all(&archive_dir)?;
    ensure_self_ignored(workspace_root)?;
    let file_name = format!("archive-{hash}.md");
    std::fs::write(
        archive_dir.join(&file_name),
        format!(
            "{}{}",
            render_archive_header(session_id, older.len()),
            stable_body
        ),
    )?;
    prune_archives(&archive_dir, retention);
    Ok(WrittenArchive {
        relative_path: format!(".oxagent/compaction/{session_id}/{file_name}"),
        digest: format_preview_digest(older),
    })
}

/// The in-context summary for the archive strategy: a pointer naming the file
/// and how to consult it, followed by the preview digest as a table of
/// contents. This text rides the checkpoint summary exactly where an LLM
/// recap would, so no prompt-assembly path needs to know the strategy.
pub fn archive_pointer_summary(archive: &WrittenArchive) -> String {
    let digest_section = if archive.digest.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nDigest of the archived prefix (table of contents):\n{}",
            archive.digest
        )
    };
    format!(
        "Context archive: the compacted prefix is preserved verbatim at \
         `{path}` (workspace-relative). Recover elided detail from it on \
         demand — grep the file for an identifier or phrase, then read the \
         surrounding lines. Do not read the whole file back into \
         context.{digest_section}",
        path = archive.relative_path,
        digest_section = digest_section,
    )
}

/// Drop a self-ignoring `.gitignore` (containing `*`) into the workspace's
/// `.oxagent` dir when absent, so context archives never ride the operator's
/// commits in repositories that do not ignore `.oxagent/` themselves. Never
/// overwrites: an operator-curated ignore file wins.
fn ensure_self_ignored(workspace_root: &Path) -> std::io::Result<()> {
    let dot_agent_dir = workspace_root.join(".oxagent");
    let ignore_path = dot_agent_dir.join(".gitignore");
    if ignore_path.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(&dot_agent_dir)?;
    std::fs::write(ignore_path, "*\n")
}

/// Keep the newest `retention` archives in `archive_dir`; `0` keeps all.
/// Best-effort: individual prune failures are logged, never propagated —
/// retention is housekeeping, and failing a compaction over it would trade
/// the run's context for nothing.
fn prune_archives(archive_dir: &Path, retention: usize) {
    if retention == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(archive_dir) else {
        return;
    };
    let mut archived: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("archive-") && name.ends_with(".md")
        })
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, entry.path()))
        })
        .collect();
    if archived.len() <= retention {
        return;
    }
    archived.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (_, path) in archived.into_iter().skip(retention) {
        if let Err(error) = std::fs::remove_file(&path) {
            warn!(%error, path = %path.display(), "context archive prune failed");
        }
    }
}

/// The timestamped header. Kept out of the content hash on purpose — see
/// [`write_context_archive`].
fn render_archive_header(session_id: &str, message_count: usize) -> String {
    let mut header = String::with_capacity(256);
    header.push_str("# OxAgent context archive\n\n");
    header.push_str(&format!("- session: {session_id}\n"));
    header.push_str(&format!("- created: {}\n", chrono::Utc::now().to_rfc3339()));
    header.push_str(&format!("- messages: {message_count} (oldest first)\n"));
    header.push_str(
        "\nThis file is the verbatim prefix a context compaction cut away. Consult \
         it with targeted reads: grep for an identifier or phrase, then read the \
         lines around the hit. Reading the whole file back into context defeats \
         its purpose.\n\n",
    );
    header
}

/// The deterministic body (index + transcript): identical for an identical
/// prefix, which is what the content hash and file name derive from.
fn render_archive_stable_body(older: &[Message]) -> String {
    let mut body = String::with_capacity(older.iter().map(message_size).sum::<usize>() + 2048);
    body.push_str("## Index\n\n```text\n");
    for (index, message) in older.iter().enumerate() {
        body.push_str(&archive_index_line(index, message));
        body.push('\n');
    }
    body.push_str("```\n\n## Transcript\n\n");
    for (index, message) in older.iter().enumerate() {
        body.push_str(&archive_transcript_entry(index, message));
        body.push('\n');
    }
    body
}

fn message_size(message: &Message) -> usize {
    message.content.len().saturating_add(512)
}

/// One index line per message: `[0007] Asst — excerpt · call edit · read:ok`.
/// The message number matches the transcript header, so an index hit maps
/// directly to the verbatim entry below it.
fn archive_index_line(index: usize, message: &Message) -> String {
    let mut line = format!(
        "[{:04}] {}",
        index + 1,
        shared::compaction::role_label(message.role)
    );
    let excerpt = single_line_excerpt(&message.content, 100);
    if !excerpt.is_empty() {
        line.push_str(" — ");
        line.push_str(&excerpt);
    }
    if let Some(calls) = &message.tool_calls {
        for call in calls {
            line.push_str(&format!(" · call {}", call.name));
        }
    }
    if let Some(results) = &message.tool_results {
        for result in results {
            let failed = result
                .error
                .as_deref()
                .is_some_and(|error| !error.is_empty());
            let status = if failed { "error" } else { "ok" };
            line.push_str(&format!(" · {}:{}", result.tool_name, status));
        }
    }
    line
}

/// Collapse whitespace and cap at `max_chars`. Index lines only — the
/// transcript carries the verbatim content.
fn single_line_excerpt(content: &str, max_chars: usize) -> String {
    let collapsed = content.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(max_chars).collect()
}

/// The verbatim transcript entry: timestamped header, message content, tool
/// calls, and tool results, each fenced so no embedded backtick run can
/// break the document.
fn archive_transcript_entry(index: usize, message: &Message) -> String {
    let mut entry = format!(
        "### [{:04}] {} — {}\n",
        index + 1,
        shared::compaction::role_label(message.role),
        message.timestamp.to_rfc3339()
    );
    if !message.content.is_empty() {
        entry.push_str(&fenced_block(&message.content, ""));
    }
    if let Some(calls) = &message.tool_calls {
        for call in calls {
            entry.push_str(&format!("\n**tool call** `{}`\n", call.name));
            entry.push_str(&fenced_block(&call.arguments.to_string(), "json"));
        }
    }
    if let Some(results) = &message.tool_results {
        for result in results {
            let failed = result
                .error
                .as_deref()
                .is_some_and(|error| !error.is_empty());
            if failed {
                entry.push_str(&format!(
                    "\n**tool result** `{}` — error\n",
                    result.tool_name
                ));
                if let Some(error) = result.error.as_deref() {
                    entry.push_str(&fenced_block(error, ""));
                }
            } else {
                entry.push_str(&format!("\n**tool result** `{}`\n", result.tool_name));
                entry.push_str(&fenced_block(&result.output, ""));
            }
            if let Some(data) = &result.data {
                entry.push_str(&fenced_block(&data.to_string(), "json"));
            }
        }
    }
    entry
}

/// Wrap `content` in a code fence one backtick longer than the longest run
/// inside it, so the fence can never be closed early.
fn fenced_block(content: &str, language: &str) -> String {
    let fence = "`".repeat(longest_backtick_run(content).saturating_add(1).max(3));
    let mut block = String::with_capacity(content.len() + (fence.len() * 2) + 8);
    block.push_str(&fence);
    block.push_str(language);
    block.push('\n');
    block.push_str(content);
    if !content.ends_with('\n') {
        block.push('\n');
    }
    block.push_str(&fence);
    block.push('\n');
    block
}

fn longest_backtick_run(text: &str) -> usize {
    let mut longest = 0;
    let mut current = 0;
    for character in text.chars() {
        if character == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest
}

/// Content hash of the rendered body, truncated for the file name: identical
/// prefixes produce identical archive files.
fn archive_content_hash(body: &str) -> String {
    let digest = Sha256::digest(body.as_bytes());
    let hex: String = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .concat();
    hex[..16].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use futures::stream::{self, Stream};
    use llm_providers::{ChatChunk, ChatResponse, ProviderType, TokenUsage, ToolSchema};
    use shared::error::{Error, Result};
    use shared::types::{Message, MessageRole};
    use std::pin::Pin;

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

    fn archive_messages() -> Vec<Message> {
        vec![
            msg(MessageRole::User, "please fix the login bug in auth.rs"),
            Message {
                tool_calls: Some(vec![shared::types::ToolCall {
                    id: "call-1".to_string(),
                    name: "read".to_string(),
                    arguments: serde_json::json!({"path": "src/auth.rs"}),
                }]),
                ..msg(MessageRole::Assistant, "")
            },
            msg(MessageRole::Tool, "fn login() { /* elided wire view */ }"),
        ]
    }

    fn session_archive_dir(root: &std::path::Path, session: &str) -> std::path::PathBuf {
        root.join(".oxagent").join("compaction").join(session)
    }

    #[test]
    fn context_archive_writes_verbatim_transcript_with_index() {
        let root = tempfile::tempdir().unwrap();
        let written =
            write_context_archive(root.path(), "session-a", &archive_messages(), 5).unwrap();
        assert!(written
            .relative_path
            .starts_with(".oxagent/compaction/session-a/archive-"));
        assert!(written.relative_path.ends_with(".md"));
        assert!(written.digest.contains("login bug"));
        let body = std::fs::read_to_string(root.path().join(&written.relative_path)).unwrap();
        assert!(body.contains("# OxAgent context archive"));
        assert!(body.contains("- session: session-a"));
        // Index lines map one-to-one onto transcript entries.
        assert!(body.contains("[0001] User — please fix the login bug"));
        assert!(body.contains("[0002] Asst · call read"));
        assert!(body.contains("[0003] Tool"));
        assert!(body.contains("### [0001] User — "));
        assert!(body.contains("**tool call** `read`"));
        assert!(body.contains("\"path\":\"src/auth.rs\""));
        assert!(body.contains("fn login() { /* elided wire view */ }"));
    }

    #[test]
    fn context_archive_reuses_one_file_for_an_unchanged_prefix() {
        let root = tempfile::tempdir().unwrap();
        let older = vec![msg(MessageRole::User, "same prefix")];
        let first = write_context_archive(root.path(), "s", &older, 5).unwrap();
        let second = write_context_archive(root.path(), "s", &older, 5).unwrap();
        assert_eq!(first.relative_path, second.relative_path);
        let entries = std::fs::read_dir(session_archive_dir(root.path(), "s"))
            .unwrap()
            .count();
        assert_eq!(entries, 1, "an unchanged prefix must not accumulate files");
    }

    #[test]
    fn context_archive_prunes_beyond_retention_keeping_the_newest() {
        let root = tempfile::tempdir().unwrap();
        for turn in 0..4 {
            let older = vec![msg(MessageRole::User, &format!("turn {turn}"))];
            write_context_archive(root.path(), "s", &older, 2).unwrap();
            // Distinct mtimes so pruning's newest-first ranking is stable.
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let entries: Vec<_> = std::fs::read_dir(session_archive_dir(root.path(), "s"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(entries.len(), 2, "retention 2 keeps exactly the newest two");
        for entry in &entries {
            let body = std::fs::read_to_string(entry.path()).unwrap();
            assert!(
                body.contains("turn 2") || body.contains("turn 3"),
                "a pruned-survivor must be a newest archive: {body}"
            );
        }
    }

    #[test]
    fn context_archive_leaves_a_self_ignoring_gitignore_once() {
        let root = tempfile::tempdir().unwrap();
        write_context_archive(root.path(), "s", &[msg(MessageRole::User, "x")], 5).unwrap();
        let ignore = root.path().join(".oxagent").join(".gitignore");
        assert_eq!(std::fs::read_to_string(&ignore).unwrap(), "*\n");
        // An operator-curated ignore file is never overwritten.
        std::fs::write(&ignore, "custom\n").unwrap();
        write_context_archive(root.path(), "s", &[msg(MessageRole::User, "y")], 5).unwrap();
        assert_eq!(std::fs::read_to_string(&ignore).unwrap(), "custom\n");
    }

    #[test]
    fn context_archive_with_empty_prefix_writes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let written = write_context_archive(root.path(), "s", &[], 5).unwrap();
        assert!(written.relative_path.is_empty());
        assert!(written.digest.is_empty());
        assert!(
            !root.path().join(".oxagent").exists(),
            "nothing to archive means no directory side effects"
        );
    }

    #[test]
    fn archive_pointer_summary_names_the_path_and_carries_the_digest() {
        let archive = WrittenArchive {
            relative_path: ".oxagent/compaction/s/archive-0123456789abcdef.md".to_string(),
            digest: "[User] hello".to_string(),
        };
        let pointer = archive_pointer_summary(&archive);
        assert!(pointer.contains(".oxagent/compaction/s/archive-0123456789abcdef.md"));
        assert!(pointer.contains("[User] hello"));
        assert!(pointer.contains("grep"));
        assert!(pointer.contains("Do not read the whole file"));
    }

    #[test]
    fn fenced_block_widens_past_the_longest_embedded_backtick_run() {
        let block = fenced_block("```js\ncode\n```", "");
        assert!(block.starts_with("````\n"));
        assert!(block.trim_end().ends_with("````"));
        let plain = fenced_block("no backticks", "text");
        assert!(plain.starts_with("```text\n"));
    }

    /// A mock provider whose `chat` behavior is configurable per-instance.
    struct MockProvider {
        /// What `chat` returns. `Ok(content)` -> success with that content;
        /// `Err(msg)` -> provider error. Uses a std Result (not shared::Result)
        /// so the mock can carry a plain error string without constructing an
        /// `Error` until the trait method is actually called.
        chat_result: std::sync::Mutex<std::result::Result<String, String>>,
        /// How long `chat` sleeps before resolving. Exceeding the caller's
        /// timeout exercises the timeout fallback.
        delay: Duration,
        /// Every (messages, tools) pair `chat` was called with, in order —
        /// lets tests pin the request shape (cold pair vs cache-warm replay).
        captured: std::sync::Mutex<Vec<(Vec<ChatMessage>, Vec<ToolSchema>)>>,
        /// Every output cap `chat_with_output_cap` was called with, in order —
        /// lets tests pin that the summary request carries the ceiling.
        captured_caps: std::sync::Mutex<Vec<u64>>,
    }

    impl MockProvider {
        fn success(content: &str) -> Arc<Self> {
            Arc::new(Self {
                chat_result: std::sync::Mutex::new(Ok(content.to_string())),
                delay: Duration::ZERO,
                captured: std::sync::Mutex::new(Vec::new()),
                captured_caps: std::sync::Mutex::new(Vec::new()),
            })
        }
        fn failing(error: &str) -> Arc<Self> {
            Arc::new(Self {
                chat_result: std::sync::Mutex::new(Err(error.to_string())),
                delay: Duration::ZERO,
                captured: std::sync::Mutex::new(Vec::new()),
                captured_caps: std::sync::Mutex::new(Vec::new()),
            })
        }
        fn delayed(delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                chat_result: std::sync::Mutex::new(Ok("late summary".to_string())),
                delay,
                captured: std::sync::Mutex::new(Vec::new()),
                captured_caps: std::sync::Mutex::new(Vec::new()),
            })
        }
        fn captured(&self) -> (Vec<ChatMessage>, Vec<ToolSchema>) {
            self.captured
                .lock()
                .unwrap()
                .last()
                .cloned()
                .unwrap_or_default()
        }
        fn captured_caps(&self) -> Vec<u64> {
            self.captured_caps.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl LLMProvider for MockProvider {
        async fn chat_stream(
            &self,
            _messages: &[llm_providers::ChatMessage],
            _tools: &[ToolSchema],
        ) -> Result<Pin<Box<dyn Stream<Item = Result<ChatChunk>> + Send>>> {
            Ok(Box::pin(stream::empty()))
        }
        async fn chat(
            &self,
            messages: &[llm_providers::ChatMessage],
            tools: &[ToolSchema],
        ) -> Result<ChatResponse> {
            self.captured
                .lock()
                .unwrap()
                .push((messages.to_vec(), tools.to_vec()));
            if self.delay > Duration::ZERO {
                tokio::time::sleep(self.delay).await;
            }
            match self.chat_result.lock().unwrap().clone() {
                Ok(content) => Ok(ChatResponse {
                    content,
                    tool_calls: None,
                    finish_reason: Some("stop".to_string()),
                    usage: TokenUsage {
                        prompt_tokens: 0,
                        completion_tokens: 0,
                        total_tokens: 0,
                        reasoning_tokens: None,
                        total_tokens_source: llm_providers::TokenCountSource::Unknown,
                        cached_input_tokens: None,
                        cache_write_tokens: None,
                        cache_miss_tokens: None,
                        raw_usage: None,
                        provider_attempts: None,
                    },
                    reasoning_content: None,
                }),
                Err(msg) => Err(Error::Llm(msg)),
            }
        }
        async fn chat_with_output_cap(
            &self,
            messages: &[llm_providers::ChatMessage],
            tools: &[ToolSchema],
            max_output_tokens: u64,
        ) -> Result<ChatResponse> {
            self.captured_caps.lock().unwrap().push(max_output_tokens);
            self.chat(messages, tools).await
        }
        fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
            Arc::new(Self {
                chat_result: std::sync::Mutex::new(self.chat_result.lock().unwrap().clone()),
                delay: self.delay,
                captured: std::sync::Mutex::new(self.captured.lock().unwrap().clone()),
                captured_caps: std::sync::Mutex::new(Vec::new()),
            })
        }
        fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
            Arc::new(Self {
                chat_result: std::sync::Mutex::new(self.chat_result.lock().unwrap().clone()),
                delay: self.delay,
                captured: std::sync::Mutex::new(self.captured.lock().unwrap().clone()),
                captured_caps: std::sync::Mutex::new(Vec::new()),
            })
        }
        fn model(&self) -> &str {
            "mock"
        }
        fn provider_name(&self) -> &str {
            "mock"
        }
        fn provider_type(&self) -> ProviderType {
            ProviderType::Local
        }
        async fn health_check(&self) -> bool {
            true
        }
    }

    fn sample_older() -> Vec<Message> {
        vec![
            msg(MessageRole::User, "set up the auth module with JWT"),
            msg(MessageRole::Tool, "cargo check passed"),
            msg(
                MessageRole::Assistant,
                "added jwt signing helper in src/auth.rs",
            ),
        ]
    }

    #[tokio::test]
    async fn image_history_surfaces_placeholder_markers_to_the_summarizer() {
        // an image-bearing older prefix must tell the summarizer the
        // images existed — named placeholders in the rendered transcript —
        // because the recap is the only carrier they have once the prefix is
        // summarized away (dsh compaction-image-offload parity).
        let mut image_turn = msg(MessageRole::User, "look at this layout");
        image_turn.attachments = vec![shared::types::MessageAttachment {
            kind: shared::types::AttachmentKind::Image,
            name: "fixtures/pagoda.png".to_string(),
            path: "fixtures/pagoda.png".to_string(),
            mime_type: Some("image/png".to_string()),
            text_excerpt: None,
        }];
        let mut older = sample_older();
        older.insert(1, image_turn);

        let mock = MockProvider::success("recap mentions the layout screenshot");
        let provider: Arc<dyn LLMProvider> = mock.clone();
        let (summary, kind) =
            summarize_history_llm_outcome(&provider, &older, AUTO_SUMMARY_TIMEOUT, None).await;
        assert_eq!(kind, SummaryKind::Recap);
        assert_eq!(summary, "recap mentions the layout screenshot");
        let (messages, _) = mock.captured();
        let user_prompt = messages[1].content.text_content();
        assert!(
            user_prompt.contains("[User image omitted: fixtures/pagoda.png]"),
            "{user_prompt}"
        );
    }

    #[tokio::test]
    async fn llm_success_returns_model_content() {
        let provider: Arc<dyn LLMProvider> =
            MockProvider::success("- Goal: JWT auth\n- Done: src/auth.rs signing helper");
        let out =
            summarize_history_llm(&provider, &sample_older(), AUTO_SUMMARY_TIMEOUT, None).await;
        assert!(out.contains("JWT auth"));
        assert!(out.contains("src/auth.rs"));
    }

    #[tokio::test]
    async fn llm_failure_falls_back_to_preview_digest() {
        let provider: Arc<dyn LLMProvider> = MockProvider::failing("boom");
        let out =
            summarize_history_llm(&provider, &sample_older(), AUTO_SUMMARY_TIMEOUT, None).await;
        // Preview digest skips tool messages but includes the user/assistant lines.
        assert!(out.starts_with("Earlier conversation summary:"));
        assert!(out.contains("[User] set up the auth module with JWT"));
    }

    #[tokio::test]
    async fn llm_timeout_falls_back_to_preview_digest() {
        // Provider sleeps 200ms; caller timeout is 50ms -> timeout fires.
        let provider: Arc<dyn LLMProvider> = MockProvider::delayed(Duration::from_millis(200));
        let out =
            summarize_history_llm(&provider, &sample_older(), Duration::from_millis(50), None)
                .await;
        assert!(out.starts_with("Earlier conversation summary:"));
        assert!(out.contains("[User] set up the auth module with JWT"));
    }

    #[tokio::test]
    async fn llm_empty_content_falls_back_to_preview_digest() {
        let provider: Arc<dyn LLMProvider> = MockProvider::success("   ");
        let out =
            summarize_history_llm(&provider, &sample_older(), AUTO_SUMMARY_TIMEOUT, None).await;
        assert!(out.starts_with("Earlier conversation summary:"));
    }

    #[tokio::test]
    async fn llm_success_clamps_overlong_content() {
        let long = "x".repeat(MAX_SUMMARY_CHARS * 2);
        let provider: Arc<dyn LLMProvider> = MockProvider::success(&long);
        let out =
            summarize_history_llm(&provider, &sample_older(), AUTO_SUMMARY_TIMEOUT, None).await;
        assert_eq!(out.chars().count(), MAX_SUMMARY_CHARS);
    }

    #[tokio::test]
    async fn summary_request_carries_the_output_cap() {
        let mock = MockProvider::success("terse recap");
        let provider: Arc<dyn LLMProvider> = mock.clone();
        let (_, kind) =
            summarize_history_llm_outcome(&provider, &sample_older(), AUTO_SUMMARY_TIMEOUT, None)
                .await;
        assert_eq!(kind, SummaryKind::Recap);
        assert_eq!(mock.captured_caps(), vec![MAX_SUMMARY_OUTPUT_TOKENS]);
    }

    #[test]
    fn summary_output_cap_covers_the_char_clamp() {
        // Worst case one token per character: the ceiling must cover the
        // post-hoc clamp, or a summary the clamp would keep could never be
        // requested in one call.
        assert!(MAX_SUMMARY_OUTPUT_TOKENS as usize >= MAX_SUMMARY_CHARS);
    }

    #[tokio::test]
    async fn empty_older_returns_empty_without_calling_llm() {
        // A failing provider would error if called; empty input must short-circuit.
        let provider: Arc<dyn LLMProvider> = MockProvider::failing("should not be called");
        let out = summarize_history_llm(&provider, &[], AUTO_SUMMARY_TIMEOUT, None).await;
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn outcome_reports_recap_on_success_and_digest_on_fallback() {
        let ok: Arc<dyn LLMProvider> = MockProvider::success("real recap");
        let (summary, kind) =
            summarize_history_llm_outcome(&ok, &sample_older(), AUTO_SUMMARY_TIMEOUT, None).await;
        assert_eq!(kind, SummaryKind::Recap);
        assert_eq!(summary, "real recap");

        let late: Arc<dyn LLMProvider> = MockProvider::delayed(Duration::from_millis(200));
        let (_, kind) =
            summarize_history_llm_outcome(&late, &sample_older(), Duration::from_millis(50), None)
                .await;
        assert_eq!(kind, SummaryKind::Digest);
    }

    #[tokio::test]
    async fn a_context_length_refusal_is_overflow_refused_not_plain_digest() {
        // OpenRouter's rendered body for a history
        // past the provider's limit. This refusal is deterministic in the
        // request's size — the caller keys its re-attempt skip on it, so it
        // must be distinguishable from an ordinary error (whose retry may
        // succeed) and from a timeout.
        let refused: Arc<dyn LLMProvider> = MockProvider::failing(
            "HTTP error: 400 Bad Request: {\"error\": {\"message\": \"This \
             endpoint's maximum context length is 1000000 tokens. However, you \
             requested about 1820854 tokens. Reduce the length.\", \"code\": 400}}",
        );
        let (summary, kind) =
            summarize_history_llm_outcome(&refused, &sample_older(), AUTO_SUMMARY_TIMEOUT, None)
                .await;
        assert_eq!(kind, SummaryKind::OverflowRefused);
        assert!(!summary.is_empty(), "the digest fallback still serves text");

        // An ordinary 400 is NOT the refusal class — its failure is not
        // size-deterministic, and skipping retries on it would be wrong.
        let generic: Arc<dyn LLMProvider> =
            MockProvider::failing("HTTP error: 400 Bad Request: invalid request shape");
        let (_, kind) =
            summarize_history_llm_outcome(&generic, &sample_older(), AUTO_SUMMARY_TIMEOUT, None)
                .await;
        assert_eq!(kind, SummaryKind::Digest);
    }

    #[test]
    fn the_refusal_matcher_takes_only_the_size_limit_bodies() {
        assert!(is_context_overflow_refusal(
            "This endpoint's maximum context length is 1000000 tokens"
        ));
        assert!(is_context_overflow_refusal(
            "prompt is too long: 200001 > 200000"
        ));
        // The error-code phrasing the runner's overflow recovery already
        // classified: the summarizer's own tight copy missed it, so a
        // size-deterministic refusal was retried. One shared list answers
        // both callers now.
        assert!(is_context_overflow_refusal(
            "HTTP error: 400 Bad Request: context_length_exceeded"
        ));
        assert!(!is_context_overflow_refusal(
            "HTTP error: 429 Too Many Requests"
        ));
        assert!(!is_context_overflow_refusal(
            "HTTP error: 400 Bad Request: bad tool call"
        ));
    }

    #[test]
    fn latency_observer_tracks_the_recent_tail_with_a_bounded_window() {
        let observer = SummaryLatency::default();
        assert_eq!(observer.tail(), None, "unknown until the first sample");
        observer.observe(Duration::from_secs(2));
        observer.observe(Duration::from_secs(30));
        assert_eq!(observer.tail(), Some(Duration::from_secs(30)));
        // The window is bounded: the oldest sample ages out, and the tail
        // follows the recent samples down.
        for secs in 1..=8 {
            observer.observe(Duration::from_secs(secs));
        }
        assert_eq!(observer.tail(), Some(Duration::from_secs(8)));
    }

    #[test]
    fn budget_resolves_from_the_observed_tail() {
        // No data — the constant (floor and default).
        assert_eq!(
            resolve_auto_summary_budget(None),
            Some(AUTO_SUMMARY_TIMEOUT)
        );
        // Fast provider: floored at the constant — no hot-path regression.
        assert_eq!(
            resolve_auto_summary_budget(Some(Duration::from_secs(5))),
            Some(AUTO_SUMMARY_TIMEOUT)
        );
        // Moderately slow provider: widened so the recap can actually land
        // (this is the case the constant 20 s budget was losing).
        assert_eq!(
            resolve_auto_summary_budget(Some(Duration::from_secs(25))),
            Some(Duration::from_secs(75))
        );
        // Exactly at the ceiling still fits.
        assert_eq!(
            resolve_auto_summary_budget(Some(Duration::from_secs(30))),
            Some(AUTO_SUMMARY_BUDGET_CEILING)
        );
        // Beyond it: hopeless — skip the attempt entirely.
        assert_eq!(
            resolve_auto_summary_budget(Some(Duration::from_secs(31))),
            None
        );
    }

    #[tokio::test]
    async fn warm_shape_replays_prefix_and_ends_with_instruction() {
        // Cache-warm shape: the provider receives [prefix messages…, final
        // instruction] with the replayed tool surface — never the cold
        // [summarizer prompt, transcript blob] pair.
        let mock = MockProvider::success("recap");
        let provider: Arc<dyn LLMProvider> = mock.clone();
        let prefix = WarmPrefix {
            messages: vec![
                ChatMessage::text("system", "you are the run system prompt"),
                ChatMessage::text("system", "autonomy line"),
                ChatMessage::text("user", "older user turn"),
            ],
            tool_schemas: vec![ToolSchema {
                name: "read".to_string(),
                description: "read a file".to_string(),
                parameters: std::sync::Arc::new(serde_json::json!({"type": "object"})),
            }],
        };
        let out = summarize_history_llm(
            &provider,
            &sample_older(),
            AUTO_SUMMARY_TIMEOUT,
            Some(&prefix),
        )
        .await;
        assert_eq!(out, "recap");
        let (messages, tools) = mock.captured();
        assert_eq!(messages.len(), 4, "3 replayed + 1 instruction");
        assert_eq!(
            messages[0].content.text_content(),
            "you are the run system prompt"
        );
        assert_eq!(messages[1].content.text_content(), "autonomy line");
        assert_eq!(messages[2].content.text_content(), "older user turn");
        assert_eq!(messages[3].role, "user");
        let instruction = messages[3].content.text_content();
        // The recap contract rides in the instruction — same keys the cold
        // shape's system prompt carries.
        for key in ["user_intent", "files", "errors_and_fixes", "pending_tasks"] {
            assert!(instruction.contains(key), "instruction missing {key}");
        }
        assert!(instruction.contains("Reply with the recap only"));
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "read");
    }

    #[tokio::test]
    async fn cold_shape_stays_the_summarizer_pair_with_no_tools() {
        // The None (no composable prefix) request shape is unchanged: the
        // summarizer system prompt + transcript user message, no tools.
        let mock = MockProvider::success("recap");
        let provider: Arc<dyn LLMProvider> = mock.clone();
        summarize_history_llm(&provider, &sample_older(), AUTO_SUMMARY_TIMEOUT, None).await;
        let (messages, tools) = mock.captured();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "system");
        assert!(messages[0].content.text_content().contains("user_intent"));
        assert_eq!(messages[1].role, "user");
        assert!(tools.is_empty());
    }
}
