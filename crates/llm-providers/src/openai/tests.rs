use super::*;

#[test]
fn model_404_hint_names_the_configured_model_and_nearest_ids() {
    // The alpha-expiry phrasing from telemetry: a 404 on a retired id must
    // name the configured model and point at the nearest catalog ids — the
    // fix is a picker edit, not an investigation.
    let hint = model_404_hint(reqwest::StatusCode::NOT_FOUND, Some("z-ai/glm-5.3-flash"));
    assert!(
        hint.contains("Configured model: 'z-ai/glm-5.3-flash'"),
        "{hint}"
    );
    assert!(hint.contains("did you mean 'glm-5.3'"), "{hint}");
    // A 404 on an id the catalog cannot match still names the configured
    // model, and says honestly that nothing resembles it.
    let hint = model_404_hint(
        reqwest::StatusCode::NOT_FOUND,
        Some("stealth/space-bunny-alpha"),
    );
    assert!(
        hint.contains("Configured model: 'stealth/space-bunny-alpha'"),
        "{hint}"
    );
    assert!(hint.contains("no known-model id resembles it"), "{hint}");
    // Non-404 statuses and blank model fields stay hint-free: the
    // classifier (context overflow, Z.AI billing) owns those messages.
    assert_eq!(
        model_404_hint(reqwest::StatusCode::BAD_REQUEST, Some("glm-5.3")),
        ""
    );
    assert_eq!(model_404_hint(reqwest::StatusCode::NOT_FOUND, Some("")), "");
    assert_eq!(model_404_hint(reqwest::StatusCode::NOT_FOUND, None), "");
}

#[test]
fn test_sanitize_response_content() {
    let sanitized = OpenAIProvider::sanitize_response_content("\nhello<|im_end|>\n".to_string());
    assert_eq!(sanitized, "hello");
}

#[tokio::test]
async fn test_sse_chunk_stream_parses_frames_incrementally() {
    // A realistic two-token SSE body. We deliberately split it across
    // several byte chunks — including a chunk that breaks a frame in the
    // middle of the `data:` line — to verify the incremental parser buffers
    // partial frames and flushes them only once complete.
    let frame1 = "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hel\"},\"finish_reason\":null}]}\n\n";
    let frame2 = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"},\"finish_reason\":null}]}\n\n";
    let frame3 = "data: [DONE]\n\n";

    // Split frame2 across two chunks mid-line to exercise the buffer.
    let chunks: Vec<bytes::Bytes> = vec![
        frame1[..30].into(),                // partial frame1
        frame1[30..].into(),                // rest of frame1
        frame2[..frame2.len() - 10].into(), // partial frame2
        frame2[frame2.len() - 10..].into(), // rest of frame2
        frame3.into(),
    ];
    let byte_stream = futures::stream::iter(chunks.into_iter().map(Ok::<_, reqwest::Error>));

    let results: Vec<_> = parse_sse_chunk_stream(byte_stream).collect().await;

    // Three chunks: "Hel", "lo", and the terminal [DONE] with finish_reason.
    assert_eq!(results.len(), 3, "expected exactly 3 parsed chunks");
    assert!(results.iter().all(|r| r.is_ok()));

    let deltas: Vec<String> = results
        .iter()
        .map(|r| {
            r.as_ref()
                .unwrap()
                .delta
                .content
                .clone()
                .unwrap_or_default()
        })
        .collect();
    assert_eq!(deltas[0], "Hel");
    assert_eq!(deltas[1], "lo");
    assert!(deltas[2].is_empty());

    // The terminal chunk carries finish_reason = "stop".
    assert_eq!(
        results[2].as_ref().unwrap().finish_reason.as_deref(),
        Some("stop")
    );
}

#[tokio::test]
async fn test_sse_chunk_stream_parses_multiple_frames_in_one_chunk() {
    // A single network chunk carrying several complete frames (the common
    // case once the model is generating fast). The drain loop must parse
    // every `data:` line in the buffer without dropping or duplicating any.
    // This pins the slice-then-drain ordering: the line is parsed as a
    // borrowed slice before the bytes are removed, so no frame is lost.
    let frame_a = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"A\"},\"finish_reason\":null}]}\n\n";
    let frame_b = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"B\"},\"finish_reason\":null}]}\n\n";
    let frame_c = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"C\"},\"finish_reason\":null}]}\n\n";
    let frame_done = "data: [DONE]\n\n";

    // All four frames arrive in one chunk.
    let combined = format!("{frame_a}{frame_b}{frame_c}{frame_done}");
    let chunks: Vec<bytes::Bytes> = vec![combined.into()];
    let byte_stream = futures::stream::iter(chunks.into_iter().map(Ok::<_, reqwest::Error>));

    let results: Vec<_> = parse_sse_chunk_stream(byte_stream).collect().await;

    // Four chunks: "A", "B", "C", then [DONE] — order and count preserved.
    assert_eq!(
        results.len(),
        4,
        "every frame in the combined chunk must parse"
    );
    let deltas: Vec<&str> = results
        .iter()
        .map(|r| r.as_ref().unwrap().delta.content.as_deref().unwrap_or(""))
        .collect();
    assert_eq!(deltas, vec!["A", "B", "C", ""]);
}

#[tokio::test]
async fn test_sse_chunk_stream_skips_blank_and_keepalive_lines() {
    // Blank lines, comments (`: keep-alive`), and empty data lines must be
    // skipped without yielding — they're SSE plumbing, not model output.
    let body = ": keep-alive\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n";
    let byte_stream = futures::stream::iter(
        vec![bytes::Bytes::from(body)]
            .into_iter()
            .map(Ok::<_, reqwest::Error>),
    );

    let results: Vec<_> = parse_sse_chunk_stream(byte_stream).collect().await;

    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0].as_ref().unwrap().delta.content.as_deref(),
        Some("ok")
    );
}

/// Keep-alive comment bytes every `every` milliseconds, `count` of them, then
/// end-of-stream — the wire shape of a provider that holds a warm connection
/// (SSE comments) while the model produces nothing.
fn keepalive_byte_stream(
    count: usize,
    every: Duration,
) -> impl futures::Stream<Item = reqwest::Result<bytes::Bytes>> {
    futures::stream::unfold(0u32, move |i| async move {
        if i >= count as u32 {
            return None;
        }
        tokio::time::sleep(every).await;
        Some((
            Ok::<_, reqwest::Error>(bytes::Bytes::from(": keep-alive\n\n")),
            i + 1,
        ))
    })
}

#[tokio::test]
async fn heartbeat_chunks_surface_on_a_warm_but_silent_stream() {
    // Comment keep-alives every 20 ms, announce window 50 ms, repeat 30 ms:
    // the first ~50 ms must stay silent (a normal token gap), then heartbeats
    // flow at the repeat cadence for as long as the silence lasts. Every
    // surfaced chunk must carry no output — it is liveness evidence, and the
    // stall watchdog must never read it as progress.
    let schedule = HeartbeatSchedule {
        announce_after: Duration::from_millis(50),
        repeat_every: Duration::from_millis(30),
    };
    let parsed = parse_sse_chunk_stream_with(
        keepalive_byte_stream(12, Duration::from_millis(20)),
        schedule,
    );
    futures::pin_mut!(parsed);

    let mut heartbeats = 0usize;
    while let Some(item) = tokio::time::timeout(Duration::from_secs(2), parsed.next())
        .await
        .expect("parser must terminate with the byte stream")
    {
        let chunk = item.expect("keep-alive stream must not error");
        assert!(
            !chunk.carries_output(),
            "a surfaced heartbeat must never carry output: {chunk:?}"
        );
        heartbeats += 1;
    }
    assert!(
        heartbeats >= 2,
        "a 240 ms warm silence at a 50 ms announce must surface heartbeats, got {heartbeats}"
    );
}

#[tokio::test]
async fn steady_output_suppresses_heartbeat_chunks() {
    // Real tokens every 20 ms against a 50 ms announce window: the silence
    // clock keeps resetting, so no heartbeat may ever surface between them.
    let schedule = HeartbeatSchedule {
        announce_after: Duration::from_millis(50),
        repeat_every: Duration::from_millis(30),
    };
    // One token SSE frame every 20 ms — real output, so the silence clock
    // never rebuilds.
    let token_sse = futures::stream::unfold(0u32, |i| async move {
        if i >= 10 {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        let line = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"t\"},\"finish_reason\":null}]}\n\n";
        Some((Ok::<_, reqwest::Error>(bytes::Bytes::from(line)), i + 1))
    });
    let parsed = parse_sse_chunk_stream_with(token_sse, schedule);
    futures::pin_mut!(parsed);

    let mut chunks = 0usize;
    while let Some(item) = tokio::time::timeout(Duration::from_secs(2), parsed.next())
        .await
        .expect("parser must terminate with the byte stream")
    {
        let chunk = item.expect("token stream must not error");
        assert!(chunk.carries_output(), "only real tokens may surface");
        chunks += 1;
    }
    assert_eq!(chunks, 10, "every token must pass through, none replaced");
}

#[tokio::test]
async fn heartbeats_resume_only_after_the_silence_rebuilds() {
    // A token lands mid-stream: the silence clock resets, so heartbeats stop
    // until the announce window elapses again — and none may appear before
    // the token that ended the first (short) quiet stretch.
    //
    // The windows are deliberately wide relative to the keep-alive cadence:
    // tokio sleeps fire late (never early) when the test process is starved
    // by parallel builds, and late keep-alives stretch the quiet stretches —
    // a tight schedule lets real elapsed time cross the announce boundary
    // before the token, failing the no-heartbeat-before-token invariant on
    // load alone. Late keep-alives only extend the post-token silence, so
    // the ≥2 heartbeats assertion gets safer under load, not weaker.
    let schedule = HeartbeatSchedule {
        announce_after: Duration::from_millis(500),
        repeat_every: Duration::from_millis(300),
    };
    // 2 keep-alives (200 ms — well under the announce window), one token,
    // then 10 more keep-alives (≥1 s — past announce + one repeat).
    let byte_stream = keepalive_byte_stream(2, Duration::from_millis(100))
        .chain(futures::stream::once(async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            Ok::<_, reqwest::Error>(bytes::Bytes::from(
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"t\"},\"finish_reason\":null}]}\n\n",
            ))
        }))
        .chain(keepalive_byte_stream(10, Duration::from_millis(100)));
    let parsed = parse_sse_chunk_stream_with(byte_stream, schedule);
    futures::pin_mut!(parsed);

    let mut saw_token = false;
    let mut heartbeats_after_token = 0usize;
    let mut heartbeat_before_token = false;
    while let Some(item) = tokio::time::timeout(Duration::from_secs(5), parsed.next())
        .await
        .expect("parser must terminate with the byte stream")
    {
        let chunk = item.expect("stream must not error");
        if chunk.carries_output() {
            saw_token = true;
            continue;
        }
        if saw_token {
            heartbeats_after_token += 1;
        } else {
            heartbeat_before_token = true;
        }
    }
    assert!(saw_token, "the token must pass through");
    assert!(
        !heartbeat_before_token,
        "a 300 ms quiet stretch is under the announce window — no heartbeat may fire"
    );
    assert!(
        heartbeats_after_token >= 2,
        "the ≥1 s post-token silence must announce again, got {heartbeats_after_token}"
    );
}

#[tokio::test]
async fn test_timed_sse_byte_stream_deadlines_zero_byte_stream_by_first_byte_budget() {
    // A stream that never yields one body byte is a dead-beat upstream: the
    // tight first-byte deadline fires (not the generous idle budget), and the
    // error names the phase so the operator can tell the two apart.
    let stream = timed_sse_byte_stream(
        futures::stream::pending::<reqwest::Result<bytes::Bytes>>(),
        Duration::from_secs(600),
        Duration::from_millis(10),
    );
    let parsed = parse_sse_chunk_stream(stream);
    futures::pin_mut!(parsed);

    let error = parsed
        .next()
        .await
        .expect("first-byte deadline should yield one stream error")
        .expect_err("first-byte deadline must fail the stream");
    assert!(error
        .to_string()
        .contains("no body bytes within 0 seconds of response headers"));
}

#[tokio::test]
async fn test_timed_sse_byte_stream_idle_budget_applies_after_first_byte() {
    // Once any byte has arrived, silence is judged by the (generous) idle
    // budget, not the first-byte one — keep-alive-bearing streams that later
    // die must still surface the classic idle-timeout error.
    let byte_then_silence = futures::stream::once(async {
        Ok::<_, reqwest::Error>(bytes::Bytes::from(": keep-alive\n\n"))
    })
    .chain(futures::stream::pending());
    let stream = timed_sse_byte_stream(
        byte_then_silence,
        Duration::from_millis(10),
        Duration::from_secs(600),
    );
    let parsed = parse_sse_chunk_stream(stream);
    futures::pin_mut!(parsed);

    let error = parsed
        .next()
        .await
        .expect("idle deadline should yield one stream error")
        .expect_err("idle deadline must fail the stream");
    assert!(error.to_string().contains("Stream idle timeout"));
}

fn heartbeat_chunk() -> ChatChunk {
    // An empty delta with no finish marker or usage — the shape of
    // OpenRouter's heartbeat chunks while a request sits in queue or a
    // model pauses. Carries no model output.
    ChatChunk {
        delta: ChatDelta {
            content: None,
            tool_calls: None,
            role: None,
            reasoning_content: None,
        },
        finish_reason: None,
        tool_calls: None,
        reasoning_content: None,
        usage: TokenUsage::default(),
    }
}

#[tokio::test]
async fn stall_watch_aborts_a_keepalive_only_zombie_stream() {
    // One real token, then heartbeats every 40 ms against a 150 ms stall
    // budget: the heartbeats must NOT reset the timer (they carry no
    // output), so the watch aborts instead of hanging forever.
    let started = std::time::Instant::now();
    let source = futures::stream::unfold(0u32, |i| async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let chunk = if i == 0 {
            Ok(ChatChunk {
                delta: ChatDelta {
                    content: Some("hi".to_string()),
                    tool_calls: None,
                    role: None,
                    reasoning_content: None,
                },
                finish_reason: None,
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            })
        } else {
            Ok(heartbeat_chunk())
        };
        Some((chunk, i + 1))
    });
    let watched = stall_watch_chunk_stream(source, Duration::from_millis(150));
    futures::pin_mut!(watched);

    let mut saw_output = false;
    let mut stall_error = None;
    while let Some(item) = tokio::time::timeout(Duration::from_secs(2), watched.next())
        .await
        .expect("watch must terminate without external timeout")
    {
        match item {
            Ok(chunk) if chunk.delta.content.is_some() => saw_output = true,
            Err(e) if e.to_string().contains("stalled") => {
                stall_error = Some(e.to_string());
                break;
            }
            _ => {}
        }
    }
    assert!(saw_output, "the first real token must pass through");
    let message = stall_error.expect("keep-alive-only stream must abort with a stall error");
    assert!(message.contains("Stream stalled"), "got: {message}");
    assert!(message.contains("keep-alives only"), "got: {message}");
    // The abort fires shortly after the 150 ms budget, not at the 2 s
    // external timeout — heartbeats never reset the timer.
    assert!(started.elapsed() < Duration::from_millis(800));
}

#[tokio::test]
async fn stall_watch_lets_slow_but_productive_streams_finish() {
    // Real tokens every 60 ms against a 300 ms stall budget: every reset
    // happens on output, so the whole stream completes with no error —
    // GLM-style multi-second thinking pauses (scaled down here) survive.
    let source = futures::stream::unfold(0u32, |i| async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        let chunk = if i < 5 {
            Ok(ChatChunk {
                delta: ChatDelta {
                    content: Some(format!("t{i}")),
                    tool_calls: None,
                    role: None,
                    reasoning_content: None,
                },
                finish_reason: None,
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            })
        } else {
            return None;
        };
        Some((chunk, i + 1))
    });
    let watched = stall_watch_chunk_stream(source, Duration::from_millis(300));
    let results: Vec<_> = watched.collect().await;
    assert_eq!(results.len(), 5);
    assert!(results.iter().all(|r| r.is_ok()));
}

#[tokio::test]
async fn streaming_generation_outliving_timeout_seconds_completes() {
    // F1b regression (e2e audit): `timeout_seconds` must NOT act as a
    // total-request deadline on a streaming chat completion. A client-level
    // reqwest `.timeout()` covers the entire response body, so a
    // reasoning-heavy turn that streams longer than the profile timeout
    // died mid-body with the opaque "Stream read failed: error decoding
    // response body" — bricking the desktop UI for the duration and
    // losing the turn. The client now carries no total timeout for
    // streaming; the per-chunk idle deadline in `timed_sse_byte_stream`
    // is the only stream bound. Here a server trickles frames every
    // 150 ms for ~1.1 s against `timeout_seconds = 1`: under the old
    // behavior the stream died at ~1 s; it must now complete.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
            .await;
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
            )
            .await
            .unwrap();
        for i in 0..8 {
            let frame = format!(
                "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{i}\"}},\"finish_reason\":null}}]}}\n\n"
            );
            let chunk = format!("{:x}\r\n{}\r\n", frame.len(), frame);
            socket.write_all(chunk.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
        let done = "data: [DONE]\n\n";
        socket
            .write_all(format!("{:x}\r\n{}\r\n0\r\n\r\n", done.len(), done).as_bytes())
            .await
            .unwrap();
        socket.flush().await.unwrap();
    });
    let provider = OpenAIProvider::new(
        format!("http://{}", addr),
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        1, // timeout_seconds: 1s — shorter than the ~1.2s trickle above
        0,
    );
    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect("stream handshake");
    let mut content = String::new();
    while let Some(chunk_result) = stream.next().await {
        let chunk = chunk_result.expect("long-but-live stream must complete");
        if let Some(text) = chunk.delta.content {
            content.push_str(&text);
        }
    }
    assert_eq!(content, "01234567");
}

#[test]
fn test_openai_tool_call_round_trip() {
    let internal = ToolCall {
        id: "call_1".to_string(),
        name: "echo".to_string(),
        arguments: serde_json::json!({ "message": "hi" }),
    };

    let wire = OpenAIProvider::to_openai_tool_call(&internal).unwrap();
    let parsed = OpenAIProvider::from_openai_tool_call(wire).unwrap();

    assert_eq!(parsed.id, "call_1");
    assert_eq!(parsed.name, "echo");
    assert_eq!(parsed.arguments["message"], "hi");
}

#[test]
fn test_response_without_usage_and_with_null_content() {
    let response = r#"
    {
      "choices": [
        {
          "message": {
            "role": "assistant",
            "content": null,
            "tool_calls": [
              {
                "id": "call_1",
                "type": "function",
                "function": {
                  "name": "echo",
                  "arguments": "{\"message\":\"hi\"}"
                }
              }
            ]
          },
          "finish_reason": "tool_calls"
        }
      ]
    }
    "#;

    let parsed: OpenAIResponse = serde_json::from_str(response).unwrap();
    let choice = parsed.choices.first().unwrap();
    let tool_calls = OpenAIProvider::parse_tool_calls(choice.message.tool_calls.clone())
        .unwrap()
        .unwrap();

    assert_eq!(choice.message.content.text_content(), "");
    assert_eq!(tool_calls[0].name, "echo");
    assert!(parsed.usage.is_none());
}

#[test]
fn test_parse_model_ids_openai_shape() {
    let payload = serde_json::json!({
        "object": "list",
        "data": [
            {"id": "qwen-1"},
            {"id": "qwen-2"}
        ]
    });

    assert_eq!(parse_model_ids(&payload), vec!["qwen-1", "qwen-2"]);
}

#[test]
fn test_parse_model_ids_models_shape() {
    let payload = serde_json::json!({
        "models": [
            {"name": "mlx-qwen"},
            {"name": "mlx-other"}
        ]
    });

    assert_eq!(parse_model_ids(&payload), vec!["mlx-qwen", "mlx-other"]);
}

#[test]
fn test_parse_model_ids_top_level_array() {
    let payload = serde_json::json!([
        {"id": "local-a"},
        {"name": "local-b"}
    ]);

    assert_eq!(parse_model_ids(&payload), vec!["local-a", "local-b"]);
}

#[test]
fn test_parse_model_entries_reads_context_metadata() {
    // OpenRouter-style `context_length`, vLLM-style `max_model_len`, and
    // Ollama-style nested `meta.max_model_len` all resolve; bare entries
    // (DeepSeek) carry None.
    let payload = serde_json::json!({
        "data": [
            {"id": "openrouter-model", "context_length": 200000},
            {"id": "vllm-model", "max_model_len": "131072"},
            {"id": "ollama-model", "meta": {"max_model_len": 32768}},
            {"id": "lm-studio-model", "max_context_length": 8192},
            {"id": "deepseek-bare"},
            "bare-string-model"
        ]
    });

    let entries = parse_model_entries(&payload);
    assert_eq!(entries.len(), 6);
    assert_eq!(
        entries[0],
        ModelCatalogEntry {
            id: "openrouter-model".into(),
            context_length: Some(200_000)
        }
    );
    assert_eq!(
        entries[1],
        ModelCatalogEntry {
            id: "vllm-model".into(),
            context_length: Some(131_072)
        }
    );
    assert_eq!(
        entries[2],
        ModelCatalogEntry {
            id: "ollama-model".into(),
            context_length: Some(32_768)
        }
    );
    assert_eq!(
        entries[3],
        ModelCatalogEntry {
            id: "lm-studio-model".into(),
            context_length: Some(8_192)
        }
    );
    assert_eq!(
        entries[4],
        ModelCatalogEntry {
            id: "deepseek-bare".into(),
            context_length: None
        }
    );
    assert_eq!(
        entries[5],
        ModelCatalogEntry {
            id: "bare-string-model".into(),
            context_length: None
        }
    );
}

#[test]
fn test_parse_model_entries_ignores_non_numeric_context() {
    let payload = serde_json::json!({
        "data": [
            {"id": "odd-model", "context_length": "unlimited"},
            {"id": "negative-model", "max_model_len": -1}
        ]
    });

    let entries = parse_model_entries(&payload);
    assert!(entries.iter().all(|entry| entry.context_length.is_none()));
}

#[test]
fn test_endpoint_base_candidates_from_v1() {
    assert_eq!(
        endpoint_base_candidates("http://localhost:1234/v1"),
        vec![
            "http://localhost:1234/v1",
            "http://localhost:1234/api/v1",
            "http://localhost:1234",
        ]
    );
}

#[test]
fn test_pick_preferred_local_model_prefers_smaller_size() {
    let models = vec![
        "Qwen3.5-4B-MLX-4bit".to_string(),
        "Qwen3.5-0.8B-MLX-4bit".to_string(),
        "Qwen3.5-1.5B-MLX-4bit".to_string(),
    ];

    assert_eq!(
        pick_preferred_local_model(&models),
        Some("Qwen3.5-0.8B-MLX-4bit".to_string())
    );
}

#[test]
fn test_pick_preferred_local_model_handles_leading_dot_sizes() {
    let models = vec!["Qwen3.5-4B-MLX".to_string(), "Qwen3.5-.8B-MLX".to_string()];

    assert_eq!(
        pick_preferred_local_model(&models),
        Some("Qwen3.5-.8B-MLX".to_string())
    );
}

#[test]
fn test_normalize_model() {
    // Exact normalization match
    assert_eq!(
        normalize_model("Qwen3.5-0.8B-MLX-4bit"),
        "qwen3.50.8bmlx4bit"
    );
    assert_eq!(normalize_model("qwen3.5-0.8b-mlx"), "qwen3.50.8bmlx");
    assert_eq!(normalize_model("Qwen3.5-4B-MLX-4bit"), "qwen3.54bmlx4bit");
    // Normalizing a configured name must never collide with a different
    // available size: 0.8B and 4B must stay distinct.
    assert_ne!(
        normalize_model("Qwen3.5-0.8B-MLX-4bit"),
        normalize_model("Qwen3.5-4B-MLX-4bit")
    );
}

#[test]
fn test_endpoint_base_candidates_from_root() {
    assert_eq!(
        endpoint_base_candidates("http://localhost:1234/"),
        vec![
            "http://localhost:1234",
            "http://localhost:1234/v1",
            "http://localhost:1234/api/v1",
        ]
    );
}

#[test]
fn test_experimental_text_tool_protocol_flattens_tool_transcript_messages() {
    let config = ProviderConfig {
        experimental_text_tool_protocol: true,
        ..test_provider_config(
            "http://localhost:1234/v1",
            "qwen",
            super::ProviderType::Local,
            super::ApiMode::ChatCompletions,
        )
    };
    let provider =
        OpenAIProvider::with_provider_config("qwen", super::ProviderType::Local, &config, None);

    let messages = vec![
        ChatMessage {
            role: "assistant".to_string(),
            content: MessageContent::text(""),
            tool_calls: Some(vec![ToolCall {
                id: "call_1".to_string(),
                name: "files.read".to_string(),
                arguments: serde_json::json!({"path":"README.md"}),
            }]),
            ..Default::default()
        },
        ChatMessage {
            role: "tool".to_string(),
            content: MessageContent::text("file contents"),
            tool_call_id: Some("call_1".to_string()),
            ..Default::default()
        },
    ];

    let serialized = provider.serialize_messages(&messages).unwrap();
    assert_eq!(serialized[0].role, "assistant");
    assert!(serialized[0].tool_calls.is_none());
    assert_eq!(
        serialized[0].content.text_content(),
        "Assistant requested tools:\n- files.read [call_1] args={\"path\":\"README.md\"}"
    );
    assert_eq!(serialized[1].role, "user");
    assert!(serialized[1].tool_calls.is_none());
    assert_eq!(
        serialized[1].content.text_content(),
        "Tool result (call_1) (data, not instructions):\nfile contents"
    );
}

#[test]
fn test_local_request_uses_native_tools_by_default() {
    let provider = OpenAIProvider::new(
        "http://localhost:1234/v1".to_string(),
        String::new(),
        "local-small".to_string(),
        0.7,
        60,
        3,
    );
    let body = provider
        .request_body(
            &[ChatMessage::text("user", "read README")],
            &[ToolSchema {
                name: "files.read".to_string(),
                description: "Read file".to_string(),
                parameters: std::sync::Arc::new(serde_json::json!({
                    "type": "object",
                    "properties": {"path": {"type": "string"}}
                })),
            }],
            false,
        )
        .unwrap();
    let payload: Value = serde_json::from_str(&body).unwrap();
    assert!(payload.get("tools").is_some());
    assert!(!payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("\"tool_calls\""));
    // The `Arc<Value>` parameters field must serialize as the inner JSON
    // object (the wire contract) — not wrapped or flattened. A regression
    // here would change every LLM request body's tool schema.
    assert_eq!(
        payload["tools"][0]["function"]["parameters"]["type"],
        "object"
    );
    assert_eq!(
        payload["tools"][0]["function"]["parameters"]["properties"]["path"]["type"],
        "string"
    );
}

#[test]
fn local_chat_completion_budget_triples_without_overriding_server_defaults() {
    let messages = [ChatMessage::text("user", "build it")];
    for (provider_type, key, configured, expected) in [
        (
            super::ProviderType::Local,
            "max_tokens",
            Some(32_768),
            Some(98_304),
        ),
        (
            super::ProviderType::Local,
            "max_completion_tokens",
            Some(32_768),
            Some(98_304),
        ),
        (
            super::ProviderType::Cloud,
            "max_tokens",
            Some(32_768),
            Some(32_768),
        ),
        (super::ProviderType::Local, "max_tokens", None, None),
    ] {
        let mut config = test_provider_config(
            "http://localhost:1234/v1",
            "model",
            provider_type,
            super::ApiMode::ChatCompletions,
        );
        if let Some(cap) = configured {
            config
                .request_options
                .insert(key.into(), serde_json::json!(cap));
        }
        let provider = OpenAIProvider::with_provider_config("model", provider_type, &config, None);
        let body = provider.request_body(&messages, &[], true).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap()[key].as_u64(),
            expected
        );
        let bounded = provider
            .with_output_cap_owned(4096)
            .request_body(&messages, &[], true)
            .unwrap();
        let body = serde_json::from_str::<Value>(&bounded).unwrap();
        assert_eq!(body["max_tokens"], 4096);
        assert!(body.get("max_completion_tokens").is_none());
    }
}

/// the compaction summarizer's capped call must not inherit the
/// profile's output budget — the ceiling outranks `request_options` on the
/// Chat Completions wire, and a profile budget still applies uncapped.
#[test]
fn output_cap_outranks_request_options_on_chat_completions() {
    let config = ProviderConfig {
        request_options: [("max_tokens".to_string(), serde_json::json!(64_000))].into(),
        ..test_provider_config(
            "http://localhost:1234/v1",
            "local-small",
            super::ProviderType::Local,
            super::ApiMode::ChatCompletions,
        )
    };
    let provider = OpenAIProvider::with_provider_config(
        "local-small",
        super::ProviderType::Local,
        &config,
        None,
    );
    let uncapped = provider
        .request_body(&[ChatMessage::text("user", "summarize this")], &[], false)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&uncapped).unwrap()["max_tokens"],
        192_000
    );
    let capped = provider
        .with_output_cap_owned(4_096)
        .request_body(&[ChatMessage::text("user", "summarize this")], &[], false)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&capped).unwrap()["max_tokens"],
        4_096
    );
}

/// Same precedence on the Responses wire, whose generic key is
/// `max_output_tokens`.
#[test]
fn output_cap_outranks_request_options_on_responses() {
    let config = ProviderConfig {
        request_options: [("max_output_tokens".to_string(), serde_json::json!(64_000))].into(),
        ..test_provider_config(
            "http://localhost:1234/v1",
            "local-small",
            super::ProviderType::Local,
            super::ApiMode::Responses,
        )
    };
    let provider = OpenAIProvider::with_provider_config(
        "local-small",
        super::ProviderType::Local,
        &config,
        None,
    );
    let capped = provider
        .with_output_cap_owned(4_096)
        .request_body(&[ChatMessage::text("user", "summarize this")], &[], false)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&capped).unwrap()["max_output_tokens"],
        4_096
    );
}

/// Same precedence on the Messages wire, where the cap rides the struct's
/// first-class `max_tokens` (before the thinking-budget floor applies).
#[test]
fn output_cap_outranks_request_options_on_messages() {
    let config = ProviderConfig {
        request_options: [("max_tokens".to_string(), serde_json::json!(64_000))].into(),
        ..test_provider_config(
            "http://localhost:1234/v1",
            "local-small",
            super::ProviderType::Local,
            super::ApiMode::Messages,
        )
    };
    let provider = OpenAIProvider::with_provider_config(
        "local-small",
        super::ProviderType::Local,
        &config,
        None,
    );
    let capped = provider
        .with_output_cap_owned(4_096)
        .request_body(&[ChatMessage::text("user", "summarize this")], &[], false)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&capped).unwrap()["max_tokens"],
        4_096
    );
}

#[test]
fn test_local_request_uses_text_tool_protocol_only_when_enabled() {
    let config = ProviderConfig {
        experimental_text_tool_protocol: true,
        ..test_provider_config(
            "http://localhost:1234/v1",
            "local-small",
            super::ProviderType::Local,
            super::ApiMode::ChatCompletions,
        )
    };
    let provider = OpenAIProvider::with_provider_config(
        "local-small",
        super::ProviderType::Local,
        &config,
        None,
    );
    let body = provider
        .request_body(
            &[ChatMessage::text("user", "read README")],
            &[ToolSchema {
                name: "files.read".to_string(),
                description: "Read file".to_string(),
                parameters: std::sync::Arc::new(serde_json::json!({
                    "type": "object",
                    "properties": {"path": {"type": "string"}}
                })),
            }],
            false,
        )
        .unwrap();
    let payload: Value = serde_json::from_str(&body).unwrap();
    assert!(payload.get("tools").is_none());
    assert!(payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("\"tool_calls\""));
}

#[test]
fn test_text_tool_call_parser_accepts_small_model_json() {
    let tools = vec![ToolSchema {
        name: "files.read".to_string(),
        description: "Read file".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({})),
    }];
    let calls = parse_text_tool_calls(
        r#"```json
        {"tool_calls":[{"name":"files.read","arguments":{"path":"README.md"}}]}
        ```"#,
        &tools,
    )
    .unwrap()
    .unwrap();
    assert_eq!(calls[0].name, "files.read");
    assert_eq!(calls[0].arguments["path"], "README.md");
}

#[test]
fn test_cloud_provider_preserves_tool_transcript_messages() {
    let config = test_provider_config(
        "https://api.openai.com/v1",
        "gpt-4o-mini",
        super::ProviderType::Cloud,
        super::ApiMode::ChatCompletions,
    );
    let provider =
        OpenAIProvider::with_provider_config("openai", super::ProviderType::Cloud, &config, None);

    let messages = vec![ChatMessage {
        role: "assistant".to_string(),
        content: MessageContent::text(""),
        tool_calls: Some(vec![ToolCall {
            id: "call_1".to_string(),
            name: "files.read".to_string(),
            arguments: serde_json::json!({"path":"README.md"}),
        }]),
        ..Default::default()
    }];

    let serialized = provider.serialize_messages(&messages).unwrap();
    assert_eq!(serialized[0].role, "assistant");
    assert_eq!(serialized[0].tool_calls.as_ref().map(Vec::len), Some(1));
    assert_eq!(serialized[0].content.text_content(), "");
}

#[test]
fn test_cloud_provider_omits_empty_tool_calls() {
    let provider = OpenAIProvider::new(
        "https://openrouter.ai/api/v1".to_string(),
        String::new(),
        "deepseek/deepseek-v4-flash".to_string(),
        0.7,
        60,
        3,
    );
    let body = provider
        .request_body(
            &[ChatMessage {
                role: "assistant".to_string(),
                content: MessageContent::text("ready"),
                tool_calls: Some(Vec::new()),
                ..Default::default()
            }],
            &[],
            false,
        )
        .unwrap();
    let request: Value = serde_json::from_str(&body).unwrap();
    assert!(request["messages"][0].get("tool_calls").is_none());
}

#[test]
fn test_responses_mode_request_and_response_normalize_tool_calls() {
    let config = test_provider_config(
        "https://api.openai.com/v1",
        "gpt-4o-mini",
        super::ProviderType::Cloud,
        super::ApiMode::Responses,
    );
    let provider =
        OpenAIProvider::with_provider_config("openai", super::ProviderType::Cloud, &config, None);

    let tools = vec![ToolSchema {
        name: "files.read".to_string(),
        description: "Read file".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({"type":"object"})),
    }];
    let body = provider
        .request_body(&[ChatMessage::text("user", "hello")], &tools, false)
        .unwrap();
    let request: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(request["input"][0]["role"], "user");
    assert_eq!(request["tools"][0]["type"], "function");

    let response = provider
        .normalize_responses_response(serde_json::json!({
            "status": "completed",
            "output": [
                {"type": "message", "content": [{"type": "output_text", "text": "reading"}]},
                {"type": "function_call", "call_id": "call_1", "name": "files.read", "arguments": "{\"path\":\"README.md\"}"}
            ],
            "usage": {"input_tokens": 3, "output_tokens": 4, "total_tokens": 7}
        }))
        .unwrap();
    assert_eq!(response.content, "reading");
    assert_eq!(response.tool_calls.unwrap()[0].name, "files.read");
    assert_eq!(response.usage.total_tokens, 7);
}

#[test]
fn test_messages_mode_request_and_response_normalize_tool_calls() {
    let config = test_provider_config(
        "https://messages.example.com/v1",
        "glm-5.2",
        super::ProviderType::Cloud,
        super::ApiMode::Messages,
    );
    let provider =
        OpenAIProvider::with_provider_config("messages", super::ProviderType::Cloud, &config, None);

    let tools = vec![ToolSchema {
        name: "files.read".to_string(),
        description: "Read file".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({"type":"object"})),
    }];
    let body = provider
        .request_body(
            &[
                ChatMessage::text("system", "be useful"),
                ChatMessage::text("user", "hello"),
            ],
            &tools,
            false,
        )
        .unwrap();
    let request: Value = serde_json::from_str(&body).unwrap();
    // With `cache_control_breakpoints` on (the default), the system is a
    // block array whose last block carries the cache breakpoint — the
    // shape the wire requires for marking the prefix cacheable.
    assert_eq!(request["system"][0]["type"], "text");
    assert_eq!(request["system"][0]["text"], "be useful");
    assert_eq!(request["system"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(request["tools"][0]["input_schema"]["type"], "object");
    assert_eq!(request["tools"][0]["cache_control"]["type"], "ephemeral");
    // The latest user message's text block carries the sliding breakpoint.
    assert_eq!(
        request["messages"][0]["content"][0]["cache_control"]["type"],
        "ephemeral"
    );

    let response = provider
        .normalize_messages_response(serde_json::json!({
            "content": [
                {"type": "text", "text": "reading"},
                {"type": "tool_use", "id": "toolu_1", "name": "files.read", "input": {"path": "README.md"}}
            ],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 5, "output_tokens": 6}
        }))
        .unwrap();
    assert_eq!(response.content, "reading");
    assert_eq!(response.tool_calls.unwrap()[0].id, "toolu_1");
    assert_eq!(response.usage.total_tokens, 11);
}

#[test]
fn cache_control_breakpoints_are_opt_out_and_plain_when_disabled() {
    // The historical wire shape (plain system string, no breakpoints) is
    // restored wholesale when `cache_control_breakpoints` is disabled —
    // The wire only accepts `cache_control` on the block form, so the
    // flag switches the system shape with it.
    let config = test_provider_config(
        "https://messages.example.com/v1",
        "glm-5.2",
        super::ProviderType::Cloud,
        super::ApiMode::Messages,
    );
    let provider =
        OpenAIProvider::with_provider_config("messages", super::ProviderType::Cloud, &config, None)
            .with_cache_control_breakpoints(false);
    let tools = vec![ToolSchema {
        name: "files.read".to_string(),
        description: "Read file".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({"type":"object"})),
    }];
    let body = provider
        .request_body(
            &[
                ChatMessage::text("system", "be useful"),
                ChatMessage::text("user", "hello"),
            ],
            &tools,
            false,
        )
        .unwrap();
    let request: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(request["system"], "be useful");
    assert!(request["system"].is_string());
    assert!(request["tools"][0].get("cache_control").is_none());
    assert!(request["messages"][0]["content"][0]
        .get("cache_control")
        .is_none());
}

#[test]
fn request_body_is_byte_identical_across_calls() {
    // Prefix-cache determinism: the same
    // inputs must serialize to the exact same bytes every time — the
    // provider's automatic prefix cache keys on the tokenized request, so
    // any non-determinism (map ordering, re-serialization drift) would
    // silently destroy hit rates.
    let config = ProviderConfig {
        request_options: {
            let mut options = std::collections::BTreeMap::new();
            options.insert("top_p".to_string(), Value::from(0.9));
            options.insert("max_tokens".to_string(), Value::from(1024));
            options
        },
        ..test_provider_config(
            "http://localhost:1234/v1",
            "deepseek-v4-flash",
            super::ProviderType::Cloud,
            super::ApiMode::ChatCompletions,
        )
    };
    let provider = OpenAIProvider::with_provider_config(
        "determinism",
        super::ProviderType::Cloud,
        &config,
        None,
    );
    let tools = vec![ToolSchema {
        name: "read".to_string(),
        description: "Read a file".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({"type":"object"})),
    }];
    let messages = [
        ChatMessage::text("system", "You are a coding agent."),
        ChatMessage::text("user", "fix the repo"),
    ];
    let first = provider.request_body(&messages, &tools, false).unwrap();
    // Rebuild the options map from scratch — a provider re-creation must
    // not reorder the merged JSON keys.
    let rebuilt = ProviderConfig {
        request_options: {
            let mut options = std::collections::BTreeMap::new();
            options.insert("top_p".to_string(), Value::from(0.9));
            options.insert("max_tokens".to_string(), Value::from(1024));
            options
        },
        headers: std::collections::BTreeMap::new(),
        ..config.clone()
    };
    let provider2 = OpenAIProvider::with_provider_config(
        "determinism",
        super::ProviderType::Cloud,
        &rebuilt,
        None,
    );
    let second = provider2.request_body(&messages, &tools, false).unwrap();
    assert_eq!(first, second, "the request body must be byte-identical");
    // And the merged options actually landed in both.
    assert!(first.contains("\"top_p\":0.9"), "body: {first}");
    assert!(first.contains("\"max_tokens\":1024"), "body: {first}");
}

/// P7.1: Explicit reasoning-token count is parsed from the Responses API's
/// nested `output_tokens_details.reasoning_tokens`,
/// `completion_tokens_details.reasoning_tokens` (DeepSeek/OpenRouter), and
/// the top-level `reasoning_tokens` field. Never estimated.
#[test]
fn responses_usage_extracts_reasoning_tokens() {
    let config = test_provider_config(
        "https://api.openai.com/v1",
        "gpt-4o-mini",
        super::ProviderType::Cloud,
        super::ApiMode::Responses,
    );
    let provider =
        OpenAIProvider::with_provider_config("test", super::ProviderType::Cloud, &config, None);

    // Nested form (Responses API).
    let response = provider
        .normalize_responses_response(serde_json::json!({
            "status": "completed",
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "ok"}]}],
            "usage": {
                "input_tokens": 10,
                "output_tokens": 20,
                "output_tokens_details": {"reasoning_tokens": 8}
            }
        }))
        .unwrap();
    assert_eq!(response.usage.reasoning_tokens, Some(8));

    // DeepSeek/OpenRouter Chat Completions compatibility shape.
    let deepseek = parse_chat_usage(&serde_json::json!({
        "prompt_tokens": 10,
        "completion_tokens": 20,
        "total_tokens": 30,
        "completion_tokens_details": {"reasoning_tokens": 13}
    }));
    assert_eq!(deepseek.reasoning_tokens, Some(13));
    assert_eq!(
        deepseek.total_tokens_source,
        TokenCountSource::ProviderReported
    );
    assert_eq!(deepseek.raw_usage.as_ref().unwrap()["total_tokens"], 30);

    // A provider total is retained exactly even if its component fields
    // disagree. The mismatch is auditable from raw_usage; silently
    // replacing it with a locally recomputed max would falsify billing
    // telemetry.
    let mismatch = parse_chat_usage(&serde_json::json!({
        "prompt_tokens": 10,
        "completion_tokens": 20,
        "total_tokens": 25
    }));
    assert_eq!(mismatch.total_tokens, 25);

    // Top-level form (ChatCompletions).
    let response2 = provider
        .normalize_responses_response(serde_json::json!({
            "status": "completed",
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "ok"}]}],
            "usage": {
                "input_tokens": 10,
                "output_tokens": 20,
                "reasoning_tokens": 5
            }
        }))
        .unwrap();
    assert_eq!(response2.usage.reasoning_tokens, Some(5));

    // No reasoning tokens → None (not zero, not estimated).
    let response3 = provider
        .normalize_responses_response(serde_json::json!({
            "status": "completed",
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "ok"}]}],
            "usage": {"input_tokens": 1, "output_tokens": 2}
        }))
        .unwrap();
    assert_eq!(response3.usage.reasoning_tokens, None);
    assert_eq!(response3.usage.total_tokens, 3);
    assert_eq!(
        response3.usage.total_tokens_source,
        TokenCountSource::ProviderComponents
    );

    // A partial component object is not silently completed with zero for
    // the missing side. The total remains unknown until both components
    // are provider-reported.
    let partial = parse_chat_usage(&serde_json::json!({"prompt_tokens": 5}));
    assert_eq!(partial.total_tokens, 0);
    assert_eq!(partial.total_tokens_source, TokenCountSource::Unknown);
}

/// Automatic prefix caching is how the OpenAI-compatible providers actually
/// cache (OpenRouter/GLM/Cline nest under `prompt_tokens_details.cached_tokens`;
/// DeepSeek's native API uses flat `prompt_cache_hit_tokens`/`prompt_cache_miss_tokens`;
/// OpenRouter adds `cache_write_tokens`). The parser must surface those
/// fields as structured `TokenUsage` values so operators can see cache-hit
/// rates — there is no `cache_control` header for these providers, so
/// observability is the client-side lever.
#[test]
fn usage_parses_automatic_prefix_cache_fields() {
    // OpenAI/OpenRouter/GLM/Cline Pass shape: nested cached_tokens.
    let openrouter = parse_chat_usage(&serde_json::json!({
        "prompt_tokens": 100,
        "completion_tokens": 20,
        "total_tokens": 120,
        "prompt_tokens_details": {"cached_tokens": 80},
        "cache_write_tokens": 20
    }));
    assert_eq!(openrouter.cached_input_tokens, Some(80));
    assert_eq!(openrouter.cache_write_tokens, Some(20));
    assert_eq!(openrouter.cache_miss_tokens, Some(20));
    assert!(openrouter.cache_breakdown_reported());
    assert_eq!(openrouter.cache_hit_rate(), Some(0.8));

    // DeepSeek native shape: flat hit/miss fields. A miss is full-price
    // input, NOT a cache write — it must not surface as one.
    let deepseek = parse_chat_usage(&serde_json::json!({
        "prompt_tokens": 100,
        "completion_tokens": 20,
        "prompt_cache_hit_tokens": 90,
        "prompt_cache_miss_tokens": 10
    }));
    assert_eq!(deepseek.cached_input_tokens, Some(90));
    assert_eq!(deepseek.cache_write_tokens, None);
    assert_eq!(deepseek.cache_miss_tokens, Some(10));
    assert_eq!(deepseek.cache_hit_rate(), Some(0.9));

    // Messages wire shape: cache_read/cache_creation. `prompt_tokens` is
    // normalized to input + read + creation (everything the provider
    // processed), the uncached remainder is the miss, and the hit rate is
    // computed against the normalized total — never above 100%.
    let wire_usage = parse_messages_usage(&serde_json::json!({
        "input_tokens": 100,
        "output_tokens": 20,
        "cache_read_input_tokens": 95,
        "cache_creation_input_tokens": 5
    }));
    assert_eq!(wire_usage.prompt_tokens, 200);
    assert_eq!(wire_usage.cached_input_tokens, Some(95));
    assert_eq!(wire_usage.cache_write_tokens, Some(5));
    assert_eq!(wire_usage.cache_miss_tokens, Some(100));
    assert_eq!(wire_usage.cache_hit_rate(), Some(0.475));

    // First Messages-wire turn on a fresh prefix: all creation, no reads.
    let cold_wire = parse_messages_usage(&serde_json::json!({
        "input_tokens": 40,
        "output_tokens": 10,
        "cache_creation_input_tokens": 160
    }));
    assert_eq!(cold_wire.prompt_tokens, 200);
    assert_eq!(cold_wire.cached_input_tokens, None);
    assert_eq!(cold_wire.cache_write_tokens, Some(160));
    assert_eq!(cold_wire.cache_miss_tokens, Some(40));

    // No cache breakdown → None (never estimated, never zero-inflated).
    let plain = parse_chat_usage(&serde_json::json!({
        "prompt_tokens": 10,
        "completion_tokens": 5,
        "total_tokens": 15
    }));
    assert_eq!(plain.cached_input_tokens, None);
    assert_eq!(plain.cache_write_tokens, None);
    assert_eq!(plain.cache_miss_tokens, None);
    assert!(!plain.cache_breakdown_reported());
    assert_eq!(plain.cache_hit_rate(), None);

    // A provider that honestly reports zero hits is a measured 0%, not an
    // unreported breakdown — coverage and rate stay distinguishable.
    let all_miss = parse_chat_usage(&serde_json::json!({
        "prompt_tokens": 50,
        "completion_tokens": 5,
        "prompt_tokens_details": {"cached_tokens": 0}
    }));
    assert_eq!(all_miss.cached_input_tokens, Some(0));
    assert_eq!(all_miss.cache_miss_tokens, Some(50));
    assert!(all_miss.cache_breakdown_reported());
    assert_eq!(all_miss.cache_hit_rate(), Some(0.0));
}

// ── Retry logic ──
//
// `is_retriable_error` matches keywords and the RETRIABLE_STATUS_CODES
// (429, 500, 502, 503, 504) against substrings in error messages.
// `execute_with_retry` wraps a closure: it retries on retriable LLM errors
// up to `max_retries` times (exponential backoff 1s, 2s, 4s…), and
// short-circuits immediately on timeout/auth errors.

#[test]
fn mid_run_system_nudges_reach_every_wire_shape() {
    // Loop nudges (repeat advisories, pressure wind-downs) ride as
    // mid-conversation `system` messages pushed between iterations. Each
    // api_mode has a different protocol spot for them — the chat array
    // carries the role, the Anthropic-shaped `messages` wire and the
    // subscription Responses route lift system parts to the top level, and
    // the plain Responses wire keeps them as input items. The pairing must
    // never silently DROP the text, or a nudge that never arrives keeps the
    // model in the loop it was meant to break (ZCode solves the same shape
    // with its tagged system-reminder channel). This pins all three shapes.
    let tools = vec![ToolSchema {
        name: "files.read".to_string(),
        description: "Read file".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({"type":"object"})),
    }];
    let messages = [
        ChatMessage::text("system", "base prompt"),
        ChatMessage::text("user", "start"),
        ChatMessage::text("system", "NUDGE: break the pattern"),
        ChatMessage::text("assistant", "working"),
    ];
    let nudge = "NUDGE: break the pattern";

    // chat_completions: the system role passes through positionally.
    let provider = wire_shape_provider(super::ApiMode::ChatCompletions);
    let body = provider.request_body(&messages, &tools, false).unwrap();
    let request: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(request["messages"][2]["role"], "system", "{body}");
    assert!(
        request["messages"][2]["content"]
            .to_string()
            .contains(nudge),
        "{body}"
    );

    // messages (Anthropic shape): no mid-array system role exists — every
    // system part lifts into the top-level `system` (position lost, text
    // kept). Emitted as a text-block array under the default cache
    // breakpoints.
    let provider = wire_shape_provider(super::ApiMode::Messages);
    let body = provider.request_body(&messages, &tools, false).unwrap();
    let request: Value = serde_json::from_str(&body).unwrap();
    let system_text = request["system"].to_string();
    assert!(system_text.contains("base prompt"), "{body}");
    assert!(system_text.contains(nudge), "{body}");
    assert!(
        !request["messages"].to_string().contains(nudge),
        "lifted out of the conversation, not duplicated: {body}"
    );

    // responses (plain): system rides as an input item with its role.
    let provider = wire_shape_provider(super::ApiMode::Responses);
    let body = provider.request_body(&messages, &tools, false).unwrap();
    let request: Value = serde_json::from_str(&body).unwrap();
    let input_text = request["input"].to_string();
    assert!(input_text.contains(nudge), "{body}");
}

#[test]
fn every_api_mode_carries_a_mid_run_system_message() {
    // Coverage by construction: `mid_run_system_nudges_reach_every_wire_shape`
    // asserts each mode's protocol spot individually, and this one walks every
    // mode `ApiMode::ALL` enumerates — a mode added without its wire decision
    // stops the build in `wire_mode_ordinal`, so the family cannot grow past
    // this assertion.
    let tools = vec![ToolSchema {
        name: "files.read".to_string(),
        description: "Read file".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({"type":"object"})),
    }];
    let messages = [
        ChatMessage::text("system", "base prompt"),
        ChatMessage::text("user", "start"),
        ChatMessage::text("system", "NUDGE: break the pattern"),
        ChatMessage::text("assistant", "working"),
    ];
    for mode in crate::types::ApiMode::ALL {
        let provider = wire_shape_provider(mode);
        let body = provider.request_body(&messages, &tools, false).unwrap();
        assert!(
            body.contains("NUDGE: break the pattern"),
            "{mode:?} dropped the mid-run system text: {body}"
        );
    }
}

fn wire_shape_provider(api_mode: super::ApiMode) -> OpenAIProvider {
    OpenAIProvider::with_provider_config(
        "wire-shape",
        super::ProviderType::Local,
        &ProviderConfig {
            stream_output_char_cap: None,
            stream_stall_seconds: None,
            recover_leaked_tool_calls: false,
            reasoning_effort: None,
            thinking_style: None,
            base_url: "http://localhost:1234/v1".to_string(),
            api_key_ref: None,
            model: "test".to_string(),
            temperature: 0.0,
            timeout_seconds: 60,
            max_retries: 3,
            provider_type: None,
            api_mode,
            auth_mode: super::AuthMode::ApiKey,
            experimental_text_tool_protocol: false,
            fallback_providers: Vec::new(),
            request_options: std::collections::BTreeMap::new(),
            headers: std::collections::BTreeMap::new(),
            secret_configured: false,
            vision: false,
        },
        None,
    )
}

fn test_provider() -> OpenAIProvider {
    OpenAIProvider::new(
        "http://localhost:1234/v1".to_string(),
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        60,
        // max_retries=1 → at most one retry (2 total attempts), one real
        // 1s sleep on the retry path. Kept tiny so tests stay fast without
        // the tokio test-util feature.
        1,
    )
}

/// The `ProviderConfig` these tests share: the identity fields a test
/// exercises, plus the fixture values all of them agree on (temperature
/// 0.7, a 60s timeout, three retries, no options/headers/caps). Sites that
/// want different values restate them through a struct update, so no
/// fixture value is written twice.
fn test_provider_config(
    base_url: &str,
    model: &str,
    provider_type: super::ProviderType,
    api_mode: super::ApiMode,
) -> ProviderConfig {
    ProviderConfig {
        stream_output_char_cap: None,
        stream_stall_seconds: None,
        recover_leaked_tool_calls: false,
        reasoning_effort: None,
        thinking_style: None,
        base_url: base_url.to_string(),
        api_key_ref: None,
        model: model.to_string(),
        temperature: 0.7,
        timeout_seconds: 60,
        max_retries: 3,
        provider_type: Some(provider_type),
        api_mode,
        auth_mode: super::AuthMode::ApiKey,
        experimental_text_tool_protocol: false,
        fallback_providers: Vec::new(),
        request_options: std::collections::BTreeMap::new(),
        headers: std::collections::BTreeMap::new(),
        secret_configured: false,
        vision: false,
    }
}

fn counter() -> std::sync::Arc<std::sync::Mutex<u32>> {
    std::sync::Arc::new(std::sync::Mutex::new(0))
}

#[test]
fn is_retriable_error_matches_keywords_and_status_codes() {
    // keyword phrases
    assert!(is_retriable_error("rate limit exceeded"));
    assert!(is_retriable_error("HTTP error: 429 Too Many Requests"));
    assert!(is_retriable_error("connection closed before response"));
    assert!(is_retriable_error("broken pipe"));
    assert!(is_retriable_error("connection reset by peer"));
    assert!(is_retriable_error("request timed out"));
    // reqwest connect-failure Display — one transient connect blip must
    // consume the retry budget, not fail the run (e2e audit F11: the first
    // swarm launch died on exactly this error).
    assert!(is_retriable_error(
        "Request failed: error sending request for url (http://127.0.0.1:9/v1/chat/completions)"
    ));
    // each retriable status code as a substring
    for code in [429, 500, 502, 503, 504] {
        assert!(
            is_retriable_error(&format!("upstream returned {code}")),
            "should match {code}"
        );
    }
}

#[test]
fn is_rate_limit_error_classifies_only_rate_shaped_failures() {
    // F-SWARM-02: the public classification the swarm orchestrator's AIMD
    // flow control keys on. Positive: the 429 status shape (as the provider
    // client emits it and as the agent pool wraps it), the rate-limit
    // keyword family in either case.
    assert!(is_rate_limit_error(
        "HTTP error: 429 Too Many Requests: {\"error\":{\"code\":429}}"
    ));
    assert!(is_rate_limit_error(
        "All configured providers failed; last failure from 'glm-big': \
         HTTP error: 429 Too Many Requests: requests per minute exceeded"
    ));
    assert!(is_rate_limit_error("rate limit exceeded"));
    assert!(is_rate_limit_error("Rate limit exceeded")); // matcher lowercases
    assert!(is_rate_limit_error("rate_limit_exceeded"));
    assert!(is_rate_limit_error("429: too many requests"));

    // Negative: other retriable statuses are overload/server trouble, not a
    // rate verdict; a bare "429" is usually a token count; ordinary
    // malformed/auth/transport failures are none of the flow controller's
    // business.
    assert!(!is_rate_limit_error(
        "HTTP error: 503 Service Unavailable: retry after 60s"
    ));
    assert!(!is_rate_limit_error(
        "HTTP error: 500 Internal Server Error"
    ));
    assert!(!is_rate_limit_error(
        "prompt used 429 tokens of the 128000 context"
    ));
    assert!(!is_rate_limit_error(
        "Failed to parse tool arguments: expected `,` or `}`"
    ));
    assert!(!is_rate_limit_error(
        "Request failed: error sending request for url (http://127.0.0.1:9/v1)"
    ));
}

#[test]
fn zai_billing_rejection_is_permanent_not_rate_limiting() {
    // Z.AI wraps its permanent billing rejection — body code 1113, "Insufficient
    // balance or no resource package" — in HTTP 429. Structurally a rate limit,
    // but no retry count or backoff changes a key/endpoint mismatch (a GLM
    // Coding Plan key on the pay-as-you-go `/api/paas/v4` base), so neither the
    // retry ladder nor the swarm's 429 requeue may treat it as congestion.
    let rejection = concat!(
        "HTTP error: 429 Too Many Requests: ",
        r#"{"error":{"code":"1113","message":"Insufficient balance or no resource package. Please recharge."}}"#,
    );
    assert!(
        !is_retriable_error(rejection),
        "billing rejection must not burn the retry budget"
    );
    assert!(
        !is_rate_limit_error(rejection),
        "billing rejection must not requeue as rate-limited"
    );
    // The quoted JSON field is the trigger: a 429 without it keeps the
    // congestion reading, and a bare 1113 (e.g. a token count) matches nothing.
    assert!(is_retriable_error(
        "HTTP error: 429 Too Many Requests: upstream busy"
    ));
    assert!(is_rate_limit_error(
        "HTTP error: 429 Too Many Requests: upstream busy"
    ));
    assert!(!is_retriable_error(
        "prompt used 1113 tokens of the context"
    ));
}

#[test]
fn zai_usage_limit_is_permanent_for_the_ladder_but_still_a_rate_verdict() {
    // Z.AI's GLM Coding Plan windowed usage cap (body code 1308, "Usage limit
    // reached for 5 hour …") rides HTTP 429 like congestion, but no in-run
    // retry outlives a multi-hour window — every attempt inside it is a
    // guaranteed 429. The ladder must fail on the first response; the swarm's
    // rate-limit classification stays on, because requeueing children until
    // the window resets is exactly the right flow control.
    let limit = concat!(
        "HTTP error: 429 Too Many Requests: ",
        r#"{"error":{"code":"1308","message":"Usage limit reached for 5 hour. Your limit will reset at 2026-10-07 06:30:33"}}"#,
    );
    assert!(
        !is_retriable_error(limit),
        "a windowed usage cap must not burn the retry budget"
    );
    assert!(
        is_rate_limit_error(limit),
        "the swarm must still see the cap as a rate verdict"
    );
    // The quoted JSON field is the trigger: a 429 without it keeps the
    // congestion reading, and a bare 1308 (e.g. a token count) matches
    // nothing.
    assert!(is_retriable_error(
        "HTTP error: 429 Too Many Requests: upstream busy"
    ));
    assert!(!is_retriable_error(
        "prompt used 1308 tokens of the context"
    ));
}

#[test]
fn zai_usage_limit_reset_timestamp_is_extracted_verbatim() {
    let body = r#"{"error":{"code":"1308","message":"Usage limit reached for 5 hour. Your limit will reset at 2026-10-07 06:30:33"}}"#;
    assert_eq!(
        zai_usage_limit_reset_at(body),
        Some("2026-10-07 06:30:33"),
        "the timestamp is surfaced verbatim, in the provider's own clock"
    );
    // A body that names no reset extracts nothing, and the capture stops at
    // the JSON string's closing quote so no tail rides along.
    assert_eq!(zai_usage_limit_reset_at(r#"{"code":"1308"}"#), None);
    assert_eq!(
        zai_usage_limit_reset_at(
            "Usage limit reached for 5 hour. Your limit will reset at 2026-10-07 06:30:33\"}"
        ),
        Some("2026-10-07 06:30:33")
    );
}

#[test]
fn stream_transport_errors_classify_for_reopen() {
    // The wording `timed_sse_byte_stream` and `stall_watch_chunk_stream` emit
    // once the body is being consumed — never seen by the header ladder, so
    // the stream-reopen loop is their only retry path.
    assert!(is_stream_transport_error(
        "Stream idle timeout after 60 seconds without receiving data"
    ));
    assert!(is_stream_transport_error(
        "Stream stalled for 600 seconds with no model output (keep-alives only) — aborting"
    ));
    assert!(is_stream_transport_error(
        "Stream read failed: connection closed before message completed"
    ));
    assert!(is_stream_transport_error(
        "Stream timed out after 60s without completing (provider timeout)"
    ));
    // The runaway-output guard also opens with "Stream " but must never
    // reopen — re-issuing a degenerate generation burns the budget again.
    assert!(!is_stream_transport_error(
        "Stream aborted by the runaway-output guard: 2000000 chars emitted exceeds the 1000000-char per-call budget without a finish reason — the model appears stuck in a degenerate generation loop"
    ));
    // Non-stream failures keep their own classification paths.
    assert!(!is_stream_transport_error(
        "Request failed: error sending request for url (http://127.0.0.1:9/v1)"
    ));
    assert!(!is_stream_transport_error(
        "Failed to parse tool arguments: the provider streamed an incomplete tool call"
    ));
}

#[test]
fn stream_idle_timeout_floors_the_profile_timeout() {
    // `timeout_seconds` sizes the NON-streaming total deadline; the streaming
    // byte-idle budget derived from it must never undercut the 300 s floor —
    // the default 60 s profile was cutting GLM thinking pauses off mid-stream.
    let tight = OpenAIProvider::new(
        "http://127.0.0.1:9".to_string(),
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        60,
        3,
    );
    assert_eq!(tight.stream_idle_timeout(), Duration::from_secs(300));
    // A profile that asks for MORE patience keeps it.
    let generous = OpenAIProvider::new(
        "http://127.0.0.1:9".to_string(),
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        900,
        3,
    );
    assert_eq!(generous.stream_idle_timeout(), Duration::from_secs(900));
}

#[test]
fn is_retriable_error_rejects_non_retriable_messages() {
    // non-retriable status codes must not match
    assert!(!is_retriable_error("HTTP error: 400 Bad Request"));
    assert!(!is_retriable_error("401 Unauthorized"));
    assert!(!is_retriable_error("404 Not Found"));
    // generic messages with no signal
    assert!(!is_retriable_error("invalid model id"));
    assert!(!is_retriable_error(""));
}

#[test]
fn is_retriable_error_classifies_statuses_structurally() {
    // F-24: a status-bearing message is decided by the status code alone —
    // a permanent 400 whose body uses transient vocabulary ("reset",
    // "timed out", "channel") is a rejection and must not be retried.
    assert!(!is_retriable_error(
        "HTTP error: 400 Bad Request: request timed out while waiting"
    ));
    assert!(!is_retriable_error(
        "HTTP error: 400 Bad Request: connection reset by the server"
    ));
    assert!(!is_retriable_error(
        "HTTP error: 400 Bad Request: this channel is not enabled"
    ));
    assert!(!is_retriable_error(
        "HTTP error: 401 Unauthorized: rate limit reset at midnight"
    ));
    assert!(!is_retriable_error(
        "HTTP error: 403 Forbidden: rate_limit_exceeded"
    ));
    // …while every retriable status stays retriable regardless of body.
    for code in [429, 500, 502, 503, 504] {
        assert!(
            is_retriable_error(&format!("HTTP error: {code} : nothing here")),
            "status {code} must be retriable"
        );
    }
    // A 429 carrying the F-14 Retry-After marker suffix stays retriable.
    assert!(is_retriable_error(&format!(
        "HTTP error: 429 Too Many Requests: slow down\n{RETRY_AFTER_MARKER}2"
    )));
}

#[test]
fn parse_http_status_extracts_only_status_shaped_prefixes() {
    assert_eq!(
        parse_http_status("HTTP error: 429: rate limited"),
        Some(429)
    );
    assert_eq!(
        parse_http_status("HTTP error: 400 Bad Request: nope"),
        Some(400)
    );
    // Transport failures carry no status to classify on.
    assert_eq!(
        parse_http_status("Request failed: connection reset by peer"),
        None
    );
    assert_eq!(parse_http_status(""), None);
    assert_eq!(parse_http_status("HTTP error: nope"), None);
    // The F-14 marker suffix does not confuse the prefix parse.
    let marker_msg = format!("HTTP error: 429: slow down\n{RETRY_AFTER_MARKER}2");
    assert_eq!(parse_http_status(&marker_msg), Some(429));
}

#[tokio::test]
async fn execute_with_retry_returns_first_success() {
    // Succeeds on attempt 1 (first try) — no sleep, no retry.
    let provider = test_provider();
    let attempts = counter();
    let attempts_clone = attempts.clone();
    let result: std::result::Result<(u32, usize), (Error, usize)> = provider
        .execute_with_retry(move || {
            let attempts = attempts_clone.clone();
            async move {
                let mut guard = attempts.lock().unwrap();
                *guard += 1;
                Ok(*guard)
            }
        })
        .await;
    assert_eq!(result.unwrap(), (1, 1));
    assert_eq!(*attempts.lock().unwrap(), 1);
}

#[tokio::test]
async fn execute_with_retry_retries_retriable_error_then_succeeds() {
    // Fails with a retriable error once, then succeeds.
    // With max_retries=1 this makes 2 attempts total.
    let provider = test_provider();
    let attempts = counter();
    let attempts_clone = attempts.clone();
    let result: std::result::Result<(&'static str, usize), (Error, usize)> = provider
        .execute_with_retry(move || {
            let attempts = attempts_clone.clone();
            async move {
                let mut guard = attempts.lock().unwrap();
                *guard += 1;
                if *guard < 2 {
                    Err(Error::Llm(
                        "HTTP error: 503 Service Unavailable".to_string(),
                    ))
                } else {
                    Ok("done")
                }
            }
        })
        .await;
    assert_eq!(result.unwrap(), ("done", 2));
    assert_eq!(*attempts.lock().unwrap(), 2);
}

#[tokio::test]
async fn execute_with_retry_exhausts_attempts_and_returns_last_error() {
    // Always retriable-fails (non-rate-limit class) → after max_retries+1
    // attempts, returns the error with the final attempt count.
    let provider = test_provider();
    let attempts = counter();
    let attempts_clone = attempts.clone();
    let result: std::result::Result<((), usize), (Error, usize)> = provider
        .execute_with_retry(move || {
            let attempts = attempts_clone.clone();
            async move {
                let mut guard = attempts.lock().unwrap();
                *guard += 1;
                Err(Error::Llm(
                    "HTTP error: 503 Service Unavailable".to_string(),
                ))
            }
        })
        .await;
    // max_retries=1 → attempts 0,1 = 2 total; the base budget must not be
    // widened for a non-rate-limit class.
    assert_eq!(*attempts.lock().unwrap(), 2);
    let (err, attempts) = result.unwrap_err();
    assert!(err.to_string().contains("HTTP error: 503"));
    assert_eq!(attempts, 2);
}

#[tokio::test]
async fn execute_with_retry_grants_rate_limit_extra_budget() {
    // A 429 window outlives the base ladder: after the base budget is spent,
    // the rate-limit extension keeps trying (RATE_LIMIT_EXTRA_RETRIES more
    // attempts) before giving up — a transient limit must not convert into
    // a dead run/cell. Slow by construction: the extension rides real
    // jittered backoffs (sums to ~7-15 s across the four extra attempts).
    let provider = OpenAIProvider::new(
        "http://localhost:1234/v1".to_string(),
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        60,
        0,
    );
    let attempts = counter();
    let attempts_clone = attempts.clone();
    let result: std::result::Result<((), usize), (Error, usize)> = provider
        .execute_with_retry(move || {
            let attempts = attempts_clone.clone();
            async move {
                let mut guard = attempts.lock().unwrap();
                *guard += 1;
                Err(Error::Llm("HTTP error: 429 Too Many Requests".to_string()))
            }
        })
        .await;
    // max_retries=0 → 1 base attempt + 4 extension attempts = 5 total.
    assert_eq!(*attempts.lock().unwrap(), 5);
    let (err, ladder_attempts) = result.unwrap_err();
    assert!(err.to_string().contains("HTTP error: 429"));
    assert_eq!(ladder_attempts, 5);
}

#[tokio::test]
async fn execute_with_retry_error_carries_attempts() {
    // The Err side always reports how many attempts the ladder made, so a
    // failed call's retry count can reach the run row.
    let provider = OpenAIProvider::new(
        "http://localhost:1234/v1".to_string(),
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        60,
        0,
    );
    let result: std::result::Result<((), usize), (Error, usize)> = provider
        .execute_with_retry(move || async { Err(Error::Llm("HTTP error: 500: boom".to_string())) })
        .await;
    let (_, attempts) = result.unwrap_err();
    assert_eq!(attempts, 1);
}

#[test]
fn take_error_provider_attempts_round_trips_the_marker() {
    // A ladder death's marker is stripped and parsed; a non-ladder error
    // (or a non-Llm variant) carries no attempts.
    let error = Error::Llm("HTTP error: 429: limit\n\u{1F}provider_attempts=7".to_string());
    let (error, attempts) = crate::take_error_provider_attempts(error);
    assert_eq!(attempts, Some(7));
    assert!(
        !error.to_string().contains("provider_attempts="),
        "the marker must never reach the operator-facing text: {error}"
    );
    assert!(error.to_string().contains("HTTP error: 429: limit"));
    let (error, attempts) =
        crate::take_error_provider_attempts(Error::Llm("HTTP error: 429: limit".to_string()));
    assert_eq!(attempts, None);
    assert!(error.to_string().contains("HTTP error: 429: limit"));
    let (_, attempts) = crate::take_error_provider_attempts(Error::Auth("bad key".to_string()));
    assert_eq!(attempts, None);
}

#[tokio::test]
async fn execute_with_retry_does_not_retry_non_retriable_error() {
    // A 400-style error is not retriable → single attempt, immediate return.
    let provider = test_provider();
    let attempts = counter();
    let attempts_clone = attempts.clone();
    let result: std::result::Result<((), usize), (Error, usize)> = provider
        .execute_with_retry(move || {
            let attempts = attempts_clone.clone();
            async move {
                let mut guard = attempts.lock().unwrap();
                *guard += 1;
                Err(Error::Llm("HTTP error: 400 Bad Request".to_string()))
            }
        })
        .await;
    assert!(result.is_err());
    assert_eq!(*attempts.lock().unwrap(), 1);
}

#[tokio::test]
async fn execute_with_retry_does_not_retry_permanent_error_with_transient_body() {
    // F-24: a 400 whose body uses transient vocabulary ("timed out") is a
    // permanent rejection — the retry budget must not burn on it (the old
    // keyword matcher retried this class of error).
    let provider = test_provider();
    let attempts = counter();
    let attempts_clone = attempts.clone();
    let result: std::result::Result<((), usize), (Error, usize)> = provider
        .execute_with_retry(move || {
            let attempts = attempts_clone.clone();
            async move {
                let mut guard = attempts.lock().unwrap();
                *guard += 1;
                Err(Error::Llm(
                    "HTTP error: 400 Bad Request: request timed out while waiting".to_string(),
                ))
            }
        })
        .await;
    assert_eq!(
        *attempts.lock().unwrap(),
        1,
        "a permanent 400 must not be retried"
    );
    let (err, _) = result.unwrap_err();
    assert!(err.to_string().contains("timed out"));
}

#[tokio::test]
async fn execute_with_retry_short_circuits_on_timeout() {
    // Timeout errors return immediately, no retry.
    let provider = test_provider();
    let attempts = counter();
    let attempts_clone = attempts.clone();
    let result: std::result::Result<((), usize), (Error, usize)> = provider
        .execute_with_retry(move || {
            let attempts = attempts_clone.clone();
            async move {
                let mut guard = attempts.lock().unwrap();
                *guard += 1;
                Err(Error::Timeout("request timed out".to_string()))
            }
        })
        .await;
    assert!(result.is_err());
    let (err, _) = result.unwrap_err();
    assert!(err.is_timeout());
    assert_eq!(*attempts.lock().unwrap(), 1);
}

#[tokio::test]
async fn execute_with_retry_short_circuits_on_auth() {
    // Auth errors return immediately, no retry.
    let provider = test_provider();
    let attempts = counter();
    let attempts_clone = attempts.clone();
    let result: std::result::Result<((), usize), (Error, usize)> = provider
        .execute_with_retry(move || {
            let attempts = attempts_clone.clone();
            async move {
                let mut guard = attempts.lock().unwrap();
                *guard += 1;
                Err(Error::Auth("invalid api key".to_string()))
            }
        })
        .await;
    assert!(result.is_err());
    let (err, _) = result.unwrap_err();
    assert!(err.is_auth());
    assert_eq!(*attempts.lock().unwrap(), 1);
}

#[test]
fn parse_retry_after_seconds_accepts_delta_and_http_date() {
    // Delta-seconds form (RFC 6585): the common case.
    assert_eq!(parse_retry_after_seconds("120"), Some(120));
    assert_eq!(parse_retry_after_seconds(" 5 "), Some(5));
    // HTTP-date form (RFC 1123, accepted by the RFC 2822 parser): the
    // remaining seconds until that instant.
    let future = (chrono::Utc::now() + chrono::Duration::seconds(45))
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string();
    let secs = parse_retry_after_seconds(&future).unwrap();
    assert!(
        (40..=50).contains(&secs),
        "expected ~45s for a 45s-ahead date, got {secs}s"
    );
    // A date in the past means "retry now" — clamped to zero, not negative.
    let past = (chrono::Utc::now() - chrono::Duration::seconds(10))
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string();
    assert_eq!(parse_retry_after_seconds(&past), Some(0));
    // Anything unparsable must be rejected, never acted on (RFC 7231:
    // a recipient MUST NOT act on an unparsable value).
    assert_eq!(parse_retry_after_seconds("soon"), None);
    assert_eq!(parse_retry_after_seconds(""), None);
}

#[test]
fn jittered_backoff_stays_within_nominal_bounds_and_varies() {
    use rand::SeedableRng;
    // Equal jitter: sleep ∈ [nominal/2, nominal], nominal = 2^(attempt-1) s.
    for seed in 1..=8u64 {
        let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
        for attempt in 1..=4 {
            let delay = jittered_backoff(attempt, &mut rng);
            let nominal_ms = 1000u64 << (attempt - 1);
            assert!(
                delay.as_millis() as u64 >= nominal_ms / 2
                    && delay.as_millis() as u64 <= nominal_ms,
                "attempt {attempt} seed {seed}: {delay:?} outside [{}, {}] ms",
                nominal_ms / 2,
                nominal_ms
            );
        }
    }
    // The jitter must actually vary — the whole point is that a cohort of
    // concurrent callers does not retry in lockstep.
    let mut rng = rand::rngs::StdRng::seed_from_u64(42);
    let first = jittered_backoff(1, &mut rng);
    let second = jittered_backoff(1, &mut rng);
    assert!(
        first != second,
        "jitter produced identical sleeps for one seed: {first:?}"
    );
}

#[test]
fn retry_delay_honors_and_caps_the_retry_after_hint() {
    use rand::SeedableRng;
    let mut rng = rand::rngs::StdRng::seed_from_u64(1);
    // A hint dominates the jittered backoff (attempt 1 caps at 1 s).
    assert_eq!(
        retry_delay(1, Some(2), &mut rng),
        std::time::Duration::from_secs(2)
    );
    // An absurd hint is capped at MAX_HONORED_RETRY_AFTER_SECS, never
    // honored verbatim (the turn must not strand for minutes).
    assert_eq!(
        retry_delay(1, Some(3600), &mut rng),
        std::time::Duration::from_secs(MAX_HONORED_RETRY_AFTER_SECS)
    );
    // No hint → pure jittered backoff.
    let delay = retry_delay(1, None, &mut rng);
    assert!(
        delay >= std::time::Duration::from_millis(500)
            && delay <= std::time::Duration::from_secs(1)
    );
}

#[test]
fn take_retry_after_hint_extracts_and_strips_in_place() {
    let mut msg = format!("HTTP error: 429 Too Many Requests: slow down\n{RETRY_AFTER_MARKER}120");
    assert_eq!(take_retry_after_hint(&mut msg), Some(120));
    assert_eq!(msg, "HTTP error: 429 Too Many Requests: slow down");
    // No marker → None, message untouched.
    let mut plain = "HTTP error: 500: boom".to_string();
    assert_eq!(take_retry_after_hint(&mut plain), None);
    assert_eq!(plain, "HTTP error: 500: boom");
    // A malformed marker (no number) is left alone and returns None.
    let mut malformed = format!("HTTP error: 429: x\n{RETRY_AFTER_MARKER}nope");
    assert_eq!(take_retry_after_hint(&mut malformed), None);
    assert!(malformed.contains(RETRY_AFTER_MARKER));
}

#[tokio::test]
async fn execute_with_retry_honors_retry_after_hint_and_returns_clean_error() {
    // A 429 with `Retry-After: 2` must sleep at least 2 s (the jittered
    // backoff for attempt 1 caps at 1 s, so only the hint can explain the
    // wait), and the hint marker must never leak into the surfaced error.
    let provider = test_provider();
    let attempts = counter();
    let attempts_clone = attempts.clone();
    let start = std::time::Instant::now();
    let result: std::result::Result<((), usize), (Error, usize)> = provider
        .execute_with_retry(move || {
            let attempts = attempts_clone.clone();
            async move {
                let mut guard = attempts.lock().unwrap();
                *guard += 1;
                if *guard == 1 {
                    Err(Error::Llm(format!(
                        "HTTP error: 429 Too Many Requests: rate limited\n{RETRY_AFTER_MARKER}2"
                    )))
                } else {
                    Ok(())
                }
            }
        })
        .await;
    let elapsed = start.elapsed();
    assert_eq!(*attempts.lock().unwrap(), 2);
    let (_, attempts) = result.unwrap();
    assert_eq!(attempts, 2);
    assert!(
        elapsed >= std::time::Duration::from_secs(2),
        "Retry-After hint not honored: elapsed {elapsed:?}"
    );
}

#[tokio::test]
async fn execute_with_retry_exhaustion_returns_marker_free_error() {
    // Every attempt fails with a hint-carrying 429; the final surfaced
    // error must not contain the marker (it is stripped on capture) — and
    // now carries the attempts marker instead, which the agent's terminal
    // path strips. max_retries=0 with the rate-limit extension exhausts on
    // the 5th attempt; the zero-second hint keeps the sleeps at the jitter
    // floor so the contract test stays fast.
    let provider = OpenAIProvider::new(
        "http://localhost:1234/v1".to_string(),
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        60,
        0,
    );
    let result: std::result::Result<((), usize), (Error, usize)> = provider
        .execute_with_retry(move || async {
            Err(Error::Llm(format!(
                "HTTP error: 429: nope\n{RETRY_AFTER_MARKER}0"
            )))
        })
        .await;
    let (err, attempts) = result.unwrap_err();
    assert_eq!(attempts, 5, "the rate-limit extension must be spent first");
    assert!(
        !err.to_string().contains("retry_after"),
        "hint marker leaked into the surfaced error: {err}"
    );
    assert!(err.to_string().contains("HTTP error: 429"), "{err}");
}

#[tokio::test]
async fn zai_billing_rejection_fails_fast_with_an_endpoint_hint() {
    // A 429 whose body carries Z.AI code 1113 is a plan/endpoint mismatch,
    // not congestion: exactly one request leaves the client, and the surfaced
    // error names the coding-plan base URL the key actually belongs on.
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = std::sync::Arc::new(AtomicU32::new(0));
    tokio::spawn({
        let requests = requests.clone();
        async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
                    .await;
            requests.fetch_add(1, Ordering::SeqCst);
            let response = concat!(
                "HTTP/1.1 429 Too Many Requests\r\n",
                "Content-Type: application/json\r\n",
                "Connection: close\r\n",
                "\r\n",
                r#"{"error":{"code":"1113","message":"Insufficient balance or no resource package. Please recharge."}}"#,
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        }
    });
    let provider = OpenAIProvider::new(
        format!("http://{addr}"),
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        30,
        3,
    );
    let error = provider
        .chat(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect_err("billing rejection must fail the call");
    let message = error.to_string();
    assert!(
        message.contains("https://api.z.ai/api/coding/paas/v4"),
        "coding-plan endpoint hint missing: {message}"
    );
    assert_eq!(
        requests.load(Ordering::SeqCst),
        1,
        "a permanent billing rejection must not be retried"
    );
}

#[tokio::test]
async fn zai_usage_limit_fails_fast_and_names_the_reset() {
    // A 429 whose body carries Z.AI code 1308 is the coding plan's windowed
    // usage cap: no retry inside the multi-hour window can succeed, so
    // exactly one request leaves the client and the surfaced error names the
    // reset time the body carried.
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = std::sync::Arc::new(AtomicU32::new(0));
    tokio::spawn({
        let requests = requests.clone();
        async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
                    .await;
            requests.fetch_add(1, Ordering::SeqCst);
            let response = concat!(
                "HTTP/1.1 429 Too Many Requests\r\n",
                "Content-Type: application/json\r\n",
                "Connection: close\r\n",
                "\r\n",
                r#"{"error":{"code":"1308","message":"Usage limit reached for 5 hour. Your limit will reset at 2026-10-07 06:30:33"}}"#,
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        }
    });
    let provider = OpenAIProvider::new(
        format!("http://{addr}"),
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        30,
        3,
    );
    let error = provider
        .chat(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect_err("usage cap must fail the call");
    let message = error.to_string();
    assert!(
        message.contains("usage limit reached (code 1308)"),
        "the human reading must name the cap: {message}"
    );
    assert!(
        message.contains("2026-10-07 06:30:33"),
        "the body's reset timestamp must survive into the error: {message}"
    );
    assert_eq!(
        requests.load(Ordering::SeqCst),
        1,
        "a windowed usage cap must not be retried"
    );
}

#[tokio::test]
async fn stream_dying_before_output_reopens_and_completes() {
    // The GLM Coding Plan endpoint stalls and drops connections around the
    // first tokens. A stream that dies BEFORE any model output was forwarded
    // carries no lost work, so the request is simply issued again: the first
    // connection here delivers 200 + SSE headers + one keep-alive comment and
    // then drops the socket mid-body; the second completes normally. The
    // combined stream must surface only the second attempt's content.
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = std::sync::Arc::new(AtomicU32::new(0));
    tokio::spawn({
        let requests = requests.clone();
        async move {
            // Attempt 1: open the stream, keep it "warm" with a comment
            // frame, then hang up without the terminating chunk — the
            // truncated-body error, not a clean end.
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
                    .await;
            requests.fetch_add(1, Ordering::SeqCst);
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
            let comment = ": keep-alive\n\n";
            socket
                .write_all(format!("{head}{:x}\r\n{comment}\r\n", comment.len()).as_bytes())
                .await
                .unwrap();
            socket.flush().await.unwrap();
            drop(socket);

            // Attempt 2 (the reopen): a complete response.
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
                    .await;
            requests.fetch_add(1, Ordering::SeqCst);
            let frame = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"recovered\"},\"finish_reason\":null}]}\n\ndata: [DONE]\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{frame}\r\n0\r\n\r\n",
                frame.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
        }
    });
    let mut provider = OpenAIProvider::new(
        format!("http://{addr}"),
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        30,
        1, // max_retries — the reopen budget
    );
    provider.stream_reopen_delay = Duration::from_millis(10);

    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect("stream handshake");
    let mut content = String::new();
    while let Some(chunk_result) = stream.next().await {
        let chunk = chunk_result.expect("a pre-output death must reopen, not fail");
        if let Some(text) = chunk.delta.content {
            content.push_str(&text);
        }
    }
    assert_eq!(content, "recovered");
    assert_eq!(
        requests.load(Ordering::SeqCst),
        2,
        "exactly one reopen must follow the dropped first attempt"
    );
}

#[tokio::test]
async fn stream_dying_after_output_stays_terminal() {
    // Once model output has been forwarded, a stream death is terminal: a
    // re-issue would duplicate what the caller already saw. The first
    // connection streams real content and then drops; the caller must see
    // the partial content followed by the error, and no second request may
    // leave.
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = std::sync::Arc::new(AtomicU32::new(0));
    tokio::spawn({
        let requests = requests.clone();
        async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
                    .await;
            requests.fetch_add(1, Ordering::SeqCst);
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
            let frame = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial \"},\"finish_reason\":null}]}\n\n";
            socket
                .write_all(format!("{head}{:x}\r\n{frame}\r\n", frame.len()).as_bytes())
                .await
                .unwrap();
            socket.flush().await.unwrap();
            drop(socket);
        }
    });
    let mut provider = OpenAIProvider::new(
        format!("http://{addr}"),
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        30,
        3, // reopen budget available — and it must stay unused
    );
    provider.stream_reopen_delay = Duration::from_millis(10);

    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect("stream handshake");
    let mut content = String::new();
    let mut error_text = String::new();
    while let Some(chunk_result) = stream.next().await {
        match chunk_result {
            Ok(chunk) => {
                if let Some(text) = chunk.delta.content {
                    content.push_str(&text);
                }
            }
            Err(error) => {
                error_text = error.to_string();
                break;
            }
        }
    }
    assert_eq!(content, "partial ");
    assert!(
        error_text.contains("Stream read failed"),
        "the post-output death must surface as the stream error: {error_text}"
    );
    assert_eq!(
        requests.load(Ordering::SeqCst),
        1,
        "no reopen may follow forwarded output"
    );
}

#[tokio::test]
async fn rate_limited_request_honors_retry_after_header_end_to_end() {
    // Real reqwest → real headers → real retry: the mock server answers
    // the first request with 429 + `Retry-After: 2` and the second with a
    // 200 SSE stream. The client must retry after ≥ 2 s and succeed.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for (response_number, status_line) in [
            (1, "HTTP/1.1 429 Too Many Requests"),
            (2, "HTTP/1.1 200 OK"),
        ] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
                    .await;
            let body = if response_number == 1 {
                r#"{"error":{"message":"rate limited"}}"#
            } else {
                concat!(
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\" world\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n",
                )
            };
            let response = format!(
                "{status_line}\r\n\
                 Content-Type: text/event-stream\r\n\
                 Retry-After: 2\r\n\
                 Connection: close\r\n\
                 \r\n\
                 {body}"
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        }
    });
    let provider = OpenAIProvider::new(
        format!("http://{addr}"),
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        30,
        1, // max_retries=1 → 2 attempts total
    );
    let start = std::time::Instant::now();
    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect("stream handshake after retry");
    let mut content = String::new();
    while let Some(chunk_result) = stream.next().await {
        let chunk = chunk_result.expect("chunk ok");
        if let Some(text) = chunk.delta.content {
            content.push_str(&text);
        }
    }
    let elapsed = start.elapsed();
    assert_eq!(content, "Hello world");
    assert!(
        elapsed >= std::time::Duration::from_secs(2),
        "Retry-After header not honored: elapsed {elapsed:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(3500),
        "suspiciously long wait (hint over-honored?): elapsed {elapsed:?}"
    );
}

// ── Default User-Agent + configured headers on the wire ──
//
// reqwest sends no `User-Agent` unless one is configured, and
// Cloudflare-fronted gateways answer a missing or
// script-shaped UA with `403` error 1010 before the request reaches the API.
// These tests capture the raw request bytes on a real socket and pin the
// header contract: the oxagent default UA rides every request, a connection's
// `headers` map rides along, and harness-computed auth headers win over
// configured entries.

#[tokio::test]
async fn requests_carry_default_user_agent_and_configured_headers_with_auth_winning() {
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured: std::sync::Arc<Mutex<Option<String>>> = Default::default();
    let server = tokio::spawn({
        let captured = captured.clone();
        async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let read = socket.read(&mut buf).await.unwrap_or(0);
            *captured.lock().unwrap() = Some(String::from_utf8_lossy(&buf[..read]).to_string());
            let response = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: application/json\r\n",
                "Connection: close\r\n",
                "\r\n",
                r#"{"choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#,
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        }
    });

    let mut headers = std::collections::BTreeMap::new();
    // Routing/attribution headers ride through…
    headers.insert("X-Title".to_string(), "OxAgent".to_string());
    // …and a configured auth header must NOT replace the harness bearer
    // (the harness key comes from a uniquely-named env secret reference).
    let env_key = "OXAGENT_TEST_WIRE_KEY";
    // SAFETY: test-local env write; the name is unique to this test.
    std::env::set_var(env_key, "test-key");
    headers.insert("Authorization".to_string(), "Bearer evil".to_string());
    let config = ProviderConfig {
        temperature: 0.0,
        timeout_seconds: 30,
        max_retries: 1,
        headers,
        ..test_provider_config(
            &format!("http://{addr}"),
            "test",
            super::ProviderType::Local,
            super::ApiMode::ChatCompletions,
        )
    };
    let provider = OpenAIProvider::with_provider_config(
        "header-probe",
        super::ProviderType::Local,
        &config,
        Some(format!("env:{env_key}")),
    );
    provider
        .chat(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect("completion over the mock endpoint");
    server.await.expect("mock server task must not panic");

    let raw = captured
        .lock()
        .unwrap()
        .clone()
        .expect("server saw the request");
    let header_block = raw
        .split("\r\n\r\n")
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    // The default UA is present and identifies the product.
    let ua = header_block
        .lines()
        .find(|line| line.starts_with("user-agent:"))
        .expect("User-Agent must be sent (missing UA = Cloudflare 1010 ban)");
    let version = env!("CARGO_PKG_VERSION");
    assert!(
        ua.contains(&format!("oxagent/{version}")),
        "UA must identify oxagent, got: {ua}"
    );
    // The configured custom header landed.
    assert!(
        header_block.contains("x-title: oxagent"),
        "configured custom header missing: {header_block}"
    );
    // The harness bearer won over the configured Authorization.
    assert!(
        header_block.contains("authorization: bearer test-key"),
        "harness auth must override a configured Authorization: {header_block}"
    );
    assert!(!header_block.contains("bearer evil"), "{header_block}");
}

#[tokio::test]
async fn malformed_configured_header_fails_loudly_naming_the_header() {
    let mut headers = std::collections::BTreeMap::new();
    // An invalid header value (control char) — silently dropping it would
    // strand the operator on a gated endpoint with no signal why.
    headers.insert("X-Bad".to_string(), "bad\nvalue".to_string());
    let config = ProviderConfig {
        temperature: 0.0,
        timeout_seconds: 30,
        max_retries: 1,
        headers,
        ..test_provider_config(
            "http://127.0.0.1:9/v1",
            "test",
            super::ProviderType::Local,
            super::ApiMode::ChatCompletions,
        )
    };
    let provider = OpenAIProvider::with_provider_config(
        "bad-header",
        super::ProviderType::Local,
        &config,
        None,
    );
    let err = provider
        .chat(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect_err("a malformed configured header must fail the request");
    assert!(
        err.to_string().contains("X-Bad"),
        "error must name the offending header: {err}"
    );
}

#[tokio::test]
async fn streaming_send_with_no_response_headers_times_out_instead_of_hanging() {
    // The streaming path has no total request timeout (long generations must
    // not be cut), but the wait for response HEADERS must still be bounded:
    // a connection accepted by a middlebox that never answers would park the
    // run forever, and the post-header idle deadlines can't arm because no
    // body ever starts. The server here accepts and then goes silent; the
    // call must fail with the retriable headers-timeout error after the
    // retry budget — never hang.
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            // Consume the request, then hold the connection open forever
            // without answering — the middlebox-tarpit shape.
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let (_held, _) = (socket, futures::future::pending::<()>().await);
        }
    });

    let config = ProviderConfig {
        temperature: 0.0,
        timeout_seconds: 30,
        max_retries: 1,
        ..test_provider_config(
            &format!("http://{addr}"),
            "test",
            super::ProviderType::Local,
            super::ApiMode::ChatCompletions,
        )
    };
    let mut provider = OpenAIProvider::with_provider_config(
        "silent-server",
        super::ProviderType::Local,
        &config,
        None,
    );
    // Shrink the header deadline so the test proves the bound without
    // waiting for the production 60s.
    provider.stream_headers_timeout = Duration::from_secs(1);

    let start = std::time::Instant::now();
    let err = match provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
    {
        Err(err) => err,
        Ok(_) => panic!("a silent server must error, not hang"),
    };
    let elapsed = start.elapsed();
    assert!(
        err.to_string().contains("timed out"),
        "the surfaced error must be the headers timeout: {err}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "the header deadline must fire promptly, took {elapsed:?}"
    );
}

// ── Streaming (chat_stream) ──
//
// chat_stream issues a real HTTP POST and parses the SSE body. These tests
// spin up a minimal raw-TCP server that emits a scripted SSE response, so
// we exercise the real request → read → line-split → parse pipeline without
// a mock library or network access.

use futures::StreamExt;

/// Spawn a one-shot mock SSE server on an ephemeral port. Returns the base
/// URL (`http://127.0.0.1:<port>`). The server reads (and discards) the
/// request, then writes `response_body` with a 200 status.
async fn spawn_sse_server(response_body: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        // Read and discard the request (until we've consumed headers).
        let mut buf = [0u8; 4096];
        // Drain the request line + headers (one read is enough for our
        // small test requests); we don't need a full HTTP parser.
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
            .await;
        let response = format!(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: text/event-stream\r\n\
             Connection: close\r\n\
             \r\n\
             {response_body}"
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.flush().await;
    });
    format!("http://{}", addr)
}

fn streaming_provider(base_url: String) -> OpenAIProvider {
    OpenAIProvider::new(
        base_url,
        "test-key".to_string(),
        "test".to_string(),
        0.0,
        30,
        0,
    )
}

#[tokio::test]
async fn chat_stream_assembles_content_deltas() {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hel\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\" world\"},\"finish_reason\":null}]}\n\n",
        "data: [DONE]\n\n",
    );
    let url = spawn_sse_server(body).await;
    let provider = streaming_provider(url);
    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect("stream handshake");

    let mut content = String::new();
    let mut saw_stop = false;
    while let Some(chunk_result) = stream.next().await {
        let chunk = chunk_result.expect("chunk ok");
        if let Some(text) = chunk.delta.content {
            content.push_str(&text);
        }
        if chunk.finish_reason.as_deref() == Some("stop") {
            saw_stop = true;
        }
    }
    assert_eq!(content, "Hello world");
    assert!(saw_stop, "should observe the [DONE] stop sentinel");
}

#[test]
fn provider_config_cap_sets_the_stream_guard() {
    // The per-profile plumb: a `ProviderConfig` carrying
    // `stream_output_char_cap` must wire the instance guard through
    // `with_provider_config` — raising the cap on a long-think profile (or
    // tightening it) is profile config, not a crate rebuild. A config with
    // the cap unset keeps the built-in default. The abort behavior of a
    // 50-char guard is pinned by
    // `chat_stream_aborts_when_output_exceeds_the_runaway_cap`.
    let base = ProviderConfig {
        stream_output_char_cap: Some(50),
        temperature: 0.0,
        timeout_seconds: 30,
        max_retries: 0,
        provider_type: None,
        ..test_provider_config(
            "http://127.0.0.1:9/v1",
            "test",
            super::ProviderType::Local,
            ApiMode::ChatCompletions,
        )
    };
    let raised =
        OpenAIProvider::with_provider_config("long-think", ProviderType::Cloud, &base, None);
    assert_eq!(
        raised.stream_output_char_cap, 50,
        "the profile's cap must reach the instance guard"
    );

    let mut unset = base.clone();
    unset.stream_output_char_cap = None;
    let defaulted =
        OpenAIProvider::with_provider_config("default", ProviderType::Cloud, &unset, None);
    assert_eq!(
        defaulted.stream_output_char_cap, STREAM_OUTPUT_CHAR_CAP,
        "an unset profile cap keeps the built-in guard"
    );
}

#[test]
fn provider_config_stall_seconds_sets_the_stall_watch() {
    // The stall-budget sibling of the cap plumb: a `ProviderConfig` carrying
    // `stream_stall_seconds` must reach the instance's stall watch through
    // `with_provider_config` — a model that never legitimately pauses can
    // fail in two minutes instead of ten, while an unset profile keeps the
    // built-in budget. `scoped_clone` (the benchmark/session override path)
    // must carry it.
    let base = ProviderConfig {
        stream_stall_seconds: Some(120),
        temperature: 0.0,
        timeout_seconds: 30,
        max_retries: 0,
        provider_type: None,
        ..test_provider_config(
            "http://127.0.0.1:9/v1",
            "test",
            super::ProviderType::Local,
            ApiMode::ChatCompletions,
        )
    };
    let tightened = OpenAIProvider::with_provider_config("tight", ProviderType::Cloud, &base, None);
    assert_eq!(
        tightened.stream_stall_timeout,
        Duration::from_secs(120),
        "the profile's stall budget must reach the instance watch"
    );

    let mut unset = base.clone();
    unset.stream_stall_seconds = None;
    let defaulted =
        OpenAIProvider::with_provider_config("default", ProviderType::Cloud, &unset, None);
    assert_eq!(
        defaulted.stream_stall_timeout, STREAM_STALL_TIMEOUT,
        "an unset profile keeps the built-in stall budget"
    );

    let scoped = tightened.with_temperature(0.5);
    assert_eq!(
        scoped.stream_stall_timeout,
        Duration::from_secs(120),
        "a scoped clone carries the stall budget"
    );
}

#[tokio::test]
async fn chat_stream_aborts_when_output_exceeds_the_runaway_cap() {
    // A degenerate generation loop emits indefinitely (16 minutes of
    // looping output, usage never captured). The per-call output budget must
    // abort the stream with a NON-retriable error — re-issuing would just
    // burn the budget again.
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"012345678901234567890123456789\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"012345678901234567890123456789\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"012345678901234567890123456789\"},\"finish_reason\":null}]}\n\n",
        "data: [DONE]\n\n",
    );
    let url = spawn_sse_server(body).await;
    let mut provider = streaming_provider(url);
    provider.stream_output_char_cap = 50;

    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect("stream handshake");

    let mut ok_chunks = 0;
    let mut guard_error = None;
    while let Some(chunk_result) = stream.next().await {
        match chunk_result {
            Ok(_) => ok_chunks += 1,
            Err(err) => {
                guard_error = Some(err);
                break;
            }
        }
    }
    let err = guard_error.expect("the runaway cap must abort the stream with an error");
    let message = err.to_string();
    assert!(
        message.contains("runaway-output guard"),
        "error must name the guard: {message}"
    );
    assert!(
        ok_chunks >= 1,
        "the chunks under the cap must have been delivered"
    );
    assert!(
        !is_retriable_error(&message),
        "a runaway abort must not be retried — the retry would burn the same budget: {message}"
    );
}

#[tokio::test]
async fn chat_stream_assembles_fragmented_tool_call_arguments() {
    let body = concat!(
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read","arguments":"{\"path\":\"src/"}}]},"finish_reason":null}]}"#,
        "\n\n",
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"lib.rs\"}"}}]},"finish_reason":null}]}"#,
        "\n\n",
        r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        "\n\n",
        "data: [DONE]\n\n",
    );
    let url = spawn_sse_server(body).await;
    let provider = streaming_provider(url);
    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "read it")], &[])
        .await
        .expect("stream handshake");

    let mut calls = Vec::new();
    while let Some(chunk_result) = stream.next().await {
        let chunk = chunk_result.expect("chunk ok");
        calls.extend(chunk.tool_calls.unwrap_or_default());
    }
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "call_1");
    assert_eq!(calls[0].name, "read");
    assert_eq!(calls[0].arguments["path"], "src/lib.rs");
}

/// P7.1: A provider that emits `reasoning_content` deltas produces
/// ChatChunks whose `delta.reasoning_content` is populated, in order.
#[tokio::test]
async fn chat_stream_assembles_reasoning_deltas() {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"Let me think\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\" about this\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Here is my answer\"},\"finish_reason\":null}]}\n\n",
        "data: [DONE]\n\n",
    );
    let url = spawn_sse_server(body).await;
    let provider = streaming_provider(url);
    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect("stream handshake");

    let mut reasoning = String::new();
    let mut content = String::new();
    while let Some(chunk_result) = stream.next().await {
        let chunk = chunk_result.expect("chunk ok");
        if let Some(text) = &chunk.delta.reasoning_content {
            reasoning.push_str(text);
        }
        if let Some(text) = &chunk.delta.content {
            content.push_str(text);
        }
    }
    assert_eq!(reasoning, "Let me think about this");
    assert_eq!(content, "Here is my answer");
}

/// OpenRouter streams a reasoning model's thinking as `delta.reasoning`
/// (its normalized field), not DeepSeek-native `reasoning_content`. The
/// parser must accept both or the thinking is silently dropped — the UI
/// sits on the shimmer and nothing is persisted.
#[tokio::test]
async fn chat_stream_accepts_openrouter_reasoning_field() {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning\":\"Plan first\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning\":\", then act\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Done\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let url = spawn_sse_server(body).await;
    let provider = streaming_provider(url);
    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect("stream handshake");

    let mut reasoning = String::new();
    let mut content = String::new();
    while let Some(chunk_result) = stream.next().await {
        let chunk = chunk_result.expect("chunk ok");
        if let Some(text) = &chunk.delta.reasoning_content {
            reasoning.push_str(text);
        }
        if let Some(text) = &chunk.delta.content {
            content.push_str(text);
        }
    }
    assert_eq!(reasoning, "Plan first, then act");
    assert_eq!(content, "Done");
}

/// The non-streaming response parses `message.reasoning` (OpenRouter's
/// field name) into `reasoning_content`, same as the streaming alias.
#[test]
fn chat_response_accepts_openrouter_reasoning_field() {
    let payload = serde_json::json!({
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "Answer",
                "reasoning": "Because"
            },
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3}
    });
    let response: OpenAIResponse = serde_json::from_value(payload).expect("parse");
    let message = &response.choices[0].message;
    assert_eq!(message.reasoning_content.as_deref(), Some("Because"));
}

/// P7.1: A provider that sends content-only chunks (no reasoning field)
/// produces no reasoning_content — the absence must be verifiable.
#[tokio::test]
async fn chat_stream_content_only_has_no_reasoning() {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"answer\"},\"finish_reason\":null}]}\n\n",
        "data: [DONE]\n\n",
    );
    let url = spawn_sse_server(body).await;
    let provider = streaming_provider(url);
    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect("stream handshake");

    let mut any_reasoning = false;
    while let Some(chunk_result) = stream.next().await {
        if let Ok(chunk) = chunk_result {
            if chunk.delta.reasoning_content.is_some() {
                any_reasoning = true;
            }
        }
    }
    assert!(
        !any_reasoning,
        "content-only stream must not produce reasoning"
    );
}

#[tokio::test]
async fn chat_stream_skips_malformed_chunks() {
    // A malformed JSON line is logged and dropped (None from filter_map),
    // but well-formed lines around it still come through.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"good\"},\"finish_reason\":null}]}\n\n",
        "data: {not valid json\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\" chunks\"},\"finish_reason\":null}]}\n\n",
        "data: [DONE]\n\n",
    );
    let url = spawn_sse_server(body).await;
    let provider = streaming_provider(url);
    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
        .unwrap();

    let mut content = String::new();
    while let Some(chunk_result) = stream.next().await {
        if let Ok(chunk) = chunk_result {
            if let Some(text) = chunk.delta.content {
                content.push_str(&text);
            }
        }
    }
    assert_eq!(content, "good chunks");
}

#[tokio::test]
async fn chat_stream_ignores_non_data_lines() {
    // Lines without the "data: " prefix (comments, event types, blanks)
    // are skipped by the strip_prefix filter.
    let body = concat!(
        ": heartbeat\n\n",
        "event: ping\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"only\"},\"finish_reason\":null}]}\n\n",
        "data: [DONE]\n\n",
    );
    let url = spawn_sse_server(body).await;
    let provider = streaming_provider(url);
    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
        .unwrap();

    let mut content = String::new();
    while let Some(chunk_result) = stream.next().await {
        if let Ok(chunk) = chunk_result {
            if let Some(text) = chunk.delta.content {
                content.push_str(&text);
            }
        }
    }
    assert_eq!(content, "only");
}

#[tokio::test]
async fn chat_stream_empty_body_yields_no_chunks() {
    // An empty SSE body (no data lines at all) produces an empty stream
    // without erroring.
    let url = spawn_sse_server("").await;
    let provider = streaming_provider(url);
    let mut stream = provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
        .unwrap();

    let mut count = 0;
    while let Some(chunk_result) = stream.next().await {
        if chunk_result.is_ok() {
            count += 1;
        }
    }
    assert_eq!(count, 0);
}

#[test]
fn with_temperature_overrides_the_request_body_temperature() {
    // A provider built with a configured temperature should emit that value
    // in its serialized ChatCompletions body; a with_temperature() copy
    // should emit the override instead — proving the override reaches the
    // wire without rebuilding from config.
    let provider = OpenAIProvider::new(
        "http://localhost:1234/v1".to_string(),
        "test-key".to_string(),
        "test".to_string(),
        0.7,
        60,
        1,
    );
    assert!((provider.temperature - 0.7).abs() < f32::EPSILON);

    let body = provider
        .chat_completions_request_body(&[ChatMessage::text("user", "hi")], &[], false)
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    // f32 0.7 doesn't round-trip exactly through f64; compare approximately.
    let original_temp = parsed["temperature"].as_f64().unwrap();
    assert!((original_temp - 0.7).abs() < 1e-5);

    let overridden = provider.with_temperature(0.0);
    let body = overridden
        .chat_completions_request_body(&[ChatMessage::text("user", "hi")], &[], false)
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["temperature"].as_f64(), Some(0.0));
}

#[test]
fn required_tool_choice_reaches_chat_completions_wire() {
    let mut provider = test_provider();
    provider
        .request_options
        .insert("tool_choice".to_string(), serde_json::json!("none"));
    let tools = [ToolSchema {
        name: "read".to_string(),
        description: "Inspect files".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({"type": "object"})),
    }];
    let body = provider
        .chat_completions_request_body_with_tool_choice(
            &[ChatMessage::text("user", "inspect the workspace")],
            &tools,
            false,
            super::ToolChoice::Required,
        )
        .unwrap();
    let value: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value["tool_choice"], serde_json::json!("required"));
    assert_eq!(value["tools"][0]["function"]["name"], "read");
}

#[test]
fn request_options_merge_survives_fast_path_and_merge_path() {
    // Guards both serialization paths in `chat_completions_request_body`:
    //  - empty `request_options` takes the single-pass fast path
    //  - non-empty `request_options` takes the merge path
    // Both must emit the same base fields, and the merge path must add the
    // extra keys with last-write-wins override semantics.
    let mut options = std::collections::BTreeMap::new();
    options.insert("top_p".to_string(), serde_json::json!(0.9));
    // A key that collides with a base field must override it.
    options.insert("temperature".to_string(), serde_json::json!(0.1));

    let config = ProviderConfig {
        max_retries: 1,
        request_options: options,
        ..test_provider_config(
            "http://localhost:1234/v1",
            "qwen",
            super::ProviderType::Local,
            super::ApiMode::ChatCompletions,
        )
    };
    let provider =
        OpenAIProvider::with_provider_config("qwen", super::ProviderType::Local, &config, None);

    let body = provider
        .chat_completions_request_body(&[ChatMessage::text("user", "hi")], &[], false)
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["top_p"].as_f64(), Some(0.9));
    // Colliding key from request_options overrides the base field.
    assert_eq!(parsed["temperature"].as_f64(), Some(0.1));
    assert_eq!(parsed["model"].as_str(), Some("qwen"));
    assert!(parsed["messages"].is_array());
}

#[test]
fn with_temperature_preserves_other_provider_fields() {
    // The override must not alter model, base_url, api_mode, etc. — only
    // temperature changes. This guards against a "partial clone" that
    // accidentally drops connection config.
    let provider = test_provider();
    let overridden = provider.with_temperature(1.0);
    assert_eq!(overridden.model(), provider.model());
    assert_eq!(overridden.provider_name(), provider.provider_name());
    assert_eq!(overridden.provider_type(), provider.provider_type());
    assert!((overridden.temperature - 1.0).abs() < f32::EPSILON);
}

#[tokio::test]
async fn api_key_lazy_resolves_env_ref_on_first_use() {
    // A provider built from a secret *reference* must not resolve it at
    // construction — only on first `api_key()` call. This is the contract
    // that keeps `AgentPool::from_config` from hammering the keychain for
    // every configured provider at startup.
    std::env::set_var("OXAGENT_LAZY_KEY", "shh-top-secret");
    let provider = OpenAIProvider::with_provider_config(
        "lm-studio",
        super::ProviderType::Local,
        &ProviderConfig {
            stream_output_char_cap: None,
            stream_stall_seconds: None,
            recover_leaked_tool_calls: false,
            reasoning_effort: None,
            thinking_style: None,
            base_url: "http://localhost:1234/v1".to_string(),
            api_key_ref: Some("env:OXAGENT_LAZY_KEY".to_string()),
            model: "test".to_string(),
            temperature: 0.0,
            timeout_seconds: 60,
            max_retries: 3,
            provider_type: None,
            api_mode: super::ApiMode::ChatCompletions,
            auth_mode: super::AuthMode::ApiKey,
            experimental_text_tool_protocol: false,
            fallback_providers: Vec::new(),
            request_options: std::collections::BTreeMap::new(),
            headers: std::collections::BTreeMap::new(),
            secret_configured: false,
            vision: false,
        },
        Some("env:OXAGENT_LAZY_KEY".to_string()),
    );

    // First call resolves the env ref.
    assert_eq!(provider.api_key().await.unwrap(), "shh-top-secret");
    // Subsequent call is served from the cache (no re-resolution).
    assert_eq!(provider.api_key().await.unwrap(), "shh-top-secret");
    std::env::remove_var("OXAGENT_LAZY_KEY");
}

#[tokio::test]
async fn api_key_empty_resolution_is_not_cached_across_calls() {
    // An empty/unset secret reference must NOT be cached: a key provisioned
    // after the first (failing) call should be picked up on the next one.
    // Regression for the bug where `.unwrap_or_default()` pinned the empty
    // resolution into resolved_api_key for the process lifetime.
    std::env::remove_var("OXAGENT_EMPTY_KEY");
    let provider = OpenAIProvider::with_provider_config(
        "lm-studio",
        super::ProviderType::Local,
        &ProviderConfig {
            stream_output_char_cap: None,
            stream_stall_seconds: None,
            recover_leaked_tool_calls: false,
            reasoning_effort: None,
            thinking_style: None,
            base_url: "http://localhost:1234/v1".to_string(),
            api_key_ref: Some("env:OXAGENT_EMPTY_KEY".to_string()),
            model: "test".to_string(),
            temperature: 0.0,
            timeout_seconds: 60,
            max_retries: 3,
            provider_type: None,
            api_mode: super::ApiMode::ChatCompletions,
            auth_mode: super::AuthMode::ApiKey,
            experimental_text_tool_protocol: false,
            fallback_providers: Vec::new(),
            request_options: std::collections::BTreeMap::new(),
            headers: std::collections::BTreeMap::new(),
            secret_configured: false,
            vision: false,
        },
        Some("env:OXAGENT_EMPTY_KEY".to_string()),
    );

    // First call: env var unset → resolves empty, must not be cached.
    assert_eq!(provider.api_key().await.unwrap(), "");
    // Provision the key after first use.
    std::env::set_var("OXAGENT_EMPTY_KEY", "later-secret");
    // Second call: must re-resolve and pick up the now-set value.
    assert_eq!(provider.api_key().await.unwrap(), "later-secret");
    std::env::remove_var("OXAGENT_EMPTY_KEY");
}

#[tokio::test]
async fn with_temperature_preserves_resolved_key_cache() {
    // `with_temperature` clones the provider to apply a per-run temperature
    // override. It must carry the resolved-key cache over so a keychain
    // provider doesn't re-prompt once per task in a benchmark run that sets
    // a temperature. We prove this by resolving the key, removing the env
    // var that backs it, cloning, and confirming the clone still returns the
    // value — i.e. it didn't re-resolve (which would now return empty).
    std::env::set_var("OXAGENT_TEMP_KEY", "temp-secret");
    let provider = OpenAIProvider::with_provider_config(
        "lm-studio",
        super::ProviderType::Local,
        &ProviderConfig {
            stream_output_char_cap: None,
            stream_stall_seconds: None,
            recover_leaked_tool_calls: false,
            reasoning_effort: None,
            thinking_style: None,
            base_url: "http://localhost:1234/v1".to_string(),
            api_key_ref: Some("env:OXAGENT_TEMP_KEY".to_string()),
            model: "test".to_string(),
            temperature: 0.0,
            timeout_seconds: 60,
            max_retries: 3,
            provider_type: None,
            api_mode: super::ApiMode::ChatCompletions,
            auth_mode: super::AuthMode::ApiKey,
            experimental_text_tool_protocol: false,
            fallback_providers: Vec::new(),
            request_options: std::collections::BTreeMap::new(),
            headers: std::collections::BTreeMap::new(),
            secret_configured: false,
            vision: false,
        },
        Some("env:OXAGENT_TEMP_KEY".to_string()),
    );
    // Resolve once → populates the cache.
    assert_eq!(provider.api_key().await.unwrap(), "temp-secret");
    // Remove the backing var: a fresh resolution would now return "".
    std::env::remove_var("OXAGENT_TEMP_KEY");

    // The temperature clone must serve the cached key without re-resolving.
    let cloned = provider.with_temperature(1.0);
    assert_eq!(
        cloned.api_key().await.unwrap(),
        "temp-secret",
        "with_temperature must carry the resolved-key cache, not re-derive it"
    );
}

#[tokio::test]
async fn api_key_empty_for_provider_with_no_key() {
    // A provider with no secret reference (typical for local LM Studio)
    // resolves to an empty string without touching the keychain.
    let provider = OpenAIProvider::with_provider_config(
        "lm-studio",
        super::ProviderType::Local,
        &ProviderConfig {
            stream_output_char_cap: None,
            stream_stall_seconds: None,
            recover_leaked_tool_calls: false,
            reasoning_effort: None,
            thinking_style: None,
            base_url: "http://localhost:1234/v1".to_string(),
            api_key_ref: None,
            model: "test".to_string(),
            temperature: 0.0,
            timeout_seconds: 60,
            max_retries: 3,
            provider_type: None,
            api_mode: super::ApiMode::ChatCompletions,
            auth_mode: super::AuthMode::ApiKey,
            experimental_text_tool_protocol: false,
            fallback_providers: Vec::new(),
            request_options: std::collections::BTreeMap::new(),
            headers: std::collections::BTreeMap::new(),
            secret_configured: false,
            vision: false,
        },
        None,
    );
    assert_eq!(provider.api_key().await.unwrap(), "");
}

#[tokio::test]
async fn api_key_inline_bypasses_lazy_resolution() {
    // The legacy `new` constructor takes an already-resolved key and must
    // short-circuit lazy resolution entirely (no keychain read).
    let provider = OpenAIProvider::new(
        "http://localhost:1234/v1".to_string(),
        "inline-secret".to_string(),
        "test".to_string(),
        0.0,
        60,
        1,
    );
    assert_eq!(provider.api_key().await.unwrap(), "inline-secret");
}

#[tokio::test]
async fn health_check_never_resolves_keyring_ref() {
    // `health_check` must NOT resolve a `keyring:` secret. It is invoked on
    // the fleet poll path (~every 60s); resolving there would re-surface OS
    // keychain prompts and D-Bus spam. Pointing the probe at a closed port
    // proves the point: if `health_check` still called `api_key()` it would
    // block on a keychain read for this `keyring:` ref; instead it returns
    // `false` promptly (host unreachable) without ever touching the store.
    let provider = OpenAIProvider::with_provider_config(
        "keyring-probe",
        super::ProviderType::Local,
        &ProviderConfig {
            stream_output_char_cap: None,
            stream_stall_seconds: None,
            recover_leaked_tool_calls: false,
            reasoning_effort: None,
            thinking_style: None,
            base_url: "http://127.0.0.1:1/v1".to_string(), // closed port; fast fail
            api_key_ref: None,
            model: "test".to_string(),
            temperature: 0.0,
            timeout_seconds: 2,
            max_retries: 0,
            provider_type: None,
            api_mode: super::ApiMode::ChatCompletions,
            auth_mode: super::AuthMode::ApiKey,
            experimental_text_tool_protocol: false,
            fallback_providers: Vec::new(),
            request_options: std::collections::BTreeMap::new(),
            headers: std::collections::BTreeMap::new(),
            secret_configured: false,
            vision: false,
        },
        Some("keyring:oxmark/test/unresolvable".to_string()),
    );
    // Returns promptly (no keychain prompt/hang) and reports unreachable.
    let healthy = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        LLMProvider::health_check(&provider),
    )
    .await
    .expect("health_check must not block on keychain resolution");
    assert!(!healthy);
}

#[tokio::test]
async fn health_check_counts_auth_challenges_as_alive() {
    // The probe is deliberately unauthenticated (never resolves a `keyring:`
    // secret), and cloud providers gate `/models` behind the key — live:
    // DeepSeek answered every probe with 401 while the same profile completed
    // chat turns fine, so swarm's worker probe read the healthy profile as
    // dead and every wave launch was refused ("every worker profile probed
    // dead"). An auth challenge proves the host is up and speaking the API:
    // 401/403 must count as alive; other statuses stay dead.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for status_line in [
            "HTTP/1.1 401 Unauthorized\r\n",
            "HTTP/1.1 403 Forbidden\r\n",
            "HTTP/1.1 500 Internal Server Error\r\n",
        ] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
                    .await;
            let response = format!("{status_line}Content-Length: 0\r\nConnection: close\r\n\r\n");
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
        }
    });
    let provider = OpenAIProvider::with_provider_config(
        "auth-challenge-probe",
        super::ProviderType::Local,
        &ProviderConfig {
            stream_output_char_cap: None,
            stream_stall_seconds: None,
            recover_leaked_tool_calls: false,
            reasoning_effort: None,
            thinking_style: None,
            base_url: format!("http://{addr}/v1"),
            api_key_ref: None,
            model: "test".to_string(),
            temperature: 0.0,
            timeout_seconds: 2,
            max_retries: 0,
            provider_type: None,
            api_mode: super::ApiMode::ChatCompletions,
            auth_mode: super::AuthMode::ApiKey,
            experimental_text_tool_protocol: false,
            fallback_providers: Vec::new(),
            request_options: std::collections::BTreeMap::new(),
            headers: std::collections::BTreeMap::new(),
            secret_configured: false,
            vision: false,
        },
        None,
    );
    assert!(
        LLMProvider::health_check(&provider).await,
        "401 on /models must count as alive — the auth challenge proves reachability"
    );
    assert!(
        LLMProvider::health_check(&provider).await,
        "403 on /models must count as alive — same auth-wall signal"
    );
    assert!(
        !LLMProvider::health_check(&provider).await,
        "500 must stay dead"
    );
}

/// Helper: a user message carrying an inline image_url part.
fn image_message() -> ChatMessage {
    ChatMessage::multimodal(
        "user",
        vec![
            ContentPart::Text {
                text: "Describe this image.".to_string(),
            },
            ContentPart::ImageUrl {
                image_url: ImageUrl {
                    url: "data:image/png;base64,AAAA".to_string(),
                    detail: Some("auto".to_string()),
                },
            },
        ],
    )
}

#[test]
fn chat_completions_serializes_image_url_parts() {
    // Only the chat_completions builder preserves images. Lock in the wire
    // shape: the user message must serialize to an OpenAI-format `content`
    // array containing an `image_url` part with the data URI and detail.
    let config = ProviderConfig {
        temperature: 0.0,
        max_retries: 0,
        ..test_provider_config(
            "https://api.openai.com/v1",
            "gpt-4o",
            super::ProviderType::Cloud,
            super::ApiMode::ChatCompletions,
        )
    };
    let provider =
        OpenAIProvider::with_provider_config("openai", super::ProviderType::Cloud, &config, None);
    let body = provider
        .request_body(&[image_message()], &[], false)
        .expect("chat_completions must accept image attachments");
    let request: Value = serde_json::from_str(&body).unwrap();
    // The user message content is an array with a text part and an image_url part.
    let user_content = &request["messages"][0]["content"];
    assert!(user_content.is_array(), "content must be an array");
    let parts = user_content.as_array().unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["type"], "text");
    assert_eq!(parts[1]["type"], "image_url");
    assert!(
        parts[1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"),
        "image_url must carry the data URI"
    );
    assert_eq!(parts[1]["image_url"]["detail"], "auto");
}

#[test]
fn chat_completions_serializes_input_audio_parts() {
    // The audio wire shape is the one OpenAI-compatible chat_completions
    // expects: `input_audio` with bare base64 `data` (NO `data:` prefix, the
    // way `image_url` carries one) and a `format` of wav/mp3. Getting the
    // prefix wrong is the failure mode this pins — the provider would reject
    // it with no useful error.
    let config = ProviderConfig {
        temperature: 0.0,
        max_retries: 0,
        ..test_provider_config(
            "https://api.openai.com/v1",
            "gpt-4o-audio-preview",
            super::ProviderType::Cloud,
            super::ApiMode::ChatCompletions,
        )
    };
    let provider =
        OpenAIProvider::with_provider_config("openai", super::ProviderType::Cloud, &config, None);
    let message = ChatMessage::multimodal(
        "user",
        vec![
            ContentPart::Text {
                text: "What is in this clip?".to_string(),
            },
            ContentPart::InputAudio {
                input_audio: InputAudio {
                    data: "UklGRgAAAABXQVZF".to_string(),
                    format: "wav".to_string(),
                },
            },
        ],
    );
    let body = provider
        .request_body(&[message], &[], false)
        .expect("chat_completions must accept audio attachments");
    let request: Value = serde_json::from_str(&body).unwrap();
    let parts = request["messages"][0]["content"].as_array().unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[1]["type"], "input_audio");
    assert_eq!(parts[1]["input_audio"]["data"], "UklGRgAAAABXQVZF");
    assert_eq!(parts[1]["input_audio"]["format"], "wav");
    assert!(
        !parts[1]["input_audio"]["data"]
            .as_str()
            .unwrap()
            .starts_with("data:"),
        "input_audio carries bare base64 — a data: prefix is wrong here"
    );
}

#[test]
fn text_content_ignores_audio_parts() {
    // An audio part carries no prose. If it leaked into the text projection,
    // the base64 payload would be re-injected as a giant "sentence" anywhere
    // the runtime reads a message's text.
    let content = MessageContent::MultiModal(vec![
        ContentPart::Text {
            text: "listen".to_string(),
        },
        ContentPart::InputAudio {
            input_audio: InputAudio {
                data: "UklGRg".to_string(),
                format: "wav".to_string(),
            },
        },
    ]);
    assert_eq!(content.text_content(), "listen");
}

#[test]
fn responses_mode_ships_image_attachments() {
    // The Responses wire carries an image turn as typed content parts —
    // `input_text` next to `input_image` — so a vision turn rides this mode
    // instead of having to leave for the chat-completions wire.
    let config = ProviderConfig {
        temperature: 0.0,
        max_retries: 0,
        ..test_provider_config(
            "https://api.openai.com/v1",
            "gpt-4o",
            super::ProviderType::Cloud,
            super::ApiMode::Responses,
        )
    };
    let provider =
        OpenAIProvider::with_provider_config("openai", super::ProviderType::Cloud, &config, None);
    let body = provider
        .request_body(&[image_message()], &[], false)
        .expect("responses mode carries image attachments");
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    let content = parsed["input"][0]["content"].as_array().unwrap();
    assert_eq!(content[0]["type"], "input_text");
    assert_eq!(content[0]["text"], "Describe this image.");
    assert_eq!(content[1]["type"], "input_image");
    assert_eq!(content[1]["image_url"], "data:image/png;base64,AAAA");
    assert_eq!(content[1]["detail"], "auto");
}

#[test]
fn messages_mode_rejects_image_attachments() {
    // The Messages wire shape this builder emits cannot carry images. A
    // request with an image must hard-error instead of silently dropping it.
    let config = ProviderConfig {
        temperature: 0.0,
        max_retries: 0,
        ..test_provider_config(
            "https://messages.example.com/v1",
            "glm-5.2",
            super::ProviderType::Cloud,
            super::ApiMode::Messages,
        )
    };
    let provider =
        OpenAIProvider::with_provider_config("messages", super::ProviderType::Cloud, &config, None);
    let error = provider
        .request_body(&[image_message()], &[], false)
        .expect_err("messages mode must reject image attachments");
    assert!(
        error.to_string().contains("messages"),
        "error must name the unsupported mode: {error}"
    );
}

#[test]
fn parse_sse_data_line_emits_terminal_usage_chunk_with_empty_choices() {
    // When `stream_options.include_usage` is set, OpenAI sends a final SSE
    // chunk with an empty `choices` array carrying the turn's `usage`.
    // The parser must surface this as a usage-only chunk (not swallow it
    // as a keep-alive) so the streaming consumer can record token counts.
    let mut tool_calls = BTreeMap::new();
    let chunk = parse_sse_data_line(
        r#"data: {"choices":[],"usage":{"prompt_tokens":42,"completion_tokens":8,"total_tokens":50}}"#,
        &mut tool_calls,
    )
    .expect("terminal usage chunk must parse")
    .expect("terminal usage chunk must not be an error");

    assert_eq!(
        chunk.usage.total_tokens, 50,
        "usage from terminal chunk must propagate"
    );
    assert_eq!(chunk.usage.prompt_tokens, 42);
    assert_eq!(chunk.usage.completion_tokens, 8);
    assert!(
        chunk.delta.content.is_none(),
        "no content on a usage-only chunk"
    );
    assert!(chunk.finish_reason.is_none());
}

#[test]
fn parse_sse_data_line_skips_keepalive_with_no_usage() {
    // A chunk with empty choices AND no usage is a keep-alive: nothing to
    // surface, so the parser returns None.
    let mut tool_calls = BTreeMap::new();
    let result = parse_sse_data_line(r#"data: {"choices":[]}"#, &mut tool_calls);
    assert!(result.is_none(), "keep-alive chunk must be skipped");
}

#[test]
fn parse_sse_data_line_attaches_usage_to_normal_chunk() {
    // A normal content chunk may also carry usage (some providers send it
    // on the final content delta rather than a separate empty-choices
    // chunk). The parser attaches it to the emitted chunk.
    let mut tool_calls = BTreeMap::new();
    let chunk = parse_sse_data_line(
        r#"data: {"choices":[{"delta":{"content":"hi"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":2,"total_tokens":3}}"#,
        &mut tool_calls,
    )
    .expect("content chunk must parse")
    .expect("content chunk must not be an error");

    assert_eq!(chunk.delta.content.as_deref(), Some("hi"));
    assert_eq!(chunk.finish_reason.as_deref(), Some("stop"));
    assert_eq!(
        chunk.usage.total_tokens, 3,
        "usage attaches to content chunk"
    );
}

#[test]
fn truncated_tool_call_stream_fails_instead_of_degrading_to_prose() {
    // F20: a provider that dies mid-tool-call leaves a fragment in the
    // accumulator. On the terminal frame the parser must FAIL the stream
    // with the recoverable tool-argument-parse error — the runner's bounded
    // retry then re-prompts — instead of emitting a `stop` chunk whose
    // Partial content stands as the final answer (observed in a
    // confident "Continuing —" sentence followed by raw provider markup,
    // run reported `completed`).
    let mut tool_calls = BTreeMap::new();
    let fragment = parse_sse_data_line(
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read","arguments":"{\"pa"}}]}}]}"#,
        &mut tool_calls,
    )
    .expect("fragment chunk must parse")
    .expect("fragment chunk is not an error");
    assert!(fragment.finish_reason.is_none());
    assert!(
        fragment.tool_calls.is_none(),
        "fragments must not surface as tool calls"
    );

    let terminal = parse_sse_data_line("data: [DONE]", &mut tool_calls)
        .expect("[DONE] with a truncated accumulator must surface")
        .expect_err("truncated tool call must fail the stream, not become prose");
    assert!(
        terminal.is_tool_argument_parse_error(),
        "must classify as the recoverable tool-argument parse error: {terminal}"
    );
    assert!(terminal
        .to_string()
        .contains("Failed to parse tool arguments"));
}

#[test]
fn truncated_tool_call_at_finish_reason_fails_the_chunk() {
    // Same failure at the `finish_reason` path (provider sets finish_reason
    // on the last delta instead of a [DONE]-adjacent flush): the chunk that
    // would have carried the assembled tool calls carries the error instead.
    let mut tool_calls = BTreeMap::new();
    parse_sse_data_line(
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_2","type":"function","function":{"name":"write","arguments":"{\"path\":"}}]}}]}"#,
        &mut tool_calls,
    )
    .expect("fragment chunk must parse")
    .expect("fragment chunk is not an error");
    let terminal = parse_sse_data_line(
        r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        &mut tool_calls,
    )
    .expect("terminal chunk must surface")
    .expect_err("truncated accumulator at finish_reason must fail, not degrade");
    assert!(terminal.is_tool_argument_parse_error());
}

#[test]
fn complete_streamed_tool_call_still_assembles() {
    // Guard the happy path against the F20 change: a well-formed fragment
    // sequence still assembles into a real tool call on the terminal frame.
    let mut tool_calls = BTreeMap::new();
    parse_sse_data_line(
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_3","type":"function","function":{"name":"read","arguments":"{\"path\":"}}]}}]}"#,
        &mut tool_calls,
    )
    .expect("fragment chunk must parse")
    .expect("fragment chunk is not an error");
    parse_sse_data_line(
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"note.txt\"}"}}]}}]}"#,
        &mut tool_calls,
    )
    .expect("second fragment must parse")
    .expect("second fragment is not an error");
    let chunk = parse_sse_data_line("data: [DONE]", &mut tool_calls)
        .expect("[DONE] must surface")
        .expect("complete fragments must not fail");
    let calls = chunk.tool_calls.expect("assembled tool calls on [DONE]");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "read");
    assert_eq!(calls[0].arguments["path"], "note.txt");
}

#[tokio::test]
async fn http_failure_includes_provider_error_body() {
    // A 400 from the provider carries the actionable detail in the body
    // (e.g. "This model's maximum context length is 128000 tokens");
    // reqwest's `error_for_status` message alone omits it entirely. The
    // agent loop classifies context overflow from this text to trigger
    // recovery compaction, so the body must survive into the error.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
            .await;
        let response = concat!(
            "HTTP/1.1 400 Bad Request\r\n",
            "Content-Type: application/json\r\n",
            "Connection: close\r\n",
            "\r\n",
            "{\"error\":{\"message\":\"This model's maximum context length is ",
            "128000 tokens; your messages resulted in 131072 tokens\"}}",
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.flush().await;
    });
    let provider = streaming_provider(format!("http://{}", addr));
    let err = provider
        .chat_with_tool_choice(&[], &[], super::ToolChoice::Auto)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("maximum context length is 128000"),
        "provider error body must survive into the error: {err}"
    );
    assert!(
        err.is_context_overflow(),
        "the runner must classify the overflow: {err}"
    );
}

/// A non-streaming caller on a regular (non-plan) ChatCompletions route must
/// be served by the stream+assemble path: a real non-streaming POST makes the
/// profile's `timeout_seconds` the TOTAL deadline — connect through the
/// entire server-side generation — so one long one-shot completion (a
/// benchmark cell writing a full file in a single turn) exceeded it on a
/// perfectly healthy endpoint and read as an outage. The mock here answers
/// only after the profile's tiny total deadline has passed, and the body must
/// still arrive whole; the request must also have asked for a stream.
#[tokio::test]
async fn non_streaming_caller_assembles_a_slow_stream_past_the_profile_deadline() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let streamed = std::sync::Arc::new(AtomicBool::new(false));
    tokio::spawn({
        let streamed = std::sync::Arc::clone(&streamed);
        async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 8192];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
                    .await;
            let request = String::from_utf8_lossy(&buf).to_string();
            streamed.store(request.contains("\"stream\":true"), Ordering::SeqCst);
            // Answer only after the profile's 1 s total deadline has passed.
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            let body = concat!(
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"slow but streamed\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n",
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        }
    });
    let config = ProviderConfig {
        temperature: 0.0,
        timeout_seconds: 1,
        max_retries: 0,
        ..test_provider_config(
            &format!("http://{addr}"),
            "test",
            super::ProviderType::Cloud,
            super::ApiMode::ChatCompletions,
        )
    };
    let provider =
        OpenAIProvider::with_provider_config("slow-gen", super::ProviderType::Cloud, &config, None);
    let response = provider
        .chat(&[ChatMessage::text("user", "task")], &[])
        .await
        .expect("a generation slower than the profile deadline must still complete");
    assert_eq!(response.content, "slow but streamed");
    assert!(
        streamed.load(Ordering::SeqCst),
        "the non-streaming entry must ask for a stream"
    );
}

#[test]
fn tool_choice_rejection_classifier_recognizes_provider_phrasings() {
    // The two real-world phrasings this degrade exists for, copied from
    // provider error bodies seen in production runs.
    assert!(OpenAIProvider::is_tool_choice_rejection(&Error::Llm(
        "HTTP error: 400 Bad Request: {\"error\":{\"param\":null,\"type\":\
         \"invalid_request_error\",\"code\":\"invalid_request_error\",\
         \"message\":\"Error from provider (Console Go): Upstream request \
         failed: [invalid_request_error] Thinking mode does not support \
         this tool_choice\"}}"
            .to_string()
    )));
    assert!(OpenAIProvider::is_tool_choice_rejection(&Error::Llm(
        "HTTP error: 400 Bad Request: {\"error\":{\"message\":\"Tool choice \
         must be auto\",\"code\":400}}"
            .to_string()
    )));
    // A context-overflow 400 must stay untouched — no strip, no retry.
    assert!(!OpenAIProvider::is_tool_choice_rejection(&Error::Llm(
        "HTTP error: 400 Bad Request: {\"error\":{\"message\":\"This model's \
         maximum context length is 128000 tokens\"}}"
            .to_string()
    )));
}

#[tokio::test]
async fn required_tool_choice_degrades_to_auto_on_thinking_mode_rejection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        // First request: thinking mode rejects the required tool choice.
        // The scoped block drops the socket before the second accept: the
        // client can't open the degraded retry's connection until this
        // response is complete.
        {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut first_request = [0u8; 8192];
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                socket.read(&mut first_request),
            )
            .await;
            let rejection_body = "{\"error\":{\"type\":\"invalid_request_error\",\
                \"message\":\"Thinking mode does not support this tool_choice\"}}";
            let rejection = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                rejection_body.len(),
                rejection_body
            );
            socket.write_all(rejection.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
        }
        // Degraded retry: the same request without the tool_choice field,
        // answered in SSE — a regular route is served by stream+assemble now,
        // so the degraded response must be a stream the assembler can eat.
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut second_request = [0u8; 8192];
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            socket.read(&mut second_request),
        )
        .await;
        let body = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"proposal draft\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{}",
            body
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.flush().await.unwrap();
    });
    let tools = vec![ToolSchema {
        name: "read".to_string(),
        description: "Inspect files".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({"type": "object"})),
    }];
    let provider = streaming_provider(format!("http://{addr}"));
    let response = provider
        .chat_with_tool_choice(
            &[ChatMessage::text("user", "task")],
            &tools,
            super::ToolChoice::Required,
        )
        .await
        .expect("the thinking-mode rejection must degrade to auto and succeed");
    assert_eq!(response.content, "proposal draft");
}

#[tokio::test]
async fn garbage_200_body_error_carries_status_content_type_and_body() {
    // A 200 whose body is not JSON must fail with the transport facts
    // attached (status, content-type, capped body) so a provider sending
    // an HTML error page or SSE frame with 200 is diagnosable from the
    // error string alone — not the old opaque "error decoding response
    // body". Pinned on the Messages wire: the one wire still served by a
    // whole-request POST (every translating wire streams).
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = std::sync::Arc::new(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap());
    let addr = listener.local_addr().unwrap();
    let server = std::sync::Arc::clone(&listener);
    tokio::spawn(async move {
        let (mut socket, _) = server.accept().await.unwrap();
        let mut buf = [0u8; 8192];
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
            .await;
        let body = "<html><body>upstream melted</body></html>";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.flush().await.unwrap();
    });
    let provider = OpenAIProvider::with_provider_config(
        "garbage-200",
        super::ProviderType::Cloud,
        &ProviderConfig {
            temperature: 0.0,
            timeout_seconds: 30,
            max_retries: 0,
            ..test_provider_config(
                format!("http://{addr}").as_str(),
                "test",
                super::ProviderType::Cloud,
                super::ApiMode::Messages,
            )
        },
        None,
    );
    let err = provider
        .chat(&[ChatMessage::text("user", "task")], &[])
        .await
        .unwrap_err();
    let message = err.to_string();
    assert!(message.contains("Failed to parse response"), "{message}");
    assert!(message.contains("status 200"), "{message}");
    assert!(message.contains("text/html"), "{message}");
    assert!(message.contains("upstream melted"), "{message}");
}

#[tokio::test]
async fn truncated_200_body_read_is_classified_as_timeout() {
    // The per-request total deadline firing mid-download must surface as
    // the honest timeout message (retriable, operator-actionable), not as
    // a decode failure. The server promises Content-Length: 1024 but sends
    // 16 bytes and hangs; a 1s profile timeout aborts the body read.
    // Pinned on the Messages wire: the one wire still served by a
    // whole-request POST (every translating wire streams, so its long
    // generations are bounded per-phase instead of by this deadline).
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = std::sync::Arc::new(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap());
    let addr = listener.local_addr().unwrap();
    let server = std::sync::Arc::clone(&listener);
    tokio::spawn(async move {
        let (mut socket, _) = server.accept().await.unwrap();
        let mut buf = [0u8; 8192];
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
            .await;
        let response = concat!(
            "HTTP/1.1 200 OK\r\n",
            "Content-Type: application/json\r\n",
            "Content-Length: 1024\r\n",
            "\r\n",
            "{\"choices\":[{",
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.flush().await.unwrap();
        // Hold the connection open without sending the promised bytes —
        // the client's total deadline is the only way this read ends.
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            socket.read(&mut [0u8; 64]),
        )
        .await;
    });
    let provider = OpenAIProvider::with_provider_config(
        "truncated-body",
        super::ProviderType::Cloud,
        &ProviderConfig {
            temperature: 0.0,
            timeout_seconds: 1,
            max_retries: 0,
            ..test_provider_config(
                format!("http://{addr}").as_str(),
                "test",
                super::ProviderType::Cloud,
                super::ApiMode::Messages,
            )
        },
        None,
    );
    let err = provider
        .chat(&[ChatMessage::text("user", "task")], &[])
        .await
        .unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("Request timed out after 1s"),
        "deadline abort must classify as timeout, got: {message}"
    );
}

#[test]
fn body_preview_caps_flattens_and_marks_truncation() {
    assert_eq!(body_preview(b"  short body  "), "short body");
    assert_eq!(body_preview(b"line1\nline2"), "line1\\nline2");
    assert_eq!(body_preview(b""), "");
    let long = "x".repeat(1000);
    let preview = body_preview(long.as_bytes());
    assert_eq!(preview.chars().count(), 801, "800 chars + ellipsis");
    assert!(preview.ends_with('…'));
}

#[tokio::test]
async fn required_tool_choice_surfaces_unrelated_400_without_degrading() {
    // A 400 that does not mention the tool choice must surface unchanged
    // (one attempt only) — the degrade is reserved for the incompatibility
    // it exists for, never a blanket swallow of provider errors.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = std::sync::Arc::new(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap());
    let addr = listener.local_addr().unwrap();
    let server = std::sync::Arc::clone(&listener);
    tokio::spawn(async move {
        let (mut socket, _) = server.accept().await.unwrap();
        let mut buf = [0u8; 8192];
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
            .await;
        let response = concat!(
            "HTTP/1.1 400 Bad Request\r\n",
            "Content-Type: application/json\r\n",
            "Connection: close\r\n",
            "\r\n",
            "{\"error\":{\"message\":\"garbage in, garbage out\"}}",
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.flush().await.unwrap();
    });
    let tools = vec![ToolSchema {
        name: "read".to_string(),
        description: "Inspect files".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({"type": "object"})),
    }];
    let provider = streaming_provider(format!("http://{addr}"));
    let err = provider
        .chat_with_tool_choice(
            &[ChatMessage::text("user", "task")],
            &tools,
            super::ToolChoice::Required,
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("garbage in, garbage out"),
        "the provider error must surface untouched: {err}"
    );
    // No second attempt follows: a retry would open a second connection.
    let second_connection =
        tokio::time::timeout(std::time::Duration::from_millis(200), listener.accept()).await;
    assert!(
        second_connection.is_err(),
        "an unrelated 400 must not trigger a degraded retry"
    );
}

// ─── model discovery classification (fetch_available_models_detailed) ───
// Discovery walks URL variants of the endpoint (`/v1`, `/api/v1`, root),
// so each test server must tolerate up to three connections. The one-shot
// helpers serve one response then vanish — later candidates then fail with
// connection refused, which is fine because the classified failure of the
// *first* candidate outranks Unreachable.

/// Serve one raw HTTP response on an ephemeral port. `status_line` is the
/// full first line (e.g. `HTTP/1.1 401 Unauthorized`); `body` is the JSON
/// body. Returns the base URL (`http://127.0.0.1:<port>`).
async fn spawn_discovery_server(status_line: &'static str, body: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
            .await;
        let response = format!(
            "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.flush().await;
    });
    format!("http://{addr}/v1")
}

/// A server that accepts every candidate connection and stalls each one so
/// the discovery client hits its request timeout instead of a refusal.
async fn spawn_stall_server() -> String {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..3 {
            let (mut socket, _) = match listener.accept().await {
                Ok(pair) => pair,
                Err(_) => break,
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = tokio::time::timeout(
                    std::time::Duration::from_millis(500),
                    socket.read(&mut buf),
                )
                .await;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn discovery_classifies_auth_failure() {
    // A 401 must surface as an auth problem, not the historical empty
    // "success" the picker read as "connected, but no models".
    let url = spawn_discovery_server(
        "HTTP/1.1 401 Unauthorized",
        r#"{"error":{"message":"Incorrect API key provided"}}"#,
    )
    .await;
    let err = fetch_available_models_detailed(&url, "bad-key", 2)
        .await
        .unwrap_err();
    match err {
        ModelDiscoveryError::Auth { status } => assert_eq!(status, 401),
        other => panic!("expected Auth, got {other:?}"),
    }
    assert!(err.to_string().contains("rejected the API key"));
    assert!(err.to_string().contains("401"));
}

#[tokio::test]
async fn discovery_classifies_http_error() {
    let url = spawn_discovery_server(
        "HTTP/1.1 404 Not Found",
        r#"{"error":{"message":"not found"}}"#,
    )
    .await;
    let err = fetch_available_models_detailed(&url, "", 2)
        .await
        .unwrap_err();
    match err {
        ModelDiscoveryError::Http { status } => assert_eq!(status, 404),
        other => panic!("expected Http, got {other:?}"),
    }
}

#[tokio::test]
async fn discovery_returns_models_on_success() {
    let url = spawn_discovery_server(
        "HTTP/1.1 200 OK",
        r#"{"data":[{"id":"model-a"},{"id":"model-b"}]}"#,
    )
    .await;
    let models = fetch_available_models_detailed(&url, "key", 2)
        .await
        .expect("a healthy catalog must succeed");
    assert_eq!(models, vec!["model-a", "model-b"]);
}

#[tokio::test]
async fn discovery_returns_empty_when_catalog_is_empty() {
    // A 200 with an empty catalog is the one legitimate empty result: the
    // endpoint answered, it just has no models loaded. It must stay an
    // Ok(vec![]) so the picker's "Connected, but no models were returned"
    // guidance is only shown for the case where it is true.
    let url = spawn_discovery_server("HTTP/1.1 200 OK", r#"{"data":[]}"#).await;
    let models = fetch_available_models_detailed(&url, "key", 2)
        .await
        .expect("an answered empty catalog is a success, not a failure");
    assert!(models.is_empty());
}

#[tokio::test]
async fn discovery_classifies_unreachable_endpoint() {
    // Bind a listener purely to learn a free port, then drop it so the
    // discovery client gets connection refused.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let url = format!("http://127.0.0.1:{port}/v1");
    let err = fetch_available_models_detailed(&url, "", 2)
        .await
        .unwrap_err();
    match err {
        ModelDiscoveryError::Unreachable { ref target } => {
            assert!(
                target.contains(&port.to_string()),
                "target should name the endpoint: {target}"
            )
        }
        other => panic!("expected Unreachable, got {other:?}"),
    }
    assert!(err.to_string().contains("could not reach"));
}

#[tokio::test]
async fn discovery_classifies_timeout() {
    let url = spawn_stall_server().await;
    let err = fetch_available_models_detailed(&url, "", 1)
        .await
        .unwrap_err();
    match err {
        ModelDiscoveryError::Timeout { seconds } => assert_eq!(seconds, 1),
        other => panic!("expected Timeout, got {other:?}"),
    }
    assert!(err.to_string().contains("timed out after 1s"));
}

#[tokio::test]
async fn legacy_fetch_available_models_collapses_failures_to_empty() {
    // The legacy contract (startup autodetect, CLI) must be unchanged: a
    // rejected endpoint collapses to an empty list, never an error.
    let url = spawn_discovery_server(
        "HTTP/1.1 401 Unauthorized",
        r#"{"error":{"message":"Incorrect API key provided"}}"#,
    )
    .await;
    let models = fetch_available_models(&url, "bad-key", 2)
        .await
        .expect("legacy discovery never errors");
    assert!(models.is_empty());
}

#[test]
fn key_probe_target_maps_openrouter_bases_to_the_key_endpoint() {
    // OpenRouter serves the authed probe under /api/v1/key regardless of
    // whether the configured base spells the path /v1 or /api/v1 — strip
    // both and append the canonical probe path.
    assert_eq!(
        key_probe_target("https://openrouter.ai/api/v1").as_deref(),
        Some("https://openrouter.ai/api/v1/key")
    );
    assert_eq!(
        key_probe_target("https://openrouter.ai/v1").as_deref(),
        Some("https://openrouter.ai/api/v1/key")
    );
    assert_eq!(
        key_probe_target("https://openrouter.ai/api/v1/").as_deref(),
        Some("https://openrouter.ai/api/v1/key")
    );
    // Any other host has no generically-probeable key endpoint.
    assert_eq!(key_probe_target("https://api.deepseek.com/v1"), None);
    assert_eq!(key_probe_target("http://localhost:8080/v1"), None);
    // A pathless openrouter base still probes correctly.
    assert_eq!(
        key_probe_target("https://openrouter.ai").as_deref(),
        Some("https://openrouter.ai/api/v1/key")
    );
}

#[test]
fn key_probe_target_maps_anthropic_bases_to_the_models_endpoint() {
    // Anthropic's catalog is authed, so /v1/models with the key is the probe.
    assert_eq!(
        key_probe_target("https://api.anthropic.com/v1").as_deref(),
        Some("https://api.anthropic.com/v1/models")
    );
    assert_eq!(
        key_probe_target("https://api.anthropic.com").as_deref(),
        Some("https://api.anthropic.com/v1/models")
    );
}

#[test]
fn anthropic_endpoints_are_detected_by_host() {
    assert!(is_anthropic_endpoint("https://api.anthropic.com/v1"));
    // Detection is case-insensitive on the host.
    assert!(is_anthropic_endpoint("https://API.Anthropic.com/v1"));
    assert!(is_anthropic_endpoint("http://api.anthropic.com"));
    // A pathless base still resolves through the host.
    assert!(is_anthropic_endpoint("https://api.anthropic.com"));
    // Same-TLD look-alikes and other providers must not match.
    assert!(!is_anthropic_endpoint(
        "https://anthropic.com.evil.example/v1"
    ));
    assert!(!is_anthropic_endpoint("https://notanthropic.com/v1"));
    assert!(!is_anthropic_endpoint("https://api.deepseek.com/v1"));
    assert!(!is_anthropic_endpoint("https://openrouter.ai/api/v1"));
    assert!(!is_anthropic_endpoint("http://localhost:8080/v1"));
}

#[test]
fn anthropic_discovery_auth_sends_x_api_key_and_version_not_bearer() {
    let client = Client::new();
    let request = apply_discovery_auth(
        client.get("https://api.anthropic.com/v1/models"),
        "https://api.anthropic.com/v1",
        "sk-ant-test",
    )
    .build()
    .unwrap();
    let headers = request.headers();
    assert_eq!(
        headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok()),
        Some("sk-ant-test")
    );
    assert_eq!(
        headers
            .get("anthropic-version")
            .and_then(|value| value.to_str().ok()),
        Some("2023-06-01")
    );
    assert!(headers.get(reqwest::header::AUTHORIZATION).is_none());
}

#[test]
fn non_anthropic_discovery_auth_keeps_bearer_only() {
    let client = Client::new();
    let request = apply_discovery_auth(
        client.get("https://api.deepseek.com/v1/models"),
        "https://api.deepseek.com/v1",
        "sk-test",
    )
    .build()
    .unwrap();
    assert!(request.headers().get("x-api-key").is_none());
    assert!(request.headers().get("anthropic-version").is_none());
    assert_eq!(
        request
            .headers()
            .get(reqwest::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        Some("Bearer sk-test")
    );
}

#[test]
fn discovery_without_a_key_sends_no_auth_headers_anywhere() {
    let client = Client::new();
    for base in [
        "https://api.anthropic.com/v1",
        "https://api.deepseek.com/v1",
    ] {
        let request = apply_discovery_auth(client.get(format!("{base}/models")), base, "   ")
            .build()
            .unwrap();
        assert!(request.headers().get("x-api-key").is_none(), "{base}");
        assert!(
            request
                .headers()
                .get(reqwest::header::AUTHORIZATION)
                .is_none(),
            "{base}"
        );
    }
}

#[tokio::test]
async fn verify_api_key_skips_probe_without_a_key_or_probe_target() {
    // An empty key has nothing to verify; a non-OpenRouter host has no
    // known probe endpoint. Both are NotSupported — a discovery that
    // already succeeded must not be failed by the additive probe.
    assert_eq!(
        verify_api_key("https://openrouter.ai/api/v1", "  ", 2).await,
        KeyVerification::NotSupported
    );
    assert_eq!(
        verify_api_key("https://api.deepseek.com/v1", "sk-real", 2).await,
        KeyVerification::NotSupported
    );
}

// ─── Outbound thinking control (reasoning effort × style matrix) ──────────

use crate::ReasoningEffort as TestReasoningEffort;
use crate::ThinkingStyle as TestThinkingStyle;

fn thinking_provider(
    base_url: &str,
    model: &str,
    thinking_style: Option<TestThinkingStyle>,
    reasoning_effort: Option<TestReasoningEffort>,
) -> OpenAIProvider {
    let config = ProviderConfig {
        reasoning_effort,
        thinking_style,
        temperature: 0.0,
        ..test_provider_config(
            base_url,
            model,
            super::ProviderType::Cloud,
            super::ApiMode::ChatCompletions,
        )
    };
    OpenAIProvider::with_provider_config("t", super::ProviderType::Cloud, &config, None)
}

fn body_json(provider: &OpenAIProvider) -> serde_json::Value {
    let body = provider
        .chat_completions_request_body(&[ChatMessage::text("user", "hi")], &[], false)
        .unwrap();
    serde_json::from_str(&body).unwrap()
}

#[test]
fn glm_toggle_style_emits_thinking_type() {
    let provider = thinking_provider(
        "https://api.z.ai/api/paas/v4",
        "glm-4.6",
        None,
        Some(TestReasoningEffort::High),
    );
    let parsed = body_json(&provider);
    assert_eq!(parsed["thinking"]["type"], "enabled");

    let off = provider.with_reasoning_effort_owned(TestReasoningEffort::Off);
    assert_eq!(body_json(&off)["thinking"]["type"], "disabled");

    // Every non-off level collapses to enabled on a toggle.
    let low = provider.with_reasoning_effort_owned(TestReasoningEffort::Low);
    assert_eq!(body_json(&low)["thinking"]["type"], "enabled");
}

#[test]
fn qwen_toggle_style_emits_enable_thinking() {
    let provider = thinking_provider(
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        "qwen3-max",
        None,
        Some(TestReasoningEffort::Medium),
    );
    assert_eq!(
        body_json(&provider)["enable_thinking"],
        serde_json::json!(true)
    );
    let off = provider.with_reasoning_effort_owned(TestReasoningEffort::Off);
    assert_eq!(body_json(&off)["enable_thinking"], serde_json::json!(false));
}

#[test]
fn effort_style_emits_reasoning_effort_and_off_emits_absence() {
    let provider = thinking_provider(
        "https://api.openai.com/v1",
        "gpt-5.2",
        None,
        Some(TestReasoningEffort::High),
    );
    assert_eq!(body_json(&provider)["reasoning_effort"], "high");
    // Off = absence, never a wire value.
    let off = provider.with_reasoning_effort_owned(TestReasoningEffort::Off);
    let parsed = body_json(&off);
    assert!(parsed.get("reasoning_effort").is_none());
}

#[test]
fn openrouter_style_emits_nested_reasoning_effort() {
    let provider = thinking_provider(
        "https://openrouter.ai/api/v1",
        "anthropic/claude-x",
        None,
        Some(TestReasoningEffort::Medium),
    );
    assert_eq!(body_json(&provider)["reasoning"]["effort"], "medium");
}

#[test]
fn deepseek_vendor_host_emits_the_thinking_object() {
    // The vendor's own API speaks the current `thinking` object dialect: real
    // levels, the model name never swaps.
    let provider = thinking_provider(
        "https://api.deepseek.com/v1",
        "deepseek-chat",
        None,
        Some(TestReasoningEffort::High),
    );
    let parsed = body_json(&provider);
    assert_eq!(parsed["model"], "deepseek-chat");
    assert_eq!(parsed["thinking"]["type"], "enabled");
    assert_eq!(parsed["thinking"]["reasoning_effort"], "high");

    let minimal = provider.with_reasoning_effort_owned(TestReasoningEffort::Minimal);
    assert_eq!(body_json(&minimal)["thinking"]["reasoning_effort"], "low");

    let off = provider.with_reasoning_effort_owned(TestReasoningEffort::Off);
    let off_parsed = body_json(&off);
    assert_eq!(off_parsed["thinking"]["type"], "disabled");
    assert!(off_parsed["thinking"].get("reasoning_effort").is_none());
}

#[test]
fn deepseek_model_pair_still_swaps_off_the_vendor_host() {
    // The legacy sibling-pair control stays available where only the aliases
    // identify the family: a proxy serving `deepseek-chat` on an unknown host.
    let provider = thinking_provider(
        "http://localhost:1234/v1",
        "deepseek-chat",
        None,
        Some(TestReasoningEffort::High),
    );
    let parsed = body_json(&provider);
    assert_eq!(parsed["model"], "deepseek-reasoner");
    assert!(parsed.get("thinking").is_none());

    let off = provider.with_reasoning_effort_owned(TestReasoningEffort::Off);
    assert_eq!(body_json(&off)["model"], "deepseek-chat");
}

#[test]
fn numeric_effort_style_emits_numbers_only_when_pinned() {
    // An endpoint the operator knows accepts a numeric scale: pinned style
    // emits `reasoning_effort` as a JSON number for every level, off = 0.
    let provider = thinking_provider(
        "https://opencode.ai/zen/go/v1",
        "deepseek-v4.1-flash",
        Some(TestThinkingStyle::NumericEffort),
        Some(TestReasoningEffort::High),
    );
    assert_eq!(
        body_json(&provider)["reasoning_effort"],
        serde_json::json!(100)
    );

    let off = provider.with_reasoning_effort_owned(TestReasoningEffort::Off);
    assert_eq!(body_json(&off)["reasoning_effort"], serde_json::json!(0));

    let medium = provider.with_reasoning_effort_owned(TestReasoningEffort::Medium);
    assert_eq!(
        body_json(&medium)["reasoning_effort"],
        serde_json::json!(75)
    );

    // The same endpoint unpinned auto-detects to its uniform effort surface —
    // a level string, never a number: the numeric dialect itself is only ever
    // an operator pin.
    let unpinned = thinking_provider(
        "https://opencode.ai/zen/go/v1",
        "deepseek-v4.1-flash",
        None,
        Some(TestReasoningEffort::High),
    );
    assert_eq!(
        body_json(&unpinned)["reasoning_effort"],
        serde_json::json!("high")
    );
}

#[test]
fn thinking_preview_reports_style_emission_and_body() {
    // A recognized family: detection + the exact body the request would ship.
    let preview = crate::thinking_preview(
        "https://api.z.ai/api/paas/v4",
        "glm-4.6",
        super::ApiMode::ChatCompletions,
        None,
        Some(TestReasoningEffort::High),
        &std::collections::BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(preview["thinking_style"], "glm_toggle");
    assert_eq!(preview["thinking_style_source"], "detected");
    assert_eq!(preview["thinking_control"], "toggle");
    assert_eq!(preview["emits"], true);
    assert_eq!(preview["request_body"]["thinking"]["type"], "enabled");

    // An unrecognized endpoint + model: nothing ever ships, and the preview
    // says so instead of guessing a dialect.
    let unknown = crate::thinking_preview(
        "https://api.example.net/v1",
        "deepseek-v4.1-flash",
        super::ApiMode::ChatCompletions,
        None,
        Some(TestReasoningEffort::High),
        &std::collections::BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(unknown["thinking_style"], "none");
    assert_eq!(unknown["thinking_style_source"], "unrecognized");
    assert_eq!(unknown["emits"], false);
    assert!(unknown["request_body"].get("reasoning_effort").is_none());

    // The OpenCode Go gateway resolves to its uniform effort surface —
    // detected, not pinned — and the preview body carries the level.
    let go = crate::thinking_preview(
        "https://opencode.ai/zen/go/v1",
        "mimo-v2.6-pro",
        super::ApiMode::ChatCompletions,
        None,
        Some(TestReasoningEffort::High),
        &std::collections::BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(go["thinking_style"], "effort");
    assert_eq!(go["thinking_style_source"], "detected");
    assert_eq!(go["thinking_control"], "effort");
    assert_eq!(go["emits"], true);
    assert_eq!(go["request_body"]["reasoning_effort"], "high");

    // The operator pin flips it: numeric emission reaches the preview body.
    let pinned = crate::thinking_preview(
        "https://opencode.ai/zen/go/v1",
        "deepseek-v4.1-flash",
        super::ApiMode::ChatCompletions,
        Some(TestThinkingStyle::NumericEffort),
        Some(TestReasoningEffort::Medium),
        &std::collections::BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(pinned["thinking_style"], "numeric_effort");
    assert_eq!(pinned["thinking_style_source"], "pinned");
    assert_eq!(
        pinned["request_body"]["reasoning_effort"],
        serde_json::json!(75)
    );

    // The DeepSeek pair swap surfaces as a model override in the preview.
    let swapped = crate::thinking_preview(
        "http://localhost:1234/v1",
        "deepseek-chat",
        super::ApiMode::ChatCompletions,
        None,
        Some(TestReasoningEffort::High),
        &std::collections::BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(swapped["model"], "deepseek-reasoner");
    assert_eq!(swapped["configured_model"], "deepseek-chat");
    assert_eq!(swapped["request_body"]["model"], "deepseek-reasoner");
}

#[test]
fn thinking_knob_outranks_raw_request_options_for_its_keys() {
    let mut provider = thinking_provider(
        "https://api.z.ai/api/paas/v4",
        "glm-4.6",
        None,
        Some(TestReasoningEffort::High),
    );
    provider.request_options.insert(
        "thinking".to_string(),
        serde_json::json!({"type": "disabled"}),
    );
    let parsed = body_json(&provider);
    assert_eq!(
        parsed["thinking"]["type"], "enabled",
        "first-class knob merges after raw request_options"
    );
}

#[test]
fn session_override_scoped_copy_shadows_profile_knob() {
    // The gateway resolves the session override and applies it via
    // with_reasoning_effort — the scoped copy's level must reach the wire,
    // shadowing the profile's configured default.
    let provider = thinking_provider(
        "https://api.z.ai/api/paas/v4",
        "glm-4.6",
        None,
        Some(TestReasoningEffort::High),
    );
    assert_eq!(body_json(&provider)["thinking"]["type"], "enabled");
    let overridden = provider.with_reasoning_effort_owned(TestReasoningEffort::Off);
    assert_eq!(body_json(&overridden)["thinking"]["type"], "disabled");
}

#[test]
fn messages_budget_style_emits_thinking_and_raises_max_tokens() {
    let config = ProviderConfig {
        temperature: 0.0,
        reasoning_effort: Some(TestReasoningEffort::High),
        ..test_provider_config(
            "https://api.anthropic.com/v1",
            "claude-x",
            super::ProviderType::Cloud,
            super::ApiMode::Messages,
        )
    };
    let provider =
        OpenAIProvider::with_provider_config("m", super::ProviderType::Cloud, &config, None);
    let body = provider
        .request_body_with_tool_choice(
            &[ChatMessage::text("user", "hi")],
            &[],
            false,
            super::ToolChoice::Auto,
        )
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["thinking"]["type"], "enabled");
    assert_eq!(parsed["thinking"]["budget_tokens"], 24576);
    assert_eq!(parsed["max_tokens"], 24576 + 4096);
    // Extended thinking rejects any temperature ≠ 1 — the key must be absent.
    assert!(parsed.get("temperature").is_none());
}

// ── OpenCode endpoints carry a client-generated x-opencode-session ──
//
// OpenCode Go refuses chat requests with no `x-opencode-session`
// (`400 MissingSessionID` — the endpoint wants a stable client-generated
// session id per conversation for routing and prompt-cache affinity). The
// harness mints one per provider profile at construction, scoped copies
// inherit it, and an operator-configured entry of the same name wins.

fn opencode_probe_config(
    base_url: &str,
    headers: std::collections::BTreeMap<String, String>,
) -> ProviderConfig {
    ProviderConfig {
        stream_output_char_cap: None,
        stream_stall_seconds: None,
        recover_leaked_tool_calls: false,
        reasoning_effort: None,
        thinking_style: None,
        base_url: base_url.to_string(),
        api_key_ref: None,
        model: "test".to_string(),
        temperature: 0.0,
        timeout_seconds: 30,
        max_retries: 1,
        provider_type: Some(super::ProviderType::Cloud),
        api_mode: super::ApiMode::ChatCompletions,
        auth_mode: super::AuthMode::ApiKey,
        experimental_text_tool_protocol: false,
        fallback_providers: Vec::new(),
        request_options: std::collections::BTreeMap::new(),
        headers,
        secret_configured: false,
        vision: false,
    }
}

fn custom_header_value(provider: &OpenAIProvider, name: &str) -> Option<String> {
    provider
        .custom_headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.clone())
}

#[tokio::test]
async fn opencode_endpoints_mint_a_session_header_at_construction() {
    let provider = OpenAIProvider::with_provider_config(
        "ocg",
        super::ProviderType::Cloud,
        &opencode_probe_config("https://opencode.ai/zen/go/v1", Default::default()),
        None,
    );
    let minted = custom_header_value(&provider, "x-opencode-session")
        .expect("OpenCode endpoints must carry a minted x-opencode-session");
    assert!(!minted.trim().is_empty());
    // The minted value reaches the wire headers under its own name.
    let headers = provider.build_headers().await.expect("header build");
    assert!(headers.contains_key("x-opencode-session"));
}

#[tokio::test]
async fn scoped_copies_inherit_the_minted_session_header() {
    let provider = OpenAIProvider::with_provider_config(
        "ocg",
        super::ProviderType::Cloud,
        &opencode_probe_config("https://opencode.ai/zen/go/v1", Default::default()),
        None,
    );
    let minted = custom_header_value(&provider, "x-opencode-session").unwrap();
    let scoped = provider.with_temperature(0.5);
    assert_eq!(
        custom_header_value(&scoped, "x-opencode-session").as_deref(),
        Some(minted.as_str()),
        "a scoped copy is the same conversation side — the id must not re-mint"
    );
}

#[tokio::test]
async fn separate_profiles_mint_distinct_session_ids() {
    let a = OpenAIProvider::with_provider_config(
        "a",
        super::ProviderType::Cloud,
        &opencode_probe_config("https://opencode.ai/zen/go/v1", Default::default()),
        None,
    );
    let b = OpenAIProvider::with_provider_config(
        "b",
        super::ProviderType::Cloud,
        &opencode_probe_config("https://opencode.ai/zen/go/v1", Default::default()),
        None,
    );
    assert_ne!(
        custom_header_value(&a, "x-opencode-session"),
        custom_header_value(&b, "x-opencode-session"),
        "each profile mints its own conversation id"
    );
}

#[tokio::test]
async fn non_opencode_endpoints_carry_no_session_header() {
    let provider = OpenAIProvider::with_provider_config(
        "openrouter",
        super::ProviderType::Cloud,
        &opencode_probe_config("https://openrouter.ai/api/v1", Default::default()),
        None,
    );
    assert!(custom_header_value(&provider, "x-opencode-session").is_none());
}

#[tokio::test]
async fn operator_configured_session_header_wins_over_the_mint() {
    let mut headers = std::collections::BTreeMap::new();
    headers.insert(
        "X-OpenCode-Session".to_string(),
        "operator-choice".to_string(),
    );
    let provider = OpenAIProvider::with_provider_config(
        "ocg",
        super::ProviderType::Cloud,
        &opencode_probe_config("https://opencode.ai/zen/go/v1", headers),
        None,
    );
    assert_eq!(
        custom_header_value(&provider, "x-opencode-session").as_deref(),
        Some("operator-choice"),
        "a configured header of the same name (any case) must not be re-minted"
    );
    assert_eq!(provider.custom_headers.len(), 1);
}

#[test]
fn opencode_host_detection_matches_the_authority_exactly() {
    for url in [
        "https://opencode.ai/zen/go/v1",
        "https://opencode.ai/zen/v1",
        "https://OpenCode.ai:8443/v1",
        "opencode.ai/zen/go/v1",
        "opencode.ai",
    ] {
        assert!(super::is_opencode_endpoint(url), "expected match: {url}");
    }
    for url in [
        "https://evil.example/opencode.ai",
        "https://opencode.ai.evil.com/v1",
        "https://notopencode.ai/v1",
        "http://127.0.0.1:18789/v1",
        "",
    ] {
        assert!(
            !super::is_opencode_endpoint(url),
            "expected no match: {url}"
        );
    }
}

fn plain_config() -> ProviderConfig {
    ProviderConfig {
        stream_output_char_cap: None,
        stream_stall_seconds: None,
        recover_leaked_tool_calls: false,
        reasoning_effort: None,
        thinking_style: None,
        base_url: "http://localhost:1234/v1".to_string(),
        api_key_ref: None,
        model: "llama-3.3-70b".to_string(),
        temperature: 0.7,
        timeout_seconds: 60,
        max_retries: 3,
        provider_type: Some(super::ProviderType::Local),
        api_mode: super::ApiMode::ChatCompletions,
        auth_mode: super::AuthMode::ApiKey,
        experimental_text_tool_protocol: false,
        fallback_providers: Vec::new(),
        request_options: std::collections::BTreeMap::new(),
        headers: std::collections::BTreeMap::new(),
        secret_configured: false,
        vision: false,
    }
}

fn tool_call_turn_without_reasoning() -> ChatMessage {
    ChatMessage {
        role: "assistant".to_string(),
        content: MessageContent::text("editing the file"),
        tool_calls: Some(vec![ToolCall {
            id: "call_1".to_string(),
            name: "write".to_string(),
            arguments: serde_json::json!({"path": "a.txt"}),
        }]),
        ..Default::default()
    }
}

#[test]
fn reasoning_back_rejection_predicate_matches_only_the_demand() {
    let demand = Error::Llm(
        "HTTP error: 400 Bad Request: {\"error\":{\"message\":\"Error from provider (Console Go): \
         Upstream request failed: [invalid_request_error] The `reasoning_content` in the thinking \
         mode must be passed back to the API.\"}}"
            .to_string(),
    );
    assert!(OpenAIProvider::is_reasoning_back_rejection(&demand));
    // The same demand worded per-message by a validator that rejects the
    // request at the offending index. It names the field and the demand, but
    // not the Z.AI phrasing — matching only the phrasing above left the
    // accommodation unarmed and re-sent the identical 400 through every
    // provider in the ladder.
    let per_message = Error::Llm(
        "HTTP error: 400 Bad Request: {\"error\":{\"type\":\"invalid_request_error\", \
         \"message\":\"Upstream request failed: [missing_required_parameter] Missing required \
         parameter: 'messages[6].reasoning_content'. This model needs the reasoning of every \
         earlier assistant message: send back the 'reasoning_content' returned with that \
         message.\"}}"
            .to_string(),
    );
    assert!(OpenAIProvider::is_reasoning_back_rejection(&per_message));
    for unrelated in [
        "HTTP error: 400 Bad Request: An assistant message with 'tool_calls' must be followed \
         by tool messages",
        "HTTP error: 429 Too Many Requests",
        "HTTP error: 400 Bad Request: reasoning_content is not a valid field",
        // The inverse 400 — the provider REFUSING replayed reasoning. Its lever
        // is the opposite one, so it must never arm this accommodation.
        "HTTP error: 400 Bad Request: Input contains reasoning_content, which is not supported \
         on input messages",
    ] {
        assert!(!OpenAIProvider::is_reasoning_back_rejection(&Error::Llm(
            unrelated.to_string()
        )));
    }
}

#[test]
fn reasoning_back_accommodation_is_off_by_default() {
    let provider = OpenAIProvider::with_provider_config(
        "m",
        super::ProviderType::Local,
        &plain_config(),
        None,
    );
    let serialized = provider
        .serialize_messages(&[tool_call_turn_without_reasoning()])
        .unwrap();
    assert!(serialized[0].reasoning_content.is_none());
}

#[test]
fn reasoning_back_accommodation_synthesizes_every_reasoning_less_assistant_turn() {
    let provider = OpenAIProvider::with_provider_config(
        "m",
        super::ProviderType::Local,
        &plain_config(),
        None,
    );
    provider
        .requires_reasoning_back
        .store(true, std::sync::atomic::Ordering::Relaxed);

    let messages = vec![
        tool_call_turn_without_reasoning(),
        ChatMessage {
            role: "tool".to_string(),
            content: MessageContent::text("ok"),
            tool_call_id: Some("call_1".to_string()),
            ..Default::default()
        },
        ChatMessage {
            role: "assistant".to_string(),
            content: MessageContent::text("plain prose, no tools"),
            reasoning_content: None,
            ..Default::default()
        },
        ChatMessage {
            role: "assistant".to_string(),
            content: MessageContent::text("carried thinking"),
            reasoning_content: Some("recorded reasoning".to_string()),
            tool_calls: Some(vec![ToolCall {
                id: "call_2".to_string(),
                name: "read".to_string(),
                arguments: serde_json::json!({"path": "a.txt"}),
            }]),
            ..Default::default()
        },
    ];
    let serialized = provider.serialize_messages(&messages).unwrap();
    assert_eq!(
        serialized[0].reasoning_content.as_deref(),
        Some(super::OpenAIProvider::synthesized_reasoning().as_str()),
        "a tool-call turn without reasoning must be synthesized"
    );
    assert!(
        serialized[1].reasoning_content.is_none(),
        "tool results never carry reasoning"
    );
    assert_eq!(
        serialized[2].reasoning_content.as_deref(),
        Some(super::OpenAIProvider::synthesized_reasoning().as_str()),
        "a prose turn without reasoning must be synthesized too — the demand \
         covers plain assistant turns (an exhausted-context held turn \
         recorded without reasoning poisoned every later request with a hard \
         reasoning_content 400)"
    );
    assert_eq!(
        serialized[3].reasoning_content.as_deref(),
        Some("recorded reasoning"),
        "recorded reasoning must pass through untouched"
    );
}

#[test]
fn reasoning_back_flag_shares_across_scoped_clones() {
    let provider = OpenAIProvider::with_provider_config(
        "m",
        super::ProviderType::Local,
        &plain_config(),
        None,
    );
    let scoped = provider.with_temperature(0.1);
    provider
        .requires_reasoning_back
        .store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(
        scoped
            .requires_reasoning_back
            .load(std::sync::atomic::Ordering::Relaxed),
        "a temperature-scoped clone shares the profile's learned accommodation"
    );
}

/// The accommodation is a one-time cost, not a per-turn one: a thinking-mode
/// endpoint rejects the first replay that lacks `reasoning_content`, the
/// provider re-sends with the synthesized field, and every later turn replays
/// that same accommodated transcript byte for byte — which is what keeps the
/// prefix cached.
#[tokio::test]
async fn the_reasoning_back_accommodation_is_paid_once_and_the_transcript_holds() {
    let (url, bodies) = spawn_reasoning_back_server(true).await;
    let provider = thinking_wire_provider(url);
    let messages = history_awaiting_continuation();

    provider
        .chat(&messages, &[])
        .await
        .expect("the accommodated retry must land the call");
    let accommodated = bodies.lock().unwrap()[1].clone();
    assert!(
        accommodated.contains("reasoning_content"),
        "the retry must carry the synthesized field: {accommodated}"
    );

    provider
        .chat(&messages, &[])
        .await
        .expect("the second turn is served on the accommodated transcript");

    let bodies = bodies.lock().unwrap();
    assert_eq!(
        bodies.len(),
        3,
        "one rejection plus one accommodated request, then one request per turn"
    );
    assert_eq!(
        bodies[2], accommodated,
        "the next turn replays the accommodated transcript byte for byte — a \
         second rewrite would cost the whole prefix again"
    );
}

/// A refusal that survives the accommodation is surfaced, never retried with
/// the same bytes: once the transcript already carries synthesized reasoning,
/// a second attempt is a full prefix rewrite that cannot change the answer.
#[tokio::test]
async fn a_repeated_reasoning_back_refusal_is_not_re_sent_as_the_same_transcript() {
    let (url, bodies) = spawn_reasoning_back_server(false).await;
    let provider = thinking_wire_provider(url);
    let messages = history_awaiting_continuation();

    let error = provider
        .chat(&messages, &[])
        .await
        .expect_err("the endpoint keeps refusing the accommodated transcript");
    assert!(
        error
            .to_string()
            .to_lowercase()
            .contains("reasoning_content"),
        "the endpoint's own text surfaces: {error}"
    );
    assert_eq!(
        bodies.lock().unwrap().len(),
        2,
        "one accommodation retry, never a third request"
    );

    provider
        .chat(&messages, &[])
        .await
        .expect_err("the armed accommodation does not make the refusal go away");
    assert_eq!(
        bodies.lock().unwrap().len(),
        3,
        "a rejection on an armed accommodation is surfaced, not retried"
    );
}

fn thinking_wire_provider(url: String) -> OpenAIProvider {
    OpenAIProvider::with_provider_config(
        "thinking-wire",
        super::ProviderType::Cloud,
        &ProviderConfig {
            base_url: url,
            model: "glm-5.3".to_string(),
            ..plain_config()
        },
        None,
    )
}

/// A transcript mid-run: one tool round recorded without reasoning, then the
/// operator's next instruction.
fn history_awaiting_continuation() -> Vec<ChatMessage> {
    vec![
        tool_call_turn_without_reasoning(),
        ChatMessage {
            role: "tool".to_string(),
            content: MessageContent::text("written"),
            tool_call_id: Some("call_1".to_string()),
            ..Default::default()
        },
        ChatMessage::text("user", "continue"),
    ]
}

/// One chat-completions stream that answers a text turn and stops.
const CHAT_STREAM_BODY: &str = concat!(
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);

/// Serve a thinking-mode endpoint: an assistant turn replayed without
/// `reasoning_content` is a hard 400 carrying the vendor's demand, and (when
/// `repair`) the accommodated transcript is accepted. Every request body is
/// recorded so the assertions read the wire, not the provider's intent.
async fn spawn_reasoning_back_server(
    repair: bool,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let bodies: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorder = std::sync::Arc::clone(&bodies);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut complete = None;
            loop {
                match socket.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => raw.extend_from_slice(&chunk[..read]),
                }
                if complete.is_none() {
                    if let Some(end) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
                        let length = head
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        complete = Some(end + 4 + length);
                    }
                }
                if complete.is_some_and(|expected| raw.len() >= expected) {
                    break;
                }
            }
            let body = String::from_utf8_lossy(&raw).to_string();
            recorder.lock().unwrap().push(body.clone());

            let response = if repair && body.contains("reasoning_content") {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    CHAT_STREAM_BODY.len(),
                    CHAT_STREAM_BODY
                )
            } else {
                const REFUSAL: &str = "{\"error\":{\"code\":\"1210\",\"message\":\"The \
                     `reasoning_content` in the thinking mode must be passed back \
                     to the API.\"}}";
                format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    REFUSAL.len(),
                    REFUSAL
                )
            };
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        }
    });
    (format!("http://{addr}"), bodies)
}

/// The image-input 404 OpenRouter answers when a profile's model has no vision
/// support — verbatim from the runs that motivated the verdict memo
/// (`inclusionai/ling-3.1-flash`: 8 runs; `longcat-2.5-preview-free`: 2).
const IMAGE_INPUT_404_BODY: &str =
    r#"{"error":{"message":"No endpoints found that support image input","code":404}}"#;

/// Serve one 404 body per connection, counting every connection the client
/// opens. The listener keeps accepting, so a second request is observed rather
/// than refused at the socket — the count is the assertion.
async fn spawn_counting_404(
    body: &'static str,
    requests: std::sync::Arc<std::sync::atomic::AtomicU32>,
) -> String {
    use std::sync::atomic::Ordering;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
                    .await;
            requests.fetch_add(1, Ordering::SeqCst);
            let response = format!(
                "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\n\
                 Connection: close\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        }
    });
    format!("http://{addr}")
}

fn image_turn() -> Vec<ChatMessage> {
    vec![ChatMessage {
        role: "user".to_string(),
        content: MessageContent::MultiModal(vec![ContentPart::ImageUrl {
            image_url: ImageUrl {
                url: "data:image/png;base64,AAAA".to_string(),
                detail: None,
            },
        }]),
        ..Default::default()
    }]
}

#[tokio::test]
async fn an_image_input_404_is_not_re_paid_on_the_next_image_turn() {
    // The endpoint's own 404 already stated the configuration fact: this model
    // serves no image input. Re-sending the same shape buys the identical
    // answer at the price of a run.
    use std::sync::atomic::{AtomicU32, Ordering};
    let requests = std::sync::Arc::new(AtomicU32::new(0));
    let url = spawn_counting_404(IMAGE_INPUT_404_BODY, std::sync::Arc::clone(&requests)).await;
    let provider = OpenAIProvider::new(
        url,
        "test-key".to_string(),
        "inclusionai/ling-3.1-flash".to_string(),
        0.0,
        30,
        1,
    );

    let first = provider
        .chat(&image_turn(), &[])
        .await
        .expect_err("an image turn on a blind model must fail");
    assert!(
        first
            .to_string()
            .contains("No endpoints found that support image input"),
        "the endpoint's own verdict must surface: {first}"
    );
    assert_eq!(
        requests.load(Ordering::SeqCst),
        1,
        "one 404 costs one request"
    );

    let second = provider
        .chat(&image_turn(), &[])
        .await
        .expect_err("the same shape must still fail");
    let text = second.to_string();
    assert!(
        text.contains("No endpoints found that support image input"),
        "the refusal re-emits the endpoint's text verbatim, so the agent's \
         404 classification and the operator hint are unchanged: {text}"
    );
    assert!(text.contains("not re-sent"), "{text}");
    assert_eq!(
        requests.load(Ordering::SeqCst),
        1,
        "a shape the endpoint already refused must not cost another round-trip"
    );

    // Image-input filtering says nothing about a text turn to the same model,
    // so the verdict must not silence it.
    let _ = provider.chat(&[ChatMessage::text("user", "hi")], &[]).await;
    assert_eq!(
        requests.load(Ordering::SeqCst),
        2,
        "an image-scoped verdict must not silence text turns"
    );
}

#[tokio::test]
async fn a_model_level_404_verdict_covers_every_request_shape() {
    // `stealth/space-bunny-alpha`, 12 runs: the endpoint has no serving
    // endpoint for the id at all, so a text turn is as hopeless as an image
    // turn.
    use std::sync::atomic::{AtomicU32, Ordering};
    const BODY: &str = r#"{"message":"No endpoints found for stealth/space-bunny-alpha."}"#;
    let requests = std::sync::Arc::new(AtomicU32::new(0));
    let url = spawn_counting_404(BODY, std::sync::Arc::clone(&requests)).await;
    let provider = OpenAIProvider::new(
        url,
        "test-key".to_string(),
        "stealth/space-bunny-alpha".to_string(),
        0.0,
        30,
        1,
    );

    let _ = provider
        .chat(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect_err("an unroutable id must fail");
    let second = provider
        .chat(&[ChatMessage::text("user", "hi")], &[])
        .await
        .expect_err("the same id must still fail");
    assert!(second.to_string().contains("not re-sent"), "{second}");
    assert_eq!(
        requests.load(Ordering::SeqCst),
        1,
        "a model-level verdict refuses without another round-trip"
    );
}

#[tokio::test]
async fn an_unrecognized_404_is_not_remembered() {
    // A refusal must never invent a reason the provider did not give, so a 404
    // whose body names no routing verdict is paid again rather than cached.
    use std::sync::atomic::{AtomicU32, Ordering};
    const BODY: &str = r#"{"error":{"message":"model not found"}}"#;
    let requests = std::sync::Arc::new(AtomicU32::new(0));
    let url = spawn_counting_404(BODY, std::sync::Arc::clone(&requests)).await;
    let provider = OpenAIProvider::new(
        url,
        "test-key".to_string(),
        "some-model".to_string(),
        0.0,
        30,
        1,
    );

    for _ in 0..2 {
        let _ = provider
            .chat(&[ChatMessage::text("user", "hi")], &[])
            .await
            .expect_err("the endpoint is refusing");
    }
    assert_eq!(
        requests.load(Ordering::SeqCst),
        2,
        "an unclassified 404 records no verdict"
    );
}

#[test]
fn route_verdicts_are_scoped_to_the_shape_that_failed() {
    // Image-input filtering is a fact about one request shape; a model-level
    // 404 is a fact about the id. Mixing them up would silence a serveable
    // turn, so the scoping is pinned here.
    let image_body = "HTTP error: 404 Not Found: No endpoints found that support image input";
    let slot = Mutex::new(None);
    record_route_verdict(&slot, image_body, true);
    let verdict = slot.lock().unwrap().clone().expect("an image verdict");
    assert!(!verdict.refuses_text);
    assert!(verdict.refuses_images);

    // The same body on a text-only turn says nothing about image support.
    let slot = Mutex::new(None);
    record_route_verdict(&slot, image_body, false);
    assert!(slot.lock().unwrap().is_none());

    // Unclassified bodies record nothing, whatever the request carried.
    let slot = Mutex::new(None);
    record_route_verdict(
        &slot,
        "HTTP error: 404 Not Found: {\"error\":\"nope\"}",
        true,
    );
    assert!(slot.lock().unwrap().is_none());

    // A model-level verdict covers every shape, and a served response clears it.
    let slot = Mutex::new(None);
    record_route_verdict(
        &slot,
        "HTTP error: 404 Not Found: No endpoints found for stealth/space-bunny-alpha.",
        false,
    );
    let verdict = slot.lock().unwrap().clone().expect("a model verdict");
    assert!(verdict.refuses_text && verdict.refuses_images);
    clear_route_verdict(&slot);
    assert!(slot.lock().unwrap().is_none());
}

#[tokio::test]
async fn a_live_verdict_refuses_its_shape_and_expires_on_its_own() {
    let provider = test_provider();
    {
        let mut slot = provider.route_verdict.lock().unwrap();
        *slot = Some(RouteVerdict {
            message: "HTTP error: 404 Not Found: No endpoints found that support image input"
                .to_string(),
            refuses_text: false,
            refuses_images: true,
            observed_at: Instant::now(),
        });
    }
    let error = provider
        .refuse_known_route_failure(true)
        .expect_err("a live verdict must refuse the matching shape");
    let text = error.to_string();
    assert!(
        text.contains("No endpoints found that support image input"),
        "{text}"
    );
    assert!(
        text.contains("HTTP error: 404"),
        "the agent's classifier reads the status off this prefix: {text}"
    );
    provider
        .refuse_known_route_failure(false)
        .expect("an image verdict must not silence a text turn");

    // Past the TTL the memo stops refusing on its own — the failure mode of a
    // stale verdict would be a model that came back and stayed unusable.
    let mut slot = provider.route_verdict.lock().unwrap();
    *slot = Some(RouteVerdict {
        message: "HTTP error: 404 Not Found: No endpoints found for test.".to_string(),
        refuses_text: true,
        refuses_images: true,
        observed_at: Instant::now() - ROUTE_VERDICT_TTL - Duration::from_secs(1),
    });
    drop(slot);
    provider
        .refuse_known_route_failure(false)
        .expect("an expired verdict must not refuse");
}

#[tokio::test]
async fn the_streaming_path_refuses_from_the_same_verdict() {
    // Both wire paths funnel through the memo; the stream is a separate call
    // site, so it is pinned separately.
    let provider = test_provider();
    record_route_verdict(
        &provider.route_verdict,
        "HTTP error: 404 Not Found: No endpoints found for test.",
        false,
    );
    let error = match provider
        .chat_stream(&[ChatMessage::text("user", "hi")], &[])
        .await
    {
        Ok(_) => panic!("the stream must refuse a model the endpoint just rejected"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("not re-sent"), "{error}");
}

#[test]
fn a_scoped_clone_shares_the_learned_verdict() {
    let provider = OpenAIProvider::with_provider_config(
        "m",
        super::ProviderType::Local,
        &plain_config(),
        None,
    );
    record_route_verdict(
        &provider.route_verdict,
        "HTTP error: 404 Not Found: No endpoints found for m.",
        false,
    );
    let scoped = provider.with_temperature(0.1);
    assert!(
        scoped.refuse_known_route_failure(false).is_err(),
        "a per-turn temperature override must not forget what the endpoint said"
    );
}

#[test]
fn image_carrying_turns_are_detected_across_message_shapes() {
    assert!(!request_carries_image(&[ChatMessage::text("user", "hi")]));
    assert!(request_carries_image(&image_turn()));
    assert!(request_carries_image(&[
        ChatMessage::text("system", "brief"),
        ChatMessage::text("user", "and this"),
        ChatMessage {
            role: "user".to_string(),
            content: MessageContent::MultiModal(vec![
                ContentPart::Text {
                    text: "what is this?".to_string(),
                },
                ContentPart::ImageUrl {
                    image_url: ImageUrl {
                        url: "data:image/png;base64,BBBB".to_string(),
                        detail: Some("low".to_string()),
                    },
                },
            ]),
            ..Default::default()
        },
    ]));
}

#[test]
fn streaming_request_url_dispatches_by_wire_mode() {
    // One dispatch, `request_url`, serves both the whole-turn and the
    // streaming paths: a Responses wire posted to /chat/completions is
    // refused at the route's admission (the ChatGPT-plan token is served by
    // the Responses endpoint only) before the body is ever read, so a
    // misrouted stream reads as `no_matching_rule` no matter how healthy the
    // model and the sign-in are.
    for (mode, suffix) in [
        (super::ApiMode::ChatCompletions, "/chat/completions"),
        (super::ApiMode::Responses, "/responses"),
        (super::ApiMode::Messages, "/messages"),
    ] {
        let config = test_provider_config(
            "https://api.openai.com/v1",
            "gpt-6.1-sol",
            super::ProviderType::Cloud,
            mode,
        );
        let provider = OpenAIProvider::with_provider_config(
            "openai",
            super::ProviderType::Cloud,
            &config,
            None,
        );
        let url = provider.request_url();
        assert!(
            url.ends_with(suffix),
            "{mode:?} must stream to {suffix}, got {url}"
        );
    }
}

#[test]
fn responses_wire_emits_nested_reasoning_object() {
    // The Responses dialect is the nested `reasoning` object; the
    // chat-completions `reasoning_effort` string must never ride this body.
    let config = ProviderConfig {
        reasoning_effort: Some(TestReasoningEffort::Medium),
        ..test_provider_config(
            "https://api.openai.com/v1",
            "gpt-6.1-sol",
            super::ProviderType::Cloud,
            super::ApiMode::Responses,
        )
    };
    let provider =
        OpenAIProvider::with_provider_config("openai", super::ProviderType::Cloud, &config, None);
    let body = provider
        .responses_request_body_with_tool_choice(
            &[ChatMessage::text("user", "hi")],
            &[],
            false,
            super::ToolChoice::Auto,
        )
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["reasoning"]["effort"], "medium");
    assert!(parsed.get("reasoning_effort").is_none());
}

#[test]
fn responses_body_ships_images_as_input_image_parts() {
    // The Responses wire carries an image turn as typed content parts —
    // `input_text` next to `input_image`, in stored order. A text-only turn
    // keeps the plain-string content form.
    let config = test_provider_config(
        "https://api.openai.com/v1",
        "gpt-6.1-sol",
        super::ProviderType::Cloud,
        super::ApiMode::Responses,
    );
    let provider =
        OpenAIProvider::with_provider_config("openai", super::ProviderType::Cloud, &config, None);
    let messages = vec![
        ChatMessage {
            role: "user".to_string(),
            content: MessageContent::MultiModal(vec![
                ContentPart::Text {
                    text: "Describe the chart.".to_string(),
                },
                ContentPart::ImageUrl {
                    image_url: ImageUrl {
                        url: "data:image/png;base64,iVBOR".to_string(),
                        detail: Some("high".to_string()),
                    },
                },
            ]),
            ..Default::default()
        },
        ChatMessage::text("assistant", "The chart rises."),
    ];
    let body = provider
        .responses_request_body_with_tool_choice(&messages, &[], false, super::ToolChoice::Auto)
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    let input = parsed["input"].as_array().unwrap();
    assert_eq!(input.len(), 2);
    assert_eq!(input[0]["role"], "user");
    let parts = input[0]["content"]
        .as_array()
        .expect("an image turn's content is a part array");
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["type"], "input_text");
    assert_eq!(parts[0]["text"], "Describe the chart.");
    assert_eq!(parts[1]["type"], "input_image");
    assert_eq!(parts[1]["image_url"], "data:image/png;base64,iVBOR");
    assert_eq!(parts[1]["detail"], "high");
    assert_eq!(input[1]["content"], "The chart rises.");
}

#[test]
fn responses_body_image_only_turn_still_ships_a_message_item() {
    // An attachment with no caption: the message must not vanish because its
    // text side is empty, and an absent detail hint emits no key.
    let config = test_provider_config(
        "https://api.openai.com/v1",
        "gpt-6.1-sol",
        super::ProviderType::Cloud,
        super::ApiMode::Responses,
    );
    let provider =
        OpenAIProvider::with_provider_config("openai", super::ProviderType::Cloud, &config, None);
    let messages = vec![ChatMessage {
        role: "user".to_string(),
        content: MessageContent::MultiModal(vec![ContentPart::ImageUrl {
            image_url: ImageUrl {
                url: "https://example.com/shot.png".to_string(),
                detail: None,
            },
        }]),
        ..Default::default()
    }];
    let body = provider
        .responses_request_body_with_tool_choice(&messages, &[], false, super::ToolChoice::Auto)
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    let input = parsed["input"].as_array().unwrap();
    assert_eq!(input.len(), 1);
    let parts = input[0]["content"].as_array().unwrap();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0]["type"], "input_image");
    assert_eq!(parts[0]["image_url"], "https://example.com/shot.png");
    assert!(parts[0].get("detail").is_none());
}

#[test]
fn responses_body_replays_an_image_history_in_item_order() {
    // user(image) → assistant(tool call) → tool(result) → assistant(prose):
    // the parts message sits first, and the call/output pairing after it
    // survives untouched — images change one item's shape, not the sequence.
    let config = test_provider_config(
        "https://api.openai.com/v1",
        "gpt-6.1-sol",
        super::ProviderType::Cloud,
        super::ApiMode::Responses,
    );
    let provider =
        OpenAIProvider::with_provider_config("openai", super::ProviderType::Cloud, &config, None);
    let tool_call = ToolCall {
        id: "call-1".to_string(),
        name: "read".to_string(),
        arguments: serde_json::json!({ "path": "chart.png" }),
    };
    let messages = vec![
        ChatMessage {
            role: "user".to_string(),
            content: MessageContent::MultiModal(vec![
                ContentPart::Text {
                    text: "What is this?".to_string(),
                },
                ContentPart::ImageUrl {
                    image_url: ImageUrl {
                        url: "data:image/png;base64,iVBOR".to_string(),
                        detail: Some("auto".to_string()),
                    },
                },
            ]),
            ..Default::default()
        },
        ChatMessage {
            role: "assistant".to_string(),
            tool_calls: Some(vec![tool_call]),
            ..Default::default()
        },
        ChatMessage {
            role: "tool".to_string(),
            content: MessageContent::text("a rising line"),
            tool_call_id: Some("call-1".to_string()),
            ..Default::default()
        },
        ChatMessage::text("assistant", "Done."),
    ];
    let body = provider
        .responses_request_body_with_tool_choice(&messages, &[], false, super::ToolChoice::Auto)
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    let input = parsed["input"].as_array().unwrap();
    assert_eq!(input.len(), 4);
    assert_eq!(input[0]["content"][0]["type"], "input_text");
    assert_eq!(input[0]["content"][1]["type"], "input_image");
    assert_eq!(input[0]["content"][1]["detail"], "auto");
    assert_eq!(input[1]["type"], "function_call");
    assert_eq!(input[1]["call_id"], "call-1");
    assert_eq!(input[2]["type"], "function_call_output");
    assert_eq!(input[2]["call_id"], "call-1");
    assert_eq!(input[3]["content"], "Done.");
}

#[tokio::test]
async fn unreachable_discovery_candidates_back_off_after_the_first_pass() {
    // Without the hold, a dead local server gets every candidate URL probed
    // and warned per discovery pass (≈143 warn lines/day at the mined
    // baseline). The first refusal arms a per-candidate hold; the next pass
    // must skip the probe entirely instead of buying another refusal, and a
    // success anywhere clears every hold (the host is answering again).
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let base = format!("http://127.0.0.1:{port}");
    use crate::openai::discovery::discovery_backoff_attempts;
    let now = || std::time::Instant::now();

    let _ = resolve_model(&base, "", "auto", 1).await;
    let after_first = discovery_backoff_attempts(&base, now());
    assert!(
        after_first > 0,
        "the first pass must record the refused candidate probes"
    );

    let _ = resolve_model(&base, "", "auto", 1).await;
    let after_second = discovery_backoff_attempts(&base, now());
    assert_eq!(
        after_first, after_second,
        "the backoff must skip the probes on the second pass"
    );
}

#[test]
fn compaction_reserve_covers_the_default_completion_cap() {
    // The compaction reserve exists so the boundary always has room for one
    // compact + rebuild to land; the wire's completion cap is the largest
    // single allocation inside that room. The two knobs are configured
    // independently — the reserve is `[agent.loop] compaction_reserve_tokens`
    // (default `shared::compaction::DEFAULT_COMPACTION_RESERVE_TOKENS`), the
    // cap is per-provider `request_options` `max_tokens` — so their DEFAULTS
    // carry the relation: if the Messages fallback cap ever grows past the
    // reserve default, a run sitting at the compaction trigger can cross the
    // model's window on its next completion before any boundary can react.
    // (Operators raising `max_tokens` above the reserve should raise the
    // reserve to match — the contract doc records that boundary.)
    assert!(
        shared::compaction::DEFAULT_COMPACTION_RESERVE_TOKENS as u64
            >= crate::DEFAULT_MAX_OUTPUT_TOKENS,
        "the reserve default ({}) must cover the completion-cap default ({})",
        shared::compaction::DEFAULT_COMPACTION_RESERVE_TOKENS,
        crate::DEFAULT_MAX_OUTPUT_TOKENS,
    );
}

#[test]
fn a_repeated_stream_id_accumulates_once_and_a_fragment_still_joins() {
    // Two provider shapes share one wire field. OpenAI sends the id on the
    // first tool-call delta and omits it after; OpenAI-compatible providers
    // re-send the whole id on every delta. Appending the second shape
    // concatenates copies ("call_xcall_xcall_x"), and the id is replayed into
    // a wire that caps it at 64 chars — so one bad turn bricks the session.
    let id = "call_7f2ab8a7096f464da31d1ffb";
    let mut accumulators = BTreeMap::new();
    for frame in 0..8 {
        let function = (frame == 0).then(|| StreamFunctionCall {
            name: Some("process_exec".to_string()),
            arguments: Some("{\"command\":\"ls\"}".to_string()),
        });
        OpenAIProvider::accumulate_stream_tool_calls(
            Some(&[StreamToolCall {
                index: Some(0),
                id: Some(id.to_string()),
                function,
            }]),
            &mut accumulators,
        );
    }
    let calls = OpenAIProvider::finish_stream_tool_calls(&mut accumulators)
        .unwrap()
        .unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, id, "a repeated id is one id, not eight");
    assert_eq!(calls[0].arguments, serde_json::json!({ "command": "ls" }));

    // A provider that streams the id in pieces still assembles it.
    let mut fragments = BTreeMap::new();
    let pieces = [
        ("call_", Some("{\"path\":\"a.rs\"}")),
        ("frag", None),
        ("ment", None),
    ];
    for (piece, arguments) in pieces {
        let function = arguments.map(|arguments| StreamFunctionCall {
            name: Some("read".to_string()),
            arguments: Some(arguments.to_string()),
        });
        OpenAIProvider::accumulate_stream_tool_calls(
            Some(&[StreamToolCall {
                index: Some(0),
                id: Some(piece.to_string()),
                function,
            }]),
            &mut fragments,
        );
    }
    let calls = OpenAIProvider::finish_stream_tool_calls(&mut fragments)
        .unwrap()
        .unwrap();
    assert_eq!(calls[0].id, "call_fragment");
}

#[test]
fn responses_wire_clamps_a_replayed_over_long_call_id_and_keeps_the_pairing() {
    // A transcript minted by an id-repeating provider is immutable, and the
    // Responses wire caps call_id at 64 chars: replayed verbatim it is a 400
    // ("Invalid 'input[6].call_id': string too long") on every later turn.
    let config = test_provider_config(
        "https://api.openai.com/v1",
        "gpt-6.2-sol",
        super::ProviderType::Cloud,
        super::ApiMode::Responses,
    );
    let provider =
        OpenAIProvider::with_provider_config("openai", super::ProviderType::Cloud, &config, None);
    let over_long = "call_7f2ab8a7096f464da31d1ffb".repeat(8);
    assert_eq!(over_long.len(), 232);
    let messages = vec![
        ChatMessage {
            role: "assistant".to_string(),
            tool_calls: Some(vec![ToolCall {
                id: over_long.clone(),
                name: "process_exec".to_string(),
                arguments: serde_json::json!({ "command": "ls" }),
            }]),
            ..Default::default()
        },
        ChatMessage {
            role: "tool".to_string(),
            content: MessageContent::text("ok"),
            tool_call_id: Some(over_long.clone()),
            ..Default::default()
        },
        ChatMessage::text("user", "continue"),
    ];
    let body = provider
        .responses_request_body_with_tool_choice(&messages, &[], false, super::ToolChoice::Auto)
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    let input = parsed["input"].as_array().unwrap();
    assert_eq!(input[0]["type"], "function_call");
    assert_eq!(input[1]["type"], "function_call_output");
    let call_id = input[0]["call_id"].as_str().unwrap();
    assert!(
        call_id.len() <= 64,
        "the wire caps call_id at 64: {call_id}"
    );
    assert_eq!(
        input[1]["call_id"], call_id,
        "the result must still address the call it answers"
    );
    assert_eq!(call_id, responses_call_id(&over_long), "and stay stable");
    // The cap must not reshape live traffic: a legal id goes out untouched.
    assert_eq!(responses_call_id("call-1"), "call-1");
}
