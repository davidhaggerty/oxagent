use super::{json_not_found, TransportState};
use anyhow::Context;

use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::response::Response;
use runtime::memory::MessageSummaryMessage;
use shared::api::{AttachmentUpload, SessionInfo};
#[cfg(test)]
use shared::types::wire_temperature;
use shared::types::{
    AttachmentKind, MessageAttachment, SessionMetadata, SESSION_FORKED_FROM_KEY,
    SESSION_FORKED_FROM_TITLE_KEY,
};
use std::fs;
use std::path::Path as FilePath;
use uuid::Uuid;

use runtime::agent::{
    selected_agent as selected_agent_from_meta,
    selected_project_root as selected_project_root_from_meta,
};

const SESSION_PINNED_KEY: &str = "oxagent.pinned";
const SESSION_ARCHIVED_KEY: &str = "oxagent.archived";
// Benchmark harness sessions set the `oxagent.hidden` metadata key; the
// `sessions.hidden` generated column (schema v48) projects it so list reads
// filter SQL-side instead of post-fetch in Rust.
const SUPPORTED_IMAGE_EXTENSIONS: &[&str] =
    &["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff"];
/// Text/code files accepted as `AttachmentKind::Text` attachments — the
/// `@`-mention surface. Picked to cover docs, config, and source without
/// accepting anything executable-adjacent or binary.
const SUPPORTED_TEXT_EXTENSIONS: &[&str] = &[
    "md", "markdown", "txt", "rst", "csv", "tsv", "json", "yaml", "yml", "toml", "ini", "log",
    "rs", "py", "js", "mjs", "cjs", "ts", "tsx", "jsx", "go", "java", "c", "h", "cpp", "hpp", "rb",
    "sh", "bash", "zsh", "html", "htm", "css", "scss", "sql", "lua", "swift", "kt", "php",
];
/// Audio files accepted as `AttachmentKind::Audio` — the same set the Files
/// panel's player admits, so a file the operator can listen to in the explorer
/// is one they can attach.
const SUPPORTED_AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "wav", "wave", "m4a", "aac", "flac", "ogg", "opus", "weba",
];
const SUPPORTED_ATTACHMENT_LABEL: &str = "PNG, JPG, JPEG, GIF, WEBP, BMP, TIF, TIFF, an audio file (MP3, WAV, M4A, FLAC, OGG, ...), or a text/code file (md, txt, csv, json, rs, py, ...)";

/// Hard cap for one browser upload (`POST /api/v1/sessions/:id/uploads`,
/// decoded size). A phone screenshot lands far below this; the cap exists so
/// a runaway client cannot spool unbounded bytes into the workspace's
/// uploads dir. The route's body limit is derived from this (base64 inflates
/// by 4/3), not hand-tuned beside it.
pub(in crate::http) const MAX_UPLOAD_ATTACHMENT_BYTES: usize = 32 * 1024 * 1024;

pub(in crate::http) fn session_not_found(session_id: &str) -> Response {
    json_not_found("Session", session_id)
}

/// Classify one broadcast-bus message for the oxloop re-attach stream:
/// forward this session's `oxloop.event` activity envelopes; the session's
/// `run.completed` is the terminal frame. `None` drops messages the stream
/// does not carry. One active run per session is enforced at the run
/// boundary, so the session filter is the run filter.
fn classify_oxloop_attach_stream(
    message: &crate::protocol::GatewayMessage,
    session_id: &str,
) -> Option<(bool, bool)> {
    let crate::protocol::GatewayMessage::Event(event) = message;
    let event_session = event
        .data
        .get("session_id")
        .and_then(serde_json::Value::as_str)?;
    match event.name.as_str() {
        crate::protocol::events::OXLOOP_EVENT if event_session == session_id => Some((true, false)),
        crate::protocol::events::OXLOOP_EVENT
            if event
                .data
                .get("parent_session_id")
                .and_then(serde_json::Value::as_str)
                == Some(session_id)
                && event
                    .data
                    .get("swarm")
                    .is_some_and(serde_json::Value::is_object) =>
        {
            Some((true, false))
        }
        crate::protocol::events::RUN_COMPLETED if event_session == session_id => Some((true, true)),
        _ => None,
    }
}

/// `GET /api/v1/sessions/:id/oxloop/events` — SSE re-attach surface for a run
/// that is already in flight, with cursor-gated replay. A client that reloaded
/// (or any second surface) subscribes here instead of POSTing a new run: every
/// `oxloop.event` activity envelope for this session forwards verbatim — the
/// same shape the initiating `/stream` client consumes — and the session's
/// `run.completed` closes the stream.
///
/// **Replay.** Every persisted `oxloop.event` carries a `seq` — the SQLite
/// rowid of its `agent_run_events` row, a per-session monotonic cursor (rows
/// insert in emit order). A client reconnecting with `Last-Event-ID` (native
/// `EventSource`) or `?since_seq=` (fetch-based clients) first receives the
/// persisted events past its cursor as `replayed: true` frames, then the live
/// stream continues seamlessly (live frames at or below the cursor are
/// dropped, so the two halves never duplicate). Without a cursor the stream is
/// live-only — exactly the pre-replay behavior, so existing clients are
/// untouched. If the gap exceeds [`REPLAY_WINDOW_ROWS`], the stream emits one
/// `resync.required` frame instead: the client refetches the transcript via
/// REST and rides the live tail, with a bounded replay window on overflow.
pub(super) async fn oxloop_events_stream(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use std::convert::Infallible;
    use tokio_stream::wrappers::ReceiverStream;

    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let cursor = match parse_replay_cursor(&headers, &params) {
        Ok(cursor) => cursor,
        Err(response) => return response,
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    let mut bus = state.event_tx.subscribe();
    let send_ready = params.get("attach_ready").is_some_and(|value| value == "1");
    let session = session_id.clone();
    let run_events = state.runtime.durable_runs().clone();
    let sessions = state.runtime.sessions().clone();
    tokio::spawn(async move {
        if send_ready
            && tx
                .send(Ok(Event::default().event("oxloop.attach_ready").data("{}")))
                .await
                .is_err()
        {
            return;
        }
        // Subscribe before reading the replay window: anything published from
        // here on is buffered by the bus, so the replay read and the live tail
        // can overlap without losing or duplicating a frame — a row persisted
        // after the subscribe shows up in BOTH halves and the cursor skip
        // drops the live copy.
        let replayed = match cursor {
            Some(cursor) => match run_events
                .read_agent_run_events_after(&session, cursor, REPLAY_WINDOW_ROWS + 1)
                .await
            {
                Ok(rows) => Some(rows),
                Err(error) => {
                    tracing::warn!(error = %error, session_id = %session, "oxloop replay read failed; continuing live-only");
                    None
                }
            },
            None => None,
        };
        // Window overflow (a full window+1 page) means the gap cannot be
        // filled honestly: tell the client to resync instead of replaying a
        // silently truncated slice.
        let overflow = replayed
            .as_ref()
            .is_some_and(|rows| rows.len() > REPLAY_WINDOW_ROWS);
        // Live raw frames at or below this cursor were already replayed from
        // the database and must be dropped. It starts at the requested cursor
        // and advances to the newest replayed row, so a row persisted while
        // the replay read ran (which shows up in BOTH halves — subscribe
        // precedes the read) is dropped from the live half, never doubled.
        let mut live_skip = cursor;
        if overflow {
            let frame = Event::default().event("resync.required").data(
                serde_json::json!({
                    "session_id": session,
                    "since_seq": cursor,
                    "reason": "replay window exceeded",
                })
                .to_string(),
            );
            if tx.send(Ok(frame)).await.is_err() {
                return;
            }
        } else if let Some(rows) = &replayed {
            for row in rows {
                if tx.send(Ok(replay_frame(row))).await.is_err() {
                    return;
                }
            }
            if let Some(last) = rows.last() {
                live_skip = Some(last.rowid);
            }
        }
        // The client reattached to a run that already finished while it was
        // away: after the replayed history, close with the terminal frame a
        // live subscriber would have received. A live client auto-reconnects
        // with its updated cursor if a new run starts meanwhile.
        if replayed.is_some() {
            if let Ok(runs) = sessions.list_runs(&session, 1, false).await {
                if let Some(run) = runs.first() {
                    // Terminal set mirrors `shared::supervisor::RunStatus::
                    // is_terminal` (the row stores the `as_str` wire form).
                    if matches!(
                        run.status.as_str(),
                        "completed" | "cancelled" | "failed" | "interrupted" | "timed_out"
                    ) {
                        let frame = terminal_frame(run);
                        let _ = tx.send(Ok(frame)).await;
                        return;
                    }
                }
            }
        }
        loop {
            // Lagged (the shared ring wrapped while this subscriber was
            // slow) must not end the stream: skipped events are lost, but
            // the connection stays live and everything after still flows —
            // a dropped token delta self-heals from the persisted transcript
            // at finalize, a dead stream does not.
            let message = match bus.recv().await {
                Ok(message) => message,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(skipped, session_id = %session, "event stream lagged; skipped events lost, stream continues");
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            let Some((forward, terminal)) =
                classify_oxloop_attach_stream(&message.message, &session)
            else {
                continue;
            };
            if !forward {
                continue;
            }
            let event = message.event();
            // Live raw oxloop frames carry the persisted rowid under `seq`.
            // Frames at or below the replayed frontier were already sent from
            // the database — skip them so replay + live never duplicate.
            let seq = event.data.get("seq").and_then(serde_json::Value::as_i64);
            if let Some(skip) = live_skip {
                if !overflow && seq.is_some_and(|value| value <= skip) {
                    continue;
                }
            }
            // The payload was serialized once by the publisher; this send
            // copies the ready bytes rather than re-serializing the event
            // (see crate::event_bus).
            let mut frame = Event::default()
                .event(event.name.as_str())
                .data(&message.data_json);
            if let Some(seq) = seq {
                frame = frame.id(seq.to_string());
            }
            if tx.send(Ok(frame)).await.is_err() {
                break;
            }
            if terminal {
                break;
            }
        }
    });
    Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Replay window: the maximum number of persisted rows a re-attach cursor may
/// backfill. Past the bounded replay window the client gets
/// `resync.required` and refetches the transcript over REST.
const REPLAY_WINDOW_ROWS: usize = 500;

/// Resolve the re-attach replay cursor: the native `Last-Event-ID` header
/// (sent automatically by `EventSource` on reconnect) wins over the
/// fetch-friendly `?since_seq=` query parameter. `Ok(None)` = live-only
/// attach; `Err` = a cursor that is not an integer (400 — a stale or foreign
/// cursor is a client bug, not silence-able).
#[allow(clippy::result_large_err)]
pub(super) fn parse_replay_cursor(
    headers: &axum::http::HeaderMap,
    params: &std::collections::HashMap<String, String>,
) -> Result<Option<i64>, Response> {
    let raw = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .or_else(|| params.get("since_seq").cloned());
    match raw {
        Some(raw) => raw.trim().parse::<i64>().map(Some).map_err(|_| {
            super::json_error(
                axum::http::StatusCode::BAD_REQUEST,
                format!("invalid replay cursor '{raw}' — expected an integer seq"),
            )
        }),
        None => Ok(None),
    }
}

/// One replayed event as an SSE frame: the durable history view of the live
/// `oxloop.event` shape. The nested `event` object matches the live frame's
/// field-for-field; the live-only scalars (`status`, `telemetry`) are absent,
/// and `replayed: true` lets clients tell the halves apart. The frame `id` is
/// the rowid cursor, so a later reconnect resumes from here.
fn replay_frame(row: &runtime::memory::AgentRunEventRow) -> axum::response::sse::Event {
    let payload = serde_json::json!({
        // OXLOOP_RUNTIME's wire value; the constant itself lives in the agent
        // crate, which the gateway cannot depend on.
        "runtime": "oxloop",
        "event": {
            "name": row.name,
            "iteration": row.iteration,
            "message": row.message,
            "payload": row.payload,
            "timestamp": row.created_at,
        },
        "session_id": row.session_id,
        "run_id": row.run_id,
        "seq": row.rowid,
        "replayed": true,
    });
    axum::response::sse::Event::default()
        .event(crate::protocol::events::OXLOOP_EVENT)
        .id(row.rowid.to_string())
        .data(payload.to_string())
}

/// Rebuild the `run.completed` terminal frame from a run row — the replay
/// half's close for a run that finished while the client was away. Same wire
/// shape `map_event_to_wire` produces for `RunTerminal`.
fn terminal_frame(run: &runtime::memory::AgentRunRecord) -> axum::response::sse::Event {
    let duration_ms = run
        .finished_at
        .map(|finished| (finished - run.started_at).num_milliseconds().max(0) as u64)
        .unwrap_or(0);
    let payload = serde_json::json!({
        "run_id": run.run_id,
        "kind": run.channel,
        "status": run.status,
        "tokens_used": u64::try_from(run.total_tokens).ok(),
        "duration_ms": duration_ms,
        "error": run.error,
        "session_id": run.session_id,
        "replayed": true,
    });
    axum::response::sse::Event::default()
        .event(crate::protocol::events::RUN_COMPLETED)
        .data(payload.to_string())
}

/// `GET /api/v1/sessions/:id/oxloop/live` — the in-flight turn's text.
///
/// Reasoning and content deltas are transient: nothing persists them and the
/// re-attach stream cannot replay them, so a client that joins a live run would
/// paint an empty bubble until the next token arrives — and the first delta it
/// does get carries only the agent's bounded snapshot prefix, so the text starts
/// mid-stream. This read hands the client the turn's text ROWS, oldest first —
/// one per emitting phase, each with its own age — so a client that attaches
/// (or re-attaches after the operator looked away) paints the whole turn, not
/// just the phase that happens to be open. `phase`/`reasoning`/`content` still
/// describe that open phase; `dropped_rows` says when the turn outgrew its bound
/// and the oldest rows are gone.
///
/// Best-effort by construction: gateway memory only (a restart empties it), and
/// `{"active": false}` when nothing is live for the session.
pub(super) async fn session_live_turn(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> axum::Json<serde_json::Value> {
    match state.live_turns.snapshot(&session_id) {
        Some(snapshot) => axum::Json(serde_json::json!({
            "session_id": session_id,
            "active": true,
            "run_id": snapshot.run_id,
            "sequence": snapshot.sequence,
            "phase": snapshot.phase,
            "reasoning": snapshot.reasoning,
            "reasoning_chars": snapshot.reasoning_chars,
            "reasoning_truncated": snapshot.reasoning_truncated,
            "content": snapshot.content,
            "content_chars": snapshot.content_chars,
            "content_truncated": snapshot.content_truncated,
            "elapsed_ms": snapshot.elapsed_ms,
            "age_ms": snapshot.age_ms,
            "rows": snapshot.rows,
            "dropped_rows": snapshot.dropped_rows,
            "dropped_chars": snapshot.dropped_chars,
        })),
        None => axum::Json(serde_json::json!({
            "session_id": session_id,
            "active": false,
        })),
    }
}

#[allow(clippy::result_large_err)]
pub(in crate::http) async fn session_metadata_for_route(
    state: &TransportState,
    session_id: &str,
) -> Result<Option<SessionMetadata>, Response> {
    let sessions = state.runtime.sessions();
    let metadata = sessions.metadata(&session_id.to_string()).await;
    if metadata.is_none() && sessions.history(&session_id.to_string()).await.is_empty() {
        Err(session_not_found(session_id))
    } else {
        Ok(metadata)
    }
}

pub(super) fn build_session_info_from_meta(
    session_id: &str,
    summary: &runtime::memory::SessionMessageSummary,
    pending_work_count: usize,
    meta: Option<SessionMetadata>,
    active: bool,
) -> SessionInfo {
    SessionInfo {
        session_id: session_id.to_string(),
        title: session_title(meta.as_ref(), summary.first_user_message.as_ref()),
        preview: session_preview(summary.last_visible.as_ref()),
        message_count: summary.message_count,
        created_at: meta.as_ref().map(|value| value.created_at.to_rfc3339()),
        updated_at: meta
            .as_ref()
            .map(|value| value.updated_at.to_rfc3339())
            .or_else(|| summary.last_timestamp.map(|ts| ts.to_rfc3339())),
        pinned: session_is_pinned(meta.as_ref()),
        archived: session_is_archived(meta.as_ref()),
        pending_work_count,
        agent_id: selected_agent_from_meta(meta.as_ref()),
        project_root: selected_project_root_from_meta(meta.as_ref()),
        parent_session_id: meta
            .as_ref()
            .and_then(|value| value.parent_session_id.clone()),
        wave_index: meta.as_ref().and_then(|value| value.wave_index),
        forked_from: session_metadata_string(meta.as_ref(), SESSION_FORKED_FROM_KEY),
        forked_from_title: session_metadata_string(meta.as_ref(), SESSION_FORKED_FROM_TITLE_KEY),
        // The run's own terminal settle writes this (see `finish_oxloop_run`),
        // so a child row's quiet status is durable, not inferred.
        last_run_status: meta.as_ref().and_then(shared::types::last_run_status),
        active,
    }
}

fn session_title(
    meta: Option<&SessionMetadata>,
    first_user: Option<&MessageSummaryMessage>,
) -> String {
    if let Some(title) = meta.and_then(|value| value.title.as_ref()) {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    first_user
        .map(|message| summarize_content(&message.content, message.attachment_count, 48))
        .unwrap_or_else(|| "New chat".to_string())
}

fn session_preview(last_visible: Option<&MessageSummaryMessage>) -> String {
    last_visible
        .map(|message| summarize_content(&message.content, message.attachment_count, 72))
        .unwrap_or_else(|| "No messages yet".to_string())
}

/// Collapse whitespace and render a content snippet, falling back to an
/// attachment-count placeholder when the text is empty. Shared by the title
/// and preview derivations so both match the historical message-rendering
/// behavior without materializing full `Message` structs.
fn summarize_content(content: &str, attachment_count: usize, limit: usize) -> String {
    let trimmed = content.split_whitespace().collect::<Vec<_>>().join(" ");
    let summary = if trimmed.is_empty() && attachment_count > 0 {
        format!("{attachment_count} attachment(s)")
    } else if trimmed.is_empty() {
        "No messages yet".to_string()
    } else {
        trimmed
    };
    shared::text::ellipsize(&summary, limit)
}

fn session_is_pinned(meta: Option<&SessionMetadata>) -> bool {
    meta.and_then(|value| value.metadata.get(SESSION_PINNED_KEY))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn json_bool(value: &serde_json::Value) -> bool {
    value.as_bool() == Some(true) || value.as_i64() == Some(1)
}

fn session_is_archived(meta: Option<&SessionMetadata>) -> bool {
    meta.and_then(|value| value.metadata.get(SESSION_ARCHIVED_KEY))
        .map(json_bool)
        .unwrap_or(false)
}

/// Read a string-valued session metadata key (e.g. the fork lineage pair).
/// Returns `None` for absent keys and non-string values — never coerces.
fn session_metadata_string(meta: Option<&SessionMetadata>, key: &str) -> Option<String> {
    meta.and_then(|value| value.metadata.get(key))
        .and_then(serde_json::Value::as_str)
        .map(ToString::to_string)
}

pub(in crate::http) fn ingest_attachment_uploads(
    workspace: &FilePath,
    uploads: &[AttachmentUpload],
) -> anyhow::Result<Vec<MessageAttachment>> {
    uploads
        .iter()
        .map(|upload| {
            ingest_attachment_path(
                workspace,
                FilePath::new(&upload.path),
                upload.text_excerpt.as_deref(),
            )
        })
        .collect()
}

fn ingest_attachment_path(
    workspace: &FilePath,
    source_path: &FilePath,
    text_excerpt_override: Option<&str>,
) -> anyhow::Result<MessageAttachment> {
    // `@`-mention uploads arrive as workspace-relative paths; resolve them
    // against the session workspace, never the gateway process CWD.
    let resolved_source = if source_path.is_absolute() {
        source_path.to_path_buf()
    } else {
        workspace.join(source_path)
    };
    if !resolved_source.exists() {
        anyhow::bail!("Attachment not found: {}", source_path.display());
    }
    if !resolved_source.is_file() {
        anyhow::bail!("Attachment is not a file: {}", source_path.display());
    }

    let file_name = resolved_source
        .file_name()
        .and_then(|name| name.to_str())
        .map(ToString::to_string)
        .ok_or_else(|| anyhow::anyhow!("Attachment name is invalid: {}", source_path.display()))?;
    let kind = classify_attachment_kind(&resolved_source)
        .ok_or_else(|| anyhow::anyhow!("Supported attachments: {SUPPORTED_ATTACHMENT_LABEL}"))?;

    let text_excerpt = text_excerpt_override
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string);

    // Text files already inside the workspace are referenced in place: the
    // path the model sees is the real file, so `read`/diff tools resolve it
    // and edits land on the original. Everything else (images, text files
    // from outside the workspace) is copied under `.oxagent/uploads/` so the
    // persisted reference stays workspace-scoped.
    if kind == AttachmentKind::Text {
        if let (Ok(canonical_workspace), Ok(canonical_source)) =
            (workspace.canonicalize(), resolved_source.canonicalize())
        {
            if let Ok(relative) = canonical_source.strip_prefix(&canonical_workspace) {
                let relative = relative.to_string_lossy().replace('\\', "/");
                return Ok(MessageAttachment {
                    kind,
                    name: file_name,
                    path: relative,
                    mime_type: None,
                    text_excerpt: None,
                });
            }
        }
    }

    let uploads_dir = workspace.join(".oxagent").join("uploads");
    fs::create_dir_all(&uploads_dir)
        .with_context(|| format!("failed to create {}", uploads_dir.display()))?;

    let sanitized = sanitize_attachment_name(&file_name);
    let stored_name = format!("{}-{}", Uuid::new_v4(), sanitized);
    let stored_path = uploads_dir.join(&stored_name);
    fs::copy(&resolved_source, &stored_path).with_context(|| {
        format!(
            "failed to copy attachment {} into {}",
            resolved_source.display(),
            stored_path.display()
        )
    })?;

    Ok(MessageAttachment {
        kind,
        name: file_name,
        path: format!(".oxagent/uploads/{stored_name}"),
        mime_type: match kind {
            AttachmentKind::Image => Some(image_mime_type(&stored_path)),
            AttachmentKind::Audio => Some(audio_mime_type(&stored_path)),
            AttachmentKind::Text => None,
        },
        text_excerpt,
    })
}

fn classify_attachment_kind(path: &FilePath) -> Option<AttachmentKind> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())?;

    if SUPPORTED_IMAGE_EXTENSIONS.contains(&extension.as_str()) {
        Some(AttachmentKind::Image)
    } else if SUPPORTED_AUDIO_EXTENSIONS.contains(&extension.as_str()) {
        Some(AttachmentKind::Audio)
    } else if SUPPORTED_TEXT_EXTENSIONS.contains(&extension.as_str()) {
        Some(AttachmentKind::Text)
    } else {
        None
    }
}

fn sanitize_attachment_name(name: &str) -> String {
    let sanitized = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();

    if sanitized.is_empty() {
        "attachment".to_string()
    } else {
        sanitized
    }
}

/// One stored browser upload: the absolute path the composer stages (the
/// same shape the desktop shell's clipboard spool returns, so the send path
/// is shared), the display name, and the stored size.
#[derive(Debug)]
pub(crate) struct StoredUpload {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub mime_type: Option<String>,
}

/// Spool a browser-uploaded attachment into the session workspace's uploads
/// dir (`<workspace>/.oxagent/uploads/<uuid>-<name>`). The phone composer has
/// no filesystem — paste and pick hand the gateway bytes plus a filename, and
/// this returns the staged path that flows through the normal attachment
/// send shape. The stored name keeps the uuid-prefix + sanitized-tail shape
/// the ingest path uses, so the two spools are indistinguishable downstream.
pub(in crate::http) fn store_uploaded_attachment(
    workspace: &FilePath,
    filename: &str,
    bytes: &[u8],
) -> anyhow::Result<StoredUpload> {
    if bytes.is_empty() {
        anyhow::bail!("Attachment is empty: {}", filename);
    }
    if bytes.len() > MAX_UPLOAD_ATTACHMENT_BYTES {
        anyhow::bail!(
            "Attachment too large: {} bytes (max {})",
            bytes.len(),
            MAX_UPLOAD_ATTACHMENT_BYTES
        );
    }
    // The filename is judged as a path tail — purely lexical, same as the
    // ingest path — so only the extension's attachment class matters.
    let kind = classify_attachment_kind(FilePath::new(filename))
        .ok_or_else(|| anyhow::anyhow!("Supported attachments: {SUPPORTED_ATTACHMENT_LABEL}"))?;
    let uploads_dir = workspace.join(".oxagent").join("uploads");
    fs::create_dir_all(&uploads_dir)
        .with_context(|| format!("failed to create {}", uploads_dir.display()))?;
    let sanitized = sanitize_attachment_name(filename);
    let stored_name = format!("{}-{}", Uuid::new_v4(), sanitized);
    let stored_path = uploads_dir.join(&stored_name);
    fs::write(&stored_path, bytes)
        .with_context(|| format!("failed to write attachment {}", stored_path.display()))?;
    Ok(StoredUpload {
        name: filename.to_string(),
        path: stored_path.to_string_lossy().to_string(),
        size: bytes.len() as u64,
        mime_type: match kind {
            AttachmentKind::Image => Some(image_mime_type(&stored_path)),
            AttachmentKind::Audio => Some(audio_mime_type(&stored_path)),
            AttachmentKind::Text => None,
        },
    })
}

fn audio_mime_type(path: &FilePath) -> String {
    // The same map the Files panel's player and `media_mime_for_extension`
    // resolve, so a stored audio attachment reports the MIME the player used.
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .as_deref()
        .and_then(shared::workspace::audio_mime_for_extension)
        .unwrap_or("application/octet-stream")
        .to_string()
}

fn image_mime_type(path: &FilePath) -> String {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("tif") | Some("tiff") => "image/tiff",
        _ => "image/*",
    }
    .to_string()
}

pub(super) use super::swarm_routes::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::messaging::StreamSummaryPayload;

    #[test]
    fn classify_attachment_kind_accepts_supported_extensions() {
        let supported_extensions = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff"];
        for extension in supported_extensions {
            let path = std::path::PathBuf::from(format!("sample.{extension}"));
            assert!(
                classify_attachment_kind(&path).is_some(),
                "expected {extension} to be supported"
            );
        }
    }

    #[test]
    fn classify_attachment_kind_separates_audio_from_image() {
        // Audio is its own kind, not an image with a different extension: it
        // reaches the model as `input_audio`, and a misclassified clip would
        // ride the `image_url` part instead.
        for extension in [
            "mp3", "wav", "wave", "m4a", "aac", "flac", "ogg", "opus", "weba",
        ] {
            let path = std::path::PathBuf::from(format!("sample.{extension}"));
            assert_eq!(
                classify_attachment_kind(&path),
                Some(AttachmentKind::Audio),
                "expected .{extension} to classify as audio"
            );
        }
        // Case-insensitive, like the image and text sets.
        assert_eq!(
            classify_attachment_kind(&std::path::PathBuf::from("beat.WAV")),
            Some(AttachmentKind::Audio)
        );
        // Still refused: not audio, not image, not text.
        assert_eq!(
            classify_attachment_kind(&std::path::PathBuf::from("clip.mov")),
            None
        );
    }

    #[test]
    fn classify_attachment_kind_rejects_pdf() {
        let path = std::path::PathBuf::from("doc.pdf");
        assert!(
            classify_attachment_kind(&path).is_none(),
            "PDF attachments are no longer supported and should be rejected"
        );
    }

    #[test]
    fn wire_temperature_kills_the_f32_expansion_noise() {
        // 0.7_f32 serialized through serde_json expands to 0.699999988079071,
        // which the desktop showed verbatim in Session Settings — the rounded
        // wire value must match what the user configured/typed.
        assert_eq!(wire_temperature(f64::from(0.7_f32)), 0.7);
        assert_eq!(wire_temperature(f64::from(0.4_f32)), 0.4);
        assert_eq!(wire_temperature(f64::from(2.0_f32)), 2.0);
        assert_eq!(wire_temperature(f64::from(0.0_f32)), 0.0);
        // The JSON serialization of the rounded f64 is the clean short form.
        assert_eq!(
            serde_json::json!(wire_temperature(f64::from(0.7_f32))).to_string(),
            "0.7"
        );
    }

    #[test]
    fn wire_temperature_keeps_realistic_values_intact() {
        // 4-decimal precision must not mangle configured values inside the
        // valid range (config step is 0.1, but finer values are legal).
        assert_eq!(wire_temperature(0.75), 0.75);
        assert_eq!(wire_temperature(1.3333), 1.3333);
        assert_eq!(wire_temperature(0.00005), 0.0001);
        assert_eq!(wire_temperature(1.99995), 2.0);
    }

    #[test]
    fn session_info_maps_fork_lineage_from_metadata() {
        // The fork surface persists `oxagent.forked_from` (+ optional title
        // snapshot); the session rows the desktop thread list renders must
        // carry both so lineage survives a rename of either thread.
        let mut meta = SessionMetadata::new();
        meta.metadata.insert(
            shared::types::SESSION_FORKED_FROM_KEY.to_string(),
            serde_json::json!("session-source-1"),
        );
        meta.metadata.insert(
            shared::types::SESSION_FORKED_FROM_TITLE_KEY.to_string(),
            serde_json::json!("Original thread"),
        );
        let info = build_session_info_from_meta("s1", &Default::default(), 0, Some(meta), false);
        assert_eq!(info.forked_from.as_deref(), Some("session-source-1"));
        assert_eq!(info.forked_from_title.as_deref(), Some("Original thread"));

        // An untitled source persists only the id — title stays None.
        let mut partial = SessionMetadata::new();
        partial.metadata.insert(
            shared::types::SESSION_FORKED_FROM_KEY.to_string(),
            serde_json::json!("session-source-2"),
        );
        let info = build_session_info_from_meta("s2", &Default::default(), 0, Some(partial), false);
        assert_eq!(info.forked_from.as_deref(), Some("session-source-2"));
        assert!(info.forked_from_title.is_none());

        // A non-forked row keeps the wire byte-for-byte lean (no null keys).
        let plain = build_session_info_from_meta("s3", &Default::default(), 0, None, false);
        assert!(plain.forked_from.is_none() && plain.forked_from_title.is_none());
        let wire = serde_json::to_value(&plain).unwrap();
        assert!(wire.get("forked_from").is_none());
        assert!(wire.get("forked_from_title").is_none());
    }

    #[test]
    fn ingest_attachment_upload_preserves_image_excerpt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capture.jpg");
        std::fs::write(&path, b"jpeg").unwrap();

        let attachments = ingest_attachment_uploads(
            dir.path(),
            &[AttachmentUpload {
                path: path.to_string_lossy().to_string(),
                text_excerpt: Some("Dialog says timed out".to_string()),
            }],
        )
        .unwrap();

        assert_eq!(attachments.len(), 1);
        assert_eq!(
            attachments[0].text_excerpt.as_deref(),
            Some("Dialog says timed out")
        );
    }

    #[test]
    fn ingest_workspace_relative_text_file_is_referenced_in_place() {
        // The @-mention flow: a workspace-relative path to a text file. The
        // attachment must keep the real path (no copy under .oxagent/uploads/)
        // so the model's read/diff tools resolve the original file.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("docs").join("plan.md"), "# ship it\n").unwrap();

        let attachments = ingest_attachment_uploads(
            dir.path(),
            &[AttachmentUpload {
                path: "docs/plan.md".to_string(),
                text_excerpt: None,
            }],
        )
        .unwrap();

        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].kind, AttachmentKind::Text);
        assert_eq!(attachments[0].path, "docs/plan.md");
        assert_eq!(attachments[0].name, "plan.md");
        assert!(!dir.path().join(".oxagent").join("uploads").exists());
    }

    #[test]
    fn ingest_text_file_outside_the_workspace_is_copied_in() {
        // The attach-dialog flow for a text file from outside the workspace:
        // the persisted reference must be workspace-scoped, so the file is
        // copied under .oxagent/uploads/ like images.
        let outside = tempfile::tempdir().unwrap();
        let source = outside.path().join("notes.md");
        std::fs::write(&source, "notes\n").unwrap();
        let workspace = tempfile::tempdir().unwrap();

        let attachments = ingest_attachment_uploads(
            workspace.path(),
            &[AttachmentUpload {
                path: source.to_string_lossy().to_string(),
                text_excerpt: None,
            }],
        )
        .unwrap();

        assert_eq!(attachments[0].kind, AttachmentKind::Text);
        assert!(
            attachments[0].path.starts_with(".oxagent/uploads/"),
            "{}",
            attachments[0].path
        );
        assert!(attachments[0].path.ends_with("notes.md"));
        assert!(workspace
            .path()
            .join(".oxagent")
            .join("uploads")
            .join(attachments[0].path.trim_start_matches(".oxagent/uploads/"))
            .exists());
    }

    #[test]
    fn uploaded_browser_files_spool_like_ingested_ones() {
        let workspace = tempfile::tempdir().unwrap();

        let stored = store_uploaded_attachment(workspace.path(), "shot.png", b"\x89PNG").unwrap();
        assert_eq!(stored.name, "shot.png");
        assert_eq!(stored.mime_type.as_deref(), Some("image/png"));
        let staged = std::path::PathBuf::from(&stored.path);
        assert!(
            staged.starts_with(workspace.path().join(".oxagent").join("uploads")),
            "{}",
            staged.display()
        );
        assert_eq!(std::fs::read(&staged).unwrap(), b"\x89PNG");

        // An unsupported extension is refused with the ingest copy — the
        // composer refuses nothing the send path would refuse later.
        let error = store_uploaded_attachment(workspace.path(), "movie.mov", b"mov").unwrap_err();
        assert!(
            error.to_string().contains("Supported attachments"),
            "{error}"
        );

        // Empty bytes are refused before any file is written.
        let error = store_uploaded_attachment(workspace.path(), "shot.png", b"").unwrap_err();
        assert!(error.to_string().contains("empty"), "{error}");
    }

    #[test]
    fn ingest_rejects_unsupported_extensions_and_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("archive.zip"), b"zip").unwrap();
        let err = ingest_attachment_uploads(
            dir.path(),
            &[AttachmentUpload {
                path: "archive.zip".to_string(),
                text_excerpt: None,
            }],
        )
        .unwrap_err();
        assert!(err.to_string().contains("Supported attachments"), "{err}");

        let err = ingest_attachment_uploads(
            dir.path(),
            &[AttachmentUpload {
                path: "missing.md".to_string(),
                text_excerpt: None,
            }],
        )
        .unwrap_err();
        assert!(err.to_string().contains("not found"), "{err}");
    }

    #[test]
    fn attach_forwards_only_addressed_worker_activity_without_ending_parent() {
        let message = |name, parent: &str, swarm| {
            crate::protocol::GatewayMessage::event(
                name,
                serde_json::json!({
                    "session_id": "worker", "parent_session_id": parent, "swarm": swarm,
                    "activity": {"type": "run_completed"}
                }),
            )
        };
        let activity = crate::protocol::events::OXLOOP_EVENT;
        let swarm = serde_json::json!({"child_index": 1});
        assert_eq!(
            classify_oxloop_attach_stream(&message(activity, "parent", swarm.clone()), "parent"),
            Some((true, false))
        );
        assert_eq!(
            classify_oxloop_attach_stream(&message(activity, "other", swarm.clone()), "parent"),
            None
        );
        assert_eq!(
            classify_oxloop_attach_stream(
                &message(activity, "parent", serde_json::Value::Null),
                "parent"
            ),
            None
        );
        assert_eq!(
            classify_oxloop_attach_stream(
                &message(crate::protocol::events::RUN_COMPLETED, "parent", swarm),
                "parent"
            ),
            None
        );
    }

    fn swarm_event(name: &str, session_id: &str) -> crate::protocol::GatewayMessage {
        crate::protocol::GatewayMessage::event(
            name,
            serde_json::json!({ "session_id": session_id }),
        )
    }

    #[test]
    fn swarm_event_filter_forwards_progress_for_matching_session() {
        let msg = swarm_event(crate::protocol::events::SWARM_PROGRESS, "big-1");
        assert_eq!(swarm_event_for_session(&msg, "big-1"), Some(false));
    }

    #[test]
    fn swarm_event_filter_marks_completed_as_terminal() {
        let msg = swarm_event(crate::protocol::events::SWARM_COMPLETED, "big-1");
        // swarm.completed for this session → forward, then close the stream.
        assert_eq!(swarm_event_for_session(&msg, "big-1"), Some(true));
    }

    #[test]
    fn swarm_event_filter_drops_other_sessions() {
        // A progress event for a different Big Brain must not leak onto this
        // session's stream — the SSE handler would otherwise cross wires.
        let msg = swarm_event(crate::protocol::events::SWARM_PROGRESS, "big-2");
        assert_eq!(swarm_event_for_session(&msg, "big-1"), None);
    }

    #[test]
    fn swarm_event_filter_drops_unrelated_event_names() {
        // command.approval_requested, oxloop.event, etc. ride the same bus;
        // the swarm stream must not forward them.
        let msg = swarm_event(crate::protocol::events::OXLOOP_EVENT, "big-1");
        assert_eq!(swarm_event_for_session(&msg, "big-1"), None);
    }

    #[test]
    fn planner_failover_candidates_primary_first_then_sorted_bigs() {
        let mut config = config::Config::default();
        config.multi_agent.agents.clear();
        for (name, role, iterations) in [
            ("zeta", "big", 10usize),
            ("alpha", "big", 10),
            ("grug", "small", 10),
            ("weak", "big", 1),
        ] {
            config.multi_agent.agents.insert(
                name.to_string(),
                serde_json::from_value(serde_json::json!({
                    "name": name,
                    "role": role,
                    "provider": {
                        "base_url": "http://127.0.0.1:1",
                        "model": "m"
                    },
                    "behavior": {"max_iterations": iterations}
                }))
                .unwrap(),
            );
        }
        // Primary leads even when alphabetically last; the tail is
        // name-sorted, Small Brains and <2-iteration profiles are excluded.
        let candidates = planner_failover_candidates(&config, "zeta");
        assert_eq!(
            candidates,
            vec!["zeta".to_string(), "alpha".to_string()],
            "primary first, then sorted big brains only"
        );
        let candidates = planner_failover_candidates(&config, "alpha");
        assert_eq!(candidates.first().map(String::as_str), Some("alpha"));
        // The roster is primary-first regardless of the primary's own role
        // (the launch handler only ever passes a resolved Big Brain, but the
        // function itself does not re-filter the primary).
        assert_eq!(
            planner_failover_candidates(&config, "grug"),
            vec!["grug".to_string(), "alpha".to_string(), "zeta".to_string()]
        );
    }

    #[test]
    fn swarm_completion_requires_a_real_delegation() {
        let response = shared::types::AgentResponse {
            content: "I would delegate this".into(),
            tool_calls: None,
            tokens_used: Some(42),
            reasoning_content: None,
            files_changed: None,
            commits: None,
            budget_unverified_suites: None,
        };
        let error = swarm_completion_error(
            &response,
            &[shared::types::Message::tool("ok", "workspace")],
            &[],
        )
        .expect("a workspace-only run is not a swarm");
        assert!(error.contains("without delegating"));
    }

    #[test]
    fn swarm_completion_accepts_a_verified_no_op() {
        // The /goal-continuation shape: the planner audited the workspace
        // (several verification tool steps), found the pinned objective
        // already met, and delegated nothing. That is a completed run, not a
        // failed launch — live regression: an audit-only continuation with a
        // full verification transcript was stamped failed.
        let response = shared::types::AgentResponse {
            content: "audit complete, objective met".into(),
            tool_calls: None,
            tokens_used: Some(42),
            reasoning_content: None,
            files_changed: None,
            commits: None,
            budget_unverified_suites: None,
        };
        let messages = vec![
            shared::types::Message::tool("suite ran", "process_exec"),
            shared::types::Message::tool("module body", "read"),
            shared::types::Message::tool("readme check", "grep"),
        ];
        assert!(swarm_completion_error(&response, &messages, &[]).is_none());
    }

    #[test]
    fn swarm_completion_still_fails_a_no_op_without_verification() {
        // Below the verification-step floor the old guard still applies: a
        // planner that answers prose after (at most) a stray step never
        // touched the workspace enough to be trusted as a no-op.
        let response = shared::types::AgentResponse {
            content: "I would delegate this".into(),
            tool_calls: None,
            tokens_used: Some(42),
            reasoning_content: None,
            files_changed: None,
            commits: None,
            budget_unverified_suites: None,
        };
        let messages = vec![
            shared::types::Message::tool("ok", "glob"),
            shared::types::Message::tool("ok", "read"),
        ];
        let error = swarm_completion_error(&response, &messages, &[])
            .expect("an unverified no-op is not a completed swarm");
        assert!(error.contains("without delegating"));
    }

    #[test]
    fn swarm_completion_no_op_threshold_is_pinned_at_min_verified_steps() {
        // Phase 4 regression pin (docs/grug-swarm.md): the
        // verified-no-op completion path keys on
        // `MIN_VERIFIED_NOOP_TOOL_STEPS` real tool results — at the threshold
        // a no-delegation run completes; one step below it fails. Written
        // against the constant so a deliberate threshold change moves the
        // test, and an accidental one fails it.
        let response = shared::types::AgentResponse {
            content: "nothing to delegate".into(),
            tool_calls: None,
            tokens_used: Some(42),
            reasoning_content: None,
            files_changed: None,
            commits: None,
            budget_unverified_suites: None,
        };
        let steps = |count: usize| {
            (0..count)
                .map(|i| shared::types::Message::tool(format!("step {i}"), "read"))
                .collect::<Vec<_>>()
        };
        assert!(
            swarm_completion_error(
                &response,
                &steps(crate::http::swarm_routes::MIN_VERIFIED_NOOP_TOOL_STEPS),
                &[]
            )
            .is_none(),
            "exactly the threshold of tool steps is a verified no-op"
        );
        let error = swarm_completion_error(
            &response,
            &steps(crate::http::swarm_routes::MIN_VERIFIED_NOOP_TOOL_STEPS - 1),
            &[],
        )
        .expect("one step below the threshold is an unverified no-op");
        assert!(error.contains("without delegating"));
    }

    #[test]
    fn swarm_completion_rejects_iteration_exhaustion_after_delegating() {
        let response = shared::types::AgentResponse {
            content: "iteration limit".into(),
            tool_calls: None,
            tokens_used: None,
            reasoning_content: None,
            files_changed: None,
            commits: None,
            budget_unverified_suites: None,
        };
        let error = swarm_completion_error(
            &response,
            &[shared::types::Message::tool("child result", "swarm_spawn")],
            &[],
        )
        .expect("a max-iteration run is not complete");
        assert!(error.contains("iteration budget"));
    }

    #[test]
    fn swarm_completion_accepts_successful_child_results() {
        let response = shared::types::AgentResponse {
            content: "integrated result".into(),
            tool_calls: None,
            tokens_used: Some(42),
            reasoning_content: None,
            files_changed: None,
            commits: None,
            budget_unverified_suites: None,
        };
        assert!(swarm_completion_error(
            &response,
            &[shared::types::Message::tool("child result", "swarm_spawn")],
            &[],
        )
        .is_none());
    }

    /// A minimal child row for completion-check tests — only `status` matters
    /// to the criterion under test.
    fn child_row(status: &str, child_index: i64) -> runtime::memory::sqlite::SwarmChildRow {
        runtime::memory::sqlite::SwarmChildRow {
            run_id: "run".to_string(),
            child_session_id: format!("child-{child_index}"),
            wave_index: 1,
            child_index,
            specialist: "grug".to_string(),
            task: "task".to_string(),
            status: status.to_string(),
            artifact_ref: None,
            artifact_commit: None,
            integration_state: "no_changes".to_string(),
            steps: None,
            tool_timeline_json: None,
            pending_approval_json: None,
        }
    }

    /// A message carrying one `swarm_spawn` tool result with `error` set — the
    /// shape a batched wave produces when any child in it fails.
    fn errored_delegation_message() -> shared::types::Message {
        let mut message = shared::types::Message::tool("wave result", "swarm_spawn");
        if let Some(results) = message.tool_results.as_mut() {
            results[0].error = Some("child provider died".to_string());
        }
        message
    }

    #[test]
    fn swarm_completion_accepts_partial_failure_when_a_child_completed() {
        // The live regression: one batched swarm_spawn (whole wave errored
        // because one child's provider died) while the persisted rows show
        // seven children completed and the planner recovered the eighth.
        // Delivery happened — the run must report completed.
        let response = shared::types::AgentResponse {
            content: "integrated result".into(),
            tool_calls: None,
            tokens_used: Some(42),
            reasoning_content: None,
            files_changed: None,
            commits: None,
            budget_unverified_suites: None,
        };
        let children = vec![
            child_row("completed", 1),
            child_row("completed", 2),
            child_row("failed", 8),
        ];
        assert!(
            swarm_completion_error(&response, &[errored_delegation_message()], &children).is_none()
        );
    }

    #[test]
    fn swarm_completion_fails_when_every_child_failed() {
        let response = shared::types::AgentResponse {
            content: "nothing shipped".into(),
            tool_calls: None,
            tokens_used: Some(42),
            reasoning_content: None,
            files_changed: None,
            commits: None,
            budget_unverified_suites: None,
        };
        let children = vec![child_row("failed", 1), child_row("failed", 2)];
        let error = swarm_completion_error(&response, &[errored_delegation_message()], &children)
            .expect("a run where every child failed did not deliver");
        assert!(error.contains("did not complete a child"), "{error}");
    }

    #[test]
    fn swarm_completion_keeps_wave_level_fallback_without_child_rows() {
        // No persisted child rows (legacy read failure) — the old wave-level
        // check still fails an all-errored delegation.
        let response = shared::types::AgentResponse {
            content: "unknown state".into(),
            tool_calls: None,
            tokens_used: Some(42),
            reasoning_content: None,
            files_changed: None,
            commits: None,
            budget_unverified_suites: None,
        };
        assert!(swarm_completion_error(&response, &[errored_delegation_message()], &[]).is_some());
    }

    fn mutating_planner_message() -> shared::types::Message {
        let mut message = shared::types::Message::assistant("patching the workspace");
        message.tool_calls = Some(vec![shared::types::ToolCall {
            id: "call-1".to_string(),
            name: "workspace_patch".to_string(),
            arguments: serde_json::json!({}),
        }]);
        message
    }

    #[test]
    fn fold_failure_reality_names_delivered_children_and_planner_mutations() {
        // The failed-but-delivered shape (live: a planner recovered from a
        // dead child by building the deliverable itself): the failure verdict
        // must carry the delivered-work facts, not just the dead child's
        // error.
        let mut delivered = child_row("completed", 1);
        delivered.artifact_commit = Some("abc1234".to_string());
        let children = vec![delivered, child_row("failed", 2)];
        let messages = vec![mutating_planner_message(), errored_delegation_message()];
        let folded =
            fold_failure_reality("boom (planners tried: a)".to_string(), &messages, &children);
        assert!(folded.contains("boom (planners tried: a)"), "{folded}");
        assert!(folded.contains("1 child(ren) DID complete"), "{folded}");
        assert!(folded.contains("commit abc1234"), "{folded}");
        assert!(folded.contains("file-mutation tool call(s)"), "{folded}");
    }

    #[test]
    fn failure_verdict_folds_planner_mutations_into_the_summary() {
        // All children failed, but the planner's own transcript shows real
        // file mutations — the "failed but delivered" signal rides the error.
        let response = shared::types::AgentResponse {
            content: "recovered by hand".into(),
            tool_calls: None,
            tokens_used: Some(42),
            reasoning_content: None,
            files_changed: None,
            commits: None,
            budget_unverified_suites: None,
        };
        let error = swarm_completion_error(
            &response,
            &[mutating_planner_message(), errored_delegation_message()],
            &[child_row("failed", 1)],
        )
        .expect("every child failed");
        assert!(error.contains("did not complete a child"), "{error}");
        assert!(error.contains("file-mutation tool call(s)"), "{error}");
    }

    #[test]
    fn fold_failure_reality_stays_silent_without_delivered_work() {
        let folded = fold_failure_reality("boom".to_string(), &[errored_delegation_message()], &[]);
        assert_eq!(folded, "boom");
    }

    // ── SSE token-sink byte-identical serialization test ───────────────────
    //
    // Byte-exact instrumentation for the SSE token sink: each event's `data:`
    // JSON is serialized from a typed struct straight to the frame string (no
    // intermediate `serde_json::Value` map). The wire shape is a behavior
    // contract — the Tauri bridge parses these frames — so these tests pin the
    // serialized payloads for delta, done, stopped, and error events.

    #[test]
    fn activity_event_serializes_with_type_tag_and_sequence() {
        // The SSE event name is activity.type_name(); the data is the full
        // AgentActivityEvent serialized. The frontend dispatches on
        // activity.type, so the tag + sequence must be present and stable.
        let event = shared::activity::AgentActivityEvent {
            transcript_attempt: None,
            schema_version: shared::activity::AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 42,
            session_id: "s1".into(),
            run_id: "r1".into(),
            parent_session_id: None,
            swarm: None,
            timestamp: chrono::Utc::now(),
            activity: shared::activity::AgentActivity::ContentDelta {
                delta: "Hel".into(),
                accumulated: "Hello".into(),
                accumulated_truncated: false,
                delta_only: false,
            },
            durable: false,
        };
        let v = serde_json::to_value(&event).unwrap();
        assert_eq!(v["activity"]["type"], "content_delta");
        assert_eq!(v["activity"]["delta"], "Hel");
        assert_eq!(v["activity"]["accumulated"], "Hello");
        assert_eq!(v["sequence"], 42);
        assert_eq!(v["schema_version"], 1);
        assert_eq!(v["durable"], false);
    }

    #[test]
    fn summary_payload_skips_none_fields() {
        let typed = serde_json::to_string(&StreamSummaryPayload {
            agent: None,
            tokens_used: None,
            routed: None,
            files_changed: None,
            history_messages: None,
            commits: None,
            budget_unverified_suites: None,
        })
        .unwrap();
        assert_eq!(typed, "{}", "summary with no data renders empty object");

        let typed = serde_json::to_string(&StreamSummaryPayload {
            agent: Some("glm"),
            tokens_used: Some(123),
            routed: None,
            files_changed: None,
            history_messages: None,
            commits: None,
            budget_unverified_suites: None,
        })
        .unwrap();
        assert!(typed.contains("\"agent\":\"glm\""));
        assert!(typed.contains("\"tokens_used\":123"));

        // A routed turn's summary carries the decision + pin facts.
        let typed = serde_json::to_string(&StreamSummaryPayload {
            agent: Some("glm"),
            tokens_used: Some(123),
            routed: Some(serde_json::json!({
                "chosen_agent": "glm",
                "strategy": "deterministic",
                "pinned": true,
            })),
            files_changed: Some(vec!["src/main.js".to_string()]),
            history_messages: Some(262),
            commits: Some(vec!["1a2b3c4 Stamp me".to_string()]),
            budget_unverified_suites: None,
        })
        .unwrap();
        assert!(typed.contains("\"routed\":{\"chosen_agent\":\"glm\""));
        // The files-touched signal rides the same payload — an
        // empty list must survive (it is the drift signal), so the field only
        // skips on None, never on an empty vec.
        assert!(typed.contains("\"files_changed\":[\"src/main.js\"]"));
        // The transcript-depth drift signal rides the terminal
        // summary of a real run.
        assert!(typed.contains("\"history_messages\":262"));
        // The landing signal rides the same payload.
        assert!(typed.contains("\"commits\":[\"1a2b3c4 Stamp me\"]"));
    }
}
