//! `process_control` — status / wait / kill over the session's background
//! process jobs (`process_exec { background: true }`).

use crate::tool_context::ToolContext;
use crate::{invalid_params, ProcessJobRegistry, Tool, ToolResult, ToolSchema};
use async_trait::async_trait;
use shared::error::{Error, Result};
use std::time::Duration;

/// Hard cap on `wait`'s blocking window: it is a poll, not a foreground
/// execution — a model that needs longer re-calls `wait`.
const WAIT_CAP_SECONDS: u64 = 120;

#[derive(Debug, Default)]
pub struct ProcessControlTool;

/// `wait`'s parameters, as the schema advertises them.
#[derive(serde::Deserialize)]
struct ControlParams {
    job_id: String,
    action: String,
    timeout_seconds: Option<u64>,
}

#[async_trait]
impl Tool for ProcessControlTool {
    fn name(&self) -> &str {
        "process_control"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            "process_control",
            include_str!("../../../../prompts/process-control-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "job_id": { "type": "string", "description": "The bj_… id from the process_exec launch result." },
                    "action": { "type": "string", "enum": ["status", "wait", "kill"], "description": "status: instant snapshot; wait: block up to timeout_seconds for a terminal state; kill: terminate the job's process group." },
                    "timeout_seconds": { "type": "integer", "minimum": 1, "maximum": 120, "description": "wait only: how long to block for a terminal state (hard cap 120)." }
                },
                "required": ["job_id", "action"],
                "additionalProperties": false
            }),
        )
        .with_short_description("Check on, wait for, or stop a background job.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: ControlParams =
            serde_json::from_value(params).map_err(|e| invalid_params("process_control", &e))?;
        let registry: &ProcessJobRegistry = ctx.process_jobs.as_ref().ok_or_else(|| {
            Error::Tool(
                "Background jobs are not available in this session (no job registry is wired)."
                    .to_string(),
            )
        })?;

        let status = match params.action.as_str() {
            "status" => registry.status(&params.job_id),
            "wait" => {
                let timeout = Duration::from_secs(
                    params
                        .timeout_seconds
                        .unwrap_or(WAIT_CAP_SECONDS)
                        .clamp(1, WAIT_CAP_SECONDS),
                );
                registry.wait(&params.job_id, timeout).await
            }
            "kill" => Some(registry.kill(&params.job_id).await?),
            other => {
                return Err(Error::Tool(format!(
                    "Unknown process_control action `{other}` — use \"status\", \"wait\", or \"kill\"."
                )));
            }
        };

        let Some(status) = status else {
            return Err(registry.unknown_job_error(&params.job_id));
        };
        let line = status.render_line();
        let exit_code = match &status.state {
            crate::ProcessJobState::Exited { code } => *code,
            _ => None,
        };
        let state_label = status.state.label();
        let output = format!("{line}\nOutput: {} (read it any time)", status.spool_path);
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: Some(serde_json::json!({
                "job_id": status.id,
                "state": state_label,
                "exit_code": exit_code,
                "spool_path": status.spool_path,
            })),
        })
    }
}
