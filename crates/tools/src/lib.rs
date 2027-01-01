//! Tool system used by the OxAgent runtime.
//! Defines the immutable tool catalog, tool trait, and built-in tools.
//!
//! ## Model experience
//!
//! The model sees one catalog entry per admitted tool — name, description, and
//! JSON schema — and nothing else about the implementation. Whether a call is
//! allowed, denied, or escalated for approval is the runtime's decision, and it
//! reaches the model as a tool result it can read and act on. A large result is
//! truncated to the wire view with the full output spooled and named, so the
//! model sees one bounded payload plus a path it can re-read through the file
//! tools. Plan mode rejects mutations by enforcement, not by hiding tools, so a
//! mutation attempt returns a typed refusal rather than a missing tool.
//!
//! ## Known limitations
//!
//! - Descriptions and schemas are wire budget: every byte ships on every call,
//!   so a new tool competes with conversation history for the model's context.
//! - Truncation is part of the persisted contract — the stored result equals
//!   the wire view, and the spool is pruned (`agent.spool_retention`, default
//!   64 files) oldest-first.
//! - Domain admission is keyword and operator-stamp based, so a tool the model
//!   would have used can be absent because the request never named its domain.
//! - The default command policy is an allowlist: an unlisted command needs an
//!   approval, and `network: true` is refused under unattended + confined.
//! - macOS and Linux sandboxing are enforced rungs; Windows isolation is
//!   advisory, and `sandbox = "off"` is rejected rather than accepted.

pub mod benchmark_control;
mod builtin;
mod catalog;
pub mod process_jobs;
pub mod provider_setup;
mod tool_context;

pub use builtin::*;
pub use catalog::*;
pub use process_jobs::{
    new_job_id, JobNotice, ProcessJobRecord, ProcessJobRegistry, ProcessJobState, ProcessJobStatus,
    JOB_ID_PREFIX,
};
pub use tool_context::*;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use shared::error::Result;
use shared::types::ToolResult;

/// How a tool may be dispatched against the other calls in one model response.
///
/// `Serial` is the default and the safe answer: the call runs in the ordered
/// walk, alone, at the position the response gave it. `Parallel` marks a call
/// with no workspace side effects and no approval float — a pure read or a
/// bookkeeping write — so a response made entirely of `Parallel` calls runs as
/// one bounded wave while the results still land in call order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolConcurrency {
    Serial,
    Parallel,
}

/// Trait for all tools that can be invoked by the agent
#[async_trait]
pub trait Tool: Send + Sync + std::fmt::Debug {
    /// Get the tool's name (used in tool calls)
    fn name(&self) -> &str;

    /// Get the tool's JSON schema for LLM function calling
    fn schema(&self) -> ToolSchema;

    /// Execute the tool with the given parameters
    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult>;

    /// Whether this tool mutates the workspace (and therefore must never join a
    /// [`ToolConcurrency::Parallel`] wave, and warrants a post-run change
    /// verification). Defaults to `false`; mutation tools override.
    fn is_mutation(&self) -> bool {
        false
    }

    /// Whether this call may share a dispatch wave with the other calls of the
    /// same model response (see [`ToolConcurrency`]). Defaults to `Serial`.
    ///
    /// `Parallel` is a promise the dispatcher checks rather than trusts: a tool
    /// that claims it must also report `is_mutation() == false` and must never
    /// request approval — two parallel calls would float two approvals at once
    /// and neither would be the operator's actual decision order.
    fn concurrency(&self) -> ToolConcurrency {
        ToolConcurrency::Serial
    }

    /// Whether one *invocation* may join a dispatch wave. Defaults to the
    /// static class (`Parallel` and non-mutating). Tools whose argument shape
    /// decides — `process_exec` and its read-only commands — refine here;
    /// the dispatcher still re-checks `is_mutation()` and the wave broker
    /// still refuses any approval request.
    fn dispatch_is_parallel_safe(&self, _params: &serde_json::Value) -> bool {
        self.concurrency() == ToolConcurrency::Parallel && !self.is_mutation()
    }

    /// Cooperative per-dispatch time limit in milliseconds. The runner cuts
    /// a dispatch off at its declared limit and hands the model
    /// `Error: tool call timed out after <ms>ms` (dsh
    /// tool-call-timeout-policy wording), so it can retry, adjust, or give
    /// up without waiting out the turn deadline. `None` — the default —
    /// dispatches untouched: the tool's own internal bounds (the web
    /// client's 30 s request timeout, process jobs' kill-at, MCP
    /// per-request timeouts) and the turn deadline still apply. Declare a
    /// limit only for tools without a bound of their own; delegation tools
    /// (swarm, consult) stay undeclared because a legitimate delegated run
    /// can outlast any fixed limit.
    fn timeout_ms(&self) -> Option<u64> {
        None
    }
}

/// Largest surface a tool's distilled one-line description may show: the
/// truncated-word-boundary cut in [`ToolSchema::short_line`] bounds the
/// non-curated fallback, and the drift guards bound a curated line to the
/// same number so both paths of that contract agree.
pub const SHORT_LINE_MAX: usize = 140;

/// Tool schema for LLM function calling
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    /// Optional one-line distilled summary, used in place of the full prose
    /// `description` when building a *textual* tool list for capable
    /// (native function-calling) models. The full description still ships to
    /// the model in the structured `tools` field, so the distilled line is
    /// a model-visible index, not a replacement for the wire schema.
    ///
    /// Absent for tools without a curated line (e.g. MCP tools) — callers fall
    /// back to [`ToolSchema::short_line`], which truncates the first line of
    /// the prose description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_description: Option<&'static str>,
    /// JSON Schema describing the tool's parameters.
    ///
    /// `Arc<Value>` rather than `Value` because the schema is **static** (built
    /// once per tool, identical every run) but is cloned into every LLM request
    /// body on every iteration (`serialize_tools` in `llm-providers`). A deep
    /// `Value::clone` copies the whole JSON-Schema tree (~970 ns, dozens of
    /// allocations for a typical schema); `Arc::clone` is a refcount bump
    /// (~9 ns, zero allocations). The wire format is identical (serde
    /// serializes `Arc<Value>` as the inner JSON value).
    pub parameters: std::sync::Arc<serde_json::Value>,
}

impl ToolSchema {
    pub fn new(name: &str, description: &str, parameters: serde_json::Value) -> Self {
        Self {
            name: name.to_string(),
            description: description.to_string(),
            short_description: None,
            parameters: std::sync::Arc::new(parameters),
        }
    }

    /// Attach a curated one-line distilled summary (see
    /// [`ToolSchema::short_description`]).
    pub fn with_short_description(mut self, short: &'static str) -> Self {
        self.short_description = Some(short);
        self
    }

    /// The one-line distilled summary for a textual tool list: the curated
    /// [`ToolSchema::short_description`] when present, otherwise the first line
    /// of the prose description truncated on a word boundary. Never empty when
    /// the description is non-empty.
    pub fn short_line(&self) -> &str {
        match self.short_description {
            Some(short) => short,
            None => truncated_word_boundary(
                self.description
                    .lines()
                    .next()
                    .unwrap_or(self.name.as_str()),
                SHORT_LINE_MAX,
            ),
        }
    }
}

/// Truncate `text` to at most `max` bytes, cutting at the last whitespace
/// before `max` so the slice stays on a word boundary (dropping to a hard cut
/// when the first word alone is longer than `max`). The caller guarantees the
/// result is a `&str` at a char boundary.
fn truncated_word_boundary(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    // Slice to the nearest char boundary at or before `max` so the fallback
    // holds for non-ASCII descriptions too (`max` is an approximate target).
    let boundary = text
        .char_indices()
        .find_map(|(idx, _)| (idx >= max).then_some(idx))
        .unwrap_or(text.len());
    let head = &text[..boundary];
    match head.rfind(char::is_whitespace) {
        Some(pos) if pos > 0 => &text[..pos],
        _ => head,
    }
}

pub use shared::types::{workspace_tool_contracts, ToolContract, WORKSPACE_TOOL_SURFACE_VERSION};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_line_returns_curated_distilled_description() {
        let schema = ToolSchema::new(
            "read",
            "Read one text file inside the workspace.\nMore prose follows.",
            serde_json::json!({}),
        )
        .with_short_description("Read a file, optionally a line range.");
        assert_eq!(schema.short_line(), "Read a file, optionally a line range.");
    }

    #[test]
    fn short_line_falls_back_to_truncated_first_line() {
        let long = "A very long prose description for a tool that has no curated \
                    one-line distilled summary and so must be truncated down by \
                    the fallback word boundary cut before it is rendered";
        assert!(
            long.len() > SHORT_LINE_MAX,
            "fixture must exceed the cutoff"
        );
        let schema = ToolSchema::new("no_short", long, serde_json::json!({}));
        let short = schema.short_line();
        assert!(short.len() <= SHORT_LINE_MAX);
        assert!(
            long.starts_with(short),
            "fallback must be a prefix of the prose"
        );
    }

    #[test]
    fn short_line_uses_only_the_first_description_line() {
        let schema = ToolSchema::new(
            "multi",
            "First line is the intent.\nA second line with extra prose.",
            serde_json::json!({}),
        );
        let line = schema.short_line();
        assert!(line.starts_with("First line is the intent."));
        assert!(!line.contains("second line"));
    }

    #[test]
    fn truncated_word_boundary_stays_on_a_word_boundary() {
        // `text[..10]` = "one two th" → last whitespace is after "two" → "one two".
        assert_eq!(
            truncated_word_boundary("one two three four five", 10),
            "one two"
        );
        // Hard cut when the first word alone exceeds `max`.
        let dense = "superlongword with space";
        assert_eq!(truncated_word_boundary(dense, 6), &dense[..6]);
        // Short text is returned untouched.
        assert_eq!(truncated_word_boundary("short", 10), "short");
    }

    /// Commented-out code is dead weight with a straight face: it reads like
    /// live code, ages into a lie about what the function does, and the repo
    /// forbids it outright ("delete dead paths; never comment code out").
    ///
    /// The detector is deliberately narrow — a `//` (never `///`) line that
    /// opens with a Rust item keyword and closes with a semicolon. The broad
    /// heuristics that look for this are useless against a codebase whose
    /// comments are dense wrapped prose: measured over `crates/`, the
    /// keyword-prefix heuristic flags 141 lines and the semicolon heuristic
    /// 295, and **every one** is a wrapped English sentence that happens to
    /// begin with `else`, `for`, or `returns`. This one is calibrated to zero
    /// false positives on the current tree and still catches the real thing.
    #[test]
    fn no_commented_out_code_in_crates() {
        let crates_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates/tools sits inside crates/")
            .to_path_buf();
        let item_keyword = r"(?:pub(?:\([^)]*\))?\s+)?(?:default\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?(?:fn|let|impl|struct|enum|const|static|mod|use)\b";
        let opening = format!(r"^\s*//\s*{item_keyword}");
        let opening = regex::Regex::new(&opening).expect("the opening pattern compiles");
        let closing = regex::Regex::new(r"\s*;\s*$").expect("the closing pattern compiles");

        let mut offenders = Vec::new();
        let mut stack = vec![crates_dir];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("workspace crates are readable") {
                let path = entry.expect("directory entries are readable").path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|name| name == "target") {
                        continue;
                    }
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|ext| ext != "rs") {
                    continue;
                }
                let source = std::fs::read_to_string(&path).expect("crate sources are UTF-8");
                for (index, line) in source.lines().enumerate() {
                    if line.trim_start().starts_with("///") {
                        continue;
                    }
                    if opening.is_match(line) && closing.is_match(line) {
                        offenders.push(format!("{}:{}: {line}", path.display(), index + 1));
                    }
                }
            }
        }
        offenders.sort();
        assert!(
            offenders.is_empty(),
            "commented-out code found — delete it, or read git blame for what replaced it:\n{}",
            offenders.join("\n")
        );
    }

    /// A lint suppression inside test code silences the lint about the TEST,
    /// which is the cheapest possible target: the shape it hides is a helper
    /// nobody will read, and the fix is usually three lines in the test.
    /// Production suppressions are a different conversation: every one of
    /// them is recorded, and each is load-bearing.
    ///
    /// Two shapes count as test code, both checkable without brace matching:
    /// a test-named file (`tests.rs`, `tests/…`), and an item whose own
    /// attribute block carries `#[cfg(test)]`. "From the first test header to
    /// end-of-file" is NOT the rule — `session_api.rs` opens with a test-only
    /// helper and then has 280 lines of production code after it, and a
    /// first-draft version of this guard flagged two production functions
    /// there. Measured over `crates/` at `a1683472`: **zero**, after the two
    /// real sites it found were given written reasons.
    #[test]
    fn no_lint_suppressions_inside_test_code() {
        let crates_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates/tools sits inside crates/")
            .to_path_buf();
        let allow = regex::Regex::new(r"#\[allow\(").expect("the allow pattern compiles");

        let mut offenders = Vec::new();
        let mut stack = vec![crates_dir];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("workspace crates are readable") {
                let path = entry.expect("directory entries are readable").path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|name| name == "target") {
                        continue;
                    }
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|ext| ext != "rs") {
                    continue;
                }
                let file_name = path.file_name().unwrap_or_default().to_string_lossy();
                let test_named = file_name == "tests.rs" || file_name.starts_with("tests");
                let source = std::fs::read_to_string(&path).expect("crate sources are UTF-8");
                let lines: Vec<&str> = source.lines().collect();
                for (index, line) in lines.iter().enumerate() {
                    if !allow.is_match(line) {
                        continue;
                    }
                    // Walk up over the item's own attribute and doc block to
                    // its head. Attributes, doc lines, comments and blanks all
                    // belong to the item; anything else ends the walk.
                    let mut start = index;
                    while start > 0 {
                        let candidate = lines[start].trim();
                        let part_of_block = candidate.is_empty()
                            || candidate.starts_with("#[")
                            || candidate.starts_with("//");
                        if !part_of_block {
                            break;
                        }
                        start -= 1;
                    }
                    let block = lines[start..=index].join("\n");
                    let in_test_item = block.contains("#[cfg(test)]");
                    if !test_named && !in_test_item {
                        continue;
                    }
                    let explained = block
                        .lines()
                        .any(|entry| entry.trim_start().starts_with("//"));
                    if !explained {
                        offenders.push(format!("{}:{}: {line}", path.display(), index + 1));
                    }
                }
            }
        }
        offenders.sort();
        assert!(
            offenders.is_empty(),
            "a lint suppression inside test code with no written reason — fix the test, or say \
             why the allow has to stay:\n{}",
            offenders.join("\n")
        );
    }
}
