//! Session CRUD core shared by the gateway and CLI.
//!
//! These are the thin DB-write blocks (archive/unarchive/rename/create) both
//! surfaces share. The gateway's extra steps (workspace
//! provisioning, metadata merge, agent resolution) stay in the gateway handler
//! — this module owns only the pure `Memory` operations.
//!
//! `send_message` is intentionally NOT here: the CLI appends a user message
//! (no agent run), the gateway runs the agent and responds. They're different
//! operations sharing a name; forcing them together would be wrong.
//!
//! `set_session_agent` and `set_session_project` ARE here (and the CLI and
//! gateway both call them) because both writes are pure session-metadata
//! updates: they only touch the `sessions` table. There is no live state, so
//! forcing the CLI through the gateway over HTTP for these was an accident of
//! history, not a real seam.

use agent::selected_project_root;
use memory::{Memory, SessionId, SessionMetadata};
use shared::error::{Error, Result};
use shared::types::{
    apply_approval_policy, apply_compact_mode, apply_compression_threshold,
    apply_domain_tools_admission, apply_grug_roster, apply_max_history_window,
    apply_max_tool_output_chars, apply_plan_mode, apply_project_root, apply_reasoning_effort,
    apply_reasoning_replay_window, apply_sandbox_mode, apply_send_reasoning_in_history,
    apply_swarm_tools, apply_system_prompt_override, apply_temperature, approval_policy_override,
    compact_mode_override, compression_threshold_override, domain_tools_admission,
    grug_roster_override, max_history_window_override, max_tool_output_chars_override,
    plan_mode_override, reasoning_effort_override, reasoning_replay_window_override,
    sandbox_mode_override, send_reasoning_in_history_override, swarm_tools_override,
    system_prompt_override, temperature_override, GrugRoster, Message, MessageRole,
    ReasoningEffort, AUTO_SESSION_WORKSPACE_KEY, SESSION_ARCHIVED_KEY, SESSION_FORKED_FROM_KEY,
    SESSION_FORKED_FROM_TITLE_KEY,
};

use crate::SESSION_AGENT_KEY;

/// Archive a session (set the `oxagent.archived` metadata flag). No-op if
/// already archived. Returns `Ok(false)` if the session doesn't exist.
pub async fn archive_session(memory: &Memory, session_id: &SessionId) -> Result<bool> {
    if !memory.session_exists(session_id).await {
        return Ok(false);
    }
    memory
        .update_session_metadata(session_id, |meta| {
            meta.metadata
                .insert(SESSION_ARCHIVED_KEY.to_string(), serde_json::json!(true));
        })
        .await?;
    Ok(true)
}

/// Unarchive a session (clear the `oxagent.archived` flag). Returns
/// `Ok(false)` if the session doesn't exist.
pub async fn unarchive_session(memory: &Memory, session_id: &SessionId) -> Result<bool> {
    if !memory.session_exists(session_id).await {
        return Ok(false);
    }
    memory
        .update_session_metadata(session_id, |meta| {
            meta.metadata.remove(SESSION_ARCHIVED_KEY);
        })
        .await?;
    Ok(true)
}

/// Rename a session (set its title). Returns `Ok(false)` if the session
/// doesn't exist.
pub(crate) async fn rename_session(
    memory: &Memory,
    session_id: &SessionId,
    title: &str,
) -> Result<bool> {
    if !memory.session_exists(session_id).await {
        return Ok(false);
    }
    let title = title.to_string();
    memory
        .update_session_metadata(session_id, |meta| {
            meta.title = Some(title.clone());
            // An operator-named title is authoritative: clear the auto-title
            // Markers so generation can never overwrite it.
            shared::types::clear_auto_title(meta);
        })
        .await?;
    Ok(true)
}

/// Create a session with the given id, title, and channel. The caller owns id
/// generation (the CLI generates a uuid; the gateway does too). The gateway's
/// extra create-time steps (workspace provisioning) happen in the handler
/// after this returns.
pub(crate) async fn create_session_core(
    memory: &Memory,
    session_id: &SessionId,
    title: Option<String>,
    channel: &str,
) -> Result<()> {
    let mut meta = SessionMetadata::new();
    meta.title = title;
    meta.channel = Some(channel.to_string());
    memory.create_session(session_id.to_string(), meta).await?;
    Ok(())
}

/// Outcome of forking a session: a new
/// session bound to the same workspace, seeded with the source transcript up
/// to its last completed turn. The incomplete tail an interrupted run left
/// behind (a dangling assistant tool call, possibly with partial results) is
/// excluded so the fork starts from a balanced conversation.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ForkSession {
    pub session_id: SessionId,
    pub title: String,
    pub messages_copied: usize,
    pub messages_trimmed: usize,
    /// The source session this fork was cut from — the persisted lineage's
    /// wire face, so a client can cite the origin thread.
    pub forked_from: SessionId,
    /// The source's title at fork time (a lineage snapshot; the source may be
    /// renamed later without rewriting forks).
    pub forked_from_title: Option<String>,
}

/// The start index of the trailing incomplete turn, if any: walking backward
/// from the end, the last assistant message with tool calls that are not all
/// answered by the tool messages immediately following it. Everything from
/// that message onward — the crash tail plus any partial results — belongs to
/// the interrupted turn and is excluded from a fork. `None` when the
/// transcript ends on a completed turn (or has no tool calls at all).
fn incomplete_turn_start(messages: &[Message]) -> Option<usize> {
    for (index, msg) in messages.iter().enumerate().rev() {
        if msg.role != MessageRole::Assistant {
            continue;
        }
        let Some(calls) = msg.tool_calls.as_ref() else {
            continue;
        };
        if calls.is_empty() {
            continue;
        }
        let answered = messages[index + 1..]
            .iter()
            .take_while(|next| next.role == MessageRole::Tool)
            .filter(|next| next.tool_call_id.is_some())
            .count();
        if answered < calls.len() {
            return Some(index);
        }
        // Balanced — the tail turn completed; nothing after it can be a
        // dangling call (a later assistant message would have been found by
        // the backward walk first).
        return None;
    }
    None
}

/// Fork a session at its last completed turn (fork-at-boundary). The new
/// session inherits the source's title (with a single
/// " (fork)" suffix — an inherited chain is stripped first), channel `fork`,
/// and full metadata — project root, per-session overrides, selected agent —
/// minus the archived flag (a fork is active), plus persisted lineage
/// (`oxagent.forked_from` / `oxagent.forked_from_title`) so a rename of either
/// thread can never orphan the fork's provenance. Messages are copied up to
/// the last completed turn; the interrupted tail is trimmed. No runs,
/// receipts, or work state are copied: the fork starts with fresh execution
/// history on the same workspace.
pub async fn fork_session(memory: &Memory, source_id: &SessionId) -> Result<ForkSession> {
    let source = memory
        .get_session_metadata(source_id)
        .await
        .ok_or_else(|| Error::Memory(format!("Session {source_id} not found")))?;
    let messages = memory.get_history(source_id).await;
    let (kept, messages_trimmed) = match incomplete_turn_start(&messages) {
        Some(start) => (&messages[..start], messages.len() - start),
        None => (&messages[..], 0),
    };
    let session_id = format!("session-{}", uuid::Uuid::new_v4());
    let source_title = source
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(ToString::to_string);
    let mut base_title = source_title.as_deref().unwrap_or("Untitled");
    while let Some(stripped) = base_title.strip_suffix(" (fork)") {
        base_title = stripped;
    }
    let title = format!("{base_title} (fork)");
    let mut meta = SessionMetadata::new();
    meta.title = Some(title.clone());
    meta.channel = Some("fork".to_string());
    meta.metadata = source.metadata.clone();
    meta.metadata.remove(SESSION_ARCHIVED_KEY);
    meta.metadata.insert(
        SESSION_FORKED_FROM_KEY.to_string(),
        serde_json::Value::String(source_id.clone()),
    );
    if let Some(snapshot) = &source_title {
        meta.metadata.insert(
            SESSION_FORKED_FROM_TITLE_KEY.to_string(),
            serde_json::Value::String(snapshot.clone()),
        );
    }
    let messages_copied = memory
        .create_session_with_messages(session_id.clone(), meta, kept.to_vec())
        .await?;
    Ok(ForkSession {
        session_id,
        title,
        messages_copied,
        messages_trimmed,
        forked_from: source_id.clone(),
        forked_from_title: source_title,
    })
}

/// Outcome of an agent/project write: the previous value, the new value (which
/// may be `None` when clearing), and whether the session existed. Both fields
/// use `None` to mean "unset / falling back to default", mirroring how the
/// metadata keys are read.
#[derive(Debug, Clone)]
pub struct SessionFieldUpdate<T = String> {
    pub updated: bool,
    pub previous: Option<T>,
    pub current: Option<T>,
}

/// The null update every session-field setter returns when the session does
/// not exist. `None` on both sides mirrors how the metadata keys are read.
fn absent_session_field<T>() -> SessionFieldUpdate<T> {
    SessionFieldUpdate {
        updated: false,
        previous: None,
        current: None,
    }
}

/// The one write for a string-valued session override: existence gate,
/// previous read, apply, normalized echo.
///
/// Every key in this family means the same thing to a reader — an override the
/// session *falls back from* when unset — so the write is one shape. `read`
/// fetches the stored value, `apply` sets or clears it, and `current` echoes
/// `selected` under the one normalization the whole family shares: trimmed, and
/// `None` when blank, because a blank override is indistinguishable from an
/// absent one to every reader. A caller that stores a value verbatim (the
/// system prompt, which the runner decides blankness for) does not belong here.
///
/// Returns `updated: false` when the session does not exist.
async fn write_session_string_override<R, A>(
    memory: &Memory,
    session_id: &SessionId,
    selected: Option<&str>,
    read: R,
    apply: A,
) -> Result<SessionFieldUpdate>
where
    R: FnOnce(&SessionMetadata) -> Option<String>,
    A: FnOnce(&mut SessionMetadata),
{
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(read);
    memory.update_session_metadata(session_id, apply).await?;
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        current: selected
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
    })
}

/// Set or clear the per-session system-prompt override (`oxagent.system_prompt`,
/// ). `None` removes the key so the session falls back to
/// the selected agent's resolved prompt.
///
/// Returns `updated: false` if the session does not exist.
pub(crate) async fn set_session_system_prompt(
    memory: &Memory,
    session_id: &SessionId,
    system_prompt: Option<String>,
) -> Result<SessionFieldUpdate> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(system_prompt_override);
    memory
        .update_session_metadata(session_id, |meta| {
            apply_system_prompt_override(meta, system_prompt.as_deref());
        })
        .await?;
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        current: system_prompt,
    })
}

/// Set or clear the per-session selected agent (`oxagent.agent`). `None`
/// removes the override so the session falls back to the default agent.
///
/// This is a pure metadata write: the selected agent is read back from the
/// `sessions` row by both the agent loop and the gateway whenever a run
/// starts, so writing the row is the complete operation. No live state is
/// involved — any process can set it.
///
/// `selected` is accepted already-canonicalized (the caller resolves agent
/// shorthand to a profile id). Returns `updated: false` if the session does
/// not exist.
pub(crate) async fn set_session_agent(
    memory: &Memory,
    session_id: &SessionId,
    selected: Option<&str>,
) -> Result<SessionFieldUpdate> {
    write_session_string_override(
        memory,
        session_id,
        selected,
        |meta| {
            meta.metadata
                .get(SESSION_AGENT_KEY)
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        },
        |meta| match selected.map(str::trim).filter(|value| !value.is_empty()) {
            Some(agent) => {
                meta.metadata.insert(
                    SESSION_AGENT_KEY.to_string(),
                    serde_json::Value::String(agent.to_string()),
                );
            }
            None => {
                meta.metadata.remove(SESSION_AGENT_KEY);
            }
        },
    )
    .await
}

/// Set or clear the per-session project root (`oxagent.project_root`).
///
/// `project_root` must already be an absolute, canonicalized path (the caller
/// is responsible for path resolution and the absolute-path check). `None`
/// clears the override so the session falls back to the configured workspace.
/// The `oxagent.auto_workspace` marker (set by the gateway when it auto-derived
/// a workspace from the session title) is also cleared, so an explicit clear
/// truly returns to the default workspace rather than a stale auto value.
///
/// Returns `updated: false` if the session does not exist.
pub(crate) async fn set_session_project(
    memory: &Memory,
    session_id: &SessionId,
    project_root: Option<&str>,
) -> Result<SessionFieldUpdate> {
    write_session_string_override(
        memory,
        session_id,
        project_root,
        |meta| selected_project_root(Some(meta)),
        |meta| {
            apply_project_root(meta, project_root);
            meta.metadata.remove(AUTO_SESSION_WORKSPACE_KEY);
        },
    )
    .await
}

/// Set or clear the per-session approval-policy override
/// (`oxagent.approval_policy`). The value is a lowercase policy name —
/// `"prompt"` / `"workspace"` / `"unattended"` — the wire format of
/// `config::ApprovalPolicy`. The caller is responsible for validating the
/// string against the enum; this fn stores whatever it's given so it
/// round-trips verbatim. `None` (or an empty string) clears the override so
/// the session falls back to `config.security.approval_policy`.
///
/// Pure metadata write — no live state, no event broadcast. Both the CLI and
/// the gateway's PATCH handler call this. Returns `updated: false` if the
/// session does not exist.
pub(crate) async fn set_session_approval_policy(
    memory: &Memory,
    session_id: &SessionId,
    selected: Option<&str>,
) -> Result<SessionFieldUpdate> {
    write_session_string_override(
        memory,
        session_id,
        selected,
        |meta| approval_policy_override(meta).map(str::to_string),
        |meta| apply_approval_policy(meta, selected),
    )
    .await
}

/// Set or clear the per-session loop-posture override
/// (`oxagent.loop_posture`). The value is a lowercase posture name —
/// `handholding` / `balanced` / `trusted` — validated by the caller (the
/// gateway rejects unknown names before they reach metadata); `None`
/// clears the override.
pub(crate) async fn set_session_loop_posture(
    memory: &Memory,
    session_id: &SessionId,
    selected: Option<&str>,
) -> Result<SessionFieldUpdate> {
    write_session_string_override(
        memory,
        session_id,
        selected,
        shared::types::loop_posture_override,
        |meta| shared::types::apply_loop_posture_override(meta, selected),
    )
    .await
}

/// Set or clear the per-session sandbox-mode override
/// (`oxagent.sandbox_mode`). The value is a lowercase mode name —
/// `"off"` / `"non-main"` / `"all"` / `"full-access"` — the wire format of
/// `config::SandboxMode`. The caller is responsible for validating the string
/// against the enum (and for the FullAccess-requires-network-policy check,
/// which the runner re-validates at resolve time); this fn stores whatever it's
/// given so it round-trips verbatim. `None` (or an empty string) clears the
/// override so the session falls back to `config.security.sandbox_mode`.
///
/// Pure metadata write — no live state, no event broadcast. Both the CLI and
/// the gateway's PATCH handler call this. Returns `updated: false` if the
/// session does not exist. Mirrors [`set_session_approval_policy`].
pub(crate) async fn set_session_sandbox_mode(
    memory: &Memory,
    session_id: &SessionId,
    selected: Option<&str>,
) -> Result<SessionFieldUpdate> {
    write_session_string_override(
        memory,
        session_id,
        selected,
        |meta| sandbox_mode_override(meta).map(str::to_string),
        |meta| apply_sandbox_mode(meta, selected),
    )
    .await
}

/// Set or clear the per-session generation-temperature override. `None` (or a
/// value outside `[0.0, 2.0]`) clears the override so the session falls back to
/// the selected agent's configured temperature. Returns the previous and
/// current effective values (`None` = no override).
///
/// Returns `updated: false` if the session does not exist.
pub(crate) async fn set_session_temperature(
    memory: &Memory,
    session_id: &SessionId,
    temperature: Option<f64>,
) -> Result<SessionFieldUpdate<f64>> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(temperature_override);
    memory
        .update_session_metadata(session_id, |meta| {
            apply_temperature(meta, temperature);
        })
        .await?;
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        // Normalize: an out-of-range input is treated as a clear, matching
        // apply_temperature's behavior.
        current: temperature.filter(|v| (0.0..=2.0).contains(v)),
    })
}

/// Set or clear the per-session reasoning-effort override. `None` (the PATCH
/// `null`) clears so the session falls back to the selected agent's
/// configured default.
pub(crate) async fn set_session_reasoning_effort(
    memory: &Memory,
    session_id: &SessionId,
    effort: Option<ReasoningEffort>,
) -> Result<SessionFieldUpdate<ReasoningEffort>> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(reasoning_effort_override);
    memory
        .update_session_metadata(session_id, |meta| {
            apply_reasoning_effort(meta, effort);
        })
        .await?;
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        current: effort,
    })
}

/// Set or clear the per-session `send_reasoning_in_history` override. `None`
/// clears it so the session falls back to the agent default. Returns
/// `updated: false` if the session does not exist.
pub(crate) async fn set_session_send_reasoning(
    memory: &Memory,
    session_id: &SessionId,
    value: Option<bool>,
) -> Result<SessionFieldUpdate<bool>> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(send_reasoning_in_history_override);
    memory
        .update_session_metadata(session_id, |meta| {
            apply_send_reasoning_in_history(meta, value);
        })
        .await?;
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        current: value,
    })
}

/// Set or clear the per-session reasoning-replay window. `None` clears it so
/// the session falls back to the agent default. Returns `updated: false` if
/// the session does not exist.
pub(crate) async fn set_session_reasoning_replay_window(
    memory: &Memory,
    session_id: &SessionId,
    value: Option<usize>,
) -> Result<SessionFieldUpdate<usize>> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(reasoning_replay_window_override);
    memory
        .update_session_metadata(session_id, |meta| {
            apply_reasoning_replay_window(meta, value);
        })
        .await?;
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        current: value,
    })
}

/// Set or clear the per-session auto-compaction level. `None` clears it so the
/// session falls back to `[agent.loop] compression_threshold`. Returns
/// `updated: false` if the session does not exist.
pub(crate) async fn set_session_compression_threshold(
    memory: &Memory,
    session_id: &SessionId,
    value: Option<f32>,
) -> Result<SessionFieldUpdate<f32>> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(compression_threshold_override);
    memory
        .update_session_metadata(session_id, |meta| {
            apply_compression_threshold(meta, value);
        })
        .await?;
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        current: value,
    })
}

/// Set or clear the per-session `compact_mode` override. `None` clears it.
/// Returns `updated: false` if the session does not exist.
pub(crate) async fn set_session_compact_mode(
    memory: &Memory,
    session_id: &SessionId,
    value: Option<bool>,
) -> Result<SessionFieldUpdate<bool>> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(compact_mode_override);
    memory
        .update_session_metadata(session_id, |meta| {
            apply_compact_mode(meta, value);
        })
        .await?;
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        current: value,
    })
}

/// Set or clear the per-session plan-mode override (`oxagent.plan_mode`).
/// `Some(true)` enables plan mode; `Some(false)` or `None` clears it. Returns
/// `updated: false` if the session does not exist. The plan-approval gate in
/// the runner clears this key itself on approval; this is the operator-facing
/// setter (the toggle).
pub(crate) async fn set_session_plan_mode(
    memory: &Memory,
    session_id: &SessionId,
    value: Option<bool>,
) -> Result<SessionFieldUpdate<bool>> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(plan_mode_override);
    memory
        .update_session_metadata(session_id, |meta| {
            apply_plan_mode(meta, value);
        })
        .await?;
    // `apply_plan_mode` normalizes Some(false) -> no key, so the effective
    // current value is `true` only when the override was set to true.
    let current = value.and_then(|v| v.then_some(true));
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        current,
    })
}

/// Set or clear the per-session swarm-tools override (`oxagent.swarm_tools`).
/// `Some(true)` admits the swarm delegation tools (`swarm_spawn`, `swarm_apply`,
/// `swarm_channel`) into the session's tool surface; `Some(false)` or `None`
/// holds them out (the default). Returns `updated: false` if the session does
/// not exist. The swarm launch stamps this key automatically before running
/// the planner.
pub(crate) async fn set_session_swarm_tools(
    memory: &Memory,
    session_id: &SessionId,
    value: Option<bool>,
) -> Result<SessionFieldUpdate<bool>> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(swarm_tools_override);
    memory
        .update_session_metadata(session_id, |meta| {
            apply_swarm_tools(meta, value);
        })
        .await?;
    // `apply_swarm_tools` normalizes Some(false) -> no key, so the effective
    // current value is `true` only when the override was set to true.
    let current = value.and_then(|v| v.then_some(true));
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        current,
    })
}

/// Set or clear the session's admitted domain-tool list
/// (`oxagent.domain_tools`). `None`/`Some(empty)` clears the admissions (the
/// domain gate falls back to keyword admission); `Some(list)`
/// admits exactly those names — the gateway route validates them against
/// [`shared::types::DOMAIN_TOOLS`] before calling. Returns `updated: false`
/// if the session does not exist.
pub(crate) async fn set_session_domain_tools(
    memory: &Memory,
    session_id: &SessionId,
    value: Option<Vec<String>>,
) -> Result<SessionFieldUpdate<Vec<String>>> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(domain_tools_admission);
    // Normalize sorted + deduped so the stored key — and with it the
    // run-start surface derivation — is deterministic regardless of the
    // order the operator sent.
    let mut names = value.unwrap_or_default();
    names.sort();
    names.dedup();
    memory
        .update_session_metadata(session_id, |meta| {
            apply_domain_tools_admission(meta, &names);
        })
        .await?;
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        current: Some(names),
    })
}

/// Set or clear the session's Grug Agents roster (`oxagent.grug_roster`).
/// The PATCH is a per-axis MERGE: fields the payload carries replace that
/// axis, omitted fields keep the stored value, an explicit empty `workers`
/// list (or empty `worker_reasoning` map) clears its axis, and a `None`
/// payload clears every axis. This is what lets the Subagents pill set just
/// `surface` without clobbering saved workers. The gateway route validates
/// members/levels against the live provider config before calling — this
/// layer is the pure metadata write. Returns `updated: false` if the session
/// does not exist.
pub(crate) async fn set_session_grug_roster(
    memory: &Memory,
    session_id: &SessionId,
    value: Option<GrugRoster>,
) -> Result<SessionFieldUpdate<GrugRoster>> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(grug_roster_override);
    let mut merged = previous.clone().unwrap_or_default();
    match value {
        None => merged = GrugRoster::default(),
        Some(next) => {
            if let Some(surface) = next.surface {
                merged.surface = Some(surface);
            }
            // An explicit empty list clears the axis (fall back to all
            // configured Small Brains); a non-empty list normalizes sorted +
            // deduped so the stored key — and with it the run-start roster
            // resolution and rotation — is deterministic regardless of the
            // order the operator sent.
            match next.workers {
                Some(workers) if workers.is_empty() => merged.workers = None,
                Some(mut workers) => {
                    workers.sort();
                    workers.dedup();
                    merged.workers = Some(workers);
                }
                None => {}
            }
            match next.worker_reasoning {
                Some(levels) if levels.is_empty() => merged.worker_reasoning = None,
                Some(levels) => merged.worker_reasoning = Some(levels),
                None => {}
            }
            if let Some(direct_writes) = next.direct_writes {
                merged.direct_writes = Some(direct_writes);
            }
            if let Some(full_access_children) = next.full_access_children {
                merged.full_access_children = Some(full_access_children);
            }
            if let Some(worker_count) = next.worker_count {
                merged.worker_count = Some(worker_count);
            }
        }
    }
    memory
        .update_session_metadata(session_id, |meta| {
            // `apply_grug_roster` drops an all-empty payload, so a full clear
            // removes the key exactly like `None`.
            apply_grug_roster(meta, Some(merged.clone()));
        })
        .await?;
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        current: (!merged.is_empty()).then_some(merged),
    })
}

/// Set or clear the per-session `max_history_window` override. `None` (or a
/// value `< 1`) clears it. Returns `updated: false` if the session does not
/// exist.
pub(crate) async fn set_session_max_history_window(
    memory: &Memory,
    session_id: &SessionId,
    value: Option<usize>,
) -> Result<SessionFieldUpdate<usize>> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(max_history_window_override);
    memory
        .update_session_metadata(session_id, |meta| {
            apply_max_history_window(meta, value);
        })
        .await?;
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        // Normalize: a value < 1 is treated as a clear.
        current: value.filter(|v| *v >= 1),
    })
}

/// Set or clear the per-session `max_tool_output_chars` override. `None` (or a
/// value `< 128`) clears it. Returns `updated: false` if the session does not
/// exist.
pub(crate) async fn set_session_max_tool_output_chars(
    memory: &Memory,
    session_id: &SessionId,
    value: Option<usize>,
) -> Result<SessionFieldUpdate<usize>> {
    if !memory.session_exists(session_id).await {
        return Ok(absent_session_field());
    }
    let previous = memory
        .get_session_metadata(session_id)
        .await
        .as_ref()
        .and_then(max_tool_output_chars_override);
    memory
        .update_session_metadata(session_id, |meta| {
            apply_max_tool_output_chars(meta, value);
        })
        .await?;
    Ok(SessionFieldUpdate {
        updated: true,
        previous,
        // Normalize: a value < 128 is treated as a clear.
        current: value.filter(|v| *v >= 128),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use shared::types::ToolCall;

    fn assistant_with_tool_calls(calls: &[(&str, &str)]) -> Message {
        Message {
            reasoning_ms: None,
            id: None,
            role: MessageRole::Assistant,
            content: "running the calls".to_string(),
            timestamp: Utc::now(),
            tool_calls: Some(
                calls
                    .iter()
                    .map(|(id, name)| ToolCall {
                        id: id.to_string(),
                        name: name.to_string(),
                        arguments: serde_json::json!({}),
                    })
                    .collect(),
            ),
            tool_results: None,
            attachments: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            model: None,
            held: false,
            origin: None,
        }
    }

    fn tool_result(call_id: &str) -> Message {
        Message {
            reasoning_ms: None,
            id: None,
            role: MessageRole::Tool,
            content: "ok".to_string(),
            timestamp: Utc::now(),
            tool_calls: None,
            tool_results: None,
            attachments: Vec::new(),
            tool_call_id: Some(call_id.to_string()),
            reasoning_content: None,
            model: None,
            held: false,
            origin: None,
        }
    }

    #[test]
    fn incomplete_turn_start_detects_crash_tails() {
        // Dangling call at the tail (crash mid-iteration): the incomplete turn
        // starts at the assistant message.
        let dangling = vec![
            Message::user("apply the change"),
            assistant_with_tool_calls(&[("call-1", "write")]),
        ];
        assert_eq!(incomplete_turn_start(&dangling), Some(1));

        // Partial results: the crash after the first of two calls — the whole
        // interrupted turn (assistant + partial results) is the trim region.
        let partial = vec![
            assistant_with_tool_calls(&[("call-a", "write"), ("call-b", "apply_patch")]),
            tool_result("call-a"),
        ];
        assert_eq!(incomplete_turn_start(&partial), Some(0));

        // Balanced transcript: every call answered.
        let balanced = vec![
            assistant_with_tool_calls(&[("call-1", "write")]),
            tool_result("call-1"),
            Message::user("done"),
            Message::assistant("all set"),
        ];
        assert_eq!(incomplete_turn_start(&balanced), None);

        // No tool calls at all.
        assert_eq!(incomplete_turn_start(&[Message::user("hi")]), None);
    }

    #[tokio::test]
    async fn fork_session_copies_balanced_transcripts_and_trims_crash_tails() {
        let dir = tempfile::tempdir().unwrap();
        let memory = memory::Memory::load_persistent(dir.path().join("runtime.db"))
            .await
            .unwrap();
        let source = "source-session".to_string();
        let mut source_meta = SessionMetadata::new();
        source_meta.title = Some("Original work".to_string());
        source_meta
            .metadata
            .insert(SESSION_ARCHIVED_KEY.to_string(), serde_json::json!(true));
        source_meta.metadata.insert(
            "oxagent.project_root".to_string(),
            serde_json::json!("/tmp/proj"),
        );
        memory
            .create_session(source.clone(), source_meta)
            .await
            .unwrap();
        for message in [
            Message::user("do the thing"),
            assistant_with_tool_calls(&[("call-1", "write")]),
            tool_result("call-1"),
            Message::user("and the second part"),
            // Dangling crash tail: the fork must trim it.
            assistant_with_tool_calls(&[("call-2", "write")]),
        ] {
            memory.append_message(&source, message).await;
        }

        let forked = fork_session(&memory, &source).await.unwrap();
        assert!(forked.session_id.starts_with("session-"));
        assert_eq!(forked.title, "Original work (fork)");
        assert_eq!(forked.messages_copied, 4);
        assert_eq!(forked.messages_trimmed, 1);
        assert_eq!(forked.forked_from, source);
        assert_eq!(forked.forked_from_title.as_deref(), Some("Original work"));

        let history = memory.get_history(&forked.session_id).await;
        assert_eq!(history.len(), 4);
        assert_eq!(history[3].content, "and the second part");

        // Metadata inherited except archived; the project root survives so the
        // fork continues the same workspace.
        let meta = memory
            .get_session_metadata(&forked.session_id)
            .await
            .unwrap();
        assert!(!meta.metadata.contains_key(SESSION_ARCHIVED_KEY));
        assert_eq!(
            meta.metadata
                .get("oxagent.project_root")
                .and_then(|value| value.as_str()),
            Some("/tmp/proj")
        );
        assert_eq!(meta.channel.as_deref(), Some("fork"));
        // Persisted lineage: the source id + a title snapshot survive on the
        // fork, so renaming either thread can never orphan the provenance.
        assert_eq!(
            meta.metadata
                .get(shared::types::SESSION_FORKED_FROM_KEY)
                .and_then(|value| value.as_str()),
            Some(source.as_str())
        );
        assert_eq!(
            meta.metadata
                .get(shared::types::SESSION_FORKED_FROM_TITLE_KEY)
                .and_then(|value| value.as_str()),
            Some("Original work")
        );

        // The source is untouched.
        assert_eq!(memory.get_history(&source).await.len(), 5);
    }

    #[tokio::test]
    async fn fork_of_fork_keeps_one_suffix_and_chains_lineage() {
        let dir = tempfile::tempdir().unwrap();
        let memory = memory::Memory::load_persistent(dir.path().join("runtime.db"))
            .await
            .unwrap();
        let origin = "origin-session".to_string();
        let mut origin_meta = SessionMetadata::new();
        origin_meta.title = Some("Root work".to_string());
        memory
            .create_session(origin.clone(), origin_meta)
            .await
            .unwrap();
        memory
            .append_message(&origin, Message::user("the origin turn"))
            .await;

        let first = fork_session(&memory, &origin).await.unwrap();
        assert_eq!(first.title, "Root work (fork)");
        let second = fork_session(&memory, &first.session_id).await.unwrap();
        // Exactly one suffix — the inherited chain is stripped first.
        assert_eq!(second.title, "Root work (fork)");
        // Lineage is the immediate predecessor (a true chain, walkable to
        // the origin one hop at a time).
        assert_eq!(second.forked_from, first.session_id);
        assert_eq!(
            second.forked_from_title.as_deref(),
            Some("Root work (fork)")
        );
        let second_meta = memory
            .get_session_metadata(&second.session_id)
            .await
            .unwrap();
        assert_eq!(
            second_meta
                .metadata
                .get(shared::types::SESSION_FORKED_FROM_KEY)
                .and_then(|value| value.as_str()),
            Some(first.session_id.as_str())
        );
    }

    #[tokio::test]
    async fn fork_session_errors_on_missing_source() {
        let dir = tempfile::tempdir().unwrap();
        let memory = memory::Memory::load_persistent(dir.path().join("runtime.db"))
            .await
            .unwrap();
        let error = fork_session(&memory, &"nope".to_string())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not found"));
    }
}

#[cfg(test)]
mod domain_tools_tests {
    use super::*;

    #[tokio::test]
    async fn set_session_domain_tools_sets_normalizes_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        let memory = Memory::load_persistent(dir.path().join("memory.db"))
            .await
            .unwrap();
        let session_id = SessionId::from("domain-toggle-test".to_string());
        memory
            .create_session(session_id.clone(), SessionMetadata::new())
            .await
            .unwrap();

        // Missing session → updated: false, no error.
        let missing = set_session_domain_tools(
            &memory,
            &SessionId::from("no-such-session".to_string()),
            Some(vec!["canvas".to_string()]),
        )
        .await
        .unwrap();
        assert!(!missing.updated);

        // Set (unsorted, with a duplicate) → stored sorted + deduped.
        let update = set_session_domain_tools(
            &memory,
            &session_id,
            Some(vec![
                "summarize_paths".to_string(),
                "canvas".to_string(),
                "canvas".to_string(),
            ]),
        )
        .await
        .unwrap();
        assert!(update.updated);
        assert_eq!(update.previous, None);
        assert_eq!(
            update.current,
            Some(vec!["canvas".to_string(), "summarize_paths".to_string()])
        );

        // Re-read through the same resolver the run-start path uses.
        let read_back = memory
            .get_session_metadata(&session_id)
            .await
            .as_ref()
            .and_then(domain_tools_admission)
            .unwrap_or_default();
        assert_eq!(read_back.len(), 2);

        // Clear → key removed, reads back as nothing.
        let cleared = set_session_domain_tools(&memory, &session_id, Some(vec![]))
            .await
            .unwrap();
        assert!(cleared.updated);
        assert_eq!(cleared.current, Some(Vec::new()));
        assert!(memory
            .get_session_metadata(&session_id)
            .await
            .as_ref()
            .and_then(domain_tools_admission)
            .is_none());
    }
}
