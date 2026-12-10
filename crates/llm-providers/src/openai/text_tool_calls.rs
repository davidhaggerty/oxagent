//! Text-protocol tool-call handling: parsing assistant prose for
//! embedded tool calls (tagged blocks, fenced JSON, balanced
//! objects) and rendering their summaries back onto the wire.

use super::*;

pub(crate) fn summarize_tool_calls(tool_calls: &[ToolCall]) -> Result<String> {
    tool_calls
        .iter()
        .map(|tool_call| {
            let arguments = serde_json::to_string(&tool_call.arguments).map_err(|e| {
                Error::Llm(format!(
                    "Failed to serialize tool arguments for local transcript summary: {}",
                    e
                ))
            })?;
            Ok(format!(
                "- {} [{}] args={}",
                tool_call.name, tool_call.id, arguments
            ))
        })
        .collect::<Result<Vec<_>>>()
        .map(|lines| lines.join("\n"))
}

pub(crate) fn local_tool_protocol_message(tools: &[ToolSchema]) -> OpenAIMessage {
    let tool_lines = tools
        .iter()
        .map(|tool| {
            if tool.name.starts_with("mcp__") {
                // Keep remote descriptions and JSON Schema prose out of the
                // compatibility system message. Native tool schemas carry them separately.
                return format!(
                    "- {}: External MCP tool; use its registered argument names.",
                    tool.name
                );
            }
            let params =
                serde_json::to_string(&tool.parameters).unwrap_or_else(|_| "{}".to_string());
            format!(
                "- {}: {}\n  parameters: {}",
                tool.name, tool.description, params
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let content = include_str!("../../../../prompts/llm-text-tool-protocol.md")
        .replace("{tool_lines}", &tool_lines);
    OpenAIMessage {
        role: "system".to_string(),
        content: WireContent::Text(content),
        reasoning_content: None,
        tool_calls: None,
        tool_call_id: None,
    }
}

pub(crate) fn parse_text_tool_calls(
    content: &str,
    tools: &[ToolSchema],
) -> Result<Option<Vec<ToolCall>>> {
    let Some(value) = extract_tool_call_json(content) else {
        return Ok(None);
    };
    let allowed = tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect::<HashSet<_>>();
    let raw_calls = if let Some(calls) = value.get("tool_calls").and_then(Value::as_array) {
        calls.clone()
    } else if let Some(call) = value.get("tool_call") {
        vec![call.clone()]
    } else if value.get("name").is_some() {
        vec![value]
    } else {
        return Ok(None);
    };

    let mut calls = Vec::new();
    for (index, raw_call) in raw_calls.into_iter().enumerate() {
        let Some(name) = raw_call.get("name").and_then(Value::as_str) else {
            continue;
        };
        if !allowed.contains(name) {
            continue;
        }
        let arguments = raw_call
            .get("arguments")
            .or_else(|| raw_call.get("args"))
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        calls.push(ToolCall {
            id: raw_call
                .get("id")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("text_call_{index}")),
            name: name.to_string(),
            arguments,
        });
    }

    Ok((!calls.is_empty()).then_some(calls))
}

fn extract_tool_call_json(content: &str) -> Option<Value> {
    let trimmed = content.trim();
    let candidates = [
        extract_tagged_block(trimmed, "tool_call"),
        extract_tagged_block(trimmed, "tool_calls"),
        extract_fenced_block(trimmed, "tool_call"),
        extract_fenced_block(trimmed, "json"),
        Some(trimmed.to_string()),
        extract_balanced_json(trimmed),
    ];
    candidates
        .into_iter()
        .flatten()
        .find_map(|candidate| serde_json::from_str::<Value>(candidate.trim()).ok())
}

fn extract_tagged_block(content: &str, tag: &str) -> Option<String> {
    let start_tag = format!("<{tag}>");
    let end_tag = format!("</{tag}>");
    let start = content.find(&start_tag)? + start_tag.len();
    let end = content[start..].find(&end_tag)? + start;
    Some(content[start..end].trim().to_string())
}

fn extract_fenced_block(content: &str, fence_label: &str) -> Option<String> {
    let marker = format!("```{fence_label}");
    let start = content.find(&marker)? + marker.len();
    let rest = content[start..].trim_start();
    let end = rest.find("```")?;
    Some(rest[..end].trim().to_string())
}

fn extract_balanced_json(content: &str) -> Option<String> {
    let start = content.find('{')?;
    let mut depth = 0usize;
    for (offset, ch) in content[start..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(content[start..=start + offset].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn strip_text_tool_call_blocks(content: &str) -> String {
    let trimmed = content.trim();
    if extract_tool_call_json(trimmed).is_some() {
        String::new()
    } else {
        trimmed.to_string()
    }
}
