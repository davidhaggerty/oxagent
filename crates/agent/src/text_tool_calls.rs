//! Recovery of tool calls a provider leaked as inline text.
//!
//! Some OpenAI-compatible hosts return the model's tool calls as opening
//! tool-call markup inside the assistant `content` instead of the structured
//! `tool_calls` field — the OpenCode go host can serve an `omen-alpha` run's
//! two glob calls as unbalanced inline markup
//! (two opening tags, one stray closing fragment, no closing tag anywhere).
//! The OxLoop only executes structured calls, so the run nudged once, honored
//! the next markup-only turn as a final answer, and completed with zero work
//! and no error — from the operator's seat the thread just stops.
//!
//! [`recover`] parses the leaked forms conservatively:
//!
//! - JSON body: an opening tag, a JSON object naming the tool and its
//!   arguments, and (when present) the closing tag. Also accepts the
//!   `parameters`/`args` aliases, a nested `function.{name,arguments}`
//!   object, and object arguments carried as an escaped JSON string.
//! - Compact line body: an opening tag, `name: text`, closing tag — bare
//!   text arguments are returned unparsed ([`RawToolArguments::Bare`]);
//!   shaping them against a tool's schema is the runner's job (it owns the
//!   schemas).
//! - DSML template: a `<｜｜DSML｜｜ calls>` block (fullwidth bars) where the
//!   OpenCode go host serves a deepseek run's two
//!   recon calls as `invoke name="…"` children carrying `parameter` tags,
//!   truncated mid-closing-tag). Parameters become JSON string arguments.
//!
//! Blocks may be unclosed — terminated by the next opening tag or the end of
//! content — and stray closing fragments are stripped. A block whose name
//! does not parse is skipped; markup with no parseable block at all surfaces
//! as [`TextToolCallRecovery::Malformed`] so the runner can hold the turn
//! instead of honoring garbage as a report. Markup inside a fenced code block
//! is documentation the agent is writing about tool syntax and is never
//! recovered — recovering it would execute the example.

use serde_json::Value;

/// The opening tag of a leaked tool-call block, assembled from parts so the
/// joined sequence never appears verbatim in this source file (the same
/// sequence is what confuses markup-sensitive consumers of this file).
const OPEN_TAG: &str = concat!("<tool_call", ">");

/// The closing tag of a leaked tool-call block (see [`OPEN_TAG`]).
const CLOSE_TAG: &str = concat!("</tool_call", ">");

/// The DSML template sentinel some hosts leak instead of structured tool
/// calls (the deepseek-v4.1-flash shape on the OpenCode go
/// host). Assembled from parts so the joined sequence never appears verbatim
/// in this source file (see [`OPEN_TAG`]).
const DSML_SENTINEL: &str = concat!("<", "\u{FF5C}\u{FF5C}", "DSML", "\u{FF5C}\u{FF5C}");

/// The sentinel that starts a DSML CLOSING tag (`</…DSML… invoke>` et al).
/// The `/` sits between `<` and the bars, so this sequence does not contain
/// [`DSML_SENTINEL`] — both forms must be searched for explicitly.
const DSML_CLOSE_SENTINEL: &str = concat!("</", "\u{FF5C}\u{FF5C}", "DSML", "\u{FF5C}\u{FF5C}");

/// Closing tag of a leaked DSML `invoke` block (see [`DSML_SENTINEL`]).
const DSML_INVOKE_CLOSE: &str = concat!(
    "</",
    "\u{FF5C}\u{FF5C}",
    "DSML",
    "\u{FF5C}\u{FF5C}",
    " invoke",
    ">"
);

/// Closing tag of a leaked DSML `parameter` tag (see [`DSML_SENTINEL`]).
const DSML_PARAM_CLOSE: &str = concat!(
    "</",
    "\u{FF5C}\u{FF5C}",
    "DSML",
    "\u{FF5C}\u{FF5C}",
    " parameter",
    ">"
);

/// How many markup blocks a single response may contribute. Far above any
/// legitimate burst, low enough that a pathological response cannot spin the
/// parser.
const MAX_RECOVERED_CALLS: usize = 8;

/// Closing fragments that leak alongside unclosed blocks (a response can
/// carry a bare closing fragment after its last glob
/// call). Stripped before a block body is parsed.
const STRAY_CLOSING_FRAGMENTS: &[&str] = &[
    CLOSE_TAG,
    concat!("</tool_calls", ">"),
    concat!("</args", ">"),
    concat!("</arg", ">"),
    concat!("</parameter", ">"),
    concat!("</parameters", ">"),
    concat!("</function", ">"),
];

/// A tool call parsed out of leaked markup, before the runner wires it to a
/// real tool schema.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawTextToolCall {
    pub(crate) name: String,
    pub(crate) arguments: RawToolArguments,
}

/// Arguments for a [`RawTextToolCall`], in whichever of the two leaked forms
/// the block carried.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RawToolArguments {
    /// The block carried a JSON object (directly or as an escaped string).
    Json(Value),
    /// The block carried bare `name: text` arguments; the runner shapes the
    /// text against the tool's wire schema.
    Bare(String),
}

/// What leaked-markup recovery found in a response's content.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TextToolCallRecovery {
    /// No markup outside code fences — ordinary prose.
    Absent,
    /// Markup was present and at least one block parsed. `prose` is the
    /// content with every consumed markup span removed, ready to stand in as
    /// the turn's visible text.
    Recovered {
        calls: Vec<RawTextToolCall>,
        prose: String,
    },
    /// Markup was present but no block parsed into a tool call. `prose` is
    /// the markup-stripped remainder; the runner decides whether it reads as
    /// a real answer or as another dose of mangled markup.
    Malformed { prose: String },
}

/// Parse leaked tool-call markup out of a response's content.
///
/// Blocks may be unclosed — terminated by the next opening tag or the end of
/// content — and stray closing fragments are stripped. A block whose name
/// does not parse is skipped; markup with no parseable block at all surfaces
/// as [`TextToolCallRecovery::Malformed`].
pub(crate) fn recover(content: &str) -> TextToolCallRecovery {
    let tool_call_markup = content.contains(OPEN_TAG);
    let dsml_markup = content.contains(DSML_SENTINEL);
    if !tool_call_markup && !dsml_markup {
        return TextToolCallRecovery::Absent;
    }
    let fenced = fenced_byte_ranges(content);
    let mut calls = Vec::new();
    let mut prose = String::with_capacity(content.len());
    let mut cursor = 0usize;
    while cursor < content.len() && calls.len() < MAX_RECOVERED_CALLS {
        let Some(open_at) = find_outside_fences(content, cursor, OPEN_TAG, &fenced) else {
            break;
        };
        prose.push_str(&content[cursor..open_at]);
        let body_start = open_at + OPEN_TAG.len();
        // The body ends at whichever comes first: the closing tag (a closed
        // block) or the next opening tag (leaked markup is routinely
        // unclosed — a response can emit no closing
        // tag, so its second block would otherwise be swallowed by the
        // first). Neither present: the body runs to the end of the content.
        let close_at = content[body_start..]
            .find(CLOSE_TAG)
            .map(|offset| body_start + offset);
        let next_open = find_outside_fences(content, body_start, OPEN_TAG, &fenced);
        let (body_end, next_cursor) = match (close_at, next_open) {
            (Some(close), Some(open)) if open < close => (open, open),
            (Some(close), _) => (close, close + CLOSE_TAG.len()),
            (None, Some(open)) => (open, open),
            (None, None) => (content.len(), content.len()),
        };
        if let Some(call) = parse_block(&content[body_start..body_end]) {
            calls.push(call);
        }
        cursor = next_cursor;
    }
    prose.push_str(&content[cursor..]);
    // The DSML pass runs over the tool-call remainder: consuming spans above
    // shifts byte offsets, so the fence ranges are recomputed for it.
    let dsml_fenced = fenced_byte_ranges(&prose);
    if let DsmlRecovery::Found {
        calls: dsml_calls,
        prose: dsml_prose,
    } = recover_dsml(&prose, &dsml_fenced)
    {
        for call in dsml_calls {
            if calls.len() < MAX_RECOVERED_CALLS {
                calls.push(call);
            }
        }
        prose = dsml_prose;
    }
    let prose = prose.trim().to_string();
    if calls.is_empty() {
        TextToolCallRecovery::Malformed { prose }
    } else {
        TextToolCallRecovery::Recovered { calls, prose }
    }
}

/// What DSML-template recovery found in the content.
enum DsmlRecovery {
    /// No sentinel outside code fences.
    Absent,
    /// A sentinel was present; `prose` is the content with every consumed
    /// markup span removed. `calls` may be empty when no `invoke` parsed.
    Found {
        calls: Vec<RawTextToolCall>,
        prose: String,
    },
}

/// Parse a leaked DSML template block: a `<｜｜DSML｜｜ calls>` container of
/// `invoke name="…"` children, each carrying `parameter name="…"` tags whose
/// text content is the argument value. Blocks are routinely truncated (the
/// content ends mid-closing-tag), so an `invoke` body also ends at
/// the next structural sentinel or the end of content.
fn recover_dsml(content: &str, fenced: &[(usize, usize)]) -> DsmlRecovery {
    if !content.contains(DSML_SENTINEL) {
        return DsmlRecovery::Absent;
    }
    let mut calls = Vec::new();
    let mut prose = String::with_capacity(content.len());
    let mut cursor = 0usize;
    while cursor < content.len() && calls.len() < MAX_RECOVERED_CALLS {
        let Some((start, is_close)) = next_dsml_token(content, cursor, fenced) else {
            break;
        };
        prose.push_str(&content[cursor..start]);
        let Some(gt_rel) = content[start..].find('>') else {
            // Truncated header: nothing more can parse.
            break;
        };
        let header_end = start + gt_rel;
        let sentinel_len = if is_close {
            DSML_CLOSE_SENTINEL.len()
        } else {
            DSML_SENTINEL.len()
        };
        let header = &content[start + sentinel_len..header_end];
        // Closing tags carry no call of their own (the invoke close is
        // consumed by the open invoke's body scan; a stray close is markup
        // garbage) — consume just the header span.
        match DsmlDirective::parse(header) {
            DsmlDirective::Invoke { name } if !is_close => {
                let body_start = header_end + 1;
                let close_at = content[body_start..]
                    .find(DSML_INVOKE_CLOSE)
                    .map(|offset| body_start + offset);
                let next = next_structural_sentinel(content, body_start, fenced);
                let (body_end, next_cursor) = match (close_at, next) {
                    (Some(close), Some(next)) if next < close => (next, next),
                    (Some(close), _) => (close, close + DSML_INVOKE_CLOSE.len()),
                    (None, Some(next)) => (next, next),
                    (None, None) => (content.len(), content.len()),
                };
                if let Some(name) = name.filter(|name| is_tool_name(name)) {
                    let arguments = dsml_parameters(&content[body_start..body_end]);
                    calls.push(RawTextToolCall {
                        name: name.to_string(),
                        arguments,
                    });
                }
                cursor = next_cursor;
            }
            // The `calls` container open/close and stray parameters carry no
            // call of their own — consume just the header span.
            _ => {
                cursor = header_end + 1;
            }
        }
    }
    prose.push_str(&content[cursor..]);
    DsmlRecovery::Found {
        calls,
        prose: prose.trim().to_string(),
    }
}

/// One leaked DSML directive header (the text between the sentinel and the
/// header's `>`), e.g. ` invoke name="grep"` or ` calls`.
enum DsmlDirective {
    Invoke { name: Option<String> },
    Parameter { name: String },
    Other,
}

impl DsmlDirective {
    fn parse(header: &str) -> Self {
        let header = header.trim();
        let (directive, rest) = match header.split_once(' ') {
            Some(parts) => parts,
            None => (header, ""),
        };
        match directive {
            "invoke" => Self::Invoke {
                name: attr_value(rest, "name"),
            },
            "parameter" => match attr_value(rest, "name") {
                Some(name) if !name.is_empty() => Self::Parameter { name },
                _ => Self::Other,
            },
            _ => Self::Other,
        }
    }
}

/// The value of `key="…"` in a DSML attribute list.
fn attr_value(attrs: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=\"");
    let start = attrs.find(&needle)? + needle.len();
    let end = attrs[start..].find('"')? + start;
    Some(attrs[start..end].to_string())
}

/// The next DSML token (open or close form) at or after `from` that is not
/// inside a fenced code block. Returns the byte position and whether the
/// token is a closing tag.
fn next_dsml_token(content: &str, from: usize, fenced: &[(usize, usize)]) -> Option<(usize, bool)> {
    let open = find_outside_fences(content, from, DSML_SENTINEL, fenced);
    let close = find_outside_fences(content, from, DSML_CLOSE_SENTINEL, fenced);
    match (open, close) {
        (Some(open_at), Some(close_at)) if close_at < open_at => Some((close_at, true)),
        (Some(open_at), _) => Some((open_at, false)),
        (None, Some(close_at)) => Some((close_at, true)),
        (None, None) => None,
    }
}

/// The next DSML token at or after `from` whose directive is not
/// `parameter` — the boundary of the `invoke` body currently being parsed.
/// Parameter tags INSIDE the body belong to it; only another `invoke`
/// (or a container/unknown directive or close tag) terminates an unclosed
/// one.
fn next_structural_sentinel(
    content: &str,
    from: usize,
    fenced: &[(usize, usize)],
) -> Option<usize> {
    let mut search_from = from;
    while let Some((start, is_close)) = next_dsml_token(content, search_from, fenced) {
        let gt_rel = content[start..].find('>')?;
        let sentinel_len = if is_close {
            DSML_CLOSE_SENTINEL.len()
        } else {
            DSML_SENTINEL.len()
        };
        let header = &content[start + sentinel_len..start + gt_rel];
        let is_parameter = if is_close {
            header.trim() == "parameter"
        } else {
            matches!(
                DsmlDirective::parse(header),
                DsmlDirective::Parameter { .. }
            )
        };
        if !is_parameter {
            return Some(start);
        }
        search_from = start + gt_rel + 1;
    }
    None
}

/// Collect the `parameter` tags of one DSML `invoke` body into JSON string
/// arguments. A parameter's value runs to its closing tag or the end of the
/// body (truncated leaks never emit the close).
fn dsml_parameters(body: &str) -> RawToolArguments {
    let mut map = serde_json::Map::new();
    let mut cursor = 0usize;
    while let Some(rel) = body[cursor..].find(DSML_SENTINEL) {
        let start = cursor + rel;
        let Some(gt_rel) = body[start..].find('>') else {
            break;
        };
        let header = &body[start + DSML_SENTINEL.len()..start + gt_rel];
        let name = match DsmlDirective::parse(header) {
            DsmlDirective::Parameter { name } => name,
            _ => {
                cursor = start + DSML_SENTINEL.len();
                continue;
            }
        };
        let value_start = start + gt_rel + 1;
        let (value, next) = match body[value_start..].find(DSML_PARAM_CLOSE) {
            Some(offset) => {
                let end = value_start + offset;
                (&body[value_start..end], end + DSML_PARAM_CLOSE.len())
            }
            None => (&body[value_start..], body.len()),
        };
        map.insert(name, Value::String(value.to_string()));
        cursor = next;
    }
    RawToolArguments::Json(Value::Object(map))
}

/// The next occurrence of `needle` at or after `from` that is not inside a
/// fenced code block. A fenced occurrence is documentation the agent is
/// writing about tool syntax — recovering it would execute the example.
fn find_outside_fences(
    content: &str,
    from: usize,
    needle: &str,
    fenced: &[(usize, usize)],
) -> Option<usize> {
    let mut search_from = from;
    while let Some(offset) = content[search_from..].find(needle) {
        let absolute = search_from + offset;
        let fenced_hit = fenced
            .iter()
            .any(|(start, end)| absolute >= *start && absolute < *end);
        if !fenced_hit {
            return Some(absolute);
        }
        search_from = absolute + needle.len();
    }
    None
}

/// Byte ranges of fenced code blocks (three backticks or tildes) in
/// `content`. An unterminated fence runs to the end of the content.
fn fenced_byte_ranges(content: &str) -> Vec<(usize, usize)> {
    const FENCE_MARKERS: [&str; 2] = ["```", "~~~"];
    let mut ranges = Vec::new();
    let mut open: Option<(usize, String)> = None;
    let mut offset = 0usize;
    for line in content.split_inclusive('\n') {
        let trimmed = line.trim();
        let marker = FENCE_MARKERS
            .iter()
            .find(|marker| trimmed.starts_with(**marker));
        match (&open, marker) {
            (None, Some(marker)) => open = Some((offset, (*marker).to_string())),
            (Some((start, opened)), Some(marker)) if *opened == **marker => {
                ranges.push((*start, offset + line.len()));
                open = None;
            }
            _ => {}
        }
        offset += line.len();
    }
    if let Some((start, _)) = open {
        ranges.push((start, content.len()));
    }
    ranges
}

/// Parse one block body into a tool call, or `None` when the body carries no
/// parseable call.
fn parse_block(body: &str) -> Option<RawTextToolCall> {
    let stripped = strip_stray_closing_fragments(body);
    let cleaned = stripped.trim();
    if cleaned.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(cleaned) {
        return json_block_call(&value);
    }
    compact_line_call(cleaned)
}

fn strip_stray_closing_fragments(body: &str) -> String {
    let mut cleaned = body.to_string();
    for fragment in STRAY_CLOSING_FRAGMENTS {
        cleaned = cleaned.replace(fragment, "");
    }
    cleaned
}

/// Parse a block whose body is a JSON object. Accepts the flat
/// `{"name", "arguments"}` shape, the `parameters`/`args` aliases, a nested
/// `function.{name,arguments}` object, and object arguments carried as an
/// escaped JSON string.
fn json_block_call(value: &Value) -> Option<RawTextToolCall> {
    let object = value.as_object()?;
    let function = object.get("function").and_then(Value::as_object);
    let name = object
        .get("name")
        .or_else(|| function.and_then(|function| function.get("name")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| is_tool_name(name))?;
    let raw_arguments = object
        .get("arguments")
        .or_else(|| object.get("parameters"))
        .or_else(|| object.get("args"))
        .or_else(|| function.and_then(|function| function.get("arguments")));
    let arguments = match raw_arguments {
        Some(Value::Object(map)) => RawToolArguments::Json(Value::Object(map.clone())),
        Some(Value::String(text)) => escaped_json_or_bare(text),
        Some(Value::Null) | None => RawToolArguments::Bare(String::new()),
        Some(other) => RawToolArguments::Json(other.clone()),
    };
    Some(RawTextToolCall {
        name: name.to_string(),
        arguments,
    })
}

fn escaped_json_or_bare(text: &str) -> RawToolArguments {
    match serde_json::from_str::<Value>(text.trim()) {
        Ok(value) if value.is_object() => RawToolArguments::Json(value),
        _ => RawToolArguments::Bare(text.trim().to_string()),
    }
}

/// Parse the compact `name: text` body: the tool name ends at the first
/// colon and everything after it is the argument text. A JSON object body is
/// promoted to [`RawToolArguments::Json`]; anything else stays bare for
/// schema-shaped wiring in the runner.
fn compact_line_call(body: &str) -> Option<RawTextToolCall> {
    let (name, arguments) = body.split_once(':')?;
    let name = name.trim();
    if !is_tool_name(name) {
        return None;
    }
    let arguments = arguments.trim();
    let arguments = match serde_json::from_str::<Value>(arguments) {
        Ok(value) if value.is_object() => RawToolArguments::Json(value),
        _ => RawToolArguments::Bare(arguments.to_string()),
    };
    Some(RawTextToolCall {
        name: name.to_string(),
        arguments,
    })
}

/// A plausible tool name: short, identifier-shaped, and carrying at least one
/// letter. Loose enough for every tool in the catalog, tight enough that
/// numeric fragments do not parse as calls. Whether the name is a tool the
/// model may actually call is the runner's allowlist decision.
fn is_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.')
        })
        && name
            .chars()
            .any(|character| character.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incident_turn_recovers_two_glob_calls_from_unclosed_blocks() {
        // Verbatim content from a recorded run: two glob calls
        // leaked as text, unbalanced tags, a stray
        // closing fragment, no closing tag anywhere.
        let content = format!(
            "The tables are truncating model names mid-string and clipping the \
             CACHED/HIT columns — let me find the analytics view code and see \
             what's driving the layout.{}glob: \
             apps/oxagent-desktop-tauri/src/**/*nalytic*{}glob: \
             apps/oxagent-desktop-tauri/src/**/*.tsx{}",
            OPEN_TAG,
            OPEN_TAG,
            concat!("</tool_call", ">")
        );
        let recovery = recover(&content);
        let TextToolCallRecovery::Recovered { calls, prose } = recovery else {
            panic!("expected recovered calls, got {recovery:?}");
        };
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "glob");
        assert_eq!(
            calls[0].arguments,
            RawToolArguments::Bare("apps/oxagent-desktop-tauri/src/**/*nalytic*".to_string())
        );
        assert_eq!(
            calls[1].arguments,
            RawToolArguments::Bare("apps/oxagent-desktop-tauri/src/**/*.tsx".to_string())
        );
        assert!(prose.starts_with("The tables are truncating"));
        assert!(!prose.contains("tool_call"));
        assert!(!prose.contains(concat!("</tool_call", ">")));
    }

    #[test]
    fn well_formed_json_blocks_parse_name_and_arguments() {
        let content = format!(
            "\n{}\n{}\n{}\n{}",
            OPEN_TAG,
            r#"{"name": "glob", "arguments": {"pattern": "src/**/*.rs"}}"#,
            CLOSE_TAG,
            concat!(
                "<tool_call",
                ">{\"name\": \"read\", \"arguments\": {\"path\": \"a.rs\"}}</tool_call",
                ">"
            )
        );
        let recovery = recover(&content);
        let TextToolCallRecovery::Recovered { calls, prose } = recovery else {
            panic!("expected recovered calls, got {recovery:?}");
        };
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "glob");
        assert_eq!(
            calls[0].arguments,
            RawToolArguments::Json(serde_json::json!({"pattern": "src/**/*.rs"}))
        );
        assert_eq!(calls[1].name, "read");
        assert!(prose.is_empty());
    }

    #[test]
    fn escaped_string_arguments_are_promoted_to_json() {
        let content = format!(
            "{}{}{}",
            OPEN_TAG, r#"{"name": "read", "arguments": "{\"path\": \"a.rs\"}"}"#, CLOSE_TAG
        );
        let recovery = recover(&content);
        let TextToolCallRecovery::Recovered { calls, .. } = recovery else {
            panic!("expected recovered calls, got {recovery:?}");
        };
        assert_eq!(
            calls[0].arguments,
            RawToolArguments::Json(serde_json::json!({"path": "a.rs"}))
        );
    }

    #[test]
    fn nested_function_shape_parses() {
        let content = format!(
            "{}{}{}",
            OPEN_TAG, r#"{"function": {"name": "read", "arguments": {"path": "a.rs"}}}"#, CLOSE_TAG
        );
        let recovery = recover(&content);
        let TextToolCallRecovery::Recovered { calls, .. } = recovery else {
            panic!("expected recovered calls, got {recovery:?}");
        };
        assert_eq!(calls[0].name, "read");
        assert_eq!(
            calls[0].arguments,
            RawToolArguments::Json(serde_json::json!({"path": "a.rs"}))
        );
    }

    #[test]
    fn compact_json_after_the_colon_is_promoted() {
        let content = format!(
            "{}glob: {}{}",
            OPEN_TAG, r#"{"pattern": "src/**"}"#, CLOSE_TAG
        );
        let recovery = recover(&content);
        let TextToolCallRecovery::Recovered { calls, .. } = recovery else {
            panic!("expected recovered calls, got {recovery:?}");
        };
        assert_eq!(
            calls[0].arguments,
            RawToolArguments::Json(serde_json::json!({"pattern": "src/**"}))
        );
    }

    #[test]
    fn markup_inside_a_code_fence_is_left_alone() {
        let fenced_call = format!(
            "{}{}{}",
            OPEN_TAG, r#"{"name": "glob", "arguments": {"pattern": "src/**"}}"#, CLOSE_TAG
        );
        let content = format!("Example syntax:\n\n```xml\n{fenced_call}\n```\n");
        let recovery = recover(&content);
        let TextToolCallRecovery::Malformed { prose } = recovery else {
            panic!("expected malformed, got {recovery:?}");
        };
        // The fenced example survives verbatim in the remainder; the runner
        // sees substantive prose and honors the turn.
        assert!(prose.contains("Example syntax"));
        assert!(prose.contains("tool_call"));
    }

    #[test]
    fn unclosed_single_block_runs_to_end_of_content() {
        let content = format!("{}grep: pattern here", OPEN_TAG);
        let recovery = recover(&content);
        let TextToolCallRecovery::Recovered { calls, prose } = recovery else {
            panic!("expected recovered calls, got {recovery:?}");
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "grep");
        assert_eq!(
            calls[0].arguments,
            RawToolArguments::Bare("pattern here".to_string())
        );
        assert!(prose.is_empty());
    }

    #[test]
    fn stray_closing_fragment_is_stripped_from_bare_arguments() {
        let content = format!("{}glob: src/**{}", OPEN_TAG, concat!("</tool_call", ">"));
        let recovery = recover(&content);
        let TextToolCallRecovery::Recovered { calls, .. } = recovery else {
            panic!("expected recovered calls, got {recovery:?}");
        };
        assert_eq!(
            calls[0].arguments,
            RawToolArguments::Bare("src/**".to_string())
        );
    }

    #[test]
    fn prose_without_markup_is_absent() {
        assert_eq!(
            recover("Just a normal answer."),
            TextToolCallRecovery::Absent
        );
    }

    #[test]
    fn unparseable_markup_is_malformed_with_empty_prose() {
        let content = format!("{}{}", OPEN_TAG, concat!("</tool_call", ">"));
        let recovery = recover(&content);
        let TextToolCallRecovery::Malformed { prose } = recovery else {
            panic!("expected malformed, got {recovery:?}");
        };
        assert!(prose.is_empty());
    }

    #[test]
    fn block_count_is_capped() {
        let block = format!("{}glob: a{}", OPEN_TAG, CLOSE_TAG);
        let content = block.repeat(10);
        let recovery = recover(&content);
        let TextToolCallRecovery::Recovered { calls, .. } = recovery else {
            panic!("expected recovered calls, got {recovery:?}");
        };
        assert_eq!(calls.len(), MAX_RECOVERED_CALLS);
    }

    // ── DSML template recovery ──────────────────────────────────────────────

    /// The DSML sentinel and its fullwidth-bar pair, assembled the same way
    /// the parser builds them so the joined sequence stays out of this file.
    const DSML: &str = concat!("<", "\u{FF5C}\u{FF5C}", "DSML", "\u{FF5C}\u{FF5C}");
    const BARS: &str = "\u{FF5C}\u{FF5C}";

    #[test]
    fn dsml_incident_recovers_grep_and_glob_from_truncated_block() {
        // Verbatim shape from a recorded run: a calls container of
        // two invokes with parameter tags,
        // the content truncated mid-final-closing-tag.
        let content = format!(
            "Let me look at how the slash-command palette is built today \
             before proposing anything. Starting with recon in the desktop \
             frontend.\n\n{DSML} calls>\n{DSML} invoke name=\"grep\">\n\
             {DSML} parameter name=\"pattern\" string=\"true\">slash</{BARS}DSML{BARS} parameter>\n\
             {DSML} parameter name=\"path\" string=\"true\">apps/oxagent-desktop-tauri/src</{BARS}DSML{BARS} parameter>\n\
             </{BARS}DSML{BARS} invoke>\n{DSML} invoke name=\"glob\">\n\
             {DSML} parameter name=\"pattern\" string=\"true\">\
             apps/oxagent-desktop-tauri/src/**/*.js</{BARS}DSML{BARS} parameter>\n\
             </{BARS}DSML{BARS} invoke>\n</"
        );
        let recovery = recover(&content);
        let TextToolCallRecovery::Recovered { calls, prose } = recovery else {
            panic!("expected recovered calls, got {recovery:?}");
        };
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "grep");
        assert_eq!(
            calls[0].arguments,
            RawToolArguments::Json(serde_json::json!({
                "pattern": "slash",
                "path": "apps/oxagent-desktop-tauri/src",
            }))
        );
        assert_eq!(calls[1].name, "glob");
        assert_eq!(
            calls[1].arguments,
            RawToolArguments::Json(serde_json::json!({
                "pattern": "apps/oxagent-desktop-tauri/src/**/*.js",
            }))
        );
        assert!(prose.starts_with("Let me look at how the slash-command"));
        assert!(!prose.contains("DSML"));
        assert!(!prose.contains("grep"));
    }

    #[test]
    fn well_formed_closed_dsml_block_parses() {
        let content = format!(
            "{DSML} calls>\n{DSML} invoke name=\"read\">\n{DSML} parameter \
             name=\"path\" string=\"true\">src/main.rs</{BARS}DSML{BARS} parameter>\n\
             </{BARS}DSML{BARS} invoke>\n</{BARS}DSML{BARS} calls>"
        );
        let recovery = recover(&content);
        let TextToolCallRecovery::Recovered { calls, prose } = recovery else {
            panic!("expected recovered calls, got {recovery:?}");
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read");
        assert_eq!(
            calls[0].arguments,
            RawToolArguments::Json(serde_json::json!({ "path": "src/main.rs" }))
        );
        assert!(prose.is_empty());
    }

    #[test]
    fn dsml_inside_a_code_fence_is_left_alone() {
        let content = format!("Look:\n\n```\n{DSML} invoke name=\"grep\">\n```\n\ndone");
        let recovery = recover(&content);
        let TextToolCallRecovery::Malformed { prose } = recovery else {
            panic!("expected malformed, got {recovery:?}");
        };
        assert!(prose.contains("DSML"));
    }

    #[test]
    fn dsml_and_tool_call_markup_both_recover() {
        let content = format!(
            "Plan:{OPEN_TAG}\n{OPEN_TAG}read: a.rs{CLOSE_TAG}{DSML} invoke name=\"grep\">\n\
             {DSML} parameter name=\"pattern\" string=\"true\">todo</{BARS}DSML{BARS} parameter>\n\
             </{BARS}DSML{BARS} invoke>"
        );
        let recovery = recover(&content);
        let TextToolCallRecovery::Recovered { calls, prose } = recovery else {
            panic!("expected recovered calls, got {recovery:?}");
        };
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "read");
        assert_eq!(calls[1].name, "grep");
        assert!(prose.contains("Plan:"));
        assert!(!prose.contains("DSML"));
    }

    #[test]
    fn dsml_invoke_with_unparseable_name_is_skipped() {
        let content = format!(
            "{DSML} invoke name=\"not a tool\">\n{DSML} parameter \
             name=\"pattern\" string=\"true\">x</{BARS}DSML{BARS} parameter>\n\
             </{BARS}DSML{BARS} invoke>"
        );
        let recovery = recover(&content);
        let TextToolCallRecovery::Malformed { .. } = recovery else {
            panic!("expected malformed, got {recovery:?}");
        };
    }
}
