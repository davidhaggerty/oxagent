//! The approval surface: session-scoped always-allowed command prefixes
//! (list and clear) and the OxLoop approval broker (resolve a pending
//! shell/plan approval, list pending approvals). Thin transport glue over
//! the runtime approval service.

use super::json_error;
use super::json_error_message;
use super::json_value;
use super::session_api::{session_metadata_for_route, session_not_found};
use super::TransportState;
use axum::extract::Path;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use shared::api::ResolveOxLoopApprovalRequest;

/// `GET /api/v1/sessions/:id/approved-prefixes` — the session's "always
/// allow" command-prefix grants (the desktop's list surface for the
/// always-allow grants the approval floater mints). Session-scoped,
/// in-memory, cleared on session delete.
pub(super) async fn list_approved_prefixes(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let prefixes = state.runtime.approvals().session_grants(&session_id);
    json_value(serde_json::json!({
        "session_id": session_id,
        "prefixes": prefixes,
        "count": prefixes.len(),
    }))
}

/// `DELETE /api/v1/sessions/:id/approved-prefixes` — clear every grant for
/// the session; absent grants are a no-op success.
pub(super) async fn clear_approved_prefixes(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let prefixes = state.runtime.approvals().session_grants(&session_id);
    state.runtime.approvals().clear_session_grants(&session_id);
    state
        .agent_pool()
        .await
        .clear_approved_prefixes(&session_id)
        .await;
    json_value(serde_json::json!({
        "session_id": session_id,
        "cleared": prefixes.len(),
        "prefixes": Vec::<String>::new(),
    }))
}

pub(super) async fn resolve_oxloop_approval(
    State(state): State<TransportState>,
    Path((session_id, approval_id)): Path<(String, String)>,
    identity: Option<axum::Extension<crate::devices::DeviceIdentity>>,
    Json(req): Json<ResolveOxLoopApprovalRequest>,
) -> Response {
    // Grug children (swarm waves, consults, `grug_agent` subagents) stop for
    // approvals under their inherited policy; their pending rows live under
    // the CHILD session id, but the operator is looking at the parent's
    // surface. Locate the owning session — the requested one, or one of its
    // children — so the resolve lands on the row the blocked run is polling.
    let owner = approval_owner_session(&state, &session_id, &approval_id).await;
    let owner = owner.unwrap_or_else(|| session_id.clone());
    // The pending row's tool name decides the question-row transform below
    // (gateway-audit P9): on a `question` row the legacy `resolved_by` body
    // field IS the operator's free-text answer, never an actor label.
    let pending = state
        .runtime
        .approvals()
        .pending_command_approvals(&owner)
        .await
        .into_iter()
        .find(|row| row.id == approval_id);
    let is_question = pending
        .as_ref()
        .is_some_and(|row| row.tool_name == "question");
    // Phone-profile contract for approvals: a paired device MAY respond —
    // one-shot approve/deny, identity DERIVED SERVER-SIDE so a device body
    // can never claim to be the operator — while grant-widening moves
    // (`always` session prefixes, one-shot `approved_prefix` arity) stay on
    // the operator's token, beside pairing/device management
    // (`pairing::operator_only`). This is the route an approve-from-phone
    // push deep-links to.
    if identity.is_some()
        && (req.always.unwrap_or(false)
            || req.save_prefix.unwrap_or(false)
            || req.approved_prefix.is_some()
            || req.escalate.is_some())
    {
        return json_error(
            StatusCode::FORBIDDEN,
            "the phone profile may approve or deny one-shot; always-allow grants, command-prefix grants, and policy escalation need the operator's token",
        );
    }
    // Gateway-audit P9: on a question row the legacy body field carries the
    // operator's free-text ANSWER, not an actor — move it into the
    // structured answer slot and stamp `resolved_by` with the actor
    // ("operator" for the master token, "device:<id>" for a paired phone's
    // one-shot approve). New clients can send `answer` directly; the
    // fallback keeps every existing client working unchanged.
    let (resolved_by, answer) = if is_question && req.approved {
        let answer = req.answer.clone().or_else(|| req.resolved_by.clone());
        let actor = match &identity {
            Some(device) => Some(format!("device:{}", device.device_id)),
            None => Some("operator".to_string()),
        };
        (actor, answer)
    } else {
        let resolved_by = match &identity {
            Some(device) => Some(format!("device:{}", device.device_id)),
            None => req.resolved_by.clone(),
        };
        (resolved_by, req.answer.clone())
    };
    let save_prefix = req.save_prefix.unwrap_or(false);
    let session_grant =
        req.always.unwrap_or(false) && req.approved && req.approved_prefix.is_none();
    let prefix = if save_prefix {
        if !req.approved || session_grant || req.escalate.is_some() || req.approved_prefix.is_some()
        {
            return json_error(
                StatusCode::BAD_REQUEST,
                "A saved prefix must accompany a standalone approval",
            );
        }
        let Some(row) = pending.as_ref().filter(|row| {
            row.tool_name == "process_exec"
                && row.reason == "process_exec requested command execution"
        }) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Only routine pending command approvals can be saved",
            );
        };
        let command = row.command.trim();
        if command.split_whitespace().count() < 2
            || !command
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" _-./:=+".contains(&b))
        {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Only simple commands with arguments can be saved from the approval card",
            );
        }
        Some(command.to_string())
    } else {
        None
    };
    // Ask-card escalation: approve AND widen the session's approval policy in
    // one operator motion. The write rides the same session-metadata override
    // the approval-policy PATCH route writes — the parked run re-reads that
    // override on every tool call while it builds its per-call ToolContext,
    // so the run resumes under the widened policy without a restart, and
    // every future run in the session inherits it. Widening only: a target
    // below the session's effective policy is refused, never silently
    // narrowed mid-run.
    let mut escalated_to: Option<String> = None;
    if let Some(target) = req
        .escalate
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        if !req.approved {
            return json_error(
                StatusCode::BAD_REQUEST,
                "escalate requires approved=true — it approves and widens in one motion",
            );
        }
        let requested = match target {
            "prompt" => Some(config::ApprovalPolicy::Prompt),
            "workspace" => Some(config::ApprovalPolicy::Workspace),
            "unattended" => Some(config::ApprovalPolicy::Unattended),
            _ => None,
        };
        let Some(requested) = requested else {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!("escalate must be one of prompt|workspace|unattended, got '{target}'"),
            );
        };
        let configured = state.runtime.generation().config.security.approval_policy;
        let effective = match session_metadata_for_route(&state, &owner).await {
            Ok(Some(metadata)) => shared::types::approval_policy_override(&metadata)
                .and_then(|raw| {
                    serde_json::from_value::<config::ApprovalPolicy>(serde_json::json!(raw)).ok()
                })
                .unwrap_or(configured),
            _ => configured,
        };
        if approval_policy_rank(requested) < approval_policy_rank(effective) {
            return json_error(
                StatusCode::CONFLICT,
                format!(
                    "session already runs at '{}'; escalation may only widen the policy",
                    approval_policy_wire(effective)
                ),
            );
        }
        if requested != effective {
            if let Err(error) = state
                .session_service()
                .set_approval_policy(&owner, Some(target))
                .await
            {
                return json_error_message(error);
            }
            escalated_to = Some(target.to_string());
        }
    }
    match state
        .agent_pool()
        .await
        .resolve_command_approval(
            &owner,
            &approval_id,
            req.approved,
            resolved_by,
            req.approved_prefix,
            answer,
        )
        .await
    {
        Ok(Some(approval)) => {
            if session_grant
                && matches!(approval.tool_name.as_str(), "process_exec" | "exec_command")
            {
                let prefix = runtime::approvals::arity_prefix(&approval.command);
                if !prefix.is_empty() {
                    state
                        .runtime
                        .approvals()
                        .grant_prefix(&owner, prefix.clone());
                    state
                        .agent_pool()
                        .await
                        .remember_approved_prefix(&owner, prefix)
                        .await;
                }
            }
            let prefix_save_error = if let Some(prefix) = prefix {
                state
                    .runtime
                    .reload(runtime::ConfigEdit::CommandApprovals {
                        allow: None,
                        deny: None,
                        add: Some(prefix),
                    })
                    .await
                    .err()
                    .map(|error| error.to_string())
            } else {
                None
            };
            // Mirror onto the bus: the resolver holds the HTTP response, but
            // every other client watching the session still shows a
            // pending-approval banner — this is its live signal to drop it.
            // The payload carries the structured answer (question rows) so
            // the timeline reads the answer without the actor-field punt.
            state.publish_bus(crate::protocol::GatewayMessage::event(
                crate::protocol::events::APPROVAL_RESOLVED,
                serde_json::json!({
                    "session_id": owner.clone(),
                    "approval_id": approval.id,
                    "run_id": approval.run_id,
                    "tool_name": approval.tool_name,
                    "command": approval.command,
                    "status": approval.status,
                    "resolved_by": approval.resolved_by,
                    "answer": approval.structured_answer(),
                    "escalated_to": escalated_to.clone(),
                }),
            ));
            json_value(serde_json::json!({
                "session_id": owner,
                "runtime": runtime::agent::OXLOOP_RUNTIME,
                "approval": approval,
                "escalated_to": escalated_to,
                "prefix_save_error": prefix_save_error,
            }))
        }
        Ok(None) => json_error(
            StatusCode::NOT_FOUND,
            format!("Approval '{approval_id}' not found"),
        ),
        Err(error) => json_error_message(error),
    }
}

/// The session that actually owns a pending approval id: the requested
/// session itself when its pending rows carry the id, else its delegation
/// children (spawn order), else `None`. Keeps the approval surface
/// parent-scoped for clients while the DB rows stay child-scoped.
async fn approval_owner_session(
    state: &TransportState,
    session_id: &str,
    approval_id: &str,
) -> Option<String> {
    let approvals = state.runtime.approvals();
    if approvals
        .pending_command_approvals(session_id)
        .await
        .iter()
        .any(|row| row.id == approval_id)
    {
        return Some(session_id.to_string());
    }
    let children = state
        .runtime
        .sessions()
        .child_sessions(&runtime::memory::SessionId::from(session_id.to_string()))
        .await;
    for child in children {
        let child = child.to_string();
        if approvals
            .pending_command_approvals(&child)
            .await
            .iter()
            .any(|row| row.id == approval_id)
        {
            return Some(child);
        }
    }
    None
}

/// List a session's pending (unresolved) command approvals with their age and
/// remaining lifetime — the read side of the approval surface. Before this
/// route, the only consumer of `pending_command_approvals` kept a count
/// (Command Center badge); a CLI-only operator could not discover the
/// `approval_id` a resolve call needs, and the 30-minute timeout was
/// invisible. Expiry is computed from [`shared::types::APPROVAL_TIMEOUT`] —
/// the same constant the broker's poll deadline uses, so the surfaced
/// lifetime can never drift from the real deadline.
///
/// Since Grug Agents (P0) the surface is family-scoped: a `grug_agent` write
/// child under the `prompt` policy stops for approval under the CHILD's
/// session id, and an approval the operator can never see would hang the
/// child to its timeout. The parent's list therefore folds in its children's
/// pending rows, each tagged with its owning `session_id` (the resolve route
/// finds the owner from the id, so parent-scoped resolve calls keep working).
pub(super) async fn list_approvals(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let now = chrono::Utc::now();
    let timeout_secs = shared::types::APPROVAL_TIMEOUT.as_secs();
    let approvals = state.runtime.approvals();
    let mut owned: Vec<(String, runtime::memory::AgentCommandApproval)> = approvals
        .pending_command_approvals(&session_id)
        .await
        .into_iter()
        .map(|row| (session_id.clone(), row))
        .collect();
    let children = state
        .runtime
        .sessions()
        .child_sessions(&runtime::memory::SessionId::from(session_id.clone()))
        .await;
    for child in children {
        let child = child.to_string();
        owned.extend(
            approvals
                .pending_command_approvals(&child)
                .await
                .into_iter()
                .map(|row| (child.clone(), row)),
        );
    }
    json_value(serde_json::json!({
        "session_id": session_id,
        "count": owned.len(),
        "approvals": owned.iter().map(|(owner, row)| {
            let age_secs = (now - row.requested_at).num_seconds().max(0);
            let expires_in_secs = timeout_secs.saturating_sub(age_secs as u64);
            let child_owned = owner != &session_id;
            serde_json::json!({
                "id": row.id,
                "tool_name": row.tool_name,
                "command": row.command,
                "reason": row.reason,
                // The structured tool-call arguments (file-write patches, the
                // question tool's question/options payload) — the desktop's
                // approval-recovery path builds resolvable cards from this
                // listing alone, so a recovered question must be answerable.
                "arguments_json": row.arguments_json,
                "requested_at": row.requested_at,
                "age_seconds": age_secs,
                "expires_in_seconds": expires_in_secs,
                // The owning session: the requested one, or the delegation
                // child that raised the approval (a distinguishing label for
                // the render; resolve works parent-scoped either way).
                "session_id": owner,
                "child": child_owned,
            })
        }).collect::<Vec<_>>(),
    }))
}

/// Ordinal rank for the approval-escalation widening guard: `prompt` <
/// `workspace` < `unattended`. Escalation compares ranks, never equality —
/// it must refuse to move a session backwards mid-run.
fn approval_policy_rank(policy: config::ApprovalPolicy) -> u8 {
    match policy {
        config::ApprovalPolicy::Prompt => 0,
        config::ApprovalPolicy::Workspace => 1,
        config::ApprovalPolicy::Unattended => 2,
    }
}

/// The wire spelling of a policy (the lowercase vocabulary every client
/// carries), for error text that reads like the API rather than a Debug dump.
fn approval_policy_wire(policy: config::ApprovalPolicy) -> &'static str {
    match policy {
        config::ApprovalPolicy::Prompt => "prompt",
        config::ApprovalPolicy::Workspace => "workspace",
        config::ApprovalPolicy::Unattended => "unattended",
    }
}
