//! Post-run hook: an operator-authored `[agent.loop]
//! post_run_hook` shell command executed after every run reaches a terminal
//! state.
//!
//! The hook runs through the same sandboxed exec path as `process_exec`
//! (workspace-scoped, 30s cap) — the operator's command is trusted
//! configuration, but the *confinement* is the same one every workspace
//! command gets, so a hook that misbehaves cannot touch anything outside the
//! workspace. Network follows the session's grant (e2e audit F-E2E-3
//! sibling: the hook used to exec dry even under the Full Access
//! composition, so a hook that mirrors the run's own `git push`/`curl`
//! postamble failed on DNS the run never saw). The run's metadata rides in
//! the environment: `OXAGENT_HOOK_SESSION_ID`, `OXAGENT_HOOK_RUN_ID`,
//! `OXAGENT_HOOK_STATUS`, `OXAGENT_HOOK_TOTAL_TOKENS`, and
//! `OXAGENT_HOOK_WORKSPACE`.
//!
//! Best-effort by design (the auto-lint contract): a missing sandbox, a
//! timeout, or a non-zero exit logs and never fails the run that just
//! completed.

use super::*;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Cap on one hook invocation's runtime — a stuck hook must not hold the
/// agent loop hostage at the run boundary.
const HOOK_TIMEOUT_SECS: u64 = 30;

/// The shell that interprets the operator's hook string: `/bin/sh -c` on
/// unix, `%COMSPEC% /C` on Windows (a POSIX shell cannot be assumed there;
/// COMSPEC is the documented cmd.exe location, with a bare `cmd.exe`
/// PATH-resolved fallback).
#[cfg(not(target_os = "windows"))]
fn hook_command(hook: String) -> (PathBuf, Vec<String>) {
    (PathBuf::from("/bin/sh"), vec!["-c".to_string(), hook])
}

#[cfg(target_os = "windows")]
fn hook_command(hook: String) -> (PathBuf, Vec<String>) {
    let comspec = std::env::var_os("COMSPEC")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("cmd.exe"));
    (comspec, vec!["/C".to_string(), hook])
}

/// Execute the configured post-run hook, best-effort. `command` is the raw
/// `[agent.loop] post_run_hook` string; it runs via the platform shell
/// (`sh -c`, `cmd /C` on Windows) INSIDE the sandbox, so the shell's full
/// syntax is available while the confinement stays the workspace-scoped one
/// every command gets.
pub async fn run_post_run_hook(
    config: Arc<config::Config>,
    workspace: &Path,
    session_id: &str,
    run_id: &str,
    status: &str,
    total_tokens: usize,
) -> Result<()> {
    let hook = config.agent.loop_config.post_run_hook.clone();
    let Some(hook) = hook.filter(|hook| !hook.trim().is_empty()) else {
        return Ok(());
    };
    let ctx = ToolContext {
        session_id: session_id.to_string(),
        user_id: None,
        channel: "hook".to_string(),
        workspace: workspace.to_path_buf(),
        config: Arc::clone(&config),
        run_id: Some(run_id.to_string()),
        tool_call_id: None,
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
    };
    let workspace = workspace.to_path_buf();
    // The operator hook contract: OXAGENT_HOOK_* env vars.
    let hook_env = [
        ("SESSION_ID", session_id.to_string()),
        ("RUN_ID", run_id.to_string()),
        ("STATUS", status.to_string()),
        ("TOTAL_TOKENS", total_tokens.to_string()),
        ("WORKSPACE", workspace.display().to_string()),
    ];
    let mut extra_env = Vec::with_capacity(hook_env.len());
    for (suffix, value) in &hook_env {
        extra_env.push((format!("OXAGENT_HOOK_{suffix}"), value.clone()));
    }
    let (hook_shell, hook_args) = hook_command(hook);
    let result = tokio::task::spawn_blocking(move || {
        execute_guarded_command_timed(
            &ctx,
            &hook_shell,
            &hook_args,
            &workspace,
            GuardedExecOptions {
                workspace_access: WorkspaceAccess::ReadWrite,
                allow_network: crate::builtin::session_grants_network(&ctx),
                extra_env,
                extra_path_dirs: crate::builtin::configured_extra_path_dirs(&ctx),
                ..GuardedExecOptions::default()
            },
            Duration::from_secs(HOOK_TIMEOUT_SECS),
        )
    })
    .await;

    // Two result levels (join → exec), with the deadline enforced inside the
    // exec so the hook child is killed and reaped at the bound. Flattening
    // them explicitly keeps each failure class its own warn line.
    match result {
        Ok(Ok(TimedCommandResult::Completed { success, output })) => {
            if success {
                tracing::info!(
                    session = %session_id,
                    run = %run_id,
                    status = %status,
                    "Post-run hook executed"
                );
                if !output.trim().is_empty() {
                    tracing::debug!(session = %session_id, run = %run_id, output = %output, "Post-run hook output");
                }
            } else {
                tracing::warn!(
                    session = %session_id,
                    run = %run_id,
                    output = %output,
                    "Post-run hook exited non-zero"
                );
            }
            Ok(())
        }
        Ok(Ok(TimedCommandResult::TimedOut)) => {
            tracing::warn!(
                session = %session_id,
                run = %run_id,
                "Post-run hook timed out after {HOOK_TIMEOUT_SECS}s"
            );
            Ok(())
        }
        Ok(Err(error)) => {
            tracing::warn!(session = %session_id, run = %run_id, ?error, "Post-run hook failed");
            Ok(())
        }
        Err(join_error) => {
            tracing::warn!(session = %session_id, run = %run_id, ?join_error, "Post-run hook task failed to start");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook_ctx(plan_mode: bool) -> ToolContext {
        ToolContext {
            session_id: "session".to_string(),
            user_id: None,
            channel: "hook".to_string(),
            workspace: std::env::temp_dir(),
            config: Arc::new(config::Config::default()),
            run_id: None,
            tool_call_id: None,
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
            plan_mode,
            process_jobs: None,
        }
    }

    #[test]
    fn post_run_network_follows_the_session_sandbox_grant() {
        // e2e audit F-E2E-3 sibling: the hook used to exec dry even under the
        // Full Access composition, so a hook mirroring the run's own network
        // postamble failed on DNS the run never saw. Same predicate, same
        // contract as auto-lint.
        let mut ctx = hook_ctx(false);
        assert!(
            !crate::builtin::session_grants_network(&ctx),
            "default config grants nothing"
        );
        ctx.sandbox_mode_override = Some(config::SandboxMode::FullAccess);
        assert!(
            crate::builtin::session_grants_network(&ctx),
            "full-access session inherits"
        );
        ctx.plan_mode = true;
        assert!(
            !crate::builtin::session_grants_network(&ctx),
            "plan mode outranks the sandbox override"
        );
    }
}
