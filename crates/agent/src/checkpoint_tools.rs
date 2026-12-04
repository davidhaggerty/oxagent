//! Workspace checkpoint tools.
//!
//! `workspace_snapshot` pins the current workspace state into a **shadow git
//! repository** (`<workspace>/.oxagent/checkpoints-git/`): a private repo
//! whose worktree is the
//! workspace itself, so checkpointing never touches the user's own `.git`,
//! history, hooks, or config. `workspace_restore` rewinds the workspace to a
//! snapshot commit (tracked files + untracked non-ignored files), giving the
//! agent a rollback primitive before risky mutations — the long-horizon
//! counterpart of the flight-receipt *diff* capture (which records changes
//! for review; restore actually undoes them).
//!
//! Both are mutations and run serially: restore rewrites the working tree,
//! and snapshot stages + commits it. The approval policy gates them like any
//! workspace-mutating tool.
//!
//! [`auto_snapshot_before_mutation`] (a checkpoint on each edit tool use)
//! makes the shadow repo
//! continuous instead of agent-discretionary: the runner pins the
//! pre-mutation state before every mutating tool call, so `/undo` and the
//! checkpoint list/restore surface always have the last
//! edit's predecessor to rewind to.

use async_trait::async_trait;
use serde_json::json;
use shared::error::{Error, Result};
use shared::types::ToolResult;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use tools::{Tool, ToolContext, ToolSchema};

/// Where the shadow checkpoint repo lives inside the workspace. `.oxagent/`
/// is OxAgent's gitignored state dir, and the shadow repo additionally
/// excludes `.oxagent/` itself, so checkpoints never pollute snapshots.
pub(crate) const CHECKPOINT_STATE_REL: &str = ".oxagent/checkpoints-git";
/// Upper bound on the snapshot reason (used as the commit message).
const MAX_REASON_CHARS: usize = 200;

async fn shadow_repo(ctx: &ToolContext) -> Result<git::ShadowRepo> {
    git::ShadowRepo::open(&ctx.workspace, &ctx.workspace.join(CHECKPOINT_STATE_REL)).await
}

/// Serialize shadow-repo snapshots across concurrent runs on the same
/// workspace. Git's `index.lock` makes a lost race an error, and the
/// auto-snapshot is best-effort — a lost race would silently drop the
/// mutation's checkpoint, so the lock is held instead. Snapshot work is
/// quick (incremental `git add -A` + commit); a global lock is fine. A
/// `tokio::sync::Mutex` (not `std`) so the guard is `Send` and the run-loop
/// future stays spawnable across the `.await` below.
static SNAPSHOT_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

/// Pin the workspace state before a mutation so `/undo` can revert it
/// (a checkpoint before every edit tool use). Called by the runner's
/// `execute_tool` for
/// every mutating tool call (except the checkpoint tools themselves and
/// `project_memory`, which only writes `.oxagent/` — excluded from the shadow
/// repo). Best-effort: a failure is logged by the caller, never a tool
/// failure. `retention` bounds the shadow history before the snapshot
/// (`[agent.loop] checkpoint_retention`); a retention failure is logged
/// here and never blocks the checkpoint or the mutation that follows.
pub(crate) async fn auto_snapshot_before_mutation(
    workspace: &Path,
    tool_name: &str,
    retention: usize,
) -> Result<()> {
    let _guard = SNAPSHOT_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    let repo = git::ShadowRepo::open(workspace, &workspace.join(CHECKPOINT_STATE_REL)).await?;
    // Compaction runs BEFORE the snapshot: a freshly returned hash must
    // never be rotated out from under the caller by the rewrite.
    if let Err(error) = repo.enforce_retention(retention).await {
        tracing::warn!(
            ?error,
            "Checkpoint retention pass failed; history left unbounded for now"
        );
    }
    let reason: String = format!("auto: before {tool_name}")
        .chars()
        .take(MAX_REASON_CHARS)
        .collect();
    let snapshot = repo.snapshot(&reason).await?;
    if !snapshot.clean {
        tracing::debug!(
            hash = %snapshot.hash,
            tool = tool_name,
            "Auto-checkpoint before mutation"
        );
    }
    Ok(())
}

/// `workspace_snapshot` — pin the current workspace state as a checkpoint
/// the agent can restore to later.
#[derive(Debug)]
pub struct WorkspaceSnapshotTool;

#[async_trait]
impl Tool for WorkspaceSnapshotTool {
    fn name(&self) -> &str {
        "workspace_snapshot"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            "Create a workspace checkpoint: pin the current state of every non-ignored file in the workspace to a private shadow git repository so it can be restored later with workspace_restore. Call this BEFORE a risky multi-file mutation (refactor, migration, large rewrite) so you can roll the workspace back if the change fails. Returns the snapshot hash to pass to workspace_restore.",
            json!({
                "type": "object",
                "properties": {
                    "reason": {
                        "type": "string",
                        "description": "Short rationale for the checkpoint, e.g. 'before the schema migration'."
                    }
                },
                "required": ["reason"],
                "additionalProperties": false
            }),
        )
    }

    fn is_mutation(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let reason = params
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .ok_or_else(|| {
                Error::Tool("workspace_snapshot requires a non-empty 'reason'".to_string())
            })?;
        let reason: String = reason.chars().take(MAX_REASON_CHARS).collect();
        // Same lock as the auto-snapshot: compaction's gc must never race a
        // concurrent run's `git add` on the same shadow repo.
        let _guard = SNAPSHOT_LOCK
            .get_or_init(|| tokio::sync::Mutex::new(()))
            .lock()
            .await;
        let repo = shadow_repo(&ctx).await?;
        // Compaction runs BEFORE the snapshot: the hash this tool returns
        // must never be rotated out from under the caller by the rewrite.
        if let Err(error) = repo
            .enforce_retention(ctx.config.agent.loop_config.checkpoint_retention)
            .await
        {
            tracing::warn!(
                ?error,
                "Checkpoint retention pass failed; history left unbounded for now"
            );
        }
        let snapshot = repo.snapshot(&reason).await?;
        let output = if snapshot.clean {
            format!(
                "Workspace is already clean; checkpoint {} (the current shadow HEAD).",
                snapshot.hash
            )
        } else {
            format!(
                "Checkpoint {} created — the workspace state before '{}' is pinned. \
                 To roll back to it later, call workspace_restore with this hash.",
                snapshot.hash, reason
            )
        };
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: Some(json!({ "snapshot": snapshot.hash, "clean": snapshot.clean })),
        })
    }
}

/// `workspace_restore` — rewind the workspace to a snapshot commit.
#[derive(Debug)]
pub struct WorkspaceRestoreTool;

#[async_trait]
impl Tool for WorkspaceRestoreTool {
    fn name(&self) -> &str {
        "workspace_restore"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            "Rewind the workspace to a previous workspace_snapshot checkpoint: every non-ignored file is restored to the snapshot's state (modified files revert, deleted files return, files created after the snapshot are removed). Use when a risky change failed and you need to roll back. Ignored files (.oxagent/, target/, node_modules/) are never touched. Requires the exact snapshot hash returned by workspace_snapshot.",
            json!({
                "type": "object",
                "properties": {
                    "snapshot": {
                        "type": "string",
                        "description": "The snapshot hash returned by workspace_snapshot."
                    }
                },
                "required": ["snapshot"],
                "additionalProperties": false
            }),
        )
    }

    fn is_mutation(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let hash = params
            .get("snapshot")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|hash| !hash.is_empty())
            .ok_or_else(|| {
                Error::Tool("workspace_restore requires a 'snapshot' hash".to_string())
            })?;
        let repo = shadow_repo(&ctx).await?;
        let outcome = repo.restore(hash).await?;
        let mut output = format!(
            "Workspace rewound to checkpoint {hash}: {} path(s) reverted.",
            outcome.reverted.len()
        );
        if !outcome.reverted.is_empty() {
            output.push_str("\nReverted: ");
            output.push_str(&outcome.reverted.join(", "));
        }
        if !outcome.preserved.is_empty() {
            output.push_str(&format!(
                "\n{} untracked file(s) removed from the worktree but preserved under .oxagent/checkpoint-cleaned/ (recoverable by hand): ",
                outcome.preserved.len()
            ));
            output.push_str(&outcome.preserved.join(", "));
        }
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: Some(json!({
                "snapshot": hash,
                "reverted": outcome.reverted,
                "preserved": outcome.preserved,
            })),
        })
    }
}

/// Factory for the workspace checkpoint tools. Registered by the runtime
/// facade when `[agent.loop] checkpoint_tools` is enabled (the default).
pub fn checkpoint_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(WorkspaceSnapshotTool),
        Arc::new(WorkspaceRestoreTool),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use tools::ToolContext;

    fn ctx_for(workspace: &Path) -> ToolContext {
        let mut config = config::Config::default();
        config.agent.workspace = workspace.to_path_buf();
        ToolContext {
            session_id: "checkpoint-tool-test".to_string(),
            user_id: None,
            channel: "cli".to_string(),
            workspace: workspace.to_path_buf(),
            config: Arc::new(config),
            run_id: None,
            tool_call_id: Some("call-1".to_string()),
            approval_broker: None,
            approved_command_prefixes: Vec::new(),
            command_policy: None,
            orchestrator: None,
            consult_broker: None,
            router_probe: None,
            benchmark_broker: None,
            benchmark_control: None,
            wave_channel: None,
            approval_policy_override: None,
            sandbox_mode_override: None,
            additional_workspaces: Vec::new(),
            context_window: None,
            context_pressure: Default::default(),
            plan_mode: false,
            process_jobs: None,
        }
    }

    #[tokio::test]
    async fn snapshot_then_restore_round_trips_the_workspace() {
        let workspace = tempfile::tempdir().unwrap();
        let dir = workspace.path();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        let ctx = ctx_for(dir);

        let snapshot = WorkspaceSnapshotTool
            .execute(ctx.clone(), json!({ "reason": "before the big refactor" }))
            .await
            .unwrap();
        assert!(snapshot.error.is_none(), "{}", snapshot.output);
        let hash = snapshot.data.as_ref().unwrap()["snapshot"]
            .as_str()
            .unwrap()
            .to_string();

        // The model then wrecks the workspace.
        std::fs::write(dir.join("src/main.rs"), "fn main() { broken\n").unwrap();
        std::fs::write(dir.join("notes.txt"), "scratch\n").unwrap();

        let restore = WorkspaceRestoreTool
            .execute(ctx.clone(), json!({ "snapshot": hash }))
            .await
            .unwrap();
        assert!(restore.error.is_none(), "{}", restore.output);
        assert_eq!(
            std::fs::read_to_string(dir.join("src/main.rs")).unwrap(),
            "fn main() {}\n"
        );
        assert!(
            !dir.join("notes.txt").exists(),
            "untracked files introduced after the snapshot must be removed"
        );
        assert!(restore.output.contains("src/main.rs"));
    }

    #[tokio::test]
    async fn restore_rejects_unknown_snapshot_hashes() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = ctx_for(workspace.path());
        let result = WorkspaceRestoreTool
            .execute(
                ctx,
                json!({ "snapshot": "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef" }),
            )
            .await;
        assert!(result.is_err(), "an unknown hash must error, not no-op");
    }

    #[tokio::test]
    async fn snapshot_requires_a_reason_and_restore_requires_a_hash() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = ctx_for(workspace.path());
        assert!(WorkspaceSnapshotTool
            .execute(ctx.clone(), json!({}))
            .await
            .is_err());
        assert!(WorkspaceRestoreTool.execute(ctx, json!({})).await.is_err());
    }

    #[tokio::test]
    async fn snapshot_on_clean_workspace_reports_clean() {
        let workspace = tempfile::tempdir().unwrap();
        let ctx = ctx_for(workspace.path());
        let result = WorkspaceSnapshotTool
            .execute(ctx, json!({ "reason": "checkpoint a clean tree" }))
            .await
            .unwrap();
        assert_eq!(result.data.as_ref().unwrap()["clean"], json!(true));
    }

    #[tokio::test]
    async fn auto_snapshot_before_mutation_commits_only_dirty_states() {
        let workspace = tempfile::tempdir().unwrap();
        let dir = workspace.path();
        std::fs::write(dir.join("a.txt"), "v1\n").unwrap();

        auto_snapshot_before_mutation(dir, "apply_patch", 200)
            .await
            .unwrap();
        let repo = git::ShadowRepo::open(dir, &dir.join(CHECKPOINT_STATE_REL))
            .await
            .unwrap();
        let before = repo.head().await.unwrap();

        // A second snapshot with no intervening change is a clean no-op —
        // denied approvals and repeated calls never litter the history.
        auto_snapshot_before_mutation(dir, "apply_patch", 200)
            .await
            .unwrap();
        assert_eq!(repo.head().await.unwrap(), before);

        // The committed snapshot pins the pre-edit state and carries the
        // tool name, so the operator checkpoint list reads like a diff log.
        std::fs::write(dir.join("a.txt"), "v2\n").unwrap();
        auto_snapshot_before_mutation(dir, "workspace_patch", 200)
            .await
            .unwrap();
        let entries = repo.list().await.unwrap();
        assert_eq!(entries.len(), 3, "root + two auto snapshots");
        assert_eq!(entries[0].1, "auto: before workspace_patch");
        repo.restore(&entries[0].0).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "v2\n");
    }

    #[tokio::test]
    async fn auto_snapshot_enforces_the_configured_retention() {
        let workspace = tempfile::tempdir().unwrap();
        let dir = workspace.path();
        let tools = ["apply_patch", "edit", "write", "workspace_patch"];
        for (i, tool) in tools.iter().enumerate() {
            std::fs::write(dir.join(format!("f{i}.txt")), "x\n").unwrap();
            auto_snapshot_before_mutation(dir, tool, 2).await.unwrap();
        }
        let repo = git::ShadowRepo::open(dir, &dir.join(CHECKPOINT_STATE_REL))
            .await
            .unwrap();
        let entries = repo.list().await.unwrap();
        // Before the 4th snapshot the chain hit 4 commits (>= 2x cap 2) and
        // compacted to 2; the snapshot landed on top — the growth path is
        // closed through the runner's wiring, not just in the git crate.
        assert_eq!(entries.len(), 3, "{entries:?}");
        assert_eq!(entries[0].1, "auto: before workspace_patch");
    }
}
