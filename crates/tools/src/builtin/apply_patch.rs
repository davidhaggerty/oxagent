use super::*;

use serde::Deserialize;

const APPLY_PATCH_PROMPT: &str = include_str!("../../../../prompts/apply-patch-tool.md");

#[derive(Debug, Clone, Default)]
pub(crate) struct ApplyPatchTool;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyPatchParams {
    patch: String,
}

#[derive(Debug, Default)]
struct UpdateHunk {
    old_lines: Vec<String>,
    new_lines: Vec<String>,
    changed: bool,
}

impl UpdateHunk {
    fn push_context(&mut self, line: &str) {
        self.old_lines.push(line.to_string());
        self.new_lines.push(line.to_string());
    }

    fn into_operation(self, path: &str) -> Result<serde_json::Value> {
        if !self.changed {
            return Err(Error::Tool(format!(
                "Update hunk for '{path}' has no additions or removals. Include exact context and a + or - change."
            )));
        }
        if self.old_lines.is_empty() {
            return Err(Error::Tool(format!(
                "Update hunk for '{path}' has no context. Include at least one unchanged line so the edit has an exact anchor."
            )));
        }
        Ok(serde_json::json!({
            "op": "update",
            "path": path,
            "old_text": lines_to_text(&self.old_lines),
            "new_text": lines_to_text(&self.new_lines),
        }))
    }
}

fn lines_to_text(lines: &[String]) -> String {
    lines.join("\n")
}

fn lines_to_file_text(lines: &[String]) -> String {
    let mut text = lines_to_text(lines);
    if !lines.is_empty() {
        text.push('\n');
    }
    text
}

fn parse_patch(patch: &str) -> Result<Vec<serde_json::Value>> {
    let lines: Vec<&str> = patch.lines().collect();
    if lines.first().copied() != Some("*** Begin Patch") {
        return Err(Error::Tool(
            "apply_patch must start with '*** Begin Patch' and end with '*** End Patch'."
                .to_string(),
        ));
    }

    let mut operations = Vec::new();
    let mut index = 1;
    let mut saw_end = false;
    while index < lines.len() {
        let line = lines[index];
        if line == "*** End Patch" {
            saw_end = true;
            index += 1;
            break;
        }

        if let Some(path) = line.strip_prefix("*** Add File: ") {
            let mut content = Vec::new();
            index += 1;
            while index < lines.len() && !lines[index].starts_with("*** ") {
                let content_line = lines[index].strip_prefix('+').ok_or_else(|| {
                    Error::Tool(format!(
                        "Add File '{path}' has a line without a leading '+'."
                    ))
                })?;
                content.push(content_line.to_string());
                index += 1;
            }
            operations.push(serde_json::json!({
                "op": "create",
                "path": path,
                "content": lines_to_file_text(&content),
            }));
            continue;
        }

        if let Some(path) = line.strip_prefix("*** Delete File: ") {
            operations.push(serde_json::json!({"op": "delete", "path": path}));
            index += 1;
            continue;
        }

        if let Some(path) = line.strip_prefix("*** Update File: ") {
            index += 1;
            if index < lines.len() && lines[index].starts_with("@@") {
                index += 1;
            }
            let mut hunk = UpdateHunk::default();
            while index < lines.len()
                && !lines[index].starts_with("*** ")
                && !lines[index].starts_with("@@")
            {
                consume_update_line(&mut hunk, lines[index], path)?;
                index += 1;
            }
            operations.push(hunk.into_operation(path)?);
            while index < lines.len() && lines[index].starts_with("@@") {
                index += 1;
                let mut next_hunk = UpdateHunk::default();
                while index < lines.len()
                    && !lines[index].starts_with("*** ")
                    && !lines[index].starts_with("@@")
                {
                    consume_update_line(&mut next_hunk, lines[index], path)?;
                    index += 1;
                }
                operations.push(next_hunk.into_operation(path)?);
            }
            continue;
        }

        return Err(Error::Tool(format!(
            "Unsupported apply_patch directive '{line}'. Supported directives are Add File, Update File, and Delete File."
        )));
    }

    if !saw_end || index != lines.len() {
        return Err(Error::Tool(
            "apply_patch must contain one final '*** End Patch' with no trailing content."
                .to_string(),
        ));
    }
    if operations.is_empty() {
        return Err(Error::Tool(
            "apply_patch must contain at least one file operation.".to_string(),
        ));
    }
    Ok(operations)
}

fn consume_update_line(hunk: &mut UpdateHunk, line: &str, path: &str) -> Result<()> {
    if line == "\\ No newline at end of file" {
        return Ok(());
    }
    if let Some(line) = line.strip_prefix('+') {
        hunk.new_lines.push(line.to_string());
        hunk.changed = true;
    } else if let Some(line) = line.strip_prefix('-') {
        hunk.old_lines.push(line.to_string());
        hunk.changed = true;
    } else if let Some(line) = line.strip_prefix(' ') {
        hunk.push_context(line);
    } else if line.starts_with("*** ") {
        return Err(Error::Tool(format!(
            "Unexpected file directive inside update hunk for '{path}'."
        )));
    } else {
        // patches commonly omit the leading space on context
        // lines. Treat an unprefixed line as context so both forms share the
        // same exact-match engine.
        hunk.push_context(line);
    }
    Ok(())
}

#[async_trait]
impl Tool for ApplyPatchTool {
    fn name(&self) -> &str {
        "apply_patch"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            APPLY_PATCH_PROMPT,
            serde_json::json!({
                "type": "object",
                "properties": {"patch": {"type": "string"}},
                "required": ["patch"]
            }),
        )
        .with_short_description("Apply an atomic patch to workspace files.")
    }

    fn is_mutation(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: ApplyPatchParams = serde_json::from_value(params)
            .map_err(|error| super::invalid_params("apply_patch", &error))?;
        let operations = parse_patch(&params.patch).map_err(|error| match error {
            Error::Tool(detail) => Error::Tool(format!("Invalid params for apply_patch: {detail}")),
            other => other,
        })?;
        let mut result = WorkspacePatchTool
            .execute(ctx, serde_json::json!({"operations": operations}))
            .await?;
        result.tool_name = self.name().to_string();
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_add_update_and_delete_operations() {
        let operations = parse_patch(
            "*** Begin Patch\n*** Add File: new.txt\n+hello\n*** Update File: old.txt\n@@\n-old\n+new\n*** Delete File: gone.txt\n*** End Patch",
        )
        .unwrap();
        assert_eq!(operations.len(), 3);
        assert_eq!(operations[0]["op"], "create");
        assert_eq!(operations[1]["old_text"], "old");
        assert_eq!(operations[1]["new_text"], "new");
        assert_eq!(operations[2]["op"], "delete");
    }

    #[test]
    fn rejects_missing_update_context() {
        let error =
            parse_patch("*** Begin Patch\n*** Update File: old.txt\n@@\n+new\n*** End Patch")
                .unwrap_err();
        assert!(error.to_string().contains("no context"));
    }

    #[test]
    fn rejects_unknown_directives() {
        let error =
            parse_patch("*** Begin Patch\n*** Move to: new.txt\n*** End Patch").unwrap_err();
        assert!(error.to_string().contains("Supported directives"));
    }
}
