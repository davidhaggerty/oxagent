use super::*;
use regex::RegexBuilder;
use std::collections::{HashMap, HashSet};

pub(super) const MAX_FILE_BYTES: u64 = 1_000_000;
const MAX_PATCH_BYTES: usize = 1_000_000;
const LARGE_REWRITE_GUARD: &str =
    include_str!("../../../../prompts/workspace-patch-large-rewrite.md");
const WORKSPACE_READ_MAX_LINES: usize = 400;
/// Context lines grep will serve around a match. rg's unbounded `-C` on a
/// dense file can return the whole file; this clamp keeps one match's
/// context inside the wire budget on its own.
const MAX_CONTEXT_LINES: usize = 10;

/// What the `file_diffs` key itself costs in the serialized payload — the
/// comma, the key, and the brackets/braces around the entries' own fields —
/// so the diff budget is charged for the envelope it is written into.
const FILE_DIFFS_ENVELOPE_BYTES: usize = 64;

/// Shared, hardened engine behind the canonical read/grep/glob tools.
#[derive(Debug, Clone)]
pub struct InspectionEngine;

/// Canonical read-only inspection tools. They share the hardened workspace
/// engine below, but expose the small, familiar contracts used by current
/// coding agents instead of one operation-discriminated tool.
#[derive(Debug, Clone)]
pub struct ReadTool;

#[derive(Debug, Clone)]
pub struct GrepTool;

#[derive(Debug, Clone)]
pub struct GlobTool;

#[derive(Debug, Clone)]
pub struct WorkspacePatchTool;

/// Operations discriminated by `operation` field.
#[derive(Debug, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum WorkspaceParams {
    List {
        #[serde(default)]
        path: Option<PathBuf>,
        #[serde(default)]
        pattern: Option<String>,
        #[serde(default)]
        include_hidden: bool,
        #[serde(default = "default_list_depth")]
        max_depth: usize,
        #[serde(default = "default_list_results")]
        max_results: usize,
    },
    Read {
        path: PathBuf,
        #[serde(default)]
        start_line: Option<usize>,
        #[serde(default)]
        end_line: Option<usize>,
    },
    Search {
        query: String,
        #[serde(default)]
        path: Option<PathBuf>,
        #[serde(default)]
        extensions: Option<Vec<String>>,
        #[serde(default)]
        case_sensitive: bool,
        #[serde(default)]
        literal: bool,
        #[serde(default)]
        max_results: Option<usize>,
        #[serde(default)]
        context: Option<usize>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePatchParams {
    pub operations: Vec<WorkspacePatchOperation>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WorkspacePatchOperation {
    Create {
        path: PathBuf,
        content: String,
    },
    Update {
        path: PathBuf,
        old_text: String,
        new_text: String,
        #[serde(default)]
        replace_all: bool,
        #[serde(default)]
        expected_replacements: Option<usize>,
    },
    Overwrite {
        path: PathBuf,
        content: String,
    },
    Delete {
        path: PathBuf,
    },
}

fn default_list_depth() -> usize {
    // Parity with the tool schema's advertised `"default": 4`. The historical
    // value of 2 silently truncated every pattern reaching one level deeper
    // (observed: `src/render/*` reported "no matches" for an existing file).
    4
}

fn default_list_results() -> usize {
    500
}

/// Minimum walk depth a glob pattern needs. A pattern with `n` separators can
/// match entries `n+1` segments below the list root, so the walk must run at
/// least that deep; `**` spans any number of segments, so it walks to the
/// clamp ceiling. The caller's explicit `max_depth` still wins when larger.
fn pattern_required_depth(pattern: &str) -> usize {
    let trimmed = pattern.trim();
    if trimmed.contains("**") {
        return 20;
    }
    let separators = trimmed.chars().filter(|c| *c == '/' || *c == '\\').count();
    (separators + 2).min(20)
}

fn glob_pattern_regex(pattern: &str) -> Result<regex::Regex> {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return Err(Error::Tool(
            "glob pattern cannot be empty — pass a glob like `src/**/*.rs`".to_string(),
        ));
    }
    // Shell-style brace alternates (`*.{js,ts}`) expand to concrete patterns
    // before conversion; unbalanced braces fall through and stay literals.
    let alternatives = expand_brace_alternatives(pattern);
    let mut expression = String::from("^(?:");
    for (index, alternative) in alternatives.iter().enumerate() {
        if index > 0 {
            expression.push('|');
        }
        expression.push_str(&glob_alternative_regex(alternative));
    }
    expression.push_str(")$");
    regex::Regex::new(&expression).map_err(|error| {
        Error::Tool(format!(
            "Invalid glob pattern '{pattern}': {error} — supported syntax: \
             `*`, `**`, `?`, `[...]`, `{{a,b}}`"
        ))
    })
}

/// Convert one brace-free glob alternative into its regex fragment.
fn glob_alternative_regex(pattern: &str) -> String {
    let mut expression = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                if chars.peek() == Some(&'/') {
                    chars.next();
                    expression.push_str("(?:.*/)?");
                } else {
                    expression.push_str(".*");
                }
            }
            '*' => expression.push_str("[^/]*"),
            '?' => expression.push_str("[^/]"),
            // Both separators in a pattern name one path boundary: the
            // candidates are rendered with `/` on every OS, so a Windows
            // caller's `src\render\*` reaches the same entries as `src/render/*`.
            '/' | '\\' => expression.push('/'),
            '[' => expression.push_str("\\["),
            ']' => expression.push_str("\\]"),
            '(' => expression.push_str("\\("),
            ')' => expression.push_str("\\)"),
            '{' => expression.push_str("\\{"),
            '}' => expression.push_str("\\}"),
            '+' => expression.push_str("\\+"),
            '^' => expression.push_str("\\^"),
            '$' => expression.push_str("\\$"),
            '|' => expression.push_str("\\|"),
            character => expression.push(character),
        }
    }
    expression
}

/// Expand `{a,b}` alternates into concrete glob patterns, leftmost group
/// first, nested groups expanding recursively. A pattern without a balanced
/// brace group comes back unchanged as the single alternative.
fn expand_brace_alternatives(pattern: &str) -> Vec<String> {
    let Some(open) = pattern.find('{') else {
        return vec![pattern.to_string()];
    };
    let mut depth = 0usize;
    let mut close = None;
    for (offset, character) in pattern[open..].char_indices() {
        match character {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(close) = close else {
        return vec![pattern.to_string()];
    };
    let (prefix, body, suffix) = (
        &pattern[..open],
        &pattern[open + 1..close],
        &pattern[close + 1..],
    );
    let mut expanded = Vec::new();
    for alternative in split_top_level_commas(body) {
        let joined = format!("{prefix}{alternative}{suffix}");
        expanded.extend(expand_brace_alternatives(&joined));
    }
    expanded
}

fn split_top_level_commas(body: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for character in body.chars() {
        match character {
            '{' => {
                depth += 1;
                current.push(character);
            }
            '}' => {
                depth = depth.saturating_sub(1);
                current.push(character);
            }
            ',' if depth == 0 => parts.push(std::mem::take(&mut current)),
            _ => current.push(character),
        }
    }
    parts.push(current);
    parts
}

#[derive(Debug, Serialize)]
struct WorkspaceListEntry {
    path: String,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
}

#[derive(Debug, Serialize)]
pub(super) struct WorkspaceSearchMatch {
    pub(super) path: String,
    pub(super) line: usize,
    pub(super) line_text: String,
    /// Lines above the match, as `(line_number, text, is_match)` — empty
    /// unless the caller asked for context. `is_match` marks a context line
    /// that is itself a match, so the renderer uses rg's `:` separator for
    /// it instead of `-`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) context_before: Vec<(usize, String, bool)>,
    /// Lines below the match, same shape.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) context_after: Vec<(usize, String, bool)>,
}

struct PreparedMutation {
    path: PathBuf,
    requested_path: PathBuf,
    relative_path: String,
    original: Option<Vec<u8>>,
    replacement: Option<Vec<u8>>,
    summary: String,
}

#[derive(Clone)]
struct StagedPath {
    exists: bool,
    content: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Copy)]
enum UpdateMatchMode {
    Exact,
    NewlineNormalized,
    IndentationNormalized,
}

#[derive(Debug)]
struct IndentationMatch {
    start: usize,
    end: usize,
    replacement: String,
}

#[derive(Debug)]
struct LineSpan<'a> {
    start: usize,
    end: usize,
    text: &'a str,
    has_newline: bool,
}

impl WorkspacePatchTool {
    pub fn contract() -> ToolContract {
        ToolContract::new(
            "workspace_patch",
            include_str!("../../../../prompts/workspace-patch-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "dry_run": { "type": "boolean", "default": false },
                    "operations": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "oneOf": [
                                {
                                    "type": "object",
                                    "properties": {
                                        "op": { "const": "create" },
                                        "path": { "type": "string" },
                                        "content": { "type": "string" }
                                    },
                                    "required": ["op", "path", "content"]
                                },
                                {
                                    "type": "object",
                                    "properties": {
                                        "op": { "const": "update" },
                                        "path": { "type": "string" },
                                        "old_text": { "type": "string" },
                                        "new_text": { "type": "string" },
                                        "replace_all": { "type": "boolean", "default": false },
                                        "expected_replacements": { "type": "integer", "minimum": 0 }
                                    },
                                    "required": ["op", "path", "old_text", "new_text"]
                                },
                                {
                                    "type": "object",
                                    "properties": {
                                        "op": { "const": "overwrite" },
                                        "path": { "type": "string" },
                                        "content": { "type": "string" }
                                    },
                                    "required": ["op", "path", "content"]
                                },
                                {
                                    "type": "object",
                                    "properties": {
                                        "op": { "const": "delete" },
                                        "path": { "type": "string" }
                                    },
                                    "required": ["op", "path"]
                                }
                            ]
                        }
                    }
                },
                "required": ["operations"]
            }),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "applied": { "type": "boolean" },
                    "operations": { "type": "array" }
                },
                "required": ["applied", "operations"]
            }),
        )
    }
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

fn line_spans(text: &str) -> Vec<LineSpan<'_>> {
    let mut start = 0;
    text.split_inclusive('\n')
        .map(|segment| {
            let end = start + segment.len();
            let has_newline = segment.ends_with('\n');
            let line = segment.strip_suffix('\n').unwrap_or(segment);
            let line = line.strip_suffix('\r').unwrap_or(line);
            let span = LineSpan {
                start,
                end,
                text: line,
                has_newline,
            };
            start = end;
            span
        })
        .collect()
}

fn leading_whitespace(text: &str) -> &str {
    &text[..text.len() - text.trim_start().len()]
}

fn reindent_replacement(new_text: &str, target_lines: &[LineSpan<'_>]) -> String {
    let target_indent = target_lines
        .iter()
        .find(|line| !line.text.trim().is_empty())
        .map(|line| leading_whitespace(line.text))
        .unwrap_or_default();
    let new_lines = line_spans(new_text);
    let new_base_indent = new_lines
        .iter()
        .filter(|line| !line.text.trim().is_empty())
        .map(|line| leading_whitespace(line.text).len())
        .min()
        .unwrap_or(0);
    let mut replacement = String::with_capacity(new_text.len());
    for line in new_lines {
        if line.text.trim().is_empty() {
            replacement.push_str(line.text);
        } else {
            let remove = new_base_indent.min(line.text.len());
            replacement.push_str(target_indent);
            replacement.push_str(&line.text[remove..]);
        }
        if line.has_newline {
            replacement.push('\n');
        }
    }
    replacement
}

fn indentation_matches(content: &str, old_text: &str, new_text: &str) -> Vec<IndentationMatch> {
    whole_line_matches(content, old_text, new_text, false)
}

fn whole_line_matches(
    content: &str,
    old_text: &str,
    new_text: &str,
    trim_trailing: bool,
) -> Vec<IndentationMatch> {
    let old_lines = line_spans(old_text);
    let content_lines = line_spans(content);
    if old_lines.len() < 2 || old_lines.iter().all(|line| line.text.trim().is_empty()) {
        return Vec::new();
    }
    let mut matches = Vec::new();
    for window in content_lines.windows(old_lines.len()) {
        let matches_lines =
            window
                .iter()
                .zip(&old_lines)
                .enumerate()
                .all(|(line_index, (actual, expected))| {
                    let newline_matches = if expected.has_newline {
                        actual.has_newline
                    } else {
                        line_index + 1 != old_lines.len() || actual.has_newline
                    };
                    let expected = expected.text.trim_start();
                    let actual = actual.text.trim_start();
                    newline_matches
                        && if trim_trailing {
                            actual.trim_end() == expected.trim_end()
                        } else {
                            actual == expected
                        }
                });
        if !matches_lines {
            continue;
        }
        let start = window[0].start;
        let last = &window[window.len() - 1];
        let end = if old_lines.last().is_some_and(|line| line.has_newline) {
            last.end
        } else {
            last.start + last.text.len()
        };
        let replacement = reindent_replacement(new_text, window);
        matches.push(IndentationMatch {
            start,
            end,
            replacement,
        });
    }
    matches
}

fn apply_indentation_matches(content: &str, matches: &[IndentationMatch]) -> String {
    let mut replacement = content.to_string();
    for matched in matches.iter().rev() {
        replacement.replace_range(matched.start..matched.end, &matched.replacement);
    }
    replacement
}

/// A trimmed line for a rejection message: capped at 120 bytes on a char
/// boundary (a raw byte slice panics mid-char) and ellipsized past the cap.
fn truncated_line(line: &str) -> String {
    const MAX_PREVIEW_BYTES: usize = 120;
    let trimmed = line.trim();
    if trimmed.len() <= MAX_PREVIEW_BYTES {
        return trimmed.to_string();
    }
    let mut end = MAX_PREVIEW_BYTES;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &trimmed[..end])
}

/// Word tokens for near-match scoring, lowercased. Tokens under two
/// characters are dropped — they are punctuation or single digits, which
/// match anywhere and carry no signal.
fn anchor_tokens(line: &str) -> HashSet<String> {
    line.split(|c: char| !c.is_alphanumeric())
        .filter(|token| token.chars().count() >= 2)
        .map(str::to_lowercase)
        .collect()
}

/// Where in `content` a rejected `old_text` most plausibly lives, for the
/// not-found rejection. First preference: a verbatim `old_text` line still
/// present in the file (the block drifted around it). Second: the content
/// line sharing the most word tokens with a query line (the line itself
/// changed). `None` when nothing resembles the query lines — the caller
/// falls back to the file head.
fn stale_anchor(content: &str, old_text: &str) -> Option<StaleAnchor> {
    const MIN_QUERY_BYTES: usize = 8;
    const MAX_QUERY_LINES: usize = 6;
    const MIN_RECALL_TENTHS: usize = 6;

    let mut queries: Vec<(usize, &str)> = old_text
        .lines()
        .enumerate()
        .map(|(index, line)| (index + 1, line.trim()))
        .filter(|(_, line)| line.len() >= MIN_QUERY_BYTES)
        .collect();
    // Longest first — the most distinctive line settles fastest.
    queries.sort_by_key(|(_, line)| std::cmp::Reverse(line.len()));
    queries.truncate(MAX_QUERY_LINES);
    if queries.is_empty() {
        return None;
    }

    let content_lines: Vec<&str> = content.lines().collect();

    // Verbatim: the whole old_text is absent, but one of its lines survives.
    for (old_line, query) in &queries {
        let mut hits: Vec<usize> = Vec::new();
        for (index, line) in content_lines.iter().enumerate() {
            if line.trim() == *query {
                hits.push(index + 1);
            }
        }
        if let Some(&first) = hits.first() {
            return Some(StaleAnchor {
                line: first,
                preview: truncated_line(query),
                old_line: *old_line,
                occurrences: hits.len(),
                exact: true,
            });
        }
    }

    // Near: rank content lines by word-token recall against a query line.
    let query_sets: Vec<HashSet<String>> = queries.iter().map(|(_, q)| anchor_tokens(q)).collect();
    let mut best: Option<(usize, usize, usize, &str)> = None;
    for (index, line) in content_lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.len() < MIN_QUERY_BYTES {
            continue;
        }
        let tokens = anchor_tokens(trimmed);
        for (position, set) in query_sets.iter().enumerate() {
            let matched = set.iter().filter(|token| tokens.contains(*token)).count();
            let query_len = set.len();
            // Accept at ≥60% token recall, and require two matched tokens or
            // a single-token query — one shared short token is coincidence.
            let qualifies = matched >= 1
                && (matched >= 2 || query_len == 1)
                && matched * MIN_RECALL_TENTHS.max(1) * 10 >= query_len * 6;
            if !qualifies {
                continue;
            }
            let better = best.as_ref().is_none_or(|(score, ..)| matched > *score);
            if better {
                let (old_line, _) = queries[position];
                best = Some((matched, index + 1, old_line, trimmed));
            }
        }
    }
    best.map(|(_, line, old_line, preview)| StaleAnchor {
        line,
        preview: truncated_line(preview),
        old_line,
        occurrences: 1,
        exact: false,
    })
}

struct StaleAnchor {
    /// 1-based `read` line number of the anchor in the file.
    line: usize,
    /// The anchor line's text (trimmed).
    preview: String,
    /// 1-based line number within `old_text` that produced the anchor.
    old_line: usize,
    /// How many file lines carry the anchor text (exact anchors only).
    occurrences: usize,
    /// `old_text`'s line is present verbatim — only its surroundings drifted.
    exact: bool,
}

/// The `Update` not-found rejection. Names the region to re-read — a
/// surviving old-text line or its nearest drifted relative, with the `read`
/// coordinates to fetch it — instead of the file head, which says nothing
/// about where the edit was aimed on the 100–400 KB ledgers stale edits
/// cluster in. Closes with the tail-anchor append idiom, the dominant
/// ledger operation, with the exact current last line to anchor on.
fn stale_update_error(relative_path: &str, content: &str, old_text: &str) -> Error {
    let anchor = stale_anchor(content, old_text);
    let tail = content
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .last()
        .map(|(index, line)| (index + 1, truncated_line(line)));

    let mut message = format!(
        "Update text was not found in '{}' ({} bytes). ",
        relative_path,
        content.len()
    );
    match &anchor {
        Some(anchor) if anchor.exact => {
            let spread = if anchor.occurrences > 1 {
                format!(
                    " (the same line appears {} times in the file)",
                    anchor.occurrences
                )
            } else {
                String::new()
            };
            message.push_str(&format!(
                "Anchor: old_text line {} ({:?}) still exists at file line {}{} — the rest of \
                 old_text has drifted. ",
                anchor.old_line, anchor.preview, anchor.line, spread
            ));
        }
        Some(anchor) => {
            message.push_str(&format!(
                "Closest match: file line {} ({:?}) resembles old_text line {} — adjust \
                 old_text to that line's actual text. ",
                anchor.line, anchor.preview, anchor.old_line
            ));
        }
        None => {
            let head = content
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("(empty file)");
            message.push_str(&format!(
                "The file currently starts with: {:?}. ",
                truncated_line(head)
            ));
        }
    }
    if let Some(anchor) = &anchor {
        message.push_str(&format!(
            "Re-read the file with `read` (start_line={}) and adjust old_text to match \
             its actual contents before retrying. ",
            anchor.line.saturating_sub(5).max(1)
        ));
    } else {
        message.push_str(
            "Re-read the file with `read` and adjust old_text to match its actual contents \
             before retrying. ",
        );
    }
    if let Some((line, preview)) = tail {
        message.push_str(&format!(
            "To append at the end, anchor old_text on the file's current last line \
             (line {}: {:?}) and repeat it at the start of new_text.",
            line, preview
        ));
    }
    Error::Tool(message)
}

fn bounded_line_window(start_line: usize, end_line: Option<usize>) -> (usize, usize) {
    let start_line = start_line.max(1);
    let maximum_end = start_line.saturating_add(WORKSPACE_READ_MAX_LINES - 1);
    (
        start_line,
        end_line
            .unwrap_or(maximum_end)
            .max(start_line)
            .min(maximum_end),
    )
}

pub(super) fn trimmed_search_line(line: &str) -> String {
    line.chars().take(240).collect()
}

/// Model-facing workspace-relative path: components joined with `/` on every
/// OS. The glob pattern language, the grep wire view and the tool contracts
/// all name one separator, so a Windows candidate is rendered `src/lib.rs`,
/// never `src\lib.rs`.
pub(super) fn relative_display(workspace: &Path, path: &Path) -> String {
    relative_path_from_workspace(workspace, path)
        .display()
        .to_string()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

/// Whether a path's file name marks a directory the inspection walk never
/// descends: build artifacts (`shared::workspace::BUILD_ARTIFACT_DIRS`) and
/// VCS plumbing (`.git`). Git internals are never the answer to a workspace
/// question, and an empty cell is an empty tree plus `git init`, so with
/// `include_hidden` a listing of that cell returned only `.git/COMMIT_EDITMSG`,
/// `.git/HEAD`, and hook samples — read by the model as the project's files.
fn is_pruned_walk_dir(path: &Path) -> bool {
    path.file_name()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|name| name == ".git" || shared::workspace::is_build_artifact_dir(name))
}

/// Shared descent for the read-only inspection surfaces: ripgrep-class
/// walking (`.gitignore`, `.ignore`, and `.git/info/exclude` respected inside
/// git repos; hidden entries skipped unless `show_hidden`) with the hardcoded
/// floor layered on top — build artifacts and `.git` — so non-repo workspaces
/// (benchmark cells are plain directories) get the same pruning, and
/// `show_hidden` cannot surface VCS plumbing. The walk root itself is never
/// filtered — an explicit path inside `target/` is the escape hatch.
fn inspection_walker(root: &Path, show_hidden: bool, max_depth: Option<usize>) -> ignore::Walk {
    ignore::WalkBuilder::new(root)
        .hidden(!show_hidden)
        .max_depth(max_depth)
        .filter_entry(|entry| {
            entry.depth() == 0
                || !entry
                    .file_type()
                    .is_some_and(|file_type| file_type.is_dir())
                || !is_pruned_walk_dir(entry.path())
        })
        .build()
}

fn list_workspace_entries(
    root: &Path,
    workspace: &Path,
    max_depth: usize,
    include_hidden: bool,
    pattern: Option<&regex::Regex>,
    limit: usize,
) -> Result<Vec<WorkspaceListEntry>> {
    let mut entries = Vec::new();
    for entry in inspection_walker(root, include_hidden, Some(max_depth)) {
        if entries.len() > limit {
            break;
        }
        let entry = entry.map_err(|error| {
            Error::Tool(format!(
                "Cannot walk entries under '{}': {error}",
                root.display()
            ))
        })?;
        // The requested root is context, not a result.
        if entry.depth() == 0 {
            continue;
        }
        let metadata = entry.metadata().map_err(|error| {
            Error::Tool(format!(
                "Cannot inspect '{}': {error}",
                entry.path().display()
            ))
        })?;
        let relative_path = relative_display(workspace, entry.path());
        let (kind, size) = if metadata.file_type().is_symlink() {
            ("symlink", None)
        } else if metadata.is_dir() {
            ("directory", None)
        } else {
            ("file", Some(metadata.len()))
        };
        if pattern.is_none_or(|pattern| pattern.is_match(&relative_path)) {
            entries.push(WorkspaceListEntry {
                path: relative_path,
                kind,
                size,
            });
        }
    }
    // Walk order is filesystem-dependent; a global path sort keeps output
    // deterministic no matter which entries the limit caught.
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

pub(super) fn search_workspace_entries(
    root: &Path,
    workspace: &Path,
    regex: &regex::Regex,
    extensions: &[String],
    max_results: usize,
    context: usize,
) -> Result<(Vec<WorkspaceSearchMatch>, usize)> {
    // The walk counts every match and stores only the first `max_results` —
    // "how many X" is a first-class question, and a truncated list without
    // a total forces the model to page and hand-count (the measured census
    // failure mode). Regex-per-line is the dominant cost either way; storage
    // stays capped, so only the early-exit is given up.
    let mut matches = Vec::new();
    let mut match_count = 0usize;
    for entry in inspection_walker(root, false, None) {
        let entry = entry.map_err(|error| {
            Error::Tool(format!("Cannot search under '{}': {error}", root.display()))
        })?;
        // Symlinks are skipped (the walker does not follow them); directories
        // carry no lines.
        if !entry
            .file_type()
            .is_some_and(|file_type| file_type.is_file())
        {
            continue;
        }
        let path = entry.path();
        let metadata = entry.metadata().map_err(|error| {
            Error::Tool(format!("Cannot inspect '{}': {error}", path.display()))
        })?;
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if !extensions.is_empty() && !extensions.iter().any(|candidate| candidate == extension) {
            continue;
        }
        if metadata.len() > MAX_FILE_BYTES {
            continue;
        }
        let content = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(_) => continue,
        };
        let relative_path = relative_display(workspace, path);
        // Context lines need the file's lines indexed by position; the
        // per-file size cap bounds the materialization.
        let lines: Vec<&str> = if context > 0 {
            content.lines().collect()
        } else {
            Vec::new()
        };
        for (index, line) in content.lines().enumerate() {
            if regex.is_match(line) {
                match_count += 1;
                if matches.len() < max_results {
                    let (context_before, context_after) = if context > 0 {
                        let before_start = index.saturating_sub(context);
                        let before = lines[before_start..index]
                            .iter()
                            .enumerate()
                            .map(|(offset, text)| {
                                let is_match = regex.is_match(text);
                                (
                                    before_start + offset + 1,
                                    trimmed_search_line(text),
                                    is_match,
                                )
                            })
                            .collect();
                        let after_end = (index + 1 + context).min(lines.len());
                        let after = lines[index + 1..after_end]
                            .iter()
                            .enumerate()
                            .map(|(offset, text)| {
                                let is_match = regex.is_match(text);
                                (index + 2 + offset, trimmed_search_line(text), is_match)
                            })
                            .collect();
                        (before, after)
                    } else {
                        (Vec::new(), Vec::new())
                    };
                    matches.push(WorkspaceSearchMatch {
                        path: relative_path.clone(),
                        line: index + 1,
                        line_text: trimmed_search_line(line),
                        context_before,
                        context_after,
                    });
                }
            }
        }
    }
    // Same determinism contract as the list walk.
    matches.sort_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)));
    Ok((matches, match_count))
}

fn prepare_patch(
    workspace: &Path,
    additional_roots: &[PathBuf],
    allow_outside: bool,
    disambiguate_edit: bool,
    operations: Vec<WorkspacePatchOperation>,
) -> Result<Vec<PreparedMutation>> {
    if operations.is_empty() {
        return Err(Error::Tool(
            "workspace_patch requires at least one operation".to_string(),
        ));
    }
    let mut staged = HashMap::<PathBuf, StagedPath>::new();
    let mut prepared = Vec::with_capacity(operations.len());
    for operation in operations {
        let requested_path = match &operation {
            WorkspacePatchOperation::Create { path, .. }
            | WorkspacePatchOperation::Update { path, .. }
            | WorkspacePatchOperation::Overwrite { path, .. }
            | WorkspacePatchOperation::Delete { path } => path,
        };
        let requested_path = requested_path.clone();
        let must_exist = !matches!(
            operation,
            WorkspacePatchOperation::Create { .. } | WorkspacePatchOperation::Overwrite { .. }
        );
        let path = sandbox_write_path(
            workspace,
            additional_roots,
            &requested_path,
            must_exist,
            allow_outside,
        )?;
        if path
            == workspace
                .canonicalize()
                .unwrap_or_else(|_| workspace.to_path_buf())
        {
            return Err(Error::Tool(
                "workspace_patch cannot modify the workspace root".to_string(),
            ));
        }
        let relative_path = relative_path_from_workspace(workspace, &path)
            .display()
            .to_string();
        let current = if let Some(current) = staged.get(&path) {
            current.clone()
        } else if path.exists() {
            StagedPath {
                exists: true,
                content: path
                    .is_file()
                    .then(|| fs::read(&path))
                    .transpose()
                    .map_err(|error| {
                        Error::Tool(format!("Cannot read '{}': {error}", relative_path))
                    })?,
            }
        } else {
            StagedPath {
                exists: false,
                content: None,
            }
        };
        let mutation = match operation {
            WorkspacePatchOperation::Create { content, .. } => {
                if current.exists {
                    return Err(Error::Tool(format!(
                        "Cannot create '{}': path already exists",
                        relative_path
                    )));
                }
                if content.len() > MAX_PATCH_BYTES {
                    return Err(Error::Tool(format!(
                        "Content for '{}' exceeds {} bytes",
                        relative_path, MAX_PATCH_BYTES
                    )));
                }
                PreparedMutation {
                    path,
                    requested_path: workspace.join(&requested_path),
                    relative_path: relative_path.clone(),
                    original: current.content,
                    replacement: Some(content.into_bytes()),
                    summary: format!("create {relative_path}"),
                }
            }
            WorkspacePatchOperation::Update {
                old_text,
                new_text,
                replace_all,
                expected_replacements,
                ..
            } => {
                if old_text.is_empty() {
                    return Err(Error::Tool(format!(
                        "Update for '{}' requires non-empty old_text",
                        relative_path
                    )));
                }
                let Some(original) = current.content else {
                    if current.exists {
                        return Err(Error::Tool(format!(
                            "Cannot update '{}': not a regular file",
                            relative_path
                        )));
                    }
                    return Err(Error::Tool(format!(
                        "Cannot update '{}': file does not exist",
                        relative_path
                    )));
                };
                let content = String::from_utf8(original.clone()).map_err(|_| {
                    Error::Tool(format!(
                        "Cannot update '{}': file is not UTF-8",
                        relative_path
                    ))
                })?;
                let exact_count = content.match_indices(&old_text).count();
                let (match_mode, count) = if exact_count > 0 {
                    (UpdateMatchMode::Exact, exact_count)
                } else {
                    let normalized_content = normalize_newlines(&content);
                    let normalized_old_text = normalize_newlines(&old_text);
                    let normalized_count = normalized_content
                        .match_indices(&normalized_old_text)
                        .count();
                    if normalized_count > 0 && content.contains("\r\n") {
                        (UpdateMatchMode::NewlineNormalized, normalized_count)
                    } else {
                        let indentation_count =
                            indentation_matches(&content, &old_text, &new_text).len();
                        if indentation_count > 0 {
                            (UpdateMatchMode::IndentationNormalized, indentation_count)
                        } else {
                            (UpdateMatchMode::Exact, 0)
                        }
                    }
                };
                // A unique whole-line match can distinguish an intended block from
                // substring hits that end partway through a line. Never select one
                // of multiple normalized candidates, or override an explicit count.
                let whole_line_match = if disambiguate_edit
                    && !replace_all
                    && expected_replacements.is_none()
                    && count > 1
                {
                    let mut matches = whole_line_matches(&content, &old_text, &new_text, true);
                    if matches.len() == 1 {
                        matches.pop()
                    } else {
                        None
                    }
                } else {
                    None
                };
                if count == 0 {
                    return Err(stale_update_error(&relative_path, &content, &old_text));
                }
                if let Some(expected) = expected_replacements {
                    if count != expected {
                        return Err(Error::Tool(format!(
                            "Update for '{}' expected {} match(es), found {}",
                            relative_path, expected, count
                        )));
                    }
                }
                if !replace_all && count != 1 && whole_line_match.is_none() {
                    fn locations(text: &str, offsets: impl Iterator<Item = usize>) -> Vec<String> {
                        offsets
                            .take(5)
                            .map(|offset| {
                                (text.as_bytes()[..offset]
                                    .iter()
                                    .filter(|&&byte| byte == b'\n')
                                    .count()
                                    + 1)
                                .to_string()
                            })
                            .collect()
                    }
                    let line_numbers = match match_mode {
                        UpdateMatchMode::Exact => locations(
                            &content,
                            content.match_indices(&old_text).map(|(offset, _)| offset),
                        ),
                        UpdateMatchMode::NewlineNormalized => {
                            let text = normalize_newlines(&content);
                            let pattern = normalize_newlines(&old_text);
                            locations(
                                &text,
                                text.match_indices(&pattern).map(|(offset, _)| offset),
                            )
                        }
                        UpdateMatchMode::IndentationNormalized => locations(
                            &content,
                            indentation_matches(&content, &old_text, &new_text)
                                .into_iter()
                                .map(|matched| matched.start),
                        ),
                    };
                    return Err(Error::Tool(format!(
                        "Update for '{}' found {} matches at line(s) {}; tighten old_text or set replace_all",
                        relative_path, count, line_numbers.join(", ")
                    )));
                }
                let (count, match_mode) = if whole_line_match.is_some() {
                    (1, UpdateMatchMode::IndentationNormalized)
                } else {
                    (count, match_mode)
                };
                let replacement = match match_mode {
                    UpdateMatchMode::Exact => {
                        if replace_all {
                            content.replace(&old_text, &new_text)
                        } else {
                            content.replacen(&old_text, &new_text, 1)
                        }
                    }
                    UpdateMatchMode::NewlineNormalized => {
                        let normalized_content = normalize_newlines(&content);
                        let normalized_old_text = normalize_newlines(&old_text);
                        let normalized_new_text = normalize_newlines(&new_text);
                        let replacement = if replace_all {
                            normalized_content.replace(&normalized_old_text, &normalized_new_text)
                        } else {
                            normalized_content.replacen(
                                &normalized_old_text,
                                &normalized_new_text,
                                1,
                            )
                        };
                        replacement.replace('\n', "\r\n")
                    }
                    UpdateMatchMode::IndentationNormalized => {
                        if let Some(mut matched) = whole_line_match {
                            if content[matched.start..matched.end].contains("\r\n") {
                                matched.replacement = matched.replacement.replace('\n', "\r\n");
                            }
                            apply_indentation_matches(&content, &[matched])
                        } else {
                            let matches = indentation_matches(&content, &old_text, &new_text);
                            apply_indentation_matches(
                                &content,
                                if replace_all { &matches } else { &matches[..1] },
                            )
                        }
                    }
                };
                let large_rewrite = old_text.len() >= 512
                    && old_text.len().saturating_mul(100) >= content.len().saturating_mul(80)
                    && replacement.len().saturating_mul(2) < content.len();
                if large_rewrite {
                    return Err(Error::Tool(
                        LARGE_REWRITE_GUARD
                            .trim()
                            .replace("{path}", &relative_path)
                            .replace("{current_bytes}", &content.len().to_string())
                            .replace("{replacement_bytes}", &replacement.len().to_string()),
                    ));
                }
                if replacement.len() > MAX_PATCH_BYTES {
                    return Err(Error::Tool(format!(
                        "Updated '{}' exceeds {} bytes",
                        relative_path, MAX_PATCH_BYTES
                    )));
                }
                PreparedMutation {
                    path,
                    requested_path: workspace.join(&requested_path),
                    relative_path: relative_path.clone(),
                    original: Some(original),
                    replacement: Some(replacement.into_bytes()),
                    summary: format!(
                        "update {relative_path} ({count} replacement(s), {match_mode:?})"
                    ),
                }
            }
            WorkspacePatchOperation::Overwrite { content, .. } => {
                // Create-or-replace: the explicit-overwrite sibling of
                // `Create`. No large-rewrite guard — replacing the whole file
                // is the operation's point (unlike an accidental apply_patch
                // rewrite), but the 1 MB cap still applies.
                let original = match current.content {
                    Some(content) => Some(content),
                    None if current.exists => {
                        return Err(Error::Tool(format!(
                            "Cannot overwrite '{}': not a regular file",
                            relative_path
                        )));
                    }
                    None => None,
                };
                if content.len() > MAX_PATCH_BYTES {
                    return Err(Error::Tool(format!(
                        "Content for '{}' exceeds {} bytes",
                        relative_path, MAX_PATCH_BYTES
                    )));
                }
                let summary = if current.exists {
                    let before = original.as_ref().map_or(0, Vec::len);
                    format!(
                        "overwrite {relative_path} ({before} -> {} bytes)",
                        content.len()
                    )
                } else {
                    format!("create {relative_path}")
                };
                PreparedMutation {
                    path,
                    requested_path: workspace.join(&requested_path),
                    relative_path: relative_path.clone(),
                    original,
                    replacement: Some(content.into_bytes()),
                    summary,
                }
            }
            WorkspacePatchOperation::Delete { .. } => {
                let Some(original) = current.content else {
                    if current.exists {
                        return Err(Error::Tool(format!(
                            "Cannot delete '{}': not a regular file",
                            relative_path
                        )));
                    }
                    return Err(Error::Tool(format!(
                        "Cannot delete '{}': file does not exist",
                        relative_path
                    )));
                };
                PreparedMutation {
                    path,
                    requested_path: workspace.join(&requested_path),
                    relative_path: relative_path.clone(),
                    original: Some(original),
                    replacement: None,
                    summary: format!("delete {relative_path}"),
                }
            }
        };
        staged.insert(
            mutation.path.clone(),
            StagedPath {
                exists: mutation.replacement.is_some(),
                content: mutation.replacement.clone(),
            },
        );
        prepared.push(mutation);
    }
    Ok(prepared)
}

/// Refuse to leave an unparsable live config behind.
///
/// `config.toml` is the one file a bad write breaks a FUTURE process with: the
/// gateway validates it at startup and refuses to run, so a typo that lands is
/// a gateway that will not boot. A full-access write to the live config is
/// therefore parsed and validated first — `Config::parse_text`, the same seam
/// the settings save route uses — and an invalid edit is rejected with the
/// parser's line and column instead of landing. Every other path is written
/// exactly as given.
fn guard_live_config(path: &Path, content: &[u8]) -> std::io::Result<()> {
    guard_live_config_against(config::live_config_file_path().as_deref(), path, content)
}

/// [`guard_live_config`] with the live path supplied by the caller — the seam
/// tests use to pin the rule without depending on the host's real config dir.
pub(super) fn guard_live_config_against(
    live: Option<&Path>,
    path: &Path,
    content: &[u8],
) -> std::io::Result<()> {
    let Some(live) = live else {
        return Ok(());
    };
    let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if target != live {
        return Ok(());
    }
    let invalid = |detail: String| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "{} must stay loadable — the gateway validates it at startup and will not \
                 boot past an invalid file. The edit was refused: {detail}",
                live.display()
            ),
        )
    };
    let text = std::str::from_utf8(content).map_err(|error| invalid(error.to_string()))?;
    let next =
        config::Config::parse_text(text, live).map_err(|error| invalid(error.to_string()))?;
    let previous = std::fs::read_to_string(live)
        .map_err(|_| invalid("Read the existing config before editing it".into()))?;
    let previous = config::Config::parse_text(&previous, live).map_err(|_| {
        invalid(
            "The current config is invalid; use Settings → Advanced → Config file for recovery"
                .into(),
        )
    })?;
    let provider_catalog = |config: &config::Config| {
        serde_json::to_value((&config.multi_agent.agents, &config.multi_agent.connections))
            .map_err(|_| invalid("Could not compare provider settings".into()))
    };
    if next.multi_agent.catalog_version != previous.multi_agent.catalog_version
        || provider_catalog(&next)? != provider_catalog(&previous)?
    {
        return Err(invalid("Use provider_setup for a keyless local provider or Settings → Providers for operator-managed profiles; agent file edits cannot change provider definitions".into()));
    }
    Ok(())
}

/// Write `content` to `path` through a temp file in the same directory plus a
/// rename, so a concurrent reader never observes a half-written file: file
/// watchers (vite serving a dev server), editors, and other agents poll these
/// paths, and a truncate-then-write window turns their next read into a
/// corrupted view. The temp file carries the original's permissions so an
/// overwrite cannot widen a restrictive mode, and `sync_all` before the rename
/// keeps the swap crash-consistent. Unix rename is atomic over an existing
/// destination; Windows rename refuses to clobber, so the destination is
/// removed first there (the window reopens on that one platform — still
/// strictly better than truncating on all of them).
fn write_file_atomic(path: &Path, content: &[u8]) -> std::io::Result<()> {
    guard_live_config(path, content)?;
    use std::io::Write;
    let dir = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path has no parent directory",
        )
    })?;
    let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no file name")
    })?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(
        ".{name}.oxagent-tmp-{}-{nanos}",
        std::process::id()
    ));
    let write = || -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(content)?;
        file.sync_all()?;
        if let Ok(meta) = fs::metadata(path) {
            let _ = fs::set_permissions(&tmp, meta.permissions());
        }
        #[cfg(unix)]
        fs::rename(&tmp, path)?;
        #[cfg(not(unix))]
        {
            if path.exists() {
                fs::remove_file(path)?;
            }
            fs::rename(&tmp, path)?;
        }
        Ok(())
    };
    match write() {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(error)
        }
    }
}

fn rollback_patch(applied: &[&PreparedMutation]) {
    for mutation in applied.iter().rev() {
        let result = match &mutation.original {
            Some(content) => write_file_atomic(&mutation.path, content),
            None => fs::remove_file(&mutation.path),
        };
        if let Err(error) = result {
            // The original failure is what we want to surface to the caller;
            // a rollback that also fails is logged so the operator can see the
            // workspace is in an inconsistent state, but does not mask it.
            tracing::error!(
                path = %mutation.relative_path,
                ?error,
                "Failed to roll back workspace_patch mutation; workspace may be in an inconsistent state"
            );
        }
    }
}

fn apply_patch(prepared: &[PreparedMutation]) -> Result<()> {
    let mut applied = Vec::new();
    for mutation in prepared {
        let result = match &mutation.replacement {
            Some(content) => {
                if let Some(parent) = mutation.path.parent() {
                    if let Err(error) = fs::create_dir_all(parent) {
                        rollback_patch(&applied);
                        let detail = parent
                            .ancestors()
                            .find(|path| path.is_file())
                            .and_then(Path::file_name)
                            .map_or_else(
                                || error.to_string(),
                                |name| format!("'{}' is not a directory", name.to_string_lossy()),
                            );
                        return Err(Error::Tool(format!(
                            "Failed to prepare patch path '{}': {detail}",
                            mutation.relative_path
                        )));
                    }
                }
                write_file_atomic(&mutation.path, content)
            }
            None => fs::remove_file(&mutation.path),
        };
        if let Err(error) = result {
            applied.push(mutation);
            rollback_patch(&applied);
            return Err(Error::Tool(format!(
                "Failed to apply patch at '{}': {error}",
                mutation.relative_path
            )));
        }
        applied.push(mutation);
    }
    Ok(())
}

impl InspectionEngine {
    pub(super) async fn execute(
        &self,
        ctx: ToolContext,
        params: serde_json::Value,
    ) -> Result<ToolResult> {
        let op: WorkspaceParams =
            serde_json::from_value(params).map_err(|error| invalid_params("inspection", &error))?;
        match op {
            WorkspaceParams::List {
                path,
                pattern,
                include_hidden,
                max_depth,
                max_results,
            } => {
                let requested_path = path.unwrap_or_else(|| PathBuf::from("."));
                let root = sandbox_read_path_in(&ctx, &requested_path, true)?;
                if !root.is_dir() {
                    return Err(Error::Tool(format!(
                        "'{}' is not a directory",
                        requested_path.display()
                    )));
                }
                let max_depth = max_depth.clamp(1, 20);
                // A pattern can need more depth than the caller's default —
                // `src/render/*` matches at depth 3 — so the walk runs at
                // least as deep as the pattern can reach (never shallower
                // than the explicit `max_depth`).
                let max_depth = match pattern.as_deref() {
                    Some(raw) => max_depth.max(pattern_required_depth(raw)),
                    None => max_depth,
                };
                let max_results = max_results.clamp(1, 2000);
                let pattern = pattern.as_deref().map(glob_pattern_regex).transpose()?;
                let workspace = ctx.workspace.clone();
                let mut entries = spawn_blocking(move || {
                    list_workspace_entries(
                        &root,
                        &workspace,
                        max_depth,
                        include_hidden,
                        pattern.as_ref(),
                        max_results,
                    )
                })
                .await
                .map_err(|error| Error::Tool(format!("Task join error: {error}")))??;
                let truncated = entries.len() > max_results;
                entries.truncate(max_results);
                let root_label = requested_path.display().to_string();
                let output = if entries.is_empty() {
                    // An empty string reads as "tool malfunctioned" to a model
                    // and invites pattern-spelling retries; say plainly that
                    // nothing matched and where. When the default hidden-entry
                    // skip was active, say so — a zero match against a
                    // dot-directory root (`.oxagent/…`) otherwise reads as the
                    // path not existing.
                    if include_hidden {
                        format!("(no matches: 0 entries under '{root_label}')")
                    } else {
                        format!(
                            "(no matches: 0 entries under '{root_label}'; hidden \
                             entries are skipped by default — set include_hidden \
                             or glob an explicit dot-path)"
                        )
                    }
                } else {
                    entries
                        .iter()
                        .map(|entry| match entry.kind {
                            "directory" => format!("{}/", entry.path),
                            "symlink" => format!("{} -> [symlink]", entry.path),
                            _ => entry.path.clone(),
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                // A truncated listing says so in the output text: the model
                // reads that text, not the data sidecar's flag, and an
                // unexplained cut reads as the complete set.
                let output = if truncated {
                    format!(
                        "{output}\n(showing first {} entries — more match; raise \
                         max_results or narrow the pattern)",
                        entries.len()
                    )
                } else {
                    output
                };
                let data = serde_json::json!({
                    "root": root_label,
                    "truncated": truncated,
                    "entries": entries,
                });
                Ok(ToolResult {
                    tool_name: "inspection".to_string(),
                    output,
                    error: None,
                    data: Some(data),
                })
            }
            WorkspaceParams::Read {
                path,
                start_line,
                end_line,
            } => {
                let full_path = sandbox_read_path_in(&ctx, &path, true)?;
                let metadata = fs::metadata(&full_path).map_err(|error| {
                    Error::Tool(format!("Cannot inspect '{}': {error}", path.display()))
                })?;
                if !metadata.is_file() {
                    return Err(Error::Tool(format!(
                        "'{}' is a directory, not a file; use `glob` to inspect it, then `read` a file path",
                        path.display()
                    )));
                }
                if metadata.len() > MAX_FILE_BYTES {
                    return Err(Error::Tool(format!(
                        "File too large: {} bytes (the read cap is {MAX_FILE_BYTES}) — \
                         grep for the section you need instead of reading whole",
                        metadata.len()
                    )));
                }
                let relative_path = relative_display(&ctx.workspace, &full_path);
                // A read of the tool-result spool is the overflow copy of an
                // earlier truncation; the mark lets the truncation sites serve
                // this row past the inline cap instead of capping it again and
                // spooling a copy of the copy.
                let spool_source =
                    shared::workspace_state::is_spool_path(&ctx.workspace, &full_path);
                let content = spawn_blocking(move || fs::read_to_string(&full_path))
                    .await
                    .map_err(|error| Error::Tool(format!("Task join error: {error}")))?
                    .map_err(|error| Error::Tool(format!("Failed to read file: {error}")))?;
                let total_lines = content.lines().count();
                if total_lines == 0 {
                    let mut data = serde_json::json!({
                        "path": relative_path, "start_line": 0, "end_line": 0,
                        "total_lines": 0, "truncated": false, "content": ""
                    });
                    if spool_source {
                        data["spool_source"] = serde_json::Value::Bool(true);
                    }
                    return Ok(ToolResult {
                        tool_name: "inspection".to_string(),
                        output: String::new(),
                        error: None,
                        data: Some(data),
                    });
                }
                let (start_line, end_line) = bounded_line_window(start_line.unwrap_or(1), end_line);
                if start_line > total_lines {
                    return Err(Error::Tool(format!(
                        "start_line {start_line} is past the end of '{relative_path}' (total_lines={total_lines}). Retry with a start_line from 1 to {total_lines}, or omit the line window."
                    )));
                }
                let end_line = end_line.min(total_lines);
                // Collect only the requested window instead of materializing
                // every line of the file into a Vec. `skip` advances past the
                // lines before the window and `take` bounds how many we copy.
                let want = end_line - (start_line - 1);
                let mut excerpt =
                    String::with_capacity(content.len().min(want.saturating_mul(120)));
                for line in content.lines().skip(start_line - 1).take(want) {
                    if !excerpt.is_empty() {
                        excerpt.push('\n');
                    }
                    excerpt.push_str(line);
                }
                if end_line == total_lines && content.ends_with('\n') {
                    excerpt.push('\n');
                }
                let mut data = serde_json::json!({
                    "path": relative_path, "start_line": start_line, "end_line": end_line,
                    "total_lines": total_lines, "truncated": start_line > 1 || end_line < total_lines,
                    "content": excerpt,
                });
                if spool_source {
                    data["spool_source"] = serde_json::Value::Bool(true);
                }
                // A window that stopped short of the end names its own
                // continuation in the output text: the model reads that text,
                // not this result's data sidecar, so the pointer rides where
                // the model looks. Without it the dominant failure loop is
                // re-reading the same path whole — capped again, same bytes,
                // new turn.
                let output = if end_line < total_lines {
                    format!(
                        "{excerpt}\n[showing lines {start_line}-{end_line} of {total_lines} — \
                         continue with start_line={}]",
                        end_line + 1
                    )
                } else {
                    excerpt
                };
                Ok(ToolResult {
                    tool_name: "inspection".to_string(),
                    output,
                    error: None,
                    data: Some(data),
                })
            }
            WorkspaceParams::Search {
                query,
                path,
                extensions,
                case_sensitive,
                literal,
                max_results,
                context,
            } => {
                if query.is_empty() {
                    return Err(Error::Tool(
                        "grep query cannot be empty — pass the text or regex to search for"
                            .to_string(),
                    ));
                }
                let root = path.unwrap_or_else(|| PathBuf::from("."));
                let search_root = sandbox_read_path_in(&ctx, &root, true)?;
                let max_results = max_results.unwrap_or(20).clamp(1, 200);
                // Context lines around each match (rg's `-C`): the corpus's
                // top grep-usage failure class is the model reaching for
                // `context` and being rejected — it wants the lines around a
                // match, not just the match. Clamped so a wide context on a
                // dense file cannot blow the wire budget on its own.
                let context = context.unwrap_or(0).min(MAX_CONTEXT_LINES);
                // No implicit extension filter: a default allowlist of
                // code-ish extensions silently hid .log/.conf/.csv and every
                // extensionless file from a plain search, and the model has
                // no way to tell "not present" from "hidden by a filter the
                // prompt never mentioned" (an oxharness smoke cell burned a
                // whole run grep-ing a .log corpus that held the answer).
                // `extensions` is the explicit narrowing lever; the walker's
                // ignore rules, the per-file size cap, and the UTF-8 read
                // skip already bound the cost.
                let extensions = extensions.unwrap_or_default();
                let expression = if literal {
                    regex::escape(&query)
                } else {
                    query.clone()
                };
                let regex = RegexBuilder::new(&expression)
                    .case_insensitive(!case_sensitive)
                    .build()
                    .map_err(|error| Error::Tool(format!("Invalid search expression: {error}")))?;
                let workspace = ctx.workspace.clone();
                // ZCode-method fast path: the same scan on a ripgrep binary
                // when one resolves, the hardened walker otherwise. The
                // binary is an accelerator, never a dependency — a missing
                // or failing rg is invisible on the wire.
                let (matches, match_count) = spawn_blocking(move || {
                    match rg_search::search(
                        &search_root,
                        &workspace,
                        rg_search::ScanParams {
                            expression: &expression,
                            case_sensitive,
                            extensions: &extensions,
                            max_results,
                            context,
                        },
                    ) {
                        Some(found) => Ok(found),
                        None => search_workspace_entries(
                            &search_root,
                            &workspace,
                            &regex,
                            &extensions,
                            max_results,
                            context,
                        ),
                    }
                })
                .await
                .map_err(|error| Error::Tool(format!("Task join error: {error}")))??;
                let truncated = match_count > max_results;
                let mut output = if matches.is_empty() {
                    format!("(no matches for '{query}' under '{}')", root.display())
                } else if context > 0 {
                    // rg's wire convention: `path:line: text` for a match,
                    // `path-line: text` for plain context — and a context line
                    // that is itself a match keeps `:` so the model can tell
                    // what matched from what surrounds it.
                    let mut lines = Vec::new();
                    for item in &matches {
                        for (line_number, text, is_match) in &item.context_before {
                            let separator = if *is_match { ":" } else { "-" };
                            lines.push(format!(
                                "{}{}{}: {}",
                                item.path, separator, line_number, text
                            ));
                        }
                        lines.push(format!("{}:{}: {}", item.path, item.line, item.line_text));
                        for (line_number, text, is_match) in &item.context_after {
                            let separator = if *is_match { ":" } else { "-" };
                            lines.push(format!(
                                "{}{}{}: {}",
                                item.path, separator, line_number, text
                            ));
                        }
                    }
                    lines.join("\n")
                } else {
                    matches
                        .iter()
                        .map(|item| format!("{}:{}: {}", item.path, item.line, item.line_text))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                if truncated {
                    // The total is the answer to the "how many" question; it
                    // rides the wire view, not just the structured data.
                    output.push_str(&format!(
                        "\n({match_count} matches total — showing first {}; narrow the query or raise max_results)",
                        matches.len()
                    ));
                }
                // Additive index steering: when the query itself names a
                // symbol the index knows, point at it — on empty results this
                // is the cheapest rescue, on hits a one-line pointer. Never a
                // replacement for the matches, and absent on workspaces with
                // no built index.
                if let Some(hint) = super::repo_index::exact_symbol_hint(&ctx.workspace, &query) {
                    output.push_str(&format!("\n({hint})"));
                }
                let data = serde_json::json!({
                    "query": query, "root": root.display().to_string(),
                    "case_sensitive": case_sensitive, "literal": literal,
                    "match_count": match_count,
                    "truncated": truncated, "matches": matches,
                });
                Ok(ToolResult {
                    tool_name: "inspection".to_string(),
                    output,
                    error: None,
                    data: Some(data),
                })
            }
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadToolParams {
    path: PathBuf,
    #[serde(default)]
    start_line: Option<usize>,
    #[serde(default)]
    end_line: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GrepToolParams {
    // `pattern` alias: models habitually reach for rg's flag name (and the
    // sibling `glob` tool's required key IS `pattern`) — the live DB recorded
    // 15 hard rejections for it. Tolerated on input, never advertised.
    #[serde(alias = "pattern")]
    query: String,
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default)]
    extensions: Option<Vec<String>>,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    literal: bool,
    #[serde(default)]
    max_results: Option<usize>,
    /// Lines of context around each match (rg's `-C`), rendered with the `-`
    /// separator. The corpus's top grep-usage failure class is the model
    /// reaching for `context` and being rejected — it wants the lines around
    /// a match, not just the match.
    #[serde(default)]
    context: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobToolParams {
    pattern: String,
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default)]
    include_hidden: bool,
    #[serde(default = "default_list_depth")]
    max_depth: usize,
    #[serde(default = "default_list_results")]
    max_results: usize,
}

async fn execute_canonical_inspection(
    ctx: ToolContext,
    params: serde_json::Value,
    name: &str,
) -> Result<ToolResult> {
    let mut result = InspectionEngine.execute(ctx, params).await?;
    result.tool_name = name.to_string();
    Ok(result)
}

#[async_trait]
impl Tool for ReadTool {
    fn name(&self) -> &str {
        "read"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../../prompts/read-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "start_line": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        )
        .with_short_description("Read a file, optionally a line range.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: ReadToolParams =
            serde_json::from_value(params).map_err(|error| invalid_params("read", &error))?;
        execute_canonical_inspection(
            ctx,
            serde_json::json!({
                "operation": "read",
                "path": params.path,
                "start_line": params.start_line,
                "end_line": params.end_line,
            }),
            self.name(),
        )
        .await
    }
}

#[async_trait]
impl Tool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../../prompts/grep-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "path": { "type": "string" },
                    "extensions": { "type": "array", "items": { "type": "string" } },
                    "case_sensitive": { "type": "boolean", "default": false },
                    "literal": { "type": "boolean", "default": false },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "context": { "type": "integer", "minimum": 0, "maximum": 10 }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        )
        .with_short_description("Search file contents.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: GrepToolParams =
            serde_json::from_value(params).map_err(|error| invalid_params("grep", &error))?;
        execute_canonical_inspection(
            ctx,
            serde_json::json!({
                "operation": "search",
                "query": params.query,
                "path": params.path,
                "extensions": params.extensions,
                "case_sensitive": params.case_sensitive,
                "literal": params.literal,
                "max_results": params.max_results,
                "context": params.context,
            }),
            self.name(),
        )
        .await
    }
}

#[async_trait]
impl Tool for GlobTool {
    fn name(&self) -> &str {
        "glob"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../../prompts/glob-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string" },
                    "path": { "type": "string" },
                    "include_hidden": { "type": "boolean", "default": false },
                    "max_depth": { "type": "integer", "minimum": 1, "maximum": 20, "default": 4 },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 2000, "default": 500 }
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
        )
        .with_short_description("List files matching a path pattern.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: GlobToolParams =
            serde_json::from_value(params).map_err(|error| invalid_params("glob", &error))?;
        execute_canonical_inspection(
            ctx,
            serde_json::json!({
                "operation": "list",
                "path": params.path,
                "pattern": params.pattern,
                "include_hidden": params.include_hidden,
                "max_depth": params.max_depth,
                "max_results": params.max_results,
            }),
            self.name(),
        )
        .await
    }
}

#[async_trait]
impl Tool for WorkspacePatchTool {
    fn name(&self) -> &str {
        "workspace_patch"
    }

    fn is_mutation(&self) -> bool {
        true
    }

    fn schema(&self) -> ToolSchema {
        let contract = Self::contract();
        ToolSchema::new(&contract.name, &contract.description, contract.input_schema)
            .with_short_description("Apply structured add/update/overwrite/delete file edits.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        self.execute_with_match_policy(ctx, params, false).await
    }
}

/// Whether a prepared mutation changes durable standing instructions.
///
/// The name sets live in [`shared::instructions`] so the injector and this
/// guard cannot disagree about what an instruction file is. A README is
/// documentation even when it is the workspace's root tier, so ordinary docs
/// edits stay free.
fn is_durable_write_path(path: &Path, ctx: &ToolContext) -> bool {
    shared::instructions::is_durable_instruction_path(
        path,
        ctx.config
            .agent
            .loop_config
            .user_instructions_file
            .as_deref(),
    )
}

/// Where a durable instruction write lands, which is what gates it.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum DurableWriteVenue {
    /// A linked git worktree: the change rides a branch whose pull request is
    /// the review, so no extra decision is charged at the write.
    WorktreeBranch,
    /// A repository's primary checkout: the file is operator-owned, and the
    /// call is refused with the worktree-and-PR way forward.
    PrimaryCheckout,
    /// Outside any repository — project memory, the configured user tier, a
    /// plain workspace directory. A pull request cannot carry the change, so
    /// the one-time operator decision is the gate.
    OperatorDecision,
}

/// Classify one durable write target by the checkout it lands in.
///
/// `.git` is read directly rather than through the `git` crate so the gate
/// stays inside `tools`'s documented dependency spine. A linked worktree's
/// `.git` is a file pointing at the source repo's `worktrees/` admin entry; a
/// primary checkout's `.git` is a directory; any other `.git` file (a
/// submodule pointer) reads as the stricter primary-checkout case.
pub(super) fn durable_write_venue(
    target: &Path,
    user_instructions_file: Option<&Path>,
) -> DurableWriteVenue {
    // The user tier and the model-curated project memory are never pull-request
    // material — the first lives outside the workspace by configuration, the
    // second is the agent's own working notes behind a dedicated tool — so both
    // keep the one-time operator decision wherever they sit.
    let personal = user_instructions_file.is_some_and(|tier| target == tier)
        || shared::instructions::is_project_memory_path(target);
    if personal {
        return DurableWriteVenue::OperatorDecision;
    }
    for dir in target.ancestors() {
        let dot_git = dir.join(".git");
        let Ok(meta) = std::fs::symlink_metadata(&dot_git) else {
            continue;
        };
        if meta.is_dir() {
            return DurableWriteVenue::PrimaryCheckout;
        }
        let pointer = std::fs::read_to_string(&dot_git).unwrap_or_default();
        let admin = pointer.strip_prefix("gitdir:").map(str::trim).unwrap_or("");
        let linked_worktree = Path::new(admin)
            .components()
            .any(|component| component.as_os_str() == "worktrees");
        return if linked_worktree {
            DurableWriteVenue::WorktreeBranch
        } else {
            DurableWriteVenue::PrimaryCheckout
        };
    }
    DurableWriteVenue::OperatorDecision
}

impl WorkspacePatchTool {
    pub(super) async fn execute_with_match_policy(
        &self,
        ctx: ToolContext,
        params: serde_json::Value,
        disambiguate_edit: bool,
    ) -> Result<ToolResult> {
        // Raw payload for the approval surface: the parsed struct below drops
        // field order and unknown keys, so serialize the original Value when a
        // write needs approval (content the operator should see, not just the
        // one-line summary). Cheap; unused when no approval is required.
        let arguments_json = serde_json::to_string(&params).ok();
        let params: WorkspacePatchParams = serde_json::from_value(params).map_err(|error| {
            Error::Tool(format!(
                "{}\n\n{}",
                invalid_params_message("workspace_patch", &error),
                include_str!("../../../../prompts/workspace-patch-invalid-params.md").trim()
            ))
        })?;
        let dry_run = params.dry_run;
        let workspace = ctx.workspace.clone();
        let additional_roots = ctx.additional_workspaces.clone();
        let allow_outside = crate::builtin::write_jail_lifted(&ctx);
        // Shared rather than moved: `apply_patch` takes ownership to run on the
        // blocking pool, and the diff below still needs the same prepared
        // mutations — both sides of every change — after it returns.
        let prepared = std::sync::Arc::new(
            spawn_blocking(move || {
                prepare_patch(
                    &workspace,
                    &additional_roots,
                    allow_outside,
                    disambiguate_edit,
                    params.operations,
                )
            })
            .await
            .map_err(|error| Error::Tool(format!("Task join error: {error}")))??,
        );
        let summaries = prepared
            .iter()
            .map(|mutation| mutation.summary.clone())
            .collect::<Vec<_>>();
        let change_details = prepared
            .iter()
            .map(|mutation| {
                let before = mutation.original.as_ref().map_or(0, Vec::len);
                let after = mutation.replacement.as_ref().map_or(0, Vec::len);
                format!("{}: {before} -> {after} bytes", mutation.relative_path)
            })
            .collect::<Vec<_>>();
        let changed_paths = prepared
            .iter()
            .map(|mutation| mutation.relative_path.clone())
            .collect::<Vec<_>>();
        // Durable-instruction writes this call changes, workspace-relative and
        // deduped. Collected before the approval gate (which keys on it) and
        // stamped into the result data afterwards, so the run's receipt can
        // report a change to standing instructions even when no human answered
        // a prompt for it.
        let mut durable_instruction_paths: Vec<String> = Vec::new();
        if !dry_run {
            // Approval gate for file writes. Skipped on dry runs (nothing is
            // actually written). Preview is the joined mutation summaries so
            // the approver sees what files change; the raw params ride along
            // so the approval surface can also show the actual content.
            let preview = summaries.join("; ");
            durable_instruction_paths = prepared
                .iter()
                .filter(|mutation| {
                    is_durable_write_path(&mutation.path, &ctx)
                        || is_durable_write_path(&mutation.requested_path, &ctx)
                })
                .map(|mutation| mutation.relative_path.clone())
                .collect();
            durable_instruction_paths.sort();
            durable_instruction_paths.dedup();
            if !durable_instruction_paths.is_empty() {
                // Standing instruction files inside a git repository are
                // pull-request material: the primary checkout's copies are
                // operator-owned, a linked worktree's copies ride a branch
                // whose PR is the review, and anything outside a repository
                // keeps the one-time operator decision.
                let user_tier = ctx
                    .config
                    .agent
                    .loop_config
                    .user_instructions_file
                    .as_deref();
                let primary_checkout: Vec<String> = prepared
                    .iter()
                    .filter(|mutation| {
                        (is_durable_write_path(&mutation.path, &ctx)
                            || is_durable_write_path(&mutation.requested_path, &ctx))
                            && durable_write_venue(&mutation.path, user_tier)
                                == DurableWriteVenue::PrimaryCheckout
                    })
                    .map(|mutation| mutation.relative_path.clone())
                    .collect();
                if !primary_checkout.is_empty() {
                    return Err(Error::Tool(format!(
                        "standing instruction files ({}) are operator-owned in a \
                         repository's primary checkout. Make the change on a linked \
                         worktree branch instead — git worktree add \
                         .oxagent/worktrees/<name> -b <branch> origin/main — edit the \
                         files there, and open a pull request: the PR review is the \
                         approval, and its Co-Authored-By: OxAgent trailer marks the PR \
                         as agent work.",
                        primary_checkout.join(", ")
                    )));
                }
                let operator_decision = prepared.iter().any(|mutation| {
                    (is_durable_write_path(&mutation.path, &ctx)
                        || is_durable_write_path(&mutation.requested_path, &ctx))
                        && durable_write_venue(&mutation.path, user_tier)
                            == DurableWriteVenue::OperatorDecision
                });
                if operator_decision {
                    super::require_operator_approval(
                        &ctx,
                        self.name(),
                        &preview,
                        "changing persistent instructions",
                        arguments_json,
                    )
                    .await?;
                } else {
                    // Every durable target rides a linked-worktree branch: the
                    // ordinary patch approval applies, and the pull request that
                    // carries the branch is what makes the change standing truth.
                    super::enforce_patch_approval(&ctx, self.name(), &preview, arguments_json)
                        .await?;
                }
            } else {
                super::enforce_patch_approval(&ctx, self.name(), &preview, arguments_json).await?;
            }
            let to_apply = std::sync::Arc::clone(&prepared);
            spawn_blocking(move || apply_patch(&to_apply))
                .await
                .map_err(|error| Error::Tool(format!("Task join error: {error}")))??;
        }
        // Auto-lint the changed files through the sandboxed exec path so syntax/compile
        // errors land in this result
        // instead of waiting for the model to run tests. Best-effort: missing
        // linters and timeouts produce a `[Lint]` note, never a tool failure.
        let lint_section = super::lint::lint_changed_files(&ctx, &changed_paths).await;
        let mut output = format!(
            "{}\nChanged files:\n{}",
            summaries.join("\n"),
            change_details
                .iter()
                .map(|detail| format!("- {detail}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        if !lint_section.is_empty() {
            output.push('\n');
            output.push_str(&lint_section);
        }
        let mut data = serde_json::json!({
            "applied": !dry_run,
            "operations": summaries,
            "changed_files": change_details,
            // Machine-readable workspace-relative paths (the `changed_files`
            // details above are decorated "path: X -> Y bytes" strings). The
            // runner folds these into the run's files_changed signal.
            "changed_paths": changed_paths,
        });
        if !durable_instruction_paths.is_empty() {
            // Standing-instruction writes ride the same machine-readable slot
            // `changed_paths` uses: the flight receipt folds them into its audit
            // trail (`memory::FlightReceipt::from_agent_run`), so a run that
            // rewrote what later runs are told is visible after the fact even
            // when no human answered a prompt for it.
            data["durable_instruction_paths"] = serde_json::json!(durable_instruction_paths);
        }
        // The diff rides `data` — the model-invisible half of the result no
        // provider request carries — because it is evidence for the operator's
        // transcript, not context for the model.
        //
        // It may only spend what the rest of the payload leaves under the
        // transcript's storage bound: past `STEP_RESULT_DATA_CHARS` the
        // persistence layer replaces the WHOLE `data` with an elision marker,
        // so an oversized diff would take `changed_files` down with it. A
        // budget of zero (a large multi-file call) simply shows no diff.
        let base_len = serde_json::to_string(&data).map_or(usize::MAX, |json| json.len());
        let allowance = memory::storage_compaction::STEP_RESULT_DATA_CHARS
            .saturating_sub(base_len + FILE_DIFFS_ENVELOPE_BYTES);
        let file_diffs = if allowance > 0 {
            let prepared = std::sync::Arc::clone(&prepared);
            spawn_blocking(move || {
                let mut budget = unified_diff::DiffBudget::new(allowance, prepared.len());
                prepared
                    .iter()
                    .filter_map(|mutation| {
                        budget.push(
                            &mutation.relative_path,
                            mutation.original.as_deref(),
                            mutation.replacement.as_deref(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .map_err(|error| Error::Tool(format!("Task join error: {error}")))?
        } else {
            Vec::new()
        };
        if !file_diffs.is_empty() {
            data["file_diffs"] = serde_json::json!(file_diffs);
        }
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: Some(data),
        })
    }
}

#[cfg(test)]
mod separator_tests {
    use super::*;

    #[test]
    fn relative_display_uses_forward_slashes_the_globs_match() {
        let workspace = Path::new("ws");
        let file = workspace.join("src").join("render").join("entities.js");
        let display = relative_display(workspace, &file);
        assert_eq!(display, "src/render/entities.js");
        assert!(glob_pattern_regex("src/render/*")
            .expect("pattern")
            .is_match(&display));
        // A Windows-style pattern names the same boundary.
        assert!(glob_pattern_regex("src\\render\\*")
            .expect("pattern")
            .is_match(&display));
        assert_eq!(pattern_required_depth("src\\render\\*"), 4);
    }
}
