//! The messaging surface: POST /sessions/:id/message and /stream — the
//! send paths that dispatch slash commands, steer or queue behind an active
//! run, execute OxLoop turns, and stream SSE replies.
//! The followup-waiter machinery (queue-and-run once the active run clears,
//! plus the startup drain and the liveness sweep that backs it) lives here too.

use super::session_api::{ingest_attachment_uploads, session_not_found};
use super::TransportState;
use super::{json_error, json_error_message, json_value, ErrorStatus, SlashOutcome};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use shared::api::{AttachmentUpload, SendMessageRequest};
use shared::types::InboxStatus;
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use tracing::warn;

/// The sending client's channel, trimmed — `None` when the request omits it.
/// Queue sites store it on the inbox item so the followup waiter's spawned
/// run stays attributed (and visible) to the client that queued the message;
/// run dispatch applies the `"api"` REST default to `None`.
fn request_channel(req: &SendMessageRequest) -> Option<String> {
    req.channel
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

/// Persist the operator's own words for a forwarded command whose turn is the
/// loop's own directive, at whichever point accepts the send. Taken, not
/// copied: a send accepted on more than one path persists exactly one row, and
/// a send rejected (the active-run conflict) persists none — the operator's
/// line and the run that answers it are one fact.
async fn persist_forwarded_operator_message(
    state: &TransportState,
    session_id: &str,
    pending: &mut Option<String>,
) {
    if let Some(operator_message) = pending.take() {
        state
            .persist_slash_operator_message(session_id, &operator_message)
            .await;
    }
}

pub(super) async fn send_message(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SendMessageRequest>,
) -> Response {
    let message = req.message.trim().to_string();
    let origin = req.origin.as_deref();
    // Read before any partial move of `req` (attachments consume it below).
    let mut channel = request_channel(&req).unwrap_or_else(|| "api".to_string());
    let attachment_uploads = if req.attachments.is_empty() {
        req.attachment_paths
            .iter()
            .map(|path| AttachmentUpload {
                path: path.clone(),
                text_excerpt: None,
            })
            .collect::<Vec<_>>()
    } else {
        req.attachments
    };
    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let mut message = message;
    // Set when a forwarded command's turn is the loop's own directive: the
    // operator's own words, persisted at whichever point accepts this send.
    let mut pending_operator_message: Option<String> = None;
    let workspace = state.workspace_for_session(&session_id).await;
    // Attachments are ingested before slash dispatch so a command like
    // `/goal` can fold an @-mentioned document into the session objective —
    // a `Handled` command returns early, so ingesting after dispatch would
    // silently drop the files the message carried.
    let attachments = match ingest_attachment_uploads(&workspace, &attachment_uploads) {
        Ok(attachments) => attachments,
        Err(error) => return json_error_message(error),
    };
    // Slash commands never burn a model turn: /goal, /plan, /status,
    // /compact, /clear, /help are handled before dispatch — and before the
    // single-active-run guard, so /status works while a run is in flight.
    // `/skill <name> [args]` is the exception: it forwards the loop's own
    // directive (the skill body) and falls through to a normal agent turn.
    // A command whose own durable rows land during dispatch (a compaction's
    // receipt) or the instant the loop starts (a goal's iteration mark) needs
    // the operator's command line on disk BEFORE it runs — a line appended
    // afterwards would read as if the operator acted after the trace it
    // describes.
    let operator_row_first = state.persists_operator_row_first(&message);
    if operator_row_first {
        state.persist_slash_command(&session_id, &message).await;
    }
    match state
        .try_slash_command(&session_id, &message, &attachments)
        .await
    {
        Ok(SlashOutcome::Handled { response, receipt }) => {
            if !operator_row_first {
                state.persist_slash_command(&session_id, &message).await;
            }
            // Chat clients render history from the store, so an ordinary
            // answer is recorded as its assistant row. A command that already
            // wrote its own receipt, and a goal set whose effect IS the
            // acknowledgment, record nothing here.
            if receipt == runtime::SlashReceipt::Chat {
                state.persist_slash_reply(&session_id, &response).await;
            }
            return json_value(serde_json::json!({
                "session_id": session_id,
                "agent": serde_json::Value::Null,
                "content": response,
                "tokens_used": serde_json::Value::Null,
            }));
        }
        Ok(SlashOutcome::Forward {
            message: forwarded,
            channel: forwarded_channel,
            operator_message,
        }) => {
            message = forwarded;
            if let Some(forwarded_channel) = forwarded_channel {
                channel = forwarded_channel;
            }
            // The operator's own line persists as their user row once this
            // send is known to proceed — past the active-run guard below, so
            // a rejected send leaves no phantom turn behind.
            if let Some(operator_message) = operator_message {
                pending_operator_message = Some(operator_message);
            }
        }
        Ok(SlashOutcome::NotACommand) => {}
        Err(error) => return json_error_message(error),
    }
    if message.is_empty() && attachments.is_empty() {
        return json_value(serde_json::json!({ "error": "Message or attachments are required" }));
    }
    // Queue-without-running (the overnight contract): seeds the inbox and
    // arms the waiter — which waits out any active run, then drains serially
    // (an idle session drains immediately) — so a batch of tasks acks
    // instantly instead of awaiting each run inline or 409ing behind one.
    if req.enqueue_only {
        if req.delivery.as_deref() != Some("followup") {
            return json_error(
                StatusCode::BAD_REQUEST,
                "enqueue_only requires delivery: \"followup\" — the task is queued for later, never run inline.",
            );
        }
        if !attachments.is_empty() {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Followup (delivery: \"followup\") is text-only — attachments are not supported.",
            );
        }
        if let Err(error) = state
            .runtime
            .sessions()
            .add_inbox_item_with_channel(
                &session_id,
                &message,
                Some("followup"),
                Some(channel.clone()),
            )
            .await
        {
            return json_error_message(error);
        }
        persist_forwarded_operator_message(&state, &session_id, &mut pending_operator_message)
            .await;
        // One waiter per queued message is fine: waiters claim items
        // (mark processed) before running them, so concurrent waiters
        // cannot double-execute, and a waiter that finds nothing exits.
        spawn_followup_waiter(state.clone(), session_id.clone());
        return json_value(serde_json::json!({
            "session_id": session_id,
            "agent": serde_json::Value::Null,
            "content": serde_json::Value::Null,
            "tokens_used": serde_json::Value::Null,
            "queued": true,
            "delivery": "followup",
        }));
    }
    // One active run per session. Across a desktop reload or two clients this
    // prevents a second run from clobbering the in-process loop's single
    // per-session slot. Mirrors the swarm/router 409 guards. Two registries
    // must agree before a duplicate slips through: the pool's per-agent map
    // (loop-lifecycle view) and the supervisor registry (dispatch-lifecycle
    // view — its ticket exists from the moment dispatch starts, before the
    // loop's own entry does). Two delivery
    // modes escape the rejection:
    // - `"inject"` — mid-run steering: the message is appended to the
    //   transcript for the active run's next iteration boundary;
    // - `"followup"` — queued in the session inbox and auto-run when the
    //   active run clears, so the operator's message is never lost and never
    //   interrupts.
    if state.has_active_run(&session_id).await
        || state
            .runtime
            .runs()
            .session_has_active_run(&session_id)
            .await
    {
        if req.delivery.as_deref() == Some("inject") {
            if !attachments.is_empty() {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "Mid-run steering (delivery: \"inject\") is text-only — attachments are not supported.",
                );
            }
            state
                .runtime
                .sessions()
                .append_message(&session_id, shared::types::Message::user(&message))
                .await;
            // The runner never re-reads the transcript mid-run, so an
            // appended row alone strands the steered question unanswered
            // once the turn finalizes. Arm the followup machinery with the
            // inject marked as its source: the live run claims it at its
            // next iteration boundary (the same mark-Processed claim the
            // waiter uses, so exactly one path can run an item) and
            // delivers it as a user turn ahead of queued followups —
            // "steer" = next-step, the same semantics the desktop
            // composer's steered turn has.
            let _ = state
                .runtime
                .sessions()
                .add_inbox_item_with_channel(
                    &session_id,
                    &message,
                    Some("inject"),
                    Some(channel.clone()),
                )
                .await;
            // Steering × swarm join: when this session has a wave in flight,
            // the operator's words ALSO land on the live wave board mid-wave
            // — verbatim, attributed "operator (steer)" — where children
            // that consult swarm_channel read them instead of waiting for
            // the whole wave to finish. Best-effort and non-interrupting;
            // the next-turn steer above is the contract either way. Each
            // landing emits a `swarm.wave_note` event so live clients fold
            // the note into the board feed without a poll.
            let landings = state
                .runtime
                .generation()
                .swarm
                .post_operator_wave_note(&session_id, &message)
                .await;
            super::swarm_routes::emit_wave_note_events(&state, &session_id, &landings);
            let wave_note = !landings.is_empty();
            persist_forwarded_operator_message(&state, &session_id, &mut pending_operator_message)
                .await;
            spawn_followup_waiter(state.clone(), session_id.clone());
            return json_value(serde_json::json!({
                "session_id": session_id,
                "agent": serde_json::Value::Null,
                "content": serde_json::Value::Null,
                "tokens_used": serde_json::Value::Null,
                "steered": true,
                "wave_note": wave_note,
            }));
        }
        if req.delivery.as_deref() == Some("followup") {
            if !attachments.is_empty() {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "Followup (delivery: \"followup\") is text-only — attachments are not supported.",
                );
            }
            if let Err(error) = state
                .runtime
                .sessions()
                .add_inbox_item_with_channel(
                    &session_id,
                    &message,
                    Some("followup"),
                    Some(channel.clone()),
                )
                .await
            {
                return json_error_message(error);
            }
            persist_forwarded_operator_message(&state, &session_id, &mut pending_operator_message)
                .await;
            // One waiter per queued message is fine: waiters claim items
            // (mark processed) before running them, so concurrent waiters
            // cannot double-execute, and a waiter that finds nothing exits.
            spawn_followup_waiter(state.clone(), session_id.clone());
            return json_value(serde_json::json!({
                "session_id": session_id,
                "agent": serde_json::Value::Null,
                "content": serde_json::Value::Null,
                "tokens_used": serde_json::Value::Null,
                "queued": true,
                "delivery": "followup",
            }));
        }
        return json_error(
            StatusCode::CONFLICT,
            "A run is already active on this session. Stop it or wait for it to finish before sending another message.",
        );
    }
    if let Some(message_index) = req.edit_message_index {
        if let Err(error) = state
            .runtime
            .sessions()
            .truncate_messages_from_index(&session_id, message_index)
            .await
        {
            return json_error_message(error);
        }
    }

    // `/auto-pick-model-for-turn` consumption: an armed session routes this
    // one message through the Brain Router (decision + pin) instead of the
    // normal dispatch. The chosen agent becomes the requested agent for the
    // turn; later sends run on the pinned model via the normal path.
    let mut requested_agent = req.agent.clone();
    let mut routed = serde_json::Value::Null;
    match runtime::router::take_routed_turn(
        &state.runtime,
        &session_id,
        &message,
        req.agent.as_deref(),
    )
    .await
    {
        Ok(Some(turn)) => {
            requested_agent = Some(turn.decision.chosen_agent.clone());
            routed = serde_json::json!({
                "chosen_agent": turn.decision.chosen_agent,
                "strategy": turn.decision.strategy,
                "confidence": turn.decision.confidence,
                "rationale": turn.decision.rationale,
                "previous_agent": turn.previous_agent,
                "pinned": true,
            });
        }
        Ok(None) => {}
        Err(error) => return json_error(StatusCode::CONFLICT, error.to_string()),
    }

    let user_id = req
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string);

    persist_forwarded_operator_message(&state, &session_id, &mut pending_operator_message).await;

    match state
        .process_message_with_attachments(
            session_id.clone(),
            &message,
            &attachments,
            &channel,
            user_id.as_deref(),
            requested_agent.as_deref(),
            origin,
        )
        .await
    {
        Ok((agent_name, response)) => json_value(serde_json::json!({
            "session_id": session_id,
            "agent": agent_name,
            "content": response.content,
            "tokens_used": response.tokens_used,
            "routed": routed,
            "files_changed": response.files_changed,
            "commits": response.commits,
        })),
        Err(error) => {
            let status = error.status();
            let mut body = serde_json::json!({ "error": error.to_string() });
            // A failed run surfaces as an error whose only payload is the raw
            // upstream string (gateway-audit P14). The just-failed run's row
            // is already terminal when the error returns, so attach its
            // identity — same `error` text, additive fields — and a client
            // can correlate the failure without a listing round-trip.
            if let Some((run_id, run_status)) = failed_run_context(&state, session_id).await {
                body["run_id"] = serde_json::Value::String(run_id);
                body["run_status"] = serde_json::Value::String(run_status);
            }
            (status, Json(body)).into_response()
        }
    }
}

/// The just-failed run's identity for a failed `/message` response, when one
/// is reliably attributable: `list_runs` returns newest first, and the newest
/// row must be a terminal failure that finished within the last minute — an
/// error that predated any run row (a dispatch rejection) would otherwise
/// cite an unrelated older run.
async fn failed_run_context(
    state: &TransportState,
    session_id: String,
) -> Option<(String, String)> {
    let records = state
        .session_service()
        .list_runs(&session_id, 1, false)
        .await
        .ok()?;
    recent_failed_run(&records)
}

fn recent_failed_run(records: &[runtime::memory::AgentRunRecord]) -> Option<(String, String)> {
    let newest = records.first()?;
    if !matches!(
        newest.status.as_str(),
        "llm_error" | "failed" | "interrupted" | "cancelled" | "canceled"
    ) {
        return None;
    }
    let finished = newest.finished_at?;
    if (chrono::Utc::now() - finished).num_seconds() > 60 {
        return None;
    }
    Some((newest.run_id.clone(), newest.status.clone()))
}

// SSE token-sink payload structs. These serialize straight to the SSE frame
// string, replacing `serde_json::json!({...})` values that allocated a
// `serde_json::Value` map (and per-field String copies) on every token. Field
// types intentionally serialize `None` as `null` (no `skip_serializing_if`) to
// match the prior `json!` wire shape byte-for-byte. Fields are declared in
// alphabetical order so the typed serialization matches `json!`'s BTreeMap
// key order exactly — the byte-identical contract is asserted by
// `sse_token_sink_payloads_match_prior_json_form`.

/// Post-run summary payload emitted as a separate `summary` SSE event after the
/// terminal `run_completed` activity, carrying the selected agent name and
/// token total. Kept distinct from the activity stream so the frontend's
/// existing `done`/`summary` handler can migrate cleanly.
#[derive(Serialize)]
pub(in crate::http) struct StreamSummaryPayload<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::http) agent: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::http) tokens_used: Option<usize>,
    /// Present only when this turn was Auto-routed (an armed
    /// `/auto-pick-model-for-turn` send): the decision + pin facts for
    /// client-side rendering.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::http) routed: Option<serde_json::Value>,
    /// Workspace-relative files the run's patch tools actually changed
    /// (empty list = none). The "what did this run touch" signal — present
    /// whenever the run reached a terminal state, so a run that edited
    /// Nothing reads as [] instead of prose claiming success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::http) files_changed: Option<Vec<String>>,
    /// Total persisted transcript messages for the session at run terminal
    ///: a long thread is the drift vector — three consecutive
    /// wrong-task runs at 260 messages landed first try in an empty one — so
    /// clients can nudge the operator toward a fresh thread. Absent on
    /// non-run terminal summaries (steered/slash paths).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::http) history_messages: Option<usize>,
    /// Commits the run landed ("<sha> <subject>"): the landing
    /// as a first-class transcript fact. Absent on non-run terminal
    /// summaries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::http) commits: Option<Vec<String>>,
    /// Suites the workspace owns that a budget-death run never exercised
    ///: a run that died `max_iterations` with source edits
    /// and unrun suites has likely left a broken tree — the terminal summary
    /// says so instead of reading as a normal stop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::http) budget_unverified_suites: Option<Vec<String>>,
}

/// Streaming chat endpoint: `POST /api/v1/sessions/:id/stream`.
///
/// Drains a session's followup queue once the active run clears. Polls
/// `active_run_for_session` until None, then claims (marks processed) and
/// runs each pending followup item in order. Claim-before-run makes
/// concurrent waiters safe — the first claims, the
/// rest find nothing and exit. Best-effort: a failed followup run surfaces in
/// the transcript and the drain continues with the next item.
/// How often the liveness sweep looks for a stranded queued message. Short
/// enough that a retry whose backoff has elapsed launches promptly, long enough
/// that the tick's one indexed read is free. Not an operator knob: the retry
/// *policy* (`[gateway.runtime] inbox_*`) is what the operator tunes, and the
/// cadence only bounds how late a due retry is.
const INBOX_SWEEP_INTERVAL_SECS: u64 = 30;

/// Ceiling on the retry backoff. A launch that has been failing longer than
/// this is the session's problem to surface, not a reason to keep re-dialing —
/// the parked `failed` state and its retry action are the answer there.
const INBOX_RETRY_BACKOFF_CAP_SECONDS: u64 = 600;

/// Sessions with a followup waiter task alive in this process. Waiters
/// serialize on `followup_session_lock`, but a sweep that spawned one per tick
/// would still pile up tasks blocked on that lock — the registry is what makes
/// "at most one waiter per session" true, and every spawn site consults it.
fn live_waiters() -> &'static std::sync::Mutex<HashSet<String>> {
    static LIVE: std::sync::OnceLock<std::sync::Mutex<HashSet<String>>> =
        std::sync::OnceLock::new();
    LIVE.get_or_init(|| std::sync::Mutex::new(HashSet::new()))
}

/// Claim the session's waiter slot. `false` means a waiter is already alive for
/// it, so the caller must not spawn another.
fn claim_waiter_slot(session_id: &str) -> bool {
    live_waiters()
        .lock()
        .expect("waiter registry should not be poisoned")
        .insert(session_id.to_string())
}

/// Whether a waiter is already alive for the session. The sweep checks this
/// before spawning so a tick cannot duplicate a long run's waiter; the claim
/// inside the spawn path stays the authority, so losing the check-to-spawn race
/// only makes the spawn a no-op.
fn waiter_is_live(session_id: &str) -> bool {
    live_waiters()
        .lock()
        .expect("waiter registry should not be poisoned")
        .contains(session_id)
}

/// Releases the waiter slot on drop, so a panicking or early-returning waiter
/// can never leave its session marked live forever — a stuck flag would stop
/// the sweep from ever retrying that session.
struct WaiterSlot(String);

impl Drop for WaiterSlot {
    fn drop(&mut self) {
        live_waiters()
            .lock()
            .expect("waiter registry should not be poisoned")
            .remove(&self.0);
    }
}

/// The queue's retry policy from the live config, falling back to the
/// documented defaults when no snapshot is available (a reload in flight). A
/// sweep must never stall on a settings read.
fn inbox_retry_policy(state: &TransportState) -> config::GatewayRuntimeConfig {
    state
        .config_snapshot()
        .map(|config| config.gateway.runtime.effective())
        .unwrap_or_default()
}

/// The retry budget for one session: the configured base, widened when the
/// session is in autonomous mode (`oxagent.autonomous`) — unattended work has
/// nobody watching the queue, so a flaky provider must not park a message on an
/// attended session's budget. Read per session, so the two can differ.
async fn inbox_attempt_budget(
    state: &TransportState,
    session_id: &str,
    policy: &config::GatewayRuntimeConfig,
) -> u32 {
    let autonomous = state
        .runtime
        .sessions()
        .metadata(&session_id.to_string())
        .await
        .map(|meta| shared::types::autonomous_mode(&meta))
        .unwrap_or(false);
    policy.inbox_attempt_budget(autonomous)
}

/// The wait before re-launching an item whose last launch died: exponential in
/// the attempts already spent (30s, 60s, 120s …) and capped. Pure, so the
/// window is unit-testable without a waiter.
fn inbox_retry_backoff(attempts: u32, base_seconds: u64) -> chrono::Duration {
    let exponent = attempts.max(1).saturating_sub(1).min(8);
    let seconds = base_seconds
        .saturating_mul(1_u64 << exponent)
        .min(INBOX_RETRY_BACKOFF_CAP_SECONDS);
    chrono::Duration::seconds(seconds as i64)
}

/// Per-session followup serialization. The claim-before-run pattern protects
/// the INBOX (a claimed item is never re-run) but not the RUN slot: two
/// waiters can pass the same idle poll window and their runs clobber the
/// session's single active-run registration — the loser's user message
/// Persists and its reply is lost (observed live in the inject's
/// run was stepped on by the followup's). Holding this lock across the whole
/// wait-claim-run section makes one waiter drain everything; later waiters
/// block, then find an empty inbox and exit.
fn followup_session_lock(session_id: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    static LOCKS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>,
    > = std::sync::OnceLock::new();
    let map = LOCKS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut map = map.lock().unwrap();
    map.entry(session_id.to_string())
        .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// Drain a session's queued operator input: wait out any live run, claim the
/// pending items, launch each as its own run, and — on a lost run slot — go
/// back to waiting rather than exiting, so the message still runs once the
/// winning run clears. Idempotent per session (a second call while a waiter is
/// alive is a no-op), which is what lets every send path and the sweep call it
/// unconditionally.
pub(crate) fn spawn_followup_waiter(state: TransportState, session_id: String) {
    if !claim_waiter_slot(&session_id) {
        return;
    }
    tokio::spawn(async move {
        let _slot = WaiterSlot(session_id.clone());
        let _lock = followup_session_lock(&session_id);
        let _serial = _lock.lock().await;
        loop {
            // Both run registries, the same OR the POST guard uses: a
            // dispatched-but-not-yet-looping run is visible only to the
            // supervisor registry, and a waiter keyed on the pool view alone
            // fires while the run is live, claims the inbox item, and
            // strands it when the claimed run is rejected behind the
            // still-active one.
            while state.has_active_run(&session_id).await
                || state
                    .runtime
                    .runs()
                    .session_has_active_run(&session_id)
                    .await
            {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            let mut claimed = Vec::new();
            let mut parked = Vec::new();
            let policy = inbox_retry_policy(&state);
            let budget = inbox_attempt_budget(&state, &session_id, &policy).await;
            let now = chrono::Utc::now();
            let _ = state
                .runtime
                .sessions()
                .update_work_state(&session_id, |work| {
                    // Steered (inject) items run FIRST — the documented
                    // "immediately after the current turn, ahead of queued
                    // messages" priority.
                    for wanted in ["inject", "followup"] {
                        for item in &mut work.inbox {
                            if !(item.is_pending() && item.source.as_deref() == Some(wanted)) {
                                continue;
                            }
                            // A spent budget parks the item instead of leaving
                            // it pending: `pending` is the state the session's
                            // goal loop refuses to continue past, so an item
                            // nothing will ever launch must leave it. `failed`
                            // is the honest terminal state — the message never
                            // ran, so `processed` would be a lie.
                            if item.attempts >= budget {
                                item.status = InboxStatus::Failed;
                                parked.push(item.id.clone());
                                continue;
                            }
                            // A launch that died waits out its backoff, so a
                            // provider that is still failing is not re-dialed
                            // on every tick.
                            if let Some(last) = item.last_attempt_at {
                                let wait = inbox_retry_backoff(
                                    item.attempts,
                                    policy.inbox_retry_backoff_seconds,
                                );
                                if now - last < wait {
                                    continue;
                                }
                            }
                            item.status = InboxStatus::Processed;
                            item.processed_at = Some(now);
                            // The claim list is captured, so a later waiter
                            // that finds these already-Processed items cannot
                            // re-run them.
                            claimed.push((
                                item.id.clone(),
                                item.message.clone(),
                                item.channel.clone(),
                            ));
                        }
                    }
                })
                .await;
            for item_id in parked {
                warn!(
                    session_id = %session_id,
                    item_id = %item_id,
                    attempts = budget,
                    "queued inbox message parked failed — retry budget spent"
                );
            }
            let mut conflict = false;
            for (item_id, message, item_channel) in claimed {
                // The queued item's channel (the sending client's) keeps the
                // spawned run visible to that client; items queued before the
                // field existed fall back to the REST default.
                let channel = item_channel.unwrap_or_else(|| "api".to_string());
                if let Err(error) = state
                    .process_message_with_attachments(
                        session_id.clone(),
                        &message,
                        &[],
                        &channel,
                        None,
                        None,
                        // Queued items carry no origin — only live sends do.
                        None,
                    )
                    .await
                {
                    if conflict_with_active_run(&error) {
                        // The run slot was taken between this waiter's idle
                        // check and its register: the message never launched,
                        // so losing that race is not a failed attempt — no
                        // budget spent, no backoff. Put the item back and wait
                        // the winning run out.
                        warn!(
                            session_id = %session_id,
                            %error,
                            "inbox item run rejected — re-queued as pending"
                        );
                        requeue_inbox_item(&state, &session_id, &item_id).await;
                        conflict = true;
                    } else {
                        // The launch ran and died. Spend one attempt and start
                        // the backoff; the next sweep retries it, and the
                        // budget parks it `failed` when that is spent.
                        warn!(
                            session_id = %session_id,
                            %error,
                            "inbox item run failed — attempt recorded"
                        );
                        record_failed_attempt(&state, &session_id, &item_id, budget).await;
                    }
                }
            }
            if !conflict {
                break;
            }
        }
    });
}

/// Spend one attempt on an item whose launch ran and died: count it, stamp the
/// time the backoff measures from, and park the item `failed` once the budget
/// is spent. A parked item leaves `pending`, which is what releases the
/// session's goal loop to continue.
async fn record_failed_attempt(
    state: &TransportState,
    session_id: &str,
    item_id: &str,
    budget: u32,
) {
    let owned_session_id = session_id.to_string();
    let _ = state
        .runtime
        .sessions()
        .update_work_state(&owned_session_id, |work| {
            if let Some(item) = work.inbox.iter_mut().find(|item| item.id == item_id) {
                item.attempts = item.attempts.saturating_add(1);
                item.last_attempt_at = Some(chrono::Utc::now());
                item.processed_at = None;
                item.status = if item.attempts >= budget {
                    InboxStatus::Failed
                } else {
                    InboxStatus::Pending
                };
            }
        })
        .await;
}

/// Whether a session's inbox currently holds queued operator input — the
/// sweep's per-session test, sharing the definition the waiter's claim and the
/// goal loop's guard use.
async fn inbox_item_is_runnable(state: &TransportState, session_id: &str) -> bool {
    state
        .runtime
        .sessions()
        .work_state(&session_id.to_string())
        .await
        .map(|work| shared::session_work::pending_queued_input(&work.inbox))
        .unwrap_or(false)
}

/// One sweep pass: spawn a waiter for every session holding queued operator
/// input that has no waiter alive. Returns how many it spawned. Separated from
/// the interval loop so a test can run a pass without waiting out the cadence.
pub(crate) async fn sweep_once(state: &TransportState) -> usize {
    // Only sessions with pending work are candidates (one indexed read); the
    // work-state read that follows is what says whether any of it is *queued
    // operator input* rather than checklist work.
    let candidates = state
        .runtime
        .sessions()
        .pending_work_counts()
        .await
        .unwrap_or_default();
    let mut spawned = 0;
    for session_id in candidates.keys() {
        if !inbox_item_is_runnable(state, session_id).await {
            continue;
        }
        // Idempotent: a session whose waiter is still alive is left alone, so a
        // long run's waiter is not duplicated per tick.
        if waiter_is_live(session_id) {
            continue;
        }
        spawn_followup_waiter(state.clone(), session_id.clone());
        spawned += 1;
    }
    spawned
}

/// The queue's liveness backstop: every tick, run one [`sweep_once`] pass.
///
/// The waiter machinery is otherwise reactive — a send spawns one, a boot
/// drains once — so a message whose launch died of anything but a lost run slot
/// has nothing polling it: the item sits `pending`, invisible to the operator,
/// while holding the session's goal loop (`waiting on: pending operator
/// input`). This sweep is what makes "a queued message always eventually
/// launches" true however the item was stranded.
///
/// Detached like the title watcher: the tick only spawns waiters, and the
/// waiters' runs belong to the runtime's own drain, so a tick that outlives the
/// connection drain is harmless.
pub(crate) fn spawn_inbox_sweep(state: TransportState) {
    tokio::spawn(async move {
        let mut ticker =
            tokio::time::interval(std::time::Duration::from_secs(INBOX_SWEEP_INTERVAL_SECS));
        // `interval`'s first tick resolves immediately, right after the boot
        // drain has run — skip it so the cadence starts clean.
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let spawned = sweep_once(&state).await;
            if spawned > 0 {
                tracing::debug!(spawned, "inbox sweep re-armed stranded queued input");
            }
        }
    });
}

/// Return a claimed inbox item to Pending so a later waiter (this gateway's
/// or the boot drain's) can run it. Scoped to the item id so a concurrent
/// waiter's claims are never touched.
pub(crate) async fn requeue_inbox_item(state: &TransportState, session_id: &str, item_id: &str) {
    let owned_session_id = session_id.to_string();
    let _ = state
        .runtime
        .sessions()
        .update_work_state(&owned_session_id, |work| {
            if let Some(item) = work.inbox.iter_mut().find(|item| item.id == item_id) {
                item.status = InboxStatus::Pending;
                item.processed_at = None;
            }
        })
        .await;
}

/// Whether a rejected inbox-item run lost the single-active-run race —
/// matched on the supervisor register error's "already has an active
/// top-level run" wording, the same wording the CONFLICT status mapping
/// keys on.
pub(crate) fn conflict_with_active_run(error: &shared::error::Error) -> bool {
    error.to_string().contains("already has an active")
}

/// Startup drain for followups queued before a gateway restart: the waiter
/// task is process-local, so a crash strands the inbox rows (the durable
/// inbox survives, but nothing polls it). Scans every work-state session for
/// pending followup items and spawns a waiter for each — after startup
/// recovery no run is active, so the waiter drains immediately; if a run is
/// somehow already active, the waiter waits like any followup.
pub(crate) async fn spawn_followup_drain(state: &TransportState) -> usize {
    let sessions = state.runtime.sessions();
    let mut spawned = 0;
    for session_id in state.runtime.sessions().work_sessions().await {
        let has_followup = sessions
            .work_state(&session_id)
            .await
            .map(|work| {
                work.inbox.iter().any(|item| {
                    item.status == InboxStatus::Pending
                        && matches!(item.source.as_deref(), Some("followup") | Some("inject"))
                })
            })
            .unwrap_or(false);
        if has_followup {
            spawn_followup_waiter(state.clone(), session_id);
            spawned += 1;
        }
    }
    spawned
}

/// Accepts the same body as `/message` (message, attachments, channel, agent)
/// but returns an SSE stream of typed [`AgentActivityEvent`]s so the client
/// renders reasoning, content deltas, tool milestones, and approvals live.
///
/// Event types (the `event:` field names the activity variant,
/// `data:` carries the full serialized `AgentActivityEvent`):
/// - `run_started`     — the run has begun
/// - `content_delta`   — incremental answer text (transient)
/// - `reasoning_delta` — incremental provider reasoning text (transient)
/// - `tool_started`    — a tool is about to execute
/// - `tool_completed`  — a tool finished (with success + duration)
/// - `approval_requested` — a tool needs command approval
/// - `approval_resolved`  — an approval was resolved
/// - `run_completed`   — terminal: completed/cancelled/llm_error/max_iterations
/// - `summary`         — post-run agent name + token total
/// - `error`           — transport-level error (gateway side)
///
/// A client disconnect (dropped SSE connection) is detected by the channel
/// receiver being dropped; the run continues to completion but its events are
/// Build the activity sink for one streaming run: every `AgentActivityEvent`
/// becomes an SSE frame handed to the transport channel (see
/// [`parking_sink`] for the loss-free backpressure behavior).
fn activity_event_sink(
    tx: tokio::sync::mpsc::Sender<Result<axum::response::sse::Event, std::convert::Infallible>>,
    backlog: Backlog<Result<axum::response::sse::Event, std::convert::Infallible>>,
    delta_only: bool,
) -> runtime::agent::ActivitySink {
    Arc::new(parking_sink(tx, backlog, move |mut event| {
        if delta_only {
            strip_accumulated(&mut event);
        }
        let event_name = event.activity.type_name();
        let data = serde_json::to_string(&event).unwrap_or_else(|_| "{}".to_string());
        Ok(axum::response::sse::Event::default()
            .event(event_name)
            .data(data))
    }))
}

/// Blank the `accumulated` recovery snapshot on a transient delta and mark the
/// frame `delta_only`, for a client that asked to accumulate locally
/// (`?delta_mode=delta`). The snapshot is the single largest part of a
/// streaming frame — it repeats the tail of the answer on every token (see
/// `content_delta_accumulated_overhead` in `http::perf`) — and the client
/// already holds the text, so shipping it is pure duplication. Non-delta
/// activities pass through untouched, and clients that did not ask never see a
/// marked frame.
fn strip_accumulated(event: &mut shared::activity::AgentActivityEvent) {
    use shared::activity::AgentActivity;
    match &mut event.activity {
        AgentActivity::ContentDelta {
            accumulated,
            accumulated_truncated,
            delta_only,
            ..
        }
        | AgentActivity::ReasoningDelta {
            accumulated,
            accumulated_truncated,
            delta_only,
            ..
        } => {
            accumulated.clear();
            *accumulated_truncated = false;
            *delta_only = true;
        }
        _ => {}
    }
}

/// The transport sink's core: hand each built frame to the channel with
/// park-on-full semantics. A full ring parks the frame FIFO (flushed by later
/// sends), never drops it — a dropped content_delta is a permanent hole in the
/// live text (past the accumulated-window the client stitches deltas and can
/// never reconstruct skipped frames), so the old drop-silently behavior read
/// as the answer "just stopping" mid-sentence. A closed channel (client gone)
/// clears the backlog — buffering for a dead connection would only leak for
/// the run's length. `try_send` stays sync and non-blocking, correct for the
/// `Fn` sink: the model is never stalled on the transport.
fn parking_sink<T, F>(
    tx: tokio::sync::mpsc::Sender<T>,
    parked: Backlog<T>,
    build: F,
) -> impl Fn(shared::activity::AgentActivityEvent) + Send + Sync
where
    T: Send + 'static,
    // Takes the event BY VALUE: the sink owns it, so a build closure that
    // reshapes a frame (delta-only mode blanking the `accumulated` snapshot)
    // can do it in place instead of cloning a kilobyte per frame.
    F: Fn(shared::activity::AgentActivityEvent) -> T + Send + Sync + 'static,
{
    move |event| {
        let frame = build(event);
        let mut queue = parked.lock().expect("activity sink backlog");
        queue.push_back(frame);
        while let Some(frame) = queue.pop_front() {
            match tx.try_send(frame) {
                Ok(()) => {}
                Err(tokio::sync::mpsc::error::TrySendError::Full(frame)) => {
                    queue.push_front(frame);
                    break;
                }
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                    queue.clear();
                    break;
                }
            }
        }
    }
}

/// Parked frames awaiting transport capacity. Shared between the sink (which
/// parks) and the run's terminal task (which guarantees the final flush).
type Backlog<T> = Arc<std::sync::Mutex<VecDeque<T>>>;

/// How long the terminal flush waits for a slow client before abandoning the
/// remainder. A live client draining loopback catches up in milliseconds; a
/// client that is connected but never reading (the hidden-desktop shape this
/// bound exists for) never will, and without the bound the flush task parks
/// for the life of the process — a task and backlog leak per stalled stream.
const FLUSH_BACKLOG_GRACE: std::time::Duration = std::time::Duration::from_secs(30);

/// Terminal-path flush: await capacity instead of best-effort try_send, so
/// every parked frame reaches a still-connected client even when the stream
/// ended while the backlog held frames. A disconnected client resolves send
/// with Err and the remainder is dropped. A client that is connected but
/// stops reading entirely only gets [`FLUSH_BACKLOG_GRACE`] — past it the
/// remainder is dropped (the frames are live-render material for a client
/// that is no longer rendering; the terminal summary's own delivery is
/// best-effort try_send, unchanged).
async fn flush_backlog<T: Send + 'static>(parked: &Backlog<T>, tx: &tokio::sync::mpsc::Sender<T>) {
    flush_backlog_with_grace(parked, tx, FLUSH_BACKLOG_GRACE).await;
}

/// The flush with a caller-chosen grace — the production bound above, a few
/// hundred milliseconds in tests.
async fn flush_backlog_with_grace<T: Send + 'static>(
    parked: &Backlog<T>,
    tx: &tokio::sync::mpsc::Sender<T>,
    grace: std::time::Duration,
) {
    let deadline = tokio::time::Instant::now() + grace;
    loop {
        let frame = parked.lock().expect("activity sink backlog").pop_front();
        let Some(frame) = frame else { break };
        // Cancelling a timed-out send drops that one frame with the future —
        // correct here, the abandonment path below drops the rest anyway.
        match tokio::time::timeout_at(deadline, tx.send(frame)).await {
            Ok(Ok(())) => {}
            Ok(Err(_gone)) => {
                parked.lock().expect("activity sink backlog").clear();
                break;
            }
            Err(_elapsed) => {
                let dropped = 1 + parked.lock().expect("activity sink backlog").len();
                parked.lock().expect("activity sink backlog").clear();
                tracing::warn!(
                    dropped,
                    grace_secs = grace.as_secs(),
                    "SSE terminal flush abandoned — the client is connected but \
                     not reading; dropping its parked frames"
                );
                break;
            }
        }
    }
}

/// The per-run SSE transport ring for `/stream`. Sized far above a worst-case
/// token burst so the emitter's `try_send` lands in the common path; overflow
/// parks in the sink's FIFO backlog instead of dropping (see the bridge below).
const STREAM_SSE_CHANNEL_CAPACITY: usize = 2048;

/// no longer forwarded — cancellation is a separate explicit `oxloop/cancel`.
/// The `?delta_mode=` window on the send stream. `accumulated` is the default
/// (the historical frame shape, and what every client that does not opt in
/// receives); `delta` asks the gateway to blank the recovery snapshot on every
/// transient delta so the client appends `delta` itself — the same stream
/// minus the redundant ~1 KiB tail on each frame (measured in `http::perf`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum DeltaMode {
    #[default]
    Accumulated,
    Delta,
}

#[derive(Debug, Default, serde::Deserialize)]
pub(super) struct StreamQuery {
    delta_mode: Option<String>,
}

impl StreamQuery {
    pub(super) fn delta_mode(&self) -> DeltaMode {
        match self.delta_mode.as_deref() {
            Some("delta") => DeltaMode::Delta,
            _ => DeltaMode::Accumulated,
        }
    }
}

pub(super) async fn stream_message(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Query(query): Query<StreamQuery>,
    Json(req): Json<SendMessageRequest>,
) -> Response {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use std::convert::Infallible;
    let delta_mode = query.delta_mode();

    let mut message = req.message.trim().to_string();
    // Owned: the streaming run is a spawned task, so the borrow can't reach
    // it — and a partial move of `req` (attachments consume it below) would
    // otherwise strand the value.
    let origin: Option<String> = req.origin.clone();
    // Read before any partial move of `req` (attachments consume it below).
    let mut channel = request_channel(&req).unwrap_or_else(|| "api".to_string());
    // Set when a forwarded command's turn is the loop's own directive: the
    // operator's own words, persisted at whichever point accepts this send.
    let mut pending_operator_message: Option<String> = None;
    let attachment_uploads = if req.attachments.is_empty() {
        req.attachment_paths
            .iter()
            .map(|path| AttachmentUpload {
                path: path.clone(),
                text_excerpt: None,
            })
            .collect::<Vec<_>>()
    } else {
        req.attachments
    };
    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let workspace = state.workspace_for_session(&session_id).await;
    // Ingested before slash dispatch for the same reason as the REST path:
    // a `Handled` command must still see the message's attachments (the
    // `/goal` document bridge), not drop them on its early return.
    let attachments = match ingest_attachment_uploads(&workspace, &attachment_uploads) {
        Ok(attachments) => attachments,
        Err(error) => return json_error_message(error),
    };
    // Slash commands never burn a model turn. For the streaming surface an
    // ordinary answer is synthesized as one `content_delta` activity (so the
    // client renders it like a chat reply) followed by the terminal `summary`
    // event — the same shape a real run ends with. `/skill <name> [args]`
    // rewrites the message instead and falls through to a real streamed run.
    // A command whose own rows land during dispatch needs its operator line on
    // disk first (see `persists_operator_row_first`).
    let operator_row_first = state.persists_operator_row_first(&message);
    if operator_row_first {
        state.persist_slash_command(&session_id, &message).await;
    }
    if let Some((command_response, receipt)) = match state
        .try_slash_command(&session_id, &message, &attachments)
        .await
    {
        Ok(SlashOutcome::Handled { response, receipt }) => {
            // Chat clients render history from the store, so an ordinary
            // answer is recorded as its assistant row. A command that wrote
            // its own receipt, and a goal set whose effect IS the
            // acknowledgment, record nothing here.
            if !operator_row_first {
                state.persist_slash_command(&session_id, &message).await;
            }
            if receipt == runtime::SlashReceipt::Chat {
                state.persist_slash_reply(&session_id, &response).await;
            }
            Some((response, receipt))
        }
        Ok(SlashOutcome::Forward {
            message: forwarded,
            channel: forwarded_channel,
            operator_message,
        }) => {
            message = forwarded;
            if let Some(forwarded_channel) = forwarded_channel {
                channel = forwarded_channel;
            }
            if let Some(operator_message) = operator_message {
                pending_operator_message = Some(operator_message);
            }
            None
        }
        Ok(SlashOutcome::NotACommand) => None,
        Err(error) => return json_error_message(error),
    } {
        use axum::response::sse::{Event, KeepAlive, Sse};
        use std::convert::Infallible;
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(128);
        // A silent command (a goal set) has no chat voice at all: no delta and
        // an empty terminal, so nothing lands in the transcript as a bubble.
        // Its effect and the loop's own iteration mark are the acknowledgment.
        let chat_text = match receipt {
            runtime::SlashReceipt::Silent => String::new(),
            _ => command_response,
        };
        if !chat_text.is_empty() {
            let activity_event = shared::activity::AgentActivityEvent {
                transcript_attempt: None,
                schema_version: shared::activity::AGENT_ACTIVITY_SCHEMA_VERSION,
                sequence: 0,
                session_id: session_id.as_str().into(),
                run_id: "slash".into(),
                parent_session_id: None,
                swarm: None,
                timestamp: chrono::Utc::now(),
                activity: shared::activity::AgentActivity::ContentDelta {
                    delta: chat_text.clone(),
                    accumulated: chat_text.clone(),
                    accumulated_truncated: false,
                    delta_only: false,
                },
                durable: false,
            };
            let _ = tx
                .send(Ok(Event::default().event("content_delta").data(
                    serde_json::to_string(&activity_event).unwrap_or_else(|_| "{}".to_string()),
                )))
                .await;
        }
        // The terminal activity a real run ends with. Clients finalize the
        // stream on `run_completed` (the trailing `summary` event only
        // enriches attribution) — without it every composer slash command
        // ended in the desktop's "connection dropped" error card: the SSE
        // closed with the client still in a live status, which the
        // drop-detection path correctly flagged.
        let completed_event = shared::activity::AgentActivityEvent {
            transcript_attempt: None,
            schema_version: shared::activity::AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 1,
            session_id: session_id.as_str().into(),
            run_id: "slash".into(),
            parent_session_id: None,
            swarm: None,
            timestamp: chrono::Utc::now(),
            activity: shared::activity::AgentActivity::RunCompleted {
                status: "completed".into(),
                content: chat_text,
                reasoning: None,
                error: None,
            },
            durable: false,
        };
        let _ = tx
            .send(Ok(Event::default().event("run_completed").data(
                serde_json::to_string(&completed_event).unwrap_or_else(|_| "{}".to_string()),
            )))
            .await;
        let _ = tx
            .send(Ok(Event::default().event("summary").data(
                serde_json::to_string(&StreamSummaryPayload {
                    agent: None,
                    tokens_used: None,
                    routed: None,
                    files_changed: None,
                    history_messages: None,
                    commits: None,
                    budget_unverified_suites: None,
                })
                .unwrap_or_else(|_| "{}".to_string()),
            )))
            .await;
        drop(tx);
        let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
        return Sse::new(stream)
            .keep_alive(KeepAlive::default())
            .into_response();
    }
    if message.is_empty() && attachments.is_empty() {
        return json_value(serde_json::json!({ "error": "Message or attachments are required" }));
    }
    // Queue-without-running (the overnight contract): seeds the inbox and
    // arms the waiter — which waits out any active run, then drains serially
    // (an idle session drains immediately) — so a batch of tasks acks
    // instantly instead of awaiting each run inline or 409ing behind one.
    if req.enqueue_only {
        if req.delivery.as_deref() != Some("followup") {
            return json_error(
                StatusCode::BAD_REQUEST,
                "enqueue_only requires delivery: \"followup\" — the task is queued for later, never run inline.",
            );
        }
        if !attachments.is_empty() {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Followup (delivery: \"followup\") is text-only — attachments are not supported.",
            );
        }
        if let Err(error) = state
            .runtime
            .sessions()
            .add_inbox_item_with_channel(
                &session_id,
                &message,
                Some("followup"),
                Some(channel.clone()),
            )
            .await
        {
            return json_error_message(error);
        }
        persist_forwarded_operator_message(&state, &session_id, &mut pending_operator_message)
            .await;
        // One waiter per queued message is fine: waiters claim items
        // (mark processed) before running them, so concurrent waiters
        // cannot double-execute, and a waiter that finds nothing exits.
        spawn_followup_waiter(state.clone(), session_id.clone());
        return json_value(serde_json::json!({
            "session_id": session_id,
            "agent": serde_json::Value::Null,
            "content": serde_json::Value::Null,
            "tokens_used": serde_json::Value::Null,
            "queued": true,
            "delivery": "followup",
        }));
    }
    // One active run per session. Across a desktop reload or two clients this
    // prevents a second run from clobbering the in-process loop's single
    // per-session slot. Mirrors the swarm/router 409 guards. Two registries
    // must agree before a duplicate slips through: the pool's per-agent map
    // (loop-lifecycle view) and the supervisor registry (dispatch-lifecycle
    // view — its ticket exists from the moment dispatch starts, before the
    // loop's own entry does). `delivery:
    // "inject"` is mid-run steering: the
    // message is appended to the transcript for the active run's next
    // iteration boundary, and the stream answers with a single terminal
    // summary event so SSE clients never hang.
    if state.has_active_run(&session_id).await
        || state
            .runtime
            .runs()
            .session_has_active_run(&session_id)
            .await
    {
        if req.delivery.as_deref() == Some("inject") {
            if !attachments.is_empty() {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "Mid-run steering (delivery: \"inject\") is text-only — attachments are not supported.",
                );
            }
            state
                .runtime
                .sessions()
                .append_message(&session_id, shared::types::Message::user(&message))
                .await;
            // The runner never re-reads the transcript mid-run, so an
            // appended row alone strands the steered question unanswered
            // once the turn finalizes. Arm the followup machinery with the
            // inject marked as its source: the live run claims it at its
            // next iteration boundary (the same mark-Processed claim the
            // waiter uses, so exactly one path can run an item) and
            // delivers it as a user turn ahead of queued followups —
            // "steer" = next-step, the same semantics the desktop
            // composer's steered turn has.
            let _ = state
                .runtime
                .sessions()
                .add_inbox_item_with_channel(
                    &session_id,
                    &message,
                    Some("inject"),
                    Some(channel.clone()),
                )
                .await;
            // Same steering × swarm join as the REST path: the note lands on
            // the live wave board when one is in flight, each landing emitting
            // a `swarm.wave_note` event. The SSE summary payload keeps its
            // shape (agent/tokens_used/routed); the note's landing is
            // observable on the board itself and in the wave-note events.
            let landings = state
                .runtime
                .generation()
                .swarm
                .post_operator_wave_note(&session_id, &message)
                .await;
            super::swarm_routes::emit_wave_note_events(&state, &session_id, &landings);
            persist_forwarded_operator_message(&state, &session_id, &mut pending_operator_message)
                .await;
            spawn_followup_waiter(state.clone(), session_id.clone());
            let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(8);
            let summary = Event::default().event("summary").data(
                serde_json::to_string(&StreamSummaryPayload {
                    agent: None,
                    tokens_used: None,
                    routed: None,
                    files_changed: None,
                    history_messages: None,
                    commits: None,
                    budget_unverified_suites: None,
                })
                .unwrap_or_else(|_| "{}".to_string()),
            );
            let _ = tx.try_send(Ok(summary));
            drop(tx);
            let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
            return Sse::new(stream)
                .keep_alive(KeepAlive::default())
                .into_response();
        }
        return json_error(
            StatusCode::CONFLICT,
            "A run is already active on this session. Stop it or wait for it to finish before sending another message.",
        );
    }
    let edit_message_index = req.edit_message_index;
    if let Some(message_index) = edit_message_index {
        if let Err(error) = state
            .runtime
            .sessions()
            .truncate_messages_from_index(&session_id, message_index)
            .await
        {
            return json_error_message(error);
        }
    }

    // `/auto-pick-model-for-turn` consumption (the streaming twin of the
    // REST path above): an armed session routes this one message through
    // the Brain Router (decision + pin); the decision + pin facts ride the
    // terminal `summary` event so clients can render the pick.
    let mut requested_agent = req.agent.clone();
    let mut routed = None;
    match runtime::router::take_routed_turn(
        &state.runtime,
        &session_id,
        &message,
        req.agent.as_deref(),
    )
    .await
    {
        Ok(Some(turn)) => {
            requested_agent = Some(turn.decision.chosen_agent.clone());
            routed = Some(serde_json::json!({
                "chosen_agent": turn.decision.chosen_agent,
                "strategy": turn.decision.strategy,
                "confidence": turn.decision.confidence,
                "rationale": turn.decision.rationale,
                "previous_agent": turn.previous_agent,
                "pinned": true,
            }));
        }
        Ok(None) => {}
        Err(error) => return json_error(StatusCode::CONFLICT, error.to_string()),
    }

    let user_id = req
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string);

    persist_forwarded_operator_message(&state, &session_id, &mut pending_operator_message).await;

    // Bridge: the activity sink forwards each typed AgentActivityEvent into the
    // SSE channel. The event name is the activity variant's snake_case tag; the
    // data is the full serialized event (including sequence, session/run ids,
    // swarm context, and the variant payload). The channel is sized above a
    // worst-case token burst so the model never backpressures; when the
    // transport still falls behind (a busy webview applies TCP backpressure),
    // frames PARK in a FIFO backlog and flush on the next successful send —
    // a dropped content_delta is a permanent hole in the live text (past the
    // accumulated-window the client stitches deltas and can never reconstruct
    // skipped frames), so the old drop-silently behavior read as the answer
    // "just stopping" mid-sentence. A closed channel (client gone) drops the
    // backlog — stalling a dead connection would leak for the run's length.
    let (tx, rx) =
        tokio::sync::mpsc::channel::<Result<Event, Infallible>>(STREAM_SSE_CHANNEL_CAPACITY);
    let tx_clone = tx.clone();
    let backlog: Backlog<Result<Event, Infallible>> = Arc::default();
    let parked_for_task = backlog.clone();
    let activity_sink = activity_event_sink(tx, backlog, delta_mode == DeltaMode::Delta);

    // Spawn the streaming run. The agent forwards activity events to
    // `activity_sink`, which pushes SSE events onto `tx`. On completion the
    // final result (agent name, token count) is emitted as a separate
    // `summary` event, then the channel closes so the SSE stream ends cleanly.
    let state_clone = state.clone();
    let session_id_for_run = session_id.clone();
    tokio::spawn(async move {
        let result = state_clone
            .process_message_streaming(
                session_id_for_run.clone(),
                &message,
                &attachments,
                &channel,
                user_id.as_deref(),
                requested_agent.as_deref(),
                activity_sink,
                origin.as_deref(),
            )
            .await;
        match result {
            Ok((agent_name, response)) => {
                // Terminal flush: the backlog only drains opportunistically
                // on later sink sends, and the run just ended — without this
                // await-capacity drain the tail deltas would strand in the
                // backlog (the summary could also overtake them).
                flush_backlog(&parked_for_task, &tx_clone).await;
                // The drift vector is transcript depth, so the
                // terminal summary carries the session's persisted message
                // count — one cheap count query, letting the client nudge a
                // 100+-message thread toward a fresh one instead of leaving
                // the operator to discover the drift by accident.
                let history_messages = state_clone
                    .runtime
                    .sessions()
                    .message_summary(&session_id_for_run)
                    .await
                    .message_count;
                let summary = Event::default().event("summary").data(
                    serde_json::to_string(&StreamSummaryPayload {
                        agent: agent_name.as_deref(),
                        tokens_used: response.tokens_used,
                        routed,
                        files_changed: response.files_changed.clone(),
                        history_messages: Some(history_messages),
                        commits: response.commits.clone(),
                        budget_unverified_suites: response.budget_unverified_suites.clone(),
                    })
                    .unwrap_or_else(|_| "{}".to_string()),
                );
                // A failed try_send means the client never saw the terminal
                // event (a clean SSE EOF reads as "connection dropped" in the
                // desktop). The run itself finished, so this is diagnosable
                // noise rather than a lost run — but log it so the gateway
                // record shows why the client missed the completion.
                if let Err(send_error) = tx_clone.try_send(Ok(summary)) {
                    warn!(
                        session_id = %session_id_for_run,
                        reason = match &send_error {
                            tokio::sync::mpsc::error::TrySendError::Closed(_) => "client disconnected",
                            tokio::sync::mpsc::error::TrySendError::Full(_) => "sse channel full (client too slow)",
                        },
                        "streaming run finished but its terminal summary was not delivered"
                    );
                }
            }
            Err(error) => {
                flush_backlog(&parked_for_task, &tx_clone).await;
                let category = error.category();
                // The SSE error event below is best-effort: if the client is
                // already gone it is silently dropped and the failure would
                // otherwise leave no trace anywhere (no run row exists for
                // pre-registration failures such as agent-resolution errors).
                // Record it in the gateway log so the desktop's persisted
                // stderr capture can explain the failure after the fact.
                tracing::error!(
                    session_id = %session_id_for_run,
                    category,
                    error = %error,
                    "streaming run failed"
                );
                let err_event = Event::default().event("error").data(
                    serde_json::to_string(&serde_json::json!({
                        "message": error.to_string(),
                        "category": category,
                    }))
                    .unwrap_or_else(|_| "{}".to_string()),
                );
                if let Err(send_error) = tx_clone.try_send(Ok(err_event)) {
                    warn!(
                        session_id = %session_id_for_run,
                        reason = match &send_error {
                            tokio::sync::mpsc::error::TrySendError::Closed(_) => "client disconnected",
                            tokio::sync::mpsc::error::TrySendError::Full(_) => "sse channel full (client too slow)",
                        },
                        "streaming run failed and its error event was not delivered"
                    );
                }
            }
        }
        // Drop tx so the SSE receiver stream ends after the terminal event.
        drop(tx_clone);
    });

    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::activity::{AgentActivity, AgentActivityEvent};

    /// The retry backoff: exponential in the attempts already spent, so a
    /// provider that is still failing is not re-dialed at the same cadence
    /// forever, and capped so a long outage cannot push the next try past the
    /// point where parking the item is the honest answer.
    #[test]
    fn inbox_retry_backoff_doubles_from_the_base_and_caps() {
        assert_eq!(inbox_retry_backoff(0, 30), chrono::Duration::seconds(30));
        assert_eq!(inbox_retry_backoff(1, 30), chrono::Duration::seconds(30));
        assert_eq!(inbox_retry_backoff(2, 30), chrono::Duration::seconds(60));
        assert_eq!(inbox_retry_backoff(3, 30), chrono::Duration::seconds(120));
        // The cap binds long before the exponent would overflow.
        assert_eq!(
            inbox_retry_backoff(20, 30),
            chrono::Duration::seconds(INBOX_RETRY_BACKOFF_CAP_SECONDS as i64)
        );
        assert_eq!(
            inbox_retry_backoff(5, 3600),
            chrono::Duration::seconds(INBOX_RETRY_BACKOFF_CAP_SECONDS as i64)
        );
    }

    /// At most one waiter per session: the sweep calls the spawn path on every
    /// tick, and a second live waiter would only block on the session lock.
    #[test]
    fn a_waiter_slot_is_claimed_once_and_released_on_drop() {
        let session = "waiter-slot-session";
        assert!(claim_waiter_slot(session));
        assert!(
            !claim_waiter_slot(session),
            "a live waiter is not duplicated"
        );
        drop(WaiterSlot(session.to_string()));
        assert!(claim_waiter_slot(session), "the slot frees with the waiter");
        drop(WaiterSlot(session.to_string()));
    }

    /// `?delta_mode=` (perf plan W2.6): the frames this client receives carry
    /// no `accumulated` recovery snapshot, so the stream stops repeating a
    /// kilobyte of already-delivered text on every token. The marker is what
    /// tells the client to append `delta`; clients that never ask keep the
    /// historical frame, byte for byte.
    #[test]
    fn delta_mode_blanks_the_snapshot_and_marks_the_frame() {
        let mut event = AgentActivityEvent {
            transcript_attempt: None,
            schema_version: shared::activity::AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 3,
            session_id: "s1".into(),
            run_id: "r1".into(),
            parent_session_id: None,
            swarm: None,
            timestamp: chrono::Utc::now(),
            activity: AgentActivity::ContentDelta {
                delta: "world".to_string(),
                accumulated: "hello world".to_string(),
                accumulated_truncated: false,
                delta_only: false,
            },
            durable: false,
        };
        // The historical frame carries the snapshot and no marker.
        let full = serde_json::to_string(&event).unwrap();
        assert!(full.contains("\"accumulated\":\"hello world\""));
        assert!(!full.contains("delta_only"));

        strip_accumulated(&mut event);
        let shaped = serde_json::to_string(&event).unwrap();
        assert!(shaped.contains("\"accumulated\":\"\""), "{shaped}");
        assert!(shaped.contains("\"delta_only\":true"), "{shaped}");
        assert!(!shaped.contains("hello world"), "{shaped}");
        // Same delta, same envelope: the client appends what it gets.
        assert!(shaped.contains("\"delta\":\"world\""));

        // A non-delta activity passes through untouched.
        event.activity = AgentActivity::RunCompleted {
            status: "completed".into(),
            content: "done".into(),
            reasoning: None,
            error: None,
        };
        strip_accumulated(&mut event);
        assert!(matches!(event.activity, AgentActivity::RunCompleted { .. }));
    }

    /// The query surface: unknown or absent values keep the accumulated
    /// frames, so only an explicit `delta` opt-in changes the wire.
    #[test]
    fn stream_query_opts_into_delta_frames_explicitly() {
        assert_eq!(StreamQuery::default().delta_mode(), DeltaMode::Accumulated);
        for value in ["accumulated", "", "delta-ish", "DELTA"] {
            let query = StreamQuery {
                delta_mode: Some(value.to_string()),
            };
            assert_eq!(
                query.delta_mode(),
                DeltaMode::Accumulated,
                "value {value:?} must not change the frame shape"
            );
        }
        let query = StreamQuery {
            delta_mode: Some("delta".to_string()),
        };
        assert_eq!(query.delta_mode(), DeltaMode::Delta);
    }

    fn delta_event(session: &str, delta: &str) -> AgentActivityEvent {
        AgentActivityEvent {
            transcript_attempt: None,
            schema_version: shared::activity::AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 0,
            session_id: session.into(),
            run_id: "run-test".into(),
            parent_session_id: None,
            swarm: None,
            timestamp: chrono::Utc::now(),
            activity: AgentActivity::ContentDelta {
                delta: delta.to_string(),
                accumulated: String::new(),
                accumulated_truncated: true,
                delta_only: false,
            },
            durable: false,
        }
    }

    /// The sink must never drop frames under transport backpressure. The old
    /// behavior (`try_send` + silent drop on a full 128-slot ring) lost token
    /// deltas whenever the client lagged — past the accumulated-window the
    /// desktop stitches deltas, so every lost frame was a permanent hole and
    /// the live text read as "just stopping" mid-sentence. Parked frames stay
    /// in FIFO order and reach the client once capacity frees.
    #[tokio::test]
    async fn sink_parks_instead_of_dropping_under_backpressure() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(4);
        let backlog: Backlog<String> = Arc::default();
        let parked_for_flush = backlog.clone();
        let sink = parking_sink(tx.clone(), backlog, |event| match event.activity {
            AgentActivity::ContentDelta { delta, .. } => delta,
            _ => String::new(),
        });

        // Flood far past the ring's capacity with no reader draining — the
        // mid-run regime (a busy webview applies TCP backpressure).
        const FLOOD: usize = 500;
        for i in 0..FLOOD {
            sink(delta_event("s1", &format!("d{i} ")));
        }

        // End of stream: the terminal task flushes the backlog while the
        // client drains concurrently, then the channel closes.
        let drain = tokio::spawn(async move {
            let mut delivered = Vec::new();
            while let Some(delta) = rx.recv().await {
                delivered.push(delta);
            }
            delivered
        });
        flush_backlog(&parked_for_flush, &tx).await;
        // The sink owns a Sender clone — drop it too, or the channel never
        // closes and the drain loop never observes EOF.
        drop(sink);
        drop(tx);

        let delivered = drain.await.unwrap();
        assert_eq!(delivered.len(), FLOOD, "no frame may be lost");
        for (i, delta) in delivered.iter().enumerate() {
            assert_eq!(delta, &format!("d{i} "), "FIFO order must hold at {i}");
        }
    }

    /// A gone client (closed channel) must not grow the backlog for the rest
    /// of the run: the sink clears it and keeps accepting calls, and the
    /// terminal flush drains instantly.
    #[tokio::test]
    async fn sink_stops_buffering_when_the_client_is_gone() {
        // Capacity 2 so a connected client parks frames past the channel;
        // the frames parked BEFORE the disconnect must be dropped by the
        // Closed branch on the next sink call — buffering for a dead
        // connection would only leak for the rest of the run.
        let (tx, rx) = tokio::sync::mpsc::channel::<String>(2);
        let backlog: Backlog<String> = Arc::default();
        let parked_for_flush = backlog.clone();
        let sink = parking_sink(tx.clone(), backlog, |event| match event.activity {
            AgentActivity::ContentDelta { delta, .. } => delta,
            _ => String::new(),
        });

        // Two frames fill the channel; frames 3-4 park in the backlog.
        for i in 0..4 {
            sink(delta_event("s1", &format!("d{i}")));
        }
        assert_eq!(
            parked_for_flush.lock().unwrap().len(),
            2,
            "capacity 2 + 4 frames parks 2"
        );

        // Client disconnects with frames still parked.
        drop(rx);

        // The next sink call hits Closed and clears the backlog — the two
        // parked frames and the new one are dropped, not buffered forever.
        sink(delta_event("s1", "after-close"));
        assert!(
            parked_for_flush.lock().unwrap().is_empty(),
            "a gone client's parked backlog must be cleared on the next frame"
        );
        flush_backlog(&parked_for_flush, &tx).await;
        assert!(parked_for_flush.lock().unwrap().is_empty());
    }

    /// A client that is connected but never reading (the hidden desktop)
    /// gets the flush's grace and no more: the flush returns, drops the
    /// remainder, and leaves nothing parked. Without the bound this test
    /// hangs forever.
    #[tokio::test]
    async fn flush_abandons_a_stalled_client_after_the_grace() {
        let (tx, rx) = tokio::sync::mpsc::channel::<String>(1);
        let backlog: Backlog<String> = Arc::default();
        for frame in ["f1", "f2", "f3"] {
            backlog.lock().unwrap().push_back(frame.to_string());
        }
        // Fill the ring so the very first flush send has no capacity, and
        // keep the receiver alive without ever draining it.
        tx.send("ring".to_string()).await.unwrap();
        let _stalled = rx;

        let started = std::time::Instant::now();
        flush_backlog_with_grace(&backlog, &tx, std::time::Duration::from_millis(100)).await;
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "the flush must abandon a stalled client, not park on it"
        );
        assert!(
            backlog.lock().unwrap().is_empty(),
            "the abandoned remainder must be dropped, not parked"
        );
    }

    fn run_record(
        run_id: &str,
        status: &str,
        finished_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> runtime::memory::AgentRunRecord {
        runtime::memory::AgentRunRecord {
            final_message_id: None,
            run_id: run_id.to_string(),
            session_id: "s1".to_string(),
            channel: "api".to_string(),
            user_id: None,
            model: "e2e".to_string(),
            thread_id: "s1".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: status.to_string(),
            started_at: chrono::Utc::now(),
            finished_at,
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            harness_snapshot_id: None,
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
            thinking_style: None,
            reasoning_effort: None,
        }
    }

    /// P14: the failed `/message` response cites the just-failed run — but
    /// only a fresh terminal failure. A completed, still-running, or stale
    /// newest row stays unattributed rather than naming an unrelated run.
    #[test]
    fn failed_message_context_cites_only_a_fresh_failure() {
        let now = chrono::Utc::now();
        let fresh = now - chrono::Duration::seconds(2);
        let stale = now - chrono::Duration::seconds(600);

        assert_eq!(
            recent_failed_run(&[run_record("r1", "llm_error", Some(fresh))]),
            Some(("r1".to_string(), "llm_error".to_string()))
        );
        assert_eq!(
            recent_failed_run(&[run_record("r2", "cancelled", Some(fresh))]),
            Some(("r2".to_string(), "cancelled".to_string()))
        );
        assert_eq!(
            recent_failed_run(&[run_record("r3", "completed", Some(fresh))]),
            None
        );
        assert_eq!(
            recent_failed_run(&[run_record("r4", "running", None)]),
            None
        );
        assert_eq!(
            recent_failed_run(&[run_record("r5", "llm_error", Some(stale))]),
            None
        );
        assert_eq!(recent_failed_run(&[]), None);
    }
}
