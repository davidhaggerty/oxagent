//! Command-approval resolution shared by the gateway and CLI.
//!
//! An approval is requested by the agent loop (via the
//! `AgentApprovalBroker`) when a tool wants to run a command that needs human
//! sign-off. The request writes a `pending` row to `agent_command_approvals`.
//! Whatever resolves it — a person at the desktop UI, the CLI, or any other
//! process — flips that row to `approved` / `denied`.
//!
//! The resolution is a pure DB operation, so it lives here: both the gateway
//! handler (which additionally fires the in-process wakeup and broadcasts an
//! event) and the CLI (which just writes the row) call this function. The
//! agent loop observes the flip by polling the row (see the broker), so a
//! resolution from *any* process wakes it — not only the one hosting the
//! blocked task.
//!
//! ## Why poll, not a channel
//!
//! The previous design held an in-process `oneshot::Sender` in a
//! `pending_approvals` map and awaited the receiver inside the blocked tool
//! call. That meant only the process hosting the blocked task could resolve
//! it: the sender existed nowhere else. It also leaked state across restarts
//! — if the process died while an approval was pending, the blocked task was
//! gone and the row sat at `pending` until its 30-minute timeout. Polling the
//! row fixes both: any process can resolve, and a restarted process picks the
//! task back up by re-reading its own run state. The poll interval (a couple
//! of seconds) is far below the timeout, so observed latency stays low.

use memory::Memory;
use shared::error::{Error, Result};
use shared::types::{prefix_matches_command, AgentCommandApproval, AgentCommandApprovalStatus};

/// An auto-approving [`tools::ToolApprovalBroker`] for unattended CLI runs
/// (`oxagent agent -y`, `--full-access`). The flag's help text promises
/// "destructive commands run without asking", but broker-mediated approvals
/// still blocked the run until resolved out-of-band (e2e audit F10) — the
/// runner fell back to its own DB-poll broker and waited on a row nothing
/// would ever flip.
///
/// Like the real broker, this still persists a row — pre-resolved to
/// `approved` with `resolved_by = "cli --yes"` — so the audit trail shows what
/// ran unattended; the approval surface (`GET …/approvals`, run receipts)
/// reads it like any operator approval.
///
/// `question` rows are not auto-approved: they are resolved **Denied** with
/// [`shared::types::UNATTENDED_QUESTION_RESOLVED_BY`] instead of Approved. The
/// question tool reads the operator's answer from `resolved_by`, so an
/// auto-approve would hand the model a fabricated reply ("Operator answered:
/// cli --yes"). Under a bypass mode whose premise is that nobody is watching,
/// the model must be told nobody is watching — the denial marker routes to
/// "state your assumption and proceed" guidance rather than an error.
/// Explicit one-time operator approvals are refused without parking.
#[derive(Debug)]
pub struct AutoApproveBroker {
    store: std::sync::Arc<memory::Store>,
}

impl AutoApproveBroker {
    pub fn new(store: std::sync::Arc<memory::Store>) -> Self {
        Self { store }
    }

    async fn approve(&self, approval: AgentCommandApproval) -> Result<AgentCommandApproval> {
        let session_id = memory::SessionId::from(approval.session_id.clone());
        self.store
            .upsert_agent_command_approval(approval.clone())
            .await?;
        // `question` never gets a fabricated operator answer (see the type
        // doc); the denial is still persisted for audit parity.
        let (status, resolved_by) = if approval.tool_name == "question" {
            (
                AgentCommandApprovalStatus::Denied,
                Some(shared::types::UNATTENDED_QUESTION_RESOLVED_BY.to_string()),
            )
        } else {
            (
                AgentCommandApprovalStatus::Approved,
                Some("cli --yes".to_string()),
            )
        };
        let resolved = self
            .store
            .resolve_agent_command_approval(&session_id, &approval.id, status, resolved_by)
            .await?
            .unwrap_or(approval);
        Ok(resolved)
    }
}

#[async_trait::async_trait]
impl tools::ToolApprovalBroker for AutoApproveBroker {
    async fn request_command_approval(
        &self,
        approval: AgentCommandApproval,
    ) -> Result<AgentCommandApproval> {
        self.approve(approval).await
    }

    async fn request_operator_approval(
        &self,
        _approval: AgentCommandApproval,
    ) -> Result<AgentCommandApproval> {
        Err(Error::Tool(
            "This action needs one-time operator approval; --yes/--full-access cannot approve it. Use an interactive approval session."
                .to_string(),
        ))
    }

    async fn request_command_approvals(
        &self,
        approvals: Vec<AgentCommandApproval>,
    ) -> Result<Vec<AgentCommandApproval>> {
        let mut resolved = Vec::with_capacity(approvals.len());
        for approval in approvals {
            resolved.push(self.approve(approval).await?);
        }
        Ok(resolved)
    }
}

/// Derive the session-grant prefix for a shell command (command-name
/// arity): the first three whitespace-separated tokens plus ` *`, so one
/// approved `npm test` grants `npm test *` for the session but not `npm
/// install`. A single-token command grants exactly itself (`git` must not
/// open up `git push`).
///
/// Trailing *path-like* operands are dropped from the grant first (never past
/// the first argument): the operator who allows `node --check src/main.js`
/// meant the verify loop, not that one file — a per-file grant re-nagged on
/// Every sibling file of a 16-file commit. `node --check
/// src/main.js` therefore grants `node --check *`, while `npm run build`
/// (no path operand) keeps the full three-token shape.
pub fn arity_prefix(command: &str) -> String {
    let tokens = command.split_whitespace().collect::<Vec<_>>();
    match tokens.len() {
        0 => String::new(),
        1 => tokens[0].to_string(),
        _ => {
            let mut keep = tokens.len().min(3);
            // Floor of two tokens: a grant never widens past `<cmd> <arg0> *`
            // (`node server.js` must not become `node *`, and a bare `node *`
            // shape is never produced).
            while keep > 2 && token_looks_like_path(tokens[keep - 1]) {
                keep -= 1;
            }
            format!("{} *", tokens[..keep].join(" "))
        }
    }
}

/// A conservative "this operand is a filesystem path" test for grant
/// derivation: separators, or a file-extension tail on a non-flag token.
/// Flags (`--check`, `-m`), subcommands (`run`, `build`), and values without
/// an extension never read as paths, so ordinary command shapes are
/// unaffected.
fn token_looks_like_path(token: &str) -> bool {
    token.contains('/')
        || token.contains('\\')
        || token.rsplit_once('.').is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && !stem.starts_with('.')
                && !ext.is_empty()
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
        })
}

/// Resolve a pending command approval by flipping its DB row.
///
/// This is the complete operation for any caller that is *not* hosting the
/// blocked task (e.g. the CLI): writing the row is enough, because the agent
/// loop polls the row. The gateway additionally fires the in-process wakeup
/// and broadcasts a `command.approval_resolved` event after calling this.
///
/// `approved_prefix`, when set and `approved` is true, records a runtime
/// command-prefix approval. It must match the approval's command (the prefix
/// is the command or a leading token group of it), enforced by
/// [`prefix_matches_command`]; mismatch returns an error rather than silently
/// recording a prefix that could never fire.
///
/// Returns the resolved row on success, or `Ok(None)` if no `pending` row
/// matched `(session_id, approval_id)` (it was already resolved, timed out,
/// or never existed).
pub async fn resolve_command_approval(
    memory: &Memory,
    session_id: &str,
    approval_id: &str,
    approved: bool,
    resolved_by: Option<String>,
    approved_prefix: Option<String>,
    answer: Option<String>,
) -> Result<Option<AgentCommandApproval>> {
    // The memory methods key off `&SessionId` (`&String`), so normalize once
    // at the boundary; callers (CLI, gateway) hand us a plain `&str`.
    let session_id = memory::SessionId::from(session_id);

    // A prefix only makes sense on an approval; it is meaningless (and
    // confusing) on a denial.
    if !approved
        && approved_prefix
            .as_ref()
            .is_some_and(|value| !value.trim().is_empty())
    {
        return Err(Error::Agent(
            "Cannot approve a command prefix while denying approval".to_string(),
        ));
    }

    let status = if approved {
        AgentCommandApprovalStatus::Approved
    } else {
        AgentCommandApprovalStatus::Denied
    };

    // If a prefix was supplied, validate it against the approval's command
    // before flipping the row. The command is read straight from the pending
    // row — there is no need for in-memory run state, which is what makes this
    // callable from any process.
    if let Some(prefix) = approved_prefix
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let Some(existing) = memory
            .read_agent_command_approval(&session_id, approval_id)
            .await?
        else {
            return Ok(None);
        };
        if !prefix_matches_command(prefix, &existing.command) {
            return Err(Error::Agent(format!(
                "Approved prefix '{prefix}' does not match command '{}'",
                existing.command
            )));
        }
    }

    let resolved = memory
        .resolve_agent_command_approval(&session_id, approval_id, status, resolved_by)
        .await?;
    // Gateway-audit P9: the answer is payload data — it merges into the
    // row's structured `arguments_json` ("answer" key) while `resolved_by`
    // keeps the actor label. The CLI path mirrors the runner's writer so the
    // audit slot is consistent whichever process resolved the row.
    match resolved {
        Some(mut row) => {
            if let Some(answer) = answer.as_deref() {
                row.set_answer(answer);
                memory.upsert_agent_command_approval(row.clone()).await?;
            }
            Ok(Some(row))
        }
        None => Ok(None),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arity_prefix_grants_token_group() {
        assert_eq!(arity_prefix("npm test"), "npm test *");
        assert_eq!(arity_prefix("cargo run -- foo"), "cargo run -- *");
        assert_eq!(
            arity_prefix("python3 -m pytest tests/"),
            "python3 -m pytest *"
        );
    }

    #[test]
    fn arity_prefix_single_token_is_exact() {
        assert_eq!(arity_prefix("git"), "git");
        assert_eq!(arity_prefix("ls"), "ls");
    }

    #[test]
    fn arity_prefix_normalizes_whitespace_and_empties() {
        assert_eq!(arity_prefix("  ls   -la  "), "ls -la *");
        assert_eq!(arity_prefix(""), "");
    }

    #[test]
    fn arity_prefix_drops_trailing_path_operands() {
        // A per-file verify loop re-nagged on every file
        // under the old shape (`node --check src/main.js *`). The grant
        // covers the loop, not the one file.
        assert_eq!(arity_prefix("node --check src/main.js"), "node --check *");
        assert_eq!(arity_prefix("node --check a.js b.js"), "node --check *");
        assert_eq!(
            arity_prefix("python3 -m py_compile pkg/mod.py"),
            "python3 -m py_compile *"
        );
    }

    #[test]
    fn arity_prefix_never_widens_past_the_first_argument() {
        // `node server.js` must not become `node *` — the floor is
        // `<cmd> <arg0> *`.
        assert_eq!(arity_prefix("node server.js"), "node server.js *");
        assert_eq!(arity_prefix("bash deploy.sh"), "bash deploy.sh *");
    }

    #[test]
    fn arity_prefix_keeps_non_path_operands() {
        // Flags, subcommands, and extension-less values are not paths; their
        // grants keep the historical shapes.
        assert_eq!(arity_prefix("git commit -m"), "git commit -m *");
        assert_eq!(arity_prefix("npm run build"), "npm run build *");
        assert_eq!(arity_prefix("rg pattern"), "rg pattern *");
    }

    #[tokio::test]
    async fn cli_auto_approval_cannot_supply_a_one_time_operator_decision() {
        use tools::ToolApprovalBroker;

        let dir = tempfile::tempdir().unwrap();
        let store = memory::Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let broker = AutoApproveBroker::new(store);
        let approval = AgentCommandApproval::pending(
            "fixture",
            "run",
            "call",
            "project_memory",
            "fixture instruction",
            "durable instruction write",
        );
        let error = broker
            .request_operator_approval(approval)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("one-time operator approval"));
    }

    #[tokio::test]
    async fn auto_approve_broker_resolves_rows_without_an_operator() {
        // F10 regression (e2e audit): `oxagent agent -y` promises unattended
        // runs, but broker-mediated approvals parked on a pending row until
        // resolved out-of-band. The broker must answer Approved immediately
        // AND persist the row (audit trail: resolved_by "cli --yes").
        let dir = tempfile::tempdir().unwrap();
        let store = memory::Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let session_id = memory::SessionId::from("auto-approve-test".to_string());
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();

        let broker = AutoApproveBroker::new(store.clone());
        // The approval row FKs its run; seed the run row first (the same
        // shape the broker path sees in production).
        store
            .record_agent_run(memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: "run-1".to_string(),
                session_id: session_id.clone(),
                channel: "cli".to_string(),
                user_id: None,
                model: "test".to_string(),
                thread_id: session_id.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: None,
                status: "running".to_string(),
                started_at: chrono::Utc::now(),
                finished_at: None,
                final_response: None,
                final_reasoning: None,
                error: None,
                total_tool_calls: 0,
                steps: Vec::new(),
                events: Vec::new(),
                command_approvals: Vec::new(),
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                reported_reasoning_tokens: 0,
                reasoning_tokens_complete: false,
                estimated_reasoning_tokens: 0,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                provider_retry_count: None,
                provider_attempts_complete: false,
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 0,
                cache_breakdown_calls: 0,

                prompt_section_sizes: Vec::new(),
                tool_surface_bytes: None,
            })
            .await
            .unwrap();
        let approval = AgentCommandApproval::pending(
            session_id.clone(),
            "run-1".to_string(),
            "call-1",
            "process_exec",
            "rm -rf build",
            "cleanup",
        );
        let resolved = tools::ToolApprovalBroker::request_command_approval(&broker, approval)
            .await
            .unwrap();
        assert_eq!(resolved.status, AgentCommandApprovalStatus::Approved);

        // The persisted row carries the --yes attribution, not a phantom
        // operator decision.
        let row = store
            .read_agent_command_approval(&session_id, &resolved.id)
            .await
            .unwrap()
            .expect("approval row persisted");
        assert_eq!(row.status, AgentCommandApprovalStatus::Approved);
        assert_eq!(row.resolved_by.as_deref(), Some("cli --yes"));
        // And it no longer shows as pending on the operator surface.
        assert!(store
            .list_pending_command_approvals(&session_id)
            .await
            .is_empty());
    }

    /// F4: `question` under the auto-approve broker must NOT be approved —
    /// the tool reads the operator's free-text answer from `resolved_by`, so
    /// an approval would fabricate "Operator answered: cli --yes". The broker
    /// denies with the unattended marker instead, and the row is still
    /// persisted (audit parity).
    #[tokio::test]
    async fn auto_approve_broker_denies_question_without_fabricating_an_answer() {
        let dir = tempfile::tempdir().unwrap();
        let store = memory::Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let session_id = memory::SessionId::from("auto-approve-question".to_string());
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        store
            .record_agent_run(memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: "run-q".to_string(),
                session_id: session_id.clone(),
                channel: "cli".to_string(),
                user_id: None,
                model: "test".to_string(),
                thread_id: session_id.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: None,
                status: "running".to_string(),
                started_at: chrono::Utc::now(),
                finished_at: None,
                final_response: None,
                final_reasoning: None,
                error: None,
                total_tool_calls: 0,
                steps: Vec::new(),
                events: Vec::new(),
                command_approvals: Vec::new(),
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                reported_reasoning_tokens: 0,
                reasoning_tokens_complete: false,
                estimated_reasoning_tokens: 0,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                provider_retry_count: None,
                provider_attempts_complete: false,
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 0,
                cache_breakdown_calls: 0,

                prompt_section_sizes: Vec::new(),
                tool_surface_bytes: None,
            })
            .await
            .unwrap();
        let broker = AutoApproveBroker::new(store.clone());
        let approval = AgentCommandApproval::pending(
            session_id.clone(),
            "run-q".to_string(),
            "call-q",
            "question",
            "Which database?",
            "Which database?",
        );
        let resolved = tools::ToolApprovalBroker::request_command_approval(&broker, approval)
            .await
            .unwrap();
        assert_eq!(resolved.status, AgentCommandApprovalStatus::Denied);
        assert_eq!(
            resolved.resolved_by.as_deref(),
            Some(shared::types::UNATTENDED_QUESTION_RESOLVED_BY)
        );
        // Audit parity: the denial is persisted, not silently dropped.
        let row = store
            .read_agent_command_approval(&session_id, &resolved.id)
            .await
            .unwrap()
            .expect("question denial row persisted");
        assert_eq!(row.status, AgentCommandApprovalStatus::Denied);
        assert_eq!(
            row.resolved_by.as_deref(),
            Some(shared::types::UNATTENDED_QUESTION_RESOLVED_BY)
        );

        // The batch path denies the same way.
        let batch = AgentCommandApproval::pending(
            session_id.clone(),
            "run-q".to_string(),
            "call-q2",
            "question",
            "Which runtime?",
            "Which runtime?",
        );
        let resolved = tools::ToolApprovalBroker::request_command_approvals(&broker, vec![batch])
            .await
            .unwrap();
        assert_eq!(resolved[0].status, AgentCommandApprovalStatus::Denied);
        assert_eq!(
            resolved[0].resolved_by.as_deref(),
            Some(shared::types::UNATTENDED_QUESTION_RESOLVED_BY)
        );
    }
}
