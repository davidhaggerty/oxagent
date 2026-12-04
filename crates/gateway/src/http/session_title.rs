//! Automatic session title generation from the first user/assistant exchange.
//!
//! Sessions created from the desktop "New Thread" button start with a
//! placeholder title. After the model produces its first response we ask the
//! same model for a concise 2-3 word title and persist it in session metadata.
//!
//! Auto titles also REFRESH as the conversation moves on: a
//! title generated from the first exchange froze the session at its first
//! task — three cycles of later work rendered under a heading that described
//! none of it. The refresh is stamped so it can never fight the operator:
//! generated titles carry `oxagent.title_auto`, the operator's rename (either
//! surface) clears it, and regeneration waits for the transcript to grow
//! [`TITLE_REFRESH_MIN_GROWTH`] messages past the last generation.
//!
//! Naming a thread is reconciled, not left to the triggers. Three of them offer
//! a generation — the send paths when a run returns, the run-terminal watcher,
//! and [`is_early_title_signal`] for a run's first tool call — and each is an
//! event with no retry behind it, so a thread whose one generation failed, or
//! whose trigger never fired, kept its placeholder for as long as nobody sent on
//! it again. [`spawn_title_sweep`] is the guarantee instead: on a tick it
//! re-asks for every placeholder thread whose transcript already holds an
//! exchange, which is also what names a long single-turn run while its work is
//! still on screen.

use runtime::agent::AgentPool;
use runtime::llm_providers::{ChatMessage, LLMProvider};
use shared::activity::AgentActivity;
use std::sync::Arc;

/// Titles that should be replaced once a real conversation exists. The
/// desktop's placeholder is timestamped — `freshThreadTitle` mints
/// `New Thread · HH:MM` so a fresh rail never shows N identical rows — so
/// matching also accepts the `New Thread` prefix, mirroring the desktop title
/// poll's own `startsWith("New Thread")` placeholder test.
const PLACEHOLDER_TITLES: &[&str] = &["New Thread", "New chat", "Untitled"];

/// Maximum length for a generated title before truncation.
const MAX_TITLE_CHARS: usize = 48;

/// Minimum message growth past the last generation before a refresh fires.
const TITLE_REFRESH_MIN_GROWTH: usize = 12;

/// How long the reconciliation sweep waits between passes. The trigger paths
/// name a thread as soon as they see it; this is the backstop that depends on
/// no event at all, so a thread whose generation never landed is picked up
/// within a pass instead of wearing its placeholder for the whole thread's
/// life.
const TITLE_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// How long the sweep waits before offering one session again. A failing
/// provider must not become a retry storm, but a failed attempt is never
/// abandoned either — without this the only retry is another operator send.
const TITLE_SWEEP_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(300);

/// Most sessions one pass offers, so a backlog heals over a few passes instead
/// of firing every generation at once on a boot.
const TITLE_SWEEP_BATCH: usize = 4;

/// Most candidates one pass inspects. A pass pays one single-session summary
/// read per candidate it looks at, so this bounds its cost without letting a
/// pathological backlog make it walk the whole table.
const TITLE_SWEEP_SCAN: usize = 32;

/// Startup grace before the first pass, so a boot does not race the runs it is
/// resuming.
const TITLE_SWEEP_STARTUP_DELAY: std::time::Duration = std::time::Duration::from_secs(20);

fn metadata_flag(meta: &shared::types::SessionMetadata, key: &str) -> bool {
    meta.metadata.get(key).and_then(serde_json::Value::as_bool) == Some(true)
}

fn metadata_count(meta: &shared::types::SessionMetadata, key: &str) -> Option<usize> {
    meta.metadata
        .get(key)
        .and_then(serde_json::Value::as_u64)
        .map(|value| value as usize)
}

/// Stamp the auto-title markers after a generated title lands.
pub(super) fn stamp_auto_title(meta: &mut shared::types::SessionMetadata, message_count: usize) {
    meta.metadata.insert(
        shared::types::TITLE_AUTO_KEY.to_string(),
        serde_json::Value::Bool(true),
    );
    meta.metadata.insert(
        shared::types::TITLE_AT_MESSAGES_KEY.to_string(),
        serde_json::Value::from(message_count),
    );
}

/// How long a title-generation provider call may run before the task gives
/// up (cosmetic surface — never on the request path).
pub(super) const TITLE_GENERATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

/// The provider a resolved generation runs on, plus the agent name it
/// resolved to — the breaker key a quota cap defers.
pub(crate) struct TitleProvider {
    pub(crate) agent: String,
    pub(crate) provider: Arc<dyn LLMProvider>,
}

/// Choose the provider a title generation runs on: the session's pinned agent
/// when it still resolves, else the pool default. A stale pin — a deleted
/// profile, a retired local model, a renamed connection — cannot be waited
/// out: the trigger that offered this generation never refires, so the title
/// is written by whatever live provider the pool can offer. `Ok(None)` means
/// no pin and the pool has no default; [`TitleSkip`] is the arm that could
/// not name the thread even after the fallback, for the caller to log.
pub(crate) fn resolve_title_provider(
    agents: &AgentPool,
    selected_agent: Option<&str>,
) -> Result<Option<TitleProvider>, TitleSkip> {
    match agents.resolve_name(selected_agent) {
        Ok(Some(name)) => match agents.provider_for(&name) {
            Ok(provider) => Ok(Some(TitleProvider {
                agent: name,
                provider,
            })),
            Err(error) => match pool_default_provider(agents) {
                Some(resolved) => {
                    tracing::debug!(
                        agent = %name,
                        error = %error,
                        "Title generation: the pinned agent has no provider; naming from the pool default"
                    );
                    Ok(Some(resolved))
                }
                None => Err(TitleSkip::PinWithoutProvider {
                    agent: name,
                    error: error.to_string(),
                }),
            },
        },
        Ok(None) => Ok(None),
        Err(error) => match pool_default_provider(agents) {
            Some(resolved) => {
                tracing::debug!(
                    agent = ?selected_agent,
                    error = %error,
                    "Title generation: the pinned agent no longer resolves; naming from the pool default"
                );
                Ok(Some(resolved))
            }
            None => Err(TitleSkip::UnresolvablePin {
                agent: selected_agent.map(str::to_string),
                error: error.to_string(),
            }),
        },
    }
}

/// The stale-pin recovery: whatever live profile the pool offers by default.
/// `None` when the pool has no default, or the default itself carries no
/// provider — nothing is left to name the thread with.
fn pool_default_provider(agents: &AgentPool) -> Option<TitleProvider> {
    let agent = agents.resolve_name(None).ok()??;
    let provider = agents.provider_for(&agent).ok()?;
    Some(TitleProvider { agent, provider })
}

/// Why a thread cannot be named this pass: the pin is dead AND the pool has
/// no live default to recover with.
#[derive(Debug, PartialEq)]
pub(crate) enum TitleSkip {
    /// The pin resolved to a known agent whose provider is gone.
    PinWithoutProvider { agent: String, error: String },
    /// The pin names nothing the pool knows (a deleted profile, a retired
    /// local model).
    UnresolvablePin {
        agent: Option<String>,
        error: String,
    },
}

/// The log a [`TitleSkip`] owes, at the visibility the arms always had: with
/// no fallback left, these warns are the only signal a stranded thread gives.
fn warn_title_skip(session_id: &shared::types::SessionId, skip: &TitleSkip) {
    match skip {
        TitleSkip::PinWithoutProvider { agent, error } => tracing::warn!(
            session = %session_id,
            agent = %agent,
            error = %error,
            "Title generation skipped: the pinned agent has no provider"
        ),
        TitleSkip::UnresolvablePin { agent, error } => tracing::warn!(
            session = %session_id,
            agent = ?agent,
            error = %error,
            "Title generation skipped: agent resolution failed"
        ),
    }
}

/// Spawn a background title-generation task for `session_id`, resolving the
/// provider from the session's pinned agent (else no-op). The shared body the
/// send-path trigger ([`super::transport_state`]) and the run-terminal
/// watcher (the drain-driven-session path — a goal-drain run never passes
/// through a user send, so without the watcher the thread stays "New Thread"
/// forever) both ride. All gating lives in [`generate_session_title`]:
/// placeholder-only generation, growth-gated refresh, operator-rename
/// protection.
pub(crate) fn spawn_title_generation(
    runtime: &runtime::OxAgentRuntime,
    session_id: shared::types::SessionId,
    selected_agent: Option<String>,
) {
    let runtime = runtime.clone();
    tokio::spawn(async move {
        run_title_generation(&runtime, &session_id, selected_agent.as_deref()).await;
    });
}

/// Run one title generation to completion: resolve the provider, ask it for
/// a name, persist and announce on success. The spawned trigger paths drop
/// the outcome; the sweep reacts to it — a windowed usage cap defers the
/// agent instead of burning a guaranteed 429 on every pass.
pub(crate) async fn run_title_generation(
    runtime: &runtime::OxAgentRuntime,
    session_id: &shared::types::SessionId,
    selected_agent: Option<&str>,
) -> TitleGenerationOutcome {
    let sessions = runtime.sessions().clone();
    let agents = runtime.generation().agents.clone();
    // A stale pin is recovered from, not stranded on: the title is
    // cosmetic, so any live provider can name the thread. The skip warns
    // stay visible because they mean "the pool has nothing at all", which
    // no fallback can repair — the placeholder would otherwise stand
    // until another send or the sweep, with the missing name as the only
    // signal.
    let resolved = match resolve_title_provider(&agents, selected_agent) {
        Ok(Some(resolved)) => resolved,
        Ok(None) => {
            tracing::warn!(session = %session_id, "Title generation skipped: no agent selected and the pool has no default");
            return TitleGenerationOutcome::Unnamed;
        }
        Err(skip) => {
            warn_title_skip(session_id, &skip);
            return TitleGenerationOutcome::Unnamed;
        }
    };

    // Bound the call so a hung provider cannot leak the task forever.
    let result = tokio::time::timeout(
        TITLE_GENERATION_TIMEOUT,
        generate_session_title(&sessions, &resolved.provider, session_id),
    )
    .await;
    match result {
        Ok(Ok(Some(title))) => {
            let message_count = sessions.message_summary(session_id).await.message_count;
            // Re-decide INSIDE the write, not from the read that gated
            // this call: the provider round-trip between them can run to
            // TITLE_GENERATION_TIMEOUT, and an operator rename landing in
            // that window would otherwise be silently overwritten. The
            // closure runs under the same per-session metadata lock the
            // rename takes, so the re-check and the write are one atomic
            // step — a generated title can never clobber a name chosen
            // after generation started.
            let applied = std::sync::atomic::AtomicBool::new(false);
            let update = {
                sessions
                    .update_metadata(session_id, |meta| {
                        applied.store(
                            apply_generated_title(meta, &title, message_count),
                            std::sync::atomic::Ordering::Relaxed,
                        );
                    })
                    .await
            };
            if let Err(error) = update {
                tracing::warn!(session = %session_id, error = %error, "Failed to persist the generated session title");
            } else if !applied.load(std::sync::atomic::Ordering::Relaxed) {
                tracing::info!(
                    session = %session_id,
                    "Discarded generated session title: the thread was renamed while it generated"
                );
            } else {
                tracing::info!(session = %session_id, title = %title, "Generated session title");
                announce_title(runtime, session_id, &title);
                return TitleGenerationOutcome::Landed;
            }
            TitleGenerationOutcome::Unnamed
        }
        Ok(Ok(None)) => TitleGenerationOutcome::Unnamed,
        Ok(Err(error)) => {
            // A windowed usage cap is not an ordinary failure: every retry
            // inside the window is a guaranteed 429, so the agent is
            // deferred for a bounded hold; the breaker — with the verbatim
            // reset note — is what the sweep reads. The placeholder stands,
            // so the thread reads as anonymous until the window passes and
            // the sweep offers again.
            if quota_defer(&error).is_some() {
                let agent = resolved.agent;
                let reset_note = quota_reset_note(&error);
                let minutes = defer_quota(&agent, reset_note.clone(), chrono::Utc::now());
                tracing::info!(
                    session = %session_id,
                    agent = %agent,
                    reset = ?reset_note,
                    minutes,
                    "Title generation deferred: provider usage window active"
                );
                return TitleGenerationOutcome::QuotaCapped;
            }
            tracing::warn!(session = %session_id, error = %error, "Failed to generate session title");
            TitleGenerationOutcome::Failed
        }
        Err(_) => {
            tracing::warn!(
                session = %session_id,
                timeout_secs = TITLE_GENERATION_TIMEOUT.as_secs(),
                "Session title generation timed out; leaving placeholder title"
            );
            TitleGenerationOutcome::Unnamed
        }
    }
}

/// How one title generation ended, in the terms the sweep reacts to: the
/// spawned trigger paths ignore everything but the side effects, and the
/// sweep turns [`TitleGenerationOutcome::QuotaCapped`] into a deferred
/// re-offer instead of a 429 on every pass.
#[derive(Debug)]
pub(crate) enum TitleGenerationOutcome {
    /// A title landed and was announced.
    Landed,
    /// Nothing usable came back, or nothing could run at all — the warns
    /// along the way carry the why.
    Unnamed,
    /// An ordinary provider failure; the next trigger or sweep pass retries.
    Failed,
    /// A windowed usage cap: the provider is done until the reset, and
    /// every retry inside the window is a guaranteed 429. The agent name and
    /// the verbatim reset note live in the breaker, which the sweep reads.
    QuotaCapped,
}

/// How long a quota-capped agent is left alone. Deliberately longer than the
/// llm-providers breaker TTL (10 min) — the point is saving the calls the
/// breaker would re-probe — and bounded by a restart, which re-probes once
/// and converges.
const TITLE_QUOTA_COOLDOWN_SECS: i64 = 900;

/// The window a quota error defers its agent, `None` for every other
/// failure: only a windowed usage cap makes retrying pointless.
fn quota_defer(error: &shared::error::Error) -> Option<chrono::Duration> {
    error
        .is_quota_limit()
        .then(|| chrono::Duration::seconds(TITLE_QUOTA_COOLDOWN_SECS))
}

/// The reset timestamp a quota body names, verbatim and in the provider's
/// own clock — never converted, because the body states no timezone. Same
/// capture rule as llm-providers' Z.AI extractor: stop at a line end or the
/// first closing JSON character, so a timestamp inside the JSON message
/// field does not drag the tail along.
fn quota_reset_note(error: &shared::error::Error) -> Option<String> {
    let msg = match error {
        shared::error::Error::Llm(msg) => msg,
        _ => return None,
    };
    let rest = msg.split("will reset at ").nth(1)?;
    let end = rest.find(['\n', '\r', '"', '}']).unwrap_or(rest.len());
    let ts = rest[..end].trim();
    (!ts.is_empty()).then(|| ts.to_string())
}

/// Agents a windowed usage cap has deferred, keyed by resolved agent name
/// with the instant their hold ends and the verbatim reset note the body
/// carried. Process-global on purpose and safe to be: it only ever shortens
/// a cosmetic background surface's retry schedule, and the send-path trigger
/// and the sweep both consult it, so a cap learned from any trigger protects
/// every later offer.
fn quota_breaker() -> &'static std::sync::Mutex<std::collections::HashMap<String, QuotaHold>> {
    static BREAKER: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, QuotaHold>>,
    > = std::sync::OnceLock::new();
    BREAKER.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// One agent's quota hold: when it ends and what the provider said about the
/// reset (verbatim, provider clock).
#[derive(Clone, Debug)]
struct QuotaHold {
    until: chrono::DateTime<chrono::Utc>,
    reset_note: Option<String>,
}

/// Whether an agent is riding a live quota cap. `None` (no resolved agent)
/// is never capped — there is nothing to have been deferred.
pub(crate) fn quota_capped(agent: Option<&str>, now: chrono::DateTime<chrono::Utc>) -> bool {
    let Some(agent) = agent else {
        return false;
    };
    let breaker = quota_breaker()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    breaker.get(agent).is_some_and(|hold| hold.until > now)
}

/// Record a quota hold and return the number of minutes it covers.
fn defer_quota(agent: &str, reset_note: Option<String>, now: chrono::DateTime<chrono::Utc>) -> i64 {
    let hold = QuotaHold {
        until: now + chrono::Duration::seconds(TITLE_QUOTA_COOLDOWN_SECS),
        reset_note,
    };
    let mut breaker = quota_breaker()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    breaker.insert(agent.to_string(), hold);
    TITLE_QUOTA_COOLDOWN_SECS / 60
}

/// The live caps at `now`, sorted by agent — what the sweep's summary line
/// names, so the operator sees exactly who is holding and until when.
fn active_quota_caps(now: chrono::DateTime<chrono::Utc>) -> Vec<(String, Option<String>)> {
    let breaker = quota_breaker()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut caps: Vec<(String, Option<String>)> = breaker
        .iter()
        .filter(|(_, hold)| hold.until > now)
        .map(|(agent, hold)| (agent.clone(), hold.reset_note.clone()))
        .collect();
    caps.sort();
    caps
}

/// Reconcile placeholder titles on a slow tick.
///
/// Every trigger in this module is an event with no retry behind it: the send
/// path offers a title only when a run returns `Ok`, the terminal watcher only
/// for a session that kept its agent pin, and the early arm only when an
/// activity envelope reaches the hub. A thread that misses all three — or whose
/// one generation failed, timed out, or was discarded — keeps its placeholder
/// until the operator happens to send on it again. This pass closes that hole:
/// it asks the store which threads still owe a name and offers each one a
/// generation, so naming is reconciled rather than hoped for.
///
/// Independent of every trigger on purpose — no event has to arrive, so a
/// missed or failed one cannot strand a thread. A thread mid-run qualifies like
/// any other, which is what names a long single-turn run while its work is
/// still on screen.
pub(crate) fn spawn_title_sweep(runtime: &runtime::OxAgentRuntime) {
    let runtime = runtime.clone();
    tokio::spawn(async move {
        // In memory by design: a restart retries everything still stranded,
        // while a pass in flight does not immediately re-offer what it just
        // tried. The cooldown keeps a failing provider from becoming a retry
        // storm without ever abandoning the attempt.
        let mut offered: std::collections::HashMap<shared::types::SessionId, std::time::Instant> =
            std::collections::HashMap::new();
        tokio::time::sleep(TITLE_SWEEP_STARTUP_DELAY).await;
        loop {
            let sessions = runtime.sessions().clone();
            match sessions.visible_metadata_all().await {
                Ok(metadata) => {
                    let now = std::time::Instant::now();
                    let agents = runtime.generation().agents.clone();
                    offered.retain(|_, at| now.duration_since(*at) < TITLE_SWEEP_COOLDOWN);
                    let mut budget = TITLE_SWEEP_BATCH;
                    let mut quota_deferred = 0;
                    for (session_id, selected_agent) in
                        title_backlog(&metadata).into_iter().take(TITLE_SWEEP_SCAN)
                    {
                        if budget == 0 {
                            break;
                        }
                        if offered.contains_key(&session_id)
                            || !summary_holds_an_exchange(
                                &sessions.message_summary(&session_id).await,
                            )
                        {
                            continue;
                        }
                        // A quota-capped agent is skipped, not offered: the
                        // cap window outlives this pass, so re-offering would
                        // only buy another guaranteed 429. The thread is not
                        // marked offered either — it is first in line when
                        // the hold expires.
                        let resolved_agent = agents
                            .resolve_name(selected_agent.as_deref())
                            .ok()
                            .flatten();
                        if quota_capped(resolved_agent.as_deref(), chrono::Utc::now()) {
                            quota_deferred += 1;
                            continue;
                        }
                        offered.insert(session_id.clone(), now);
                        budget -= 1;
                        spawn_title_generation(&runtime, session_id, selected_agent);
                    }
                    if quota_deferred > 0 {
                        let caps = active_quota_caps(chrono::Utc::now());
                        tracing::info!(
                            deferred = quota_deferred,
                            caps = ?caps,
                            "Title sweep deferred placeholder threads riding quota-capped providers"
                        );
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        error = %error,
                        "Thread-title sweep skipped a pass: the session read failed"
                    );
                }
            }
            tokio::time::sleep(TITLE_SWEEP_INTERVAL).await;
        }
    });
}

/// Publish the new title on the runtime hub so every surface that renders one
/// — the rail, the chat header, the Command Center, a phone — repaints
/// without polling for it.
///
/// Channel-level on purpose: the surfaces that must show the name are not the
/// ones holding the run's stream, so a client learns it from this event alone.
/// A run whose first tool call takes a minute is still named within that
/// minute.
///
/// Best-effort by contract: the title is already persisted, so a client that
/// misses this event converges on its next sessions-list refresh.
fn announce_title(
    runtime: &runtime::OxAgentRuntime,
    session_id: &shared::types::SessionId,
    title: &str,
) {
    let _ = runtime.events().emit(title_event(session_id, title));
}

/// The event an announced title carries. Split out from the publish so the
/// shape is testable without a live hub. The envelope is session-scoped and
/// run-less: a title belongs to the thread, so a client filters on
/// `session_id` and holds no run to filter by.
fn title_event(session_id: &str, title: &str) -> shared::events::RuntimeEvent {
    shared::events::RuntimeEvent {
        sequence: 0,
        occurred_at: chrono::Utc::now(),
        session_id: Some(session_id.to_string()),
        // Session-scoped, not run-scoped: the title outlives the run that
        // named it, and a client holding no run stream still needs it.
        run_id: None,
        payload: shared::events::RuntimeEventPayload::SessionTitle(
            shared::events::SessionTitleEvent {
                session_id: session_id.to_string(),
                title: title.to_string(),
            },
        ),
    }
}

/// The session's pinned agent name, read from `oxagent.agent` — the provider
/// title generation runs on. `None` when the thread carries no pin, which
/// [`spawn_title_generation`] treats as "skip" (it has no model to ask).
pub(crate) async fn pinned_agent_for_session(
    runtime: &runtime::OxAgentRuntime,
    session_id: &shared::types::SessionId,
) -> Option<String> {
    runtime
        .sessions()
        .metadata(session_id)
        .await
        .as_ref()
        .and_then(pinned_agent)
}

/// Whether an activity event is the signal to offer a title BEFORE the run
/// ends: the run's first tool call.
///
/// The terminal trigger alone left a thread reading "New Thread · HH:MM" for
/// the whole of a long run — the rail, the header, and the Command Center all
/// showed a placeholder while the work was already visibly under way. The
/// first tool call is the earliest point at which the transcript holds an
/// exchange worth naming: the model's opening turn is already persisted (its
/// todo/plan write is what usually triggers it), so
/// [`generate_session_title`] has both halves of its prompt.
///
/// Deliberately NOT `RunStarted`: at that instant the assistant has produced
/// nothing, so a title written from the bare question alone is the low-signal
/// guess this trigger exists to avoid. A run whose first turn is a final text
/// answer never emits a tool call and is titled by the terminal trigger — for
/// a one-turn run that is immediate anyway.
pub(crate) fn is_early_title_signal(activity: &AgentActivity) -> bool {
    matches!(activity, AgentActivity::ToolStarted { .. })
}

/// Whether a live supervisor snapshot belongs to a run that titles its own
/// session: top-level `chat`/`auto` only. A swarm/consult/benchmark child runs
/// against its own session (or none), and the swarm parent titles on its
/// terminal event.
pub(crate) fn run_titles_its_session(snapshot: &shared::supervisor::RunSnapshot) -> bool {
    matches!(
        snapshot.ticket.kind,
        shared::supervisor::RunKind::Chat | shared::supervisor::RunKind::Auto
    )
}

/// Apply a generated title to `meta` if it may still land. Returns whether the
/// title was written.
///
/// This is the write half of a generation and the only place a title is ever
/// written, so the gate is checked here rather than trusted from the read that
/// started the call.
pub(super) fn apply_generated_title(
    meta: &mut shared::types::SessionMetadata,
    title: &str,
    message_count: usize,
) -> bool {
    if !title_write_allowed(meta, message_count) {
        return false;
    }
    meta.title = Some(title.to_string());
    stamp_auto_title(meta, message_count);
    true
}

/// The single rule for "may a generated title overwrite what the thread is
/// called right now?", given `message_count` messages in the transcript.
///
/// One predicate serves both ends of a generation: [`refresh_candidate`] reads
/// it to decide whether to call the model at all, and the write closure in
/// [`spawn_title_generation`] re-reads it under the session's metadata lock to
/// decide whether the result may still land. Two copies of this rule would
/// drift, and the drift would be silent — a generated title would resume
/// clobbering operator renames.
pub(super) fn title_write_allowed(
    meta: &shared::types::SessionMetadata,
    message_count: usize,
) -> bool {
    if is_placeholder_title(meta.title.as_deref().unwrap_or("")) {
        return true;
    }
    // Only auto-generated titles ever refresh; an operator rename stands.
    if !metadata_flag(meta, shared::types::TITLE_AUTO_KEY) {
        return false;
    }
    let generated_at = metadata_count(meta, shared::types::TITLE_AT_MESSAGES_KEY).unwrap_or(0);
    message_count >= generated_at.saturating_add(TITLE_REFRESH_MIN_GROWTH)
}

/// Decide whether a refresh is warranted and return the conversation text to
/// title: `Some((user_text, current_text))` for placeholder and stale-auto
/// titles, `None` when the current title stands.
pub(super) fn refresh_candidate(
    meta: &shared::types::SessionMetadata,
    summary: &runtime::memory::SessionMessageSummary,
) -> Option<(String, String)> {
    if !title_write_allowed(meta, summary.message_count) {
        return None;
    }
    Some((
        summary
            .first_user_message
            .as_ref()
            .map(|message| message.content.clone())
            .unwrap_or_default(),
        summary
            .last_visible
            .as_ref()
            .map(|message| message.content.clone())
            .unwrap_or_default(),
    ))
}

/// Whether the transcript already holds an exchange worth naming: the operator
/// asked something, and something strictly newer than that ask is on the
/// record. The freshness comparison is what keeps a bare question from being
/// titled — naming a thread from the operator's own wording is the low-signal
/// guess the first-tool-call trigger exists to avoid.
fn summary_holds_an_exchange(summary: &runtime::memory::SessionMessageSummary) -> bool {
    let Some(first) = summary.first_user_message.as_ref() else {
        return false;
    };
    if first.content.trim().is_empty() {
        return false;
    }
    let Some(last) = summary.last_visible.as_ref() else {
        return false;
    };
    last.timestamp > first.timestamp
        && (!last.content.trim().is_empty() || last.attachment_count > 0)
}

/// The session's pinned agent name, read from `oxagent.agent` — the profile a
/// title is generated on, and the value every trigger resolves its provider
/// from. `None` leaves the choice to the pool's default.
fn pinned_agent(meta: &shared::types::SessionMetadata) -> Option<String> {
    meta.metadata
        .get("oxagent.agent")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// The sessions a reconciliation pass should consider for a title, newest
/// first.
///
/// A candidate still wears a placeholder title — the predicate the write gate
/// itself uses, so a thread the operator renamed is never offered a generated
/// name ([`title_write_allowed`] re-checks inside the write regardless).
///
/// Whether the transcript actually holds an exchange worth naming is answered
/// per candidate by the caller, from [`summary_holds_an_exchange`]: the batched
/// per-session summary query costs several correlated probes per row of the
/// whole sessions table, while a placeholder is rare and one single-session
/// summary is cheap. Reading the exchange for candidates only keeps a periodic
/// pass proportional to the work it has, not to the size of the database.
pub(super) fn title_backlog(
    metadata: &std::collections::HashMap<String, shared::types::SessionMetadata>,
) -> Vec<(shared::types::SessionId, Option<String>)> {
    let mut candidates: Vec<(&String, &shared::types::SessionMetadata)> = metadata
        .iter()
        .filter(|(_, meta)| is_placeholder_title(meta.title.as_deref().unwrap_or("")))
        .collect();
    // Newest first: the thread the operator has open is named first, and a
    // backfill pass does not spend its whole budget on history.
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1.updated_at));
    candidates
        .into_iter()
        .map(|(session_id, meta)| (session_id.clone(), pinned_agent(meta)))
        .collect()
}

pub fn is_placeholder_title(title: &str) -> bool {
    let title = title.trim();
    PLACEHOLDER_TITLES.contains(&title) || title.starts_with("New Thread")
}

/// Remove wrapping quotes, collapse whitespace, and trim.
pub fn clean_title(content: &str) -> String {
    let collapsed = content.replace(['"', '\''], "").replace(['\n', '\r'], " ");
    collapsed.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Truncate a title to a maximum character count, adding an ellipsis.
pub fn truncate_title(title: &str, max_chars: usize) -> String {
    if title.chars().count() <= max_chars {
        return title.to_string();
    }
    let mut result = String::new();
    for (index, character) in title.chars().enumerate() {
        if index >= max_chars - 1 {
            result.push('…');
            return result;
        }
        result.push(character);
    }
    result
}

fn build_title_prompt(user_message: &str, assistant_response: Option<&str>) -> String {
    match assistant_response.filter(|value| !value.trim().is_empty()) {
        Some(response) => format!(
            "User: {user_message}\nAssistant: {response}\n\n\
             Give this conversation a concise 2-3 word title. Reply with only the title, no quotes, no explanation."
        ),
        None => format!(
            "User message: {user_message}\n\n\
             Give this conversation a concise 2-3 word title. Reply with only the title, no quotes, no explanation."
        ),
    }
}

/// Generate (or refresh) a title for `session_id`.
///
/// A placeholder title generates from the first user message and the newest
/// visible reply; an auto-generated title REFRESHES once the transcript has
/// grown [`TITLE_REFRESH_MIN_GROWTH`] messages past the last generation, so
/// the heading tracks what the conversation became instead of freezing at the
/// First task. Operator-named titles (the auto flag cleared by
/// either rename surface) never touch. Returns `Ok(Some(title))` when a new
/// title was generated, `Ok(None)` when the current title stands or the
/// session has no messages, and `Err(...)` on provider failure.
pub async fn generate_session_title(
    sessions: &runtime::SessionService,
    provider: &Arc<dyn runtime::llm_providers::LLMProvider>,
    session_id: &shared::types::SessionId,
) -> shared::error::Result<Option<String>> {
    let (user_message, current_text) = {
        let meta = sessions.metadata(session_id).await;
        let Some(meta) = meta else {
            return Ok(None);
        };
        let summary = sessions.message_summary(session_id).await;
        match refresh_candidate(&meta, &summary) {
            Some(pair) => pair,
            None => return Ok(None),
        }
    };
    if user_message.trim().is_empty() && current_text.trim().is_empty() {
        return Ok(None);
    }

    let prompt = build_title_prompt(&user_message, Some(&current_text));
    let messages = vec![
        ChatMessage::text(
            "system",
            include_str!("../../../../prompts/session-title-system.md"),
        ),
        ChatMessage::text("user", prompt),
    ];

    let response = provider.chat(&messages, &[]).await?;
    let title = clean_title(&response.content);
    let title = truncate_title(&title, MAX_TITLE_CHARS);
    if title.is_empty() {
        return Ok(None);
    }
    Ok(Some(title))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_announced_title_is_session_scoped_and_run_less() {
        // The title outlives the run that produced it, and the whole point of
        // announcing it is that surfaces NOT holding that run's stream learn
        // the name. Filing it under a run id would hide it from them.
        let event = title_event("sess-1", "Cargo Release Prep");
        assert_eq!(event.session_id.as_deref(), Some("sess-1"));
        assert!(event.run_id.is_none(), "a title is not run-scoped");
        match event.payload {
            shared::events::RuntimeEventPayload::SessionTitle(title) => {
                assert_eq!(title.session_id, "sess-1");
                assert_eq!(title.title, "Cargo Release Prep");
            }
            other => panic!("expected a SessionTitle payload, got {other:?}"),
        }
    }

    #[test]
    fn placeholder_titles_are_recognized() {
        assert!(is_placeholder_title("New Thread"));
        assert!(is_placeholder_title("New chat"));
        assert!(is_placeholder_title("Untitled"));
        assert!(is_placeholder_title("  New Thread  "));
        // The desktop's timestamped placeholder family (freshThreadTitle).
        assert!(is_placeholder_title("New Thread · 09:05"));
        assert!(is_placeholder_title("New Thread · 21:19"));
        // Case-sensitive prefix: a real title starting "New thread…" stands.
        assert!(!is_placeholder_title("New thread notes"));
        assert!(!is_placeholder_title("Rust error help"));
    }

    #[test]
    fn clean_title_removes_quotes_and_whitespace() {
        assert_eq!(clean_title("\"Hello World\""), "Hello World");
        assert_eq!(clean_title("'Rust   Help'"), "Rust Help");
        assert_eq!(clean_title("Line\none\rtwo"), "Line one two");
        assert_eq!(clean_title("  trim  "), "trim");
    }

    #[test]
    fn truncate_title_adds_ellipsis() {
        assert_eq!(truncate_title("short", 10), "short");
        assert_eq!(truncate_title("exactlyten", 10), "exactlyten");
        assert_eq!(truncate_title("this is longer than ten", 10), "this is l…");
    }

    #[test]
    fn a_quota_body_rides_its_reset_note_verbatim() {
        let error = shared::error::Error::Llm(
            "HTTP error: 429 Too Many Requests: {\"error\":{\"code\":\"1308\",\"message\":\"Usage limit reached for 5 hour. Your limit will reset at 2026-11-19 03:24:15\"}}"
                .to_string(),
        );
        assert_eq!(
            quota_reset_note(&error).as_deref(),
            Some("2026-11-19 03:24:15"),
            "the timestamp is carried verbatim, in the provider's own clock"
        );
        // No timestamp named — no note invented; a non-quota error carries
        // nothing at all.
        assert_eq!(
            quota_reset_note(&shared::error::Error::Llm(
                "usage limit reached".to_string()
            )),
            None
        );
        assert_eq!(
            quota_reset_note(&shared::error::Error::Agent("unknown".to_string())),
            None
        );
    }

    fn summary(count: usize) -> runtime::memory::SessionMessageSummary {
        runtime::memory::SessionMessageSummary {
            message_count: count,
            first_user_message: Some(runtime::memory::MessageSummaryMessage {
                content: "commit everything".to_string(),
                timestamp: chrono::Utc::now(),
                attachment_count: 0,
            }),
            last_visible: Some(runtime::memory::MessageSummaryMessage {
                content: "the map generator is done".to_string(),
                timestamp: chrono::Utc::now(),
                attachment_count: 0,
            }),
            last_timestamp: Some(chrono::Utc::now()),
        }
    }

    #[test]
    fn placeholder_titles_always_refresh() {
        let mut meta = shared::types::SessionMetadata::new();
        meta.title = Some("New Thread".to_string());
        let (user, current) = refresh_candidate(&meta, &summary(2)).expect("placeholder refreshes");
        assert_eq!(user, "commit everything");
        assert_eq!(current, "the map generator is done");
    }

    #[test]
    fn auto_title_refreshes_after_growth_and_stamps_track_it() {
        let mut meta = shared::types::SessionMetadata::new();
        meta.title = Some("Commit Game".to_string());
        stamp_auto_title(&mut meta, 4);

        // Below the growth threshold the title stands.
        assert!(refresh_candidate(&meta, &summary(10)).is_none());
        // Past it (>= generated_at + 12) the stale title refreshes.
        assert!(refresh_candidate(&meta, &summary(16)).is_some());
    }

    #[test]
    fn renamed_titles_never_refresh() {
        let mut meta = shared::types::SessionMetadata::new();
        meta.title = Some("My Own Name".to_string());
        stamp_auto_title(&mut meta, 4);
        // The operator rename clears the markers — the title stands forever.
        shared::types::clear_auto_title(&mut meta);
        assert!(refresh_candidate(&meta, &summary(500)).is_none());
    }

    /// What the operator's rename does to the metadata, in the order the
    /// rename route applies it (`update_session`).
    fn operator_rename(meta: &mut shared::types::SessionMetadata, title: &str) {
        meta.title = Some(title.to_string());
        shared::types::clear_auto_title(meta);
    }

    #[test]
    fn a_rename_during_generation_is_not_overwritten() {
        // The read that gated this generation saw a placeholder, so the
        // provider was called. The operator then renamed the thread. The
        // write must re-decide, or their name is silently destroyed.
        let mut meta = shared::types::SessionMetadata::new();
        meta.title = Some("New Thread · 09:05".to_string());
        stamp_auto_title(&mut meta, 2);
        operator_rename(&mut meta, "Quarterly Numbers");

        assert!(
            !apply_generated_title(&mut meta, "Some Generated Name", 40),
            "a rename must refuse the generated title"
        );
        assert_eq!(meta.title.as_deref(), Some("Quarterly Numbers"));
        // The rename's cleared markers stay cleared: a later generation sees
        // an operator title and declines again.
        assert!(!metadata_flag(&meta, shared::types::TITLE_AUTO_KEY));
        assert!(!apply_generated_title(&mut meta, "Another Name", 400));
        assert_eq!(meta.title.as_deref(), Some("Quarterly Numbers"));
    }

    #[test]
    fn a_placeholder_still_takes_the_generated_title() {
        let mut meta = shared::types::SessionMetadata::new();
        meta.title = Some("New Thread · 09:05".to_string());
        assert!(apply_generated_title(&mut meta, "Commit Game", 2));
        assert_eq!(meta.title.as_deref(), Some("Commit Game"));
        // The landed title is auto-flagged, so it can refresh on growth.
        assert!(metadata_flag(&meta, shared::types::TITLE_AUTO_KEY));
        assert_eq!(
            metadata_count(&meta, shared::types::TITLE_AT_MESSAGES_KEY),
            Some(2)
        );
    }

    /// The markers are a SUCCESS record, never an attempt record.
    ///
    /// [`apply_generated_title`] is their only writer, and it stamps only once
    /// the title lands. A generation that never reaches the write — the pinned
    /// agent did not resolve, the provider call failed, the timeout fired —
    /// leaves the session byte-identical to one that was never attempted. That
    /// is what makes recovery a matter of asking again rather than of replaying
    /// a recorded failure, which is exactly what [`spawn_title_sweep`] does on
    /// its tick. Without it, a thread that goes quiet precisely when its
    /// generation fails keeps its placeholder until someone sends on it again.
    ///
    /// The debt stays readable from metadata alone, which is what lets the
    /// sweep find stranded threads without new persistence: a placeholder title
    /// plus [`title_write_allowed`] identifies every thread still owing a name,
    /// whenever it was stranded and for whatever reason.
    #[test]
    fn a_failed_generation_leaves_no_trace_and_the_debt_stays_readable() {
        let mut untouched = shared::types::SessionMetadata::new();
        untouched.title = Some("New Thread · 16:54".to_string());

        // What a skipped or failed generation leaves behind: the write half
        // never ran, so neither marker was stamped.
        let failed = untouched.clone();
        assert!(!metadata_flag(&failed, shared::types::TITLE_AUTO_KEY));
        assert_eq!(
            metadata_count(&failed, shared::types::TITLE_AT_MESSAGES_KEY),
            None
        );
        assert_eq!(
            failed.metadata, untouched.metadata,
            "a failed generation and no generation at all are the same metadata"
        );

        // However deep the transcript, the thread still owes a name — so a
        // later trigger, or a sweep, has work to find.
        for count in [2usize, 40, 208, 2000] {
            assert!(
                title_write_allowed(&failed, count),
                "a placeholder title owes a name at {count} messages"
            );
            assert!(refresh_candidate(&failed, &summary(count)).is_some());
        }
    }

    /// A summary whose first user message and newest visible message carry the
    /// given content, `reply_offset_seconds` apart.
    fn exchange(
        user: Option<&str>,
        reply: Option<(&str, i64)>,
    ) -> runtime::memory::SessionMessageSummary {
        let base = chrono::Utc::now();
        runtime::memory::SessionMessageSummary {
            message_count: 2,
            first_user_message: user.map(|content| runtime::memory::MessageSummaryMessage {
                content: content.to_string(),
                timestamp: base,
                attachment_count: 0,
            }),
            last_visible: reply.map(|(content, offset)| runtime::memory::MessageSummaryMessage {
                content: content.to_string(),
                timestamp: base + chrono::Duration::seconds(offset),
                attachment_count: 0,
            }),
            last_timestamp: Some(base),
        }
    }

    #[test]
    fn an_exchange_needs_something_newer_than_the_operator_ask() {
        // The reply landed after the ask, so there is an answer to summarize.
        assert!(summary_holds_an_exchange(&exchange(
            Some("fix the build"),
            Some(("Fixed it", 1))
        )));
        // Only the question is on the record — it is its own newest visible
        // message, so a title from it would name the bare ask.
        assert!(!summary_holds_an_exchange(&exchange(
            Some("fix the build"),
            Some(("fix the build", 0))
        )));
        // Nothing was asked, or nothing came back.
        assert!(!summary_holds_an_exchange(&exchange(None, Some(("hi", 1)))));
        assert!(!summary_holds_an_exchange(&exchange(Some("fix it"), None)));
        // An attachment-only reply is an exchange: its content is empty by
        // design and the image is the answer.
        let mut attachment_only = exchange(Some("what is this"), Some(("", 1)));
        attachment_only
            .last_visible
            .as_mut()
            .expect("a visible message")
            .attachment_count = 1;
        assert!(summary_holds_an_exchange(&attachment_only));
    }

    fn thread(
        title: Option<&str>,
        agent: Option<&str>,
        updated_offset_seconds: i64,
    ) -> shared::types::SessionMetadata {
        let mut meta = shared::types::SessionMetadata::new();
        meta.title = title.map(str::to_string);
        meta.updated_at = chrono::Utc::now() + chrono::Duration::seconds(updated_offset_seconds);
        if let Some(agent) = agent {
            meta.metadata
                .insert("oxagent.agent".to_string(), serde_json::json!(agent));
        }
        meta
    }

    #[test]
    fn the_backlog_is_placeholder_threads_newest_first() {
        let mut sessions = std::collections::HashMap::new();
        sessions.insert(
            "named".to_string(),
            thread(Some("Commit Game"), Some("big"), 50),
        );
        sessions.insert(
            "newest".to_string(),
            thread(Some("New Thread · 19:25"), None, 0),
        );
        sessions.insert(
            "middle".to_string(),
            thread(Some("New Thread"), Some("mid"), 10),
        );
        sessions.insert(
            "oldest".to_string(),
            thread(Some("New Thread · 09:11"), Some("small"), -50),
        );
        // No title at all is not a placeholder: there is no name on screen for
        // a generated one to replace.
        sessions.insert("untitled".to_string(), thread(None, Some("mid"), 99));

        let backlog = title_backlog(&sessions);
        let ids: Vec<&str> = backlog.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids,
            ["middle", "newest", "oldest"],
            "placeholders only, newest first"
        );
        assert_eq!(backlog[0].1.as_deref(), Some("mid"));
        assert_eq!(
            backlog[1].1, None,
            "an unpinned thread carries no agent, leaving the pool default"
        );
    }

    #[test]
    fn a_fresh_auto_title_stands_and_a_stale_one_refreshes() {
        let mut meta = shared::types::SessionMetadata::new();
        meta.title = Some("Commit Game".to_string());
        stamp_auto_title(&mut meta, 4);

        // Below the growth threshold the generated title is left alone.
        assert!(!apply_generated_title(&mut meta, "Too Soon", 10));
        assert_eq!(meta.title.as_deref(), Some("Commit Game"));
        // Past it, the stale title refreshes and re-stamps.
        assert!(apply_generated_title(&mut meta, "Much Later", 20));
        assert_eq!(meta.title.as_deref(), Some("Much Later"));
        assert_eq!(
            metadata_count(&meta, shared::types::TITLE_AT_MESSAGES_KEY),
            Some(20)
        );
    }

    #[test]
    fn the_write_gate_and_the_read_gate_are_one_rule() {
        // `refresh_candidate` decides whether to call the model;
        // `apply_generated_title` decides whether the answer may land. If
        // these ever disagree, a generation is either wasted or overwrites a
        // title it should not — so they must agree on every input.
        for count in [0usize, 2, 10, 16, 500] {
            let mut placeholder = shared::types::SessionMetadata::new();
            placeholder.title = Some("New Thread".to_string());
            assert_eq!(
                refresh_candidate(&placeholder, &summary(count)).is_some(),
                title_write_allowed(&placeholder, count),
            );

            let mut auto = shared::types::SessionMetadata::new();
            auto.title = Some("Commit Game".to_string());
            stamp_auto_title(&mut auto, 4);
            assert_eq!(
                refresh_candidate(&auto, &summary(count)).is_some(),
                title_write_allowed(&auto, count),
            );

            let mut renamed = shared::types::SessionMetadata::new();
            renamed.title = Some("Mine".to_string());
            stamp_auto_title(&mut renamed, 4);
            operator_rename(&mut renamed, "Mine");
            assert_eq!(
                refresh_candidate(&renamed, &summary(count)).is_some(),
                title_write_allowed(&renamed, count),
            );
        }
    }

    fn snapshot(kind: shared::supervisor::RunKind) -> shared::supervisor::RunSnapshot {
        shared::supervisor::RunSnapshot {
            ticket: shared::supervisor::RunTicket {
                run_id: "run-1".to_string(),
                session_id: Some("s1".to_string()),
                kind,
                parent_run_id: None,
                generation_id: 1,
                created_at: chrono::Utc::now(),
            },
            status: shared::supervisor::RunStatus::Running,
            tokens_used: None,
            duration_ms: Some(0),
            error: None,
        }
    }

    #[test]
    fn the_first_tool_call_is_the_early_title_signal() {
        use shared::activity::AgentActivity;
        assert!(is_early_title_signal(&AgentActivity::ToolStarted {
            tool_call_id: "c1".to_string(),
            tool_name: "todo".to_string(),
            summary: "Writing todos".to_string(),
            arguments_json: None,
        }));
        // RunStarted is too early: the assistant has produced nothing yet, so
        // a title from it names the bare question.
        assert!(!is_early_title_signal(&AgentActivity::RunStarted {
            label: "chat".to_string()
        }));
        assert!(!is_early_title_signal(&AgentActivity::ToolCompleted {
            tool_call_id: "c1".to_string(),
            tool_name: "todo".to_string(),
            summary: "Writing todos".to_string(),
            success: true,
            duration_ms: 3,
            arguments_json: None,
            error: None,
            output_preview: None,
            exit_code: None,
        }));
    }

    #[test]
    fn only_top_level_conversation_runs_title_their_own_session() {
        assert!(run_titles_its_session(&snapshot(
            shared::supervisor::RunKind::Chat
        )));
        assert!(run_titles_its_session(&snapshot(
            shared::supervisor::RunKind::Auto
        )));
        // A swarm parent titles on its terminal event (the drain watcher), and
        // a child runs against its own session — neither titles from here.
        assert!(!run_titles_its_session(&snapshot(
            shared::supervisor::RunKind::Swarm
        )));
        assert!(!run_titles_its_session(&snapshot(
            shared::supervisor::RunKind::SwarmChild
        )));
        assert!(!run_titles_its_session(&snapshot(
            shared::supervisor::RunKind::Consult
        )));
        assert!(!run_titles_its_session(&snapshot(
            shared::supervisor::RunKind::BenchmarkCell
        )));
    }
}
