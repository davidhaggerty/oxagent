//! `edit` and `write` — single-file mutation tools.
//!
//! The wider agent ecosystem exposes `edit` (exact string
//! replacement with a unique-match guard) and `write` (create-or-overwrite) as
//! the primary file-mutation surface, alongside `apply_patch`.
//! These tools share that shape while reusing the hardened workspace engine
//! behind `workspace_patch`: both delegate to `WorkspacePatchTool` (the same
//! pattern `apply_patch` uses), so approval gating, path sandboxing, rollback,
//! auto-lint, byte caps, and the unique-match/3-tier fuzzy fallback are all
//! inherited — only the model-facing params and output line differ.
//!
//! `edit` → a single `Update` op (`old_string`/`new_string`/`replace_all`).
//! `write` → a single `Overwrite` op (create-or-replace; no "already exists"
//! rejection and no large-rewrite guard — replacing the file is the point).

use super::*;

const EDIT_PROMPT: &str = include_str!("../../../../prompts/edit-tool.md");
const WRITE_PROMPT: &str = include_str!("../../../../prompts/write-tool.md");

#[derive(Debug, Clone, Default)]
pub struct EditTool;

#[derive(Debug, Clone, Default)]
pub struct WriteTool;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditToolParams {
    path: PathBuf,
    old_string: String,
    new_string: String,
    #[serde(default)]
    replace_all: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteToolParams {
    path: PathBuf,
    content: String,
}

/// Swap the engine's first summary line (`update src/lib.rs (1 replacement(s),
/// Exact)`) for the result line while keeping the shared
/// `Changed files:` / `[Lint]` sections the model already knows how to read.
fn normalize_result_line(mut result: ToolResult, prefix: &str) -> ToolResult {
    match result.output.split_once('\n') {
        Some((summary, rest)) => {
            result.output = format!("{prefix}: {summary}\n{rest}");
        }
        None if !result.output.is_empty() => {
            result.output = format!("{prefix}: {}", result.output);
        }
        None => {}
    }
    result
}

#[async_trait]
impl Tool for EditTool {
    fn name(&self) -> &str {
        "edit"
    }

    fn is_mutation(&self) -> bool {
        true
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            EDIT_PROMPT,
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old_string": { "type": "string" },
                    "new_string": { "type": "string" },
                    "replace_all": { "type": "boolean", "default": false }
                },
                "required": ["path", "old_string", "new_string"],
                "additionalProperties": false
            }),
        )
        .with_short_description("Replace an exact string in a file.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: EditToolParams =
            serde_json::from_value(params).map_err(|error| invalid_params("edit", &error))?;
        if params.old_string.is_empty() {
            return Err(Error::Tool(
                "edit requires non-empty old_string".to_string(),
            ));
        }
        if params.old_string == params.new_string {
            return Ok(ToolResult {
                tool_name: self.name().to_string(),
                output: "No change: old_string and new_string are identical. No file was modified."
                    .to_string(),
                data: None,
                error: None,
            });
        }
        let operations = serde_json::json!([{
            "op": "update",
            "path": params.path,
            "old_text": params.old_string,
            "new_text": params.new_string,
            "replace_all": params.replace_all,
        }]);
        let mut result = WorkspacePatchTool
            .execute_with_match_policy(ctx, serde_json::json!({"operations": operations}), true)
            .await?;
        result.tool_name = self.name().to_string();
        let mut result = normalize_result_line(result, "Edit applied");
        // The file's content has changed — the model's cached copy is stale.
        // Remind it to re-read before the next edit on this file.
        result
            .output
            .push_str("\nRe-read the file before the next edit — the content has changed.");
        Ok(result)
    }
}

#[async_trait]
impl Tool for WriteTool {
    fn name(&self) -> &str {
        "write"
    }

    fn is_mutation(&self) -> bool {
        true
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            WRITE_PROMPT,
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
        )
        .with_short_description("Create or overwrite a file with content.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: WriteToolParams =
            serde_json::from_value(params).map_err(|error| invalid_params("write", &error))?;
        let operations = serde_json::json!([{
            "op": "overwrite",
            "path": params.path,
            "content": params.content,
        }]);
        let mut result = WorkspacePatchTool
            .execute(ctx, serde_json::json!({"operations": operations}))
            .await?;
        result.tool_name = self.name().to_string();
        Ok(normalize_result_line(result, "Wrote"))
    }
}
