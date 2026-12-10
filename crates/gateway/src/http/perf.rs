//! Repeatable serialization micro-benchmarks for the REST response helpers.
#![cfg(test)]
//!
//! These measure the two strategies that the gateway uses to turn a payload
//! into an HTTP response body:
//!
//! 1. **Two-pass (`json_value` path)** — `serde_json::json!(...)` builds a
//!    `serde_json::Value` tree (allocating a `Map` plus one `String`/`Vec` per
//!    field), then `Json(value).into_response()` serializes that `Value` tree
//!    to bytes. This is the legacy shape still used at ~119 REST call sites
//!    via `json_value(serde_json::json!({ ... }))`.
//! 2. **Single-pass (`json_response` path)** — `serde_json::to_vec(&payload)`
//!    walks the struct once, writing straight to a `Vec<u8>`.
//!
//! Run with: `cargo test -p gateway --release -- --nocapture --test-threads=1 perf_bench`
//! (gated behind `OXAGENT_PERF_BENCH=1` so it never runs in normal `cargo test`).

use std::time::{Duration, Instant};

use serde::Serialize;

/// Realistic `GET /api/v1/sessions` list payload: a wrapper object holding a
/// `Vec` of `SessionInfo`-shaped rows. Each row mirrors the field count and
/// type mix of `shared::api::SessionInfo` (12 fields: scalars, Options, a few
/// Strings) so the allocation profile matches production responses.
#[derive(Serialize)]
struct SessionListPayload {
    sessions: Vec<SessionInfoRow>,
    total: usize,
}

#[derive(Serialize)]
struct SessionInfoRow {
    session_id: String,
    title: String,
    preview: String,
    message_count: usize,
    created_at: Option<String>,
    updated_at: Option<String>,
    pinned: bool,
    archived: bool,
    pending_work_count: usize,
    agent_id: Option<String>,
    project_root: Option<String>,
}

fn sample_payload(rows: usize) -> SessionListPayload {
    let sessions = (0..rows)
        .map(|i| SessionInfoRow {
            session_id: format!("sess-{i:04x}-abcd-1234-5678"),
            title: format!("Benchmark run #{i} — oxmark-14 evaluation"),
            preview: format!("Running task {i} of 14 on model qwen-32b..."),
            message_count: i * 3,
            created_at: Some("2026-07-22T12:00:00Z".to_string()),
            updated_at: Some("2026-07-22T12:05:30Z".to_string()),
            pinned: i % 7 == 0,
            archived: false,
            pending_work_count: i % 4,
            agent_id: Some(format!("agent-{}", i % 3)),
            project_root: Some("/workspace/oxagent".to_string()),
        })
        .collect();
    SessionListPayload {
        sessions,
        total: rows,
    }
}

/// Build the `serde_json::Value` exactly the way the call sites do (the
/// `serde_json::json!({ ... })` macro desugars to `to_value` on a map literal).
fn build_value(payload: &SessionListPayload) -> serde_json::Value {
    serde_json::json!({ "sessions": payload.sessions, "total": payload.total })
}

/// Drain an axum response body to owned bytes (async in axum 0.7).
async fn body_bytes(response: axum::response::Response) -> Vec<u8> {
    axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec()
}

/// Run `f` for `iters` iterations, warm up first, and return
/// (median, p95) per-iteration duration.
fn bench<F: FnMut()>(label: &str, iters: usize, mut f: F) -> (Duration, Duration) {
    // Warm up (force lazy init, JIT branch prediction, etc.).
    for _ in 0..max(100, iters / 10) {
        f();
    }

    let mut samples: Vec<Duration> = Vec::with_capacity(iters);
    for _ in 0..iters {
        let start = Instant::now();
        f();
        samples.push(start.elapsed());
    }
    samples.sort();
    let mid = samples.len() / 2;
    let median = samples[mid];
    let p95 = samples[(samples.len() * 95) / 100];
    eprintln!("  {label:36} median={median:?}  p95={p95:?}  (n={iters})");
    std::hint::black_box((median, p95));
    (median, p95)
}

use std::cmp::max;

// A micro-benchmark, not a CI test: it self-skips unless explicitly armed, so
// `#[ignore]` keeps it out of the pass/fail counts while `--ignored` still
// reaches it.
#[ignore = "micro-benchmark: run with OXAGENT_PERF_BENCH=1 cargo test -p gateway --release perf_bench -- --ignored --nocapture"]
#[test]
fn perf_bench_serialization() {
    use super::{json_response, json_value};
    if std::env::var("OXAGENT_PERF_BENCH").is_err() {
        eprintln!(
            "perf_bench_serialization: skipped (set OXAGENT_PERF_BENCH=1 to run). \
             Normal cargo test never exercises this."
        );
        return;
    }

    eprintln!("\n=== REST response serialization benchmark ===");
    eprintln!("Comparing the two response-building strategies:\n");
    eprintln!("  A. json_value(json!(...))   — build Value tree + BytesMut writer");
    eprintln!("  C. json_response(&struct)  — single-pass to_vec, no Value tree\n");

    let rt = tokio::runtime::Runtime::new().unwrap();

    for &rows in &[1usize, 25, 100] {
        let payload = sample_payload(rows);
        let iters = 5_000;

        eprintln!(
            "-- payload: {rows} session rows (≈{size} bytes JSON) --",
            size = {
                let v = serde_json::to_value(&payload).unwrap();
                serde_json::to_string(&v).unwrap().len()
            }
        );

        // Path A: legacy json_value(json!(...)) — the current call shape at
        // the unmigrated REST endpoints.
        let (a_med, a_p95) = bench(&format!("A json_value         x{rows}"), iters, || {
            let value = build_value(&payload);
            let response = json_value(value);
            let bytes = rt.block_on(body_bytes(response));
            std::hint::black_box(bytes);
        });

        // Path C: json_response(&struct) — single-pass, no Value tree. This is
        // the migrated shape used by the list/get/benchmark endpoints.
        let (c_med, c_p95) = bench(&format!("C json_response      x{rows}"), iters, || {
            let response = json_response(&payload);
            let bytes = rt.block_on(body_bytes(response));
            std::hint::black_box(bytes);
        });

        // Sanity: both paths must produce the same JSON value. Key order
        // differs (the Value path sorts keys; the struct path preserves
        // declaration order), so compare parsed values, not raw bytes.
        let a = rt.block_on(body_bytes(json_value(build_value(&payload))));
        let c = rt.block_on(body_bytes(json_response(&payload)));
        let a_val: serde_json::Value = serde_json::from_slice(&a).unwrap();
        let c_val: serde_json::Value = serde_json::from_slice(&c).unwrap();
        assert_eq!(a_val, c_val, "A and C must be value-equal");

        eprintln!(
            "  → C vs A: {:.2}x median ({:.0}% faster)\n",
            a_med.as_nanos() as f64 / c_med.as_nanos() as f64,
            (a_med.as_nanos() as f64 / c_med.as_nanos() as f64 - 1.0) * 100.0,
        );
        let _ = (a_p95, c_p95);
    }
}

// ─── Content-delta frame size: `accumulated` vs delta-only ───

/// What `accumulated` on a [`shared::activity::AgentActivity::ContentDelta`]
/// costs the SSE stream.
///
/// The delta variants carry BOTH the incremental `delta` and the
/// `accumulated` text (the recovery snapshot that lets a client which missed a
/// frame resynchronize). The runner caps the snapshot at
/// `MAX_LIVE_ACCUMULATED_CHARS` (1024 chars — see
/// `crates/agent/src/turn_source.rs`), so the O(n²) that a full-answer
/// snapshot would produce is already bounded — but the bound is per FRAME, and
/// the frame count grows with the answer: a long answer streamed in small
/// chunks ships roughly (frames × cap) bytes of snapshot on top of the answer
/// itself.
///
/// This measures that overhead against the delta-only shape a client that
/// accumulates locally would need, so the "is `delta_mode` worth a second wire
/// shape?" question is answered with numbers rather than intuition. Both
/// shapes are serialized through the real envelope type; only the transient
/// payload differs.
#[ignore = "measurement: run with OXAGENT_PERF_BENCH=1 cargo test -p gateway --release content_delta_accumulated_overhead -- --ignored --nocapture"]
#[test]
fn content_delta_accumulated_overhead() {
    use shared::activity::{AgentActivity, AgentActivityEvent, AGENT_ACTIVITY_SCHEMA_VERSION};

    if std::env::var("OXAGENT_PERF_BENCH").is_err() {
        eprintln!("content_delta_accumulated_overhead: skipped (set OXAGENT_PERF_BENCH=1 to run).");
        return;
    }

    const CAP: usize = 1024; // MAX_LIVE_ACCUMULATED_CHARS
    let envelope = |activity: AgentActivity| AgentActivityEvent {
        transcript_attempt: None,
        schema_version: AGENT_ACTIVITY_SCHEMA_VERSION,
        sequence: 1,
        session_id: "sess-0123456789abcdef".into(),
        run_id: "run-0123456789abcdef".into(),
        parent_session_id: None,
        swarm: None,
        timestamp: "2026-09-12T10:00:00Z".parse().unwrap(),
        activity,
        durable: true,
    };
    let size = |activity: AgentActivity| serde_json::to_string(&envelope(activity)).unwrap().len();

    eprintln!("\n=== content_delta frame cost: accumulated vs delta-only ===");
    eprintln!("(snapshot cap {CAP} chars — the runner's MAX_LIVE_ACCUMULATED_CHARS)\n");
    eprintln!(
        "  {:>9} {:>7} {:>8} {:>12} {:>12} {:>8}",
        "answer", "chunk", "frames", "with-acc", "delta-only", "ratio"
    );
    for &answer_chars in &[4_096usize, 16_384, 65_536] {
        for &chunk_chars in &[1usize, 8, 64, 256] {
            let frames = answer_chars / chunk_chars;
            let mut with_accumulated = 0usize;
            let mut delta_only = 0usize;
            let mut sent = 0usize;
            for index in 0..frames {
                sent = (sent + chunk_chars).min(answer_chars);
                let delta = "x".repeat(chunk_chars);
                // The recovery snapshot is the capped TAIL of what has been
                // sent — exactly what the runner emits.
                let snapshot: String = "x".repeat(sent.min(CAP));
                with_accumulated += size(AgentActivity::ContentDelta {
                    delta: delta.clone(),
                    accumulated: snapshot,
                    accumulated_truncated: sent > CAP,
                    delta_only: false,
                });
                delta_only += size(AgentActivity::ContentDelta {
                    delta,
                    accumulated: String::new(),
                    accumulated_truncated: false,
                    delta_only: false,
                });
                let _ = index;
            }
            eprintln!(
                "  {:>9} {:>7} {:>8} {:>12} {:>12} {:>7.1}x",
                answer_chars,
                chunk_chars,
                frames,
                with_accumulated,
                delta_only,
                with_accumulated as f64 / delta_only as f64
            );
        }
    }
    eprintln!(
        "\n  The snapshot dominates once frames > cap/chunk: the stream carries a \
         ~{CAP}-char copy per frame regardless of the answer's size.\n"
    );
}
