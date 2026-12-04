//! The global events surface: one authenticated stream (and a JSON replay
//! read) over the gateway bus's **channel-level** events — run terminals,
//! swarm progress/notes, router decisions, goal lifecycle, approval mirrors.
//! The per-run `oxloop.event` activity envelope is deliberately excluded:
//! those frames are the per-run streams' payload (`/sessions/:id/oxloop/events`
//! and the send streams), and folding a token-delta firehose into a
//! channel-level surface would bury the signal it exists to carry.
//!
//! Cursor semantics mirror the per-run replay surface (see
//! `session_api::oxloop_events_stream`): every publish carries a monotonic
//! `seq` (the SSE frame `id:`); a reconnecting client sends `Last-Event-ID`
//! (native `EventSource`) or `?since_seq=` and first receives the ring's
//! channel events past its cursor, then the live tail skips anything at or
//! below the frontier — replay + live never duplicate. A gap wider than
//! `BUS_REPLAY_WINDOW` degrades to one `resync.required` frame instead of a
//! truncated slice. `GET /api/v1/events/replay` is the same ring as plain
//! JSON, for poll-shaped clients (the desktop's bus watcher).

use super::json_value;
use super::session_api::parse_replay_cursor;
use super::TransportState;
use axum::extract::{Query, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use std::collections::HashMap;
use std::convert::Infallible;
use tokio_stream::wrappers::ReceiverStream;

use crate::event_bus;

/// `GET /api/v1/events` — the channel-level SSE stream. Live-only without a
/// cursor; cursor-gated replay + gapless live tail with one. The stream never
/// closes on its own (there is no per-run terminal here) — clients hang up
/// when they leave.
pub(super) async fn global_events_stream(
    State(state): State<TransportState>,
    headers: axum::http::HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let cursor = match parse_replay_cursor(&headers, &params) {
        Ok(cursor) => cursor.map(|value| value.max(0) as u64),
        Err(response) => return response,
    };
    // Subscribe BEFORE reading the ring (the #1162 gapless ordering): nothing
    // can publish between the replay read and the live subscription.
    let mut bus = state.event_tx.subscribe();
    let batch = state
        .bus_replay
        .replay_after(cursor.unwrap_or(0), event_bus::BUS_REPLAY_WINDOW);

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    tokio::spawn(async move {
        if batch.overflow {
            // Never guess across a gap: the client refetches authoritative
            // state via REST and reconnects fresh.
            let frame = Event::default()
                .event("resync.required")
                .data("{\"reason\":\"replay window exceeded\"}");
            let _ = tx.send(Ok(frame)).await;
            return;
        }
        for entry in &batch.entries {
            let frame = Event::default()
                .event(entry.name.as_str())
                .id(entry.seq.to_string())
                .data(&*entry.data_json);
            if tx.send(Ok(frame)).await.is_err() {
                return;
            }
        }
        let mut live_skip = batch.entries.last().map(|entry| entry.seq).or(cursor);
        loop {
            match bus.recv().await {
                Ok(message) => {
                    if message.seq <= live_skip.unwrap_or(0) {
                        continue;
                    }
                    let name = message.event().name.as_str();
                    if !event_bus::is_channel_event(name) {
                        continue;
                    }
                    live_skip = Some(message.seq);
                    let frame = Event::default()
                        .event(name)
                        .id(message.seq.to_string())
                        .data(&*message.data_json);
                    if tx.send(Ok(frame)).await.is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(
                        skipped,
                        "global event stream lagged; skipped events lost, stream continues"
                    );
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// `GET /api/v1/events/replay?since_seq=N[&limit=M]` — the ring as plain
/// JSON, for poll-shaped clients (the desktop bus watcher). Same allowlist,
/// same overflow semantics, expressed as a flag.
pub(super) async fn global_events_replay(
    State(state): State<TransportState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let since = match params.get("since_seq") {
        Some(raw) => match raw.trim().parse::<u64>() {
            Ok(value) => value,
            Err(_) => {
                return super::json_error(
                    axum::http::StatusCode::BAD_REQUEST,
                    format!("invalid replay cursor '{raw}' — expected an integer seq"),
                )
            }
        },
        None => 0,
    };
    let limit = match params.get("limit") {
        Some(raw) => match raw.trim().parse::<usize>() {
            Ok(value) if value > 0 => value.min(event_bus::BUS_REPLAY_WINDOW),
            _ => {
                return super::json_error(
                    axum::http::StatusCode::BAD_REQUEST,
                    "invalid limit — expected a positive integer",
                )
            }
        },
        None => event_bus::BUS_REPLAY_WINDOW,
    };
    let batch = state.bus_replay.replay_after(since, limit);
    let events: Vec<serde_json::Value> = batch
        .entries
        .iter()
        .map(|entry| {
            serde_json::json!({
                "seq": entry.seq,
                "name": entry.name,
                "data": serde_json::from_str::<serde_json::Value>(&entry.data_json)
                    .unwrap_or(serde_json::Value::Null),
            })
        })
        .collect();
    json_value(serde_json::json!({
        "events": events,
        "overflow": batch.overflow,
        "last_seq": batch.last_seq,
    }))
}
