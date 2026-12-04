//! Tests for the rotating-credential seam.
//!
//! The three properties asserted here are the ones that regress silently: a
//! token that gets cached outlives its validity, a snapshot carried into a
//! scoped clone pins a stale token, and a failure that falls back to a static
//! key moves the request onto separately billed usage.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::*;

/// Returns a fresh token on every call and counts how often it was asked.
struct CountingCredential {
    calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl RotatingCredential for CountingCredential {
    async fn access_token(&self) -> Result<String> {
        let nth = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(format!("rotating-token-{nth}"))
    }
}

/// A source that is out of usable credentials.
struct FailingCredential;

#[async_trait::async_trait]
impl RotatingCredential for FailingCredential {
    async fn access_token(&self) -> Result<String> {
        Err(Error::Config(
            "the ChatGPT sign-in has expired and cannot be refreshed".to_string(),
        ))
    }
}

fn base_config() -> ProviderConfig {
    ProviderConfig {
        stream_output_char_cap: None,
        stream_stall_seconds: None,
        recover_leaked_tool_calls: false,
        reasoning_effort: None,
        thinking_style: None,
        base_url: "https://api.openai.com/v1".to_string(),
        api_key_ref: None,
        model: "gpt-6.1-sol".to_string(),
        temperature: 1.0,
        timeout_seconds: 60,
        max_retries: 1,
        provider_type: None,
        api_mode: super::ApiMode::Responses,
        auth_mode: super::AuthMode::ChatGptSubscription,
        experimental_text_tool_protocol: false,
        fallback_providers: Vec::new(),
        request_options: std::collections::BTreeMap::new(),
        headers: std::collections::BTreeMap::new(),
        secret_configured: false,
        vision: false,
    }
}

fn provider_with(config: ProviderConfig, static_ref: Option<String>) -> OpenAIProvider {
    OpenAIProvider::with_provider_config("chatgpt", super::ProviderType::Cloud, &config, static_ref)
}

#[tokio::test]
async fn a_rotating_credential_supersedes_a_static_reference_and_is_never_cached() {
    std::env::set_var("OXAGENT_ROTATING_STATIC", "static-key-that-must-not-win");
    let calls = Arc::new(AtomicUsize::new(0));
    let provider = provider_with(
        ProviderConfig {
            api_key_ref: Some("env:OXAGENT_ROTATING_STATIC".to_string()),
            ..base_config()
        },
        Some("env:OXAGENT_ROTATING_STATIC".to_string()),
    )
    .with_rotating_credential(Arc::new(CountingCredential {
        calls: Arc::clone(&calls),
    }));

    // Every call asks the source again. Caching the first answer would let a
    // provider serving a long run keep presenting an expired token, which is
    // the entire reason this seam exists.
    assert_eq!(provider.api_key().await.unwrap(), "rotating-token-1");
    assert_eq!(provider.api_key().await.unwrap(), "rotating-token-2");
    let third = provider.api_key().await.unwrap();
    assert_eq!(third, "rotating-token-3");
    // The configured static key is not a fallback and not a source: it must
    // never be the credential this provider presents.
    assert_ne!(third, "static-key-that-must-not-win");
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    std::env::remove_var("OXAGENT_ROTATING_STATIC");
}

#[tokio::test]
async fn a_scoped_clone_shares_the_rotating_source_instead_of_snapshotting_a_token() {
    let calls = Arc::new(AtomicUsize::new(0));
    let provider =
        provider_with(base_config(), None).with_rotating_credential(Arc::new(CountingCredential {
            calls: Arc::clone(&calls),
        }));

    // A per-session temperature override builds a scoped clone; it must reach
    // the same source, not a copy of whatever token happened to be current.
    let scoped = provider.with_temperature(0.5);

    assert_eq!(provider.api_key().await.unwrap(), "rotating-token-1");
    assert_eq!(scoped.api_key().await.unwrap(), "rotating-token-2");
    assert_eq!(provider.api_key().await.unwrap(), "rotating-token-3");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "a snapshot would have stopped the shared counter advancing"
    );
}

#[tokio::test]
async fn a_failing_rotating_credential_surfaces_rather_than_falling_back_to_a_static_key() {
    // Falling back to a configured API key would silently move the request
    // onto separately billed usage. A subscription credential that cannot be
    // refreshed must fail the request, not quietly spend something else.
    std::env::set_var("OXAGENT_ROTATING_FALLBACK", "would-bill-the-api");
    let provider = provider_with(
        ProviderConfig {
            api_key_ref: Some("env:OXAGENT_ROTATING_FALLBACK".to_string()),
            ..base_config()
        },
        Some("env:OXAGENT_ROTATING_FALLBACK".to_string()),
    )
    .with_rotating_credential(Arc::new(FailingCredential));

    let error = provider
        .api_key()
        .await
        .expect_err("the failure must surface, not fall back");
    assert!(error.to_string().contains("expired"), "{error}");

    std::env::remove_var("OXAGENT_ROTATING_FALLBACK");
}

#[tokio::test]
async fn a_provider_without_a_rotating_source_keeps_the_static_path() {
    // The seam is additive: a profile with an ordinary key reference must be
    // unaffected by its presence.
    std::env::set_var("OXAGENT_ROTATING_ADDITIVE", "ordinary-key");
    let provider = provider_with(
        ProviderConfig {
            api_key_ref: Some("env:OXAGENT_ROTATING_ADDITIVE".to_string()),
            ..base_config()
        },
        Some("env:OXAGENT_ROTATING_ADDITIVE".to_string()),
    );

    assert_eq!(provider.api_key().await.unwrap(), "ordinary-key");

    std::env::remove_var("OXAGENT_ROTATING_ADDITIVE");
}

#[tokio::test]
async fn a_subscription_profile_refuses_a_second_key_source() {
    // A profile that is subscription-authenticated and keyed at the same time
    // is how a request silently moves onto separately billed API usage. The
    // refusal happens at construction, before any request is built.
    let config = ProviderConfig {
        api_key_ref: Some("env:OXAGENT_UNUSED_TWIN".to_string()),
        ..base_config()
    };
    let error = match crate::create_subscription_provider("chatgpt", &config, false).await {
        Ok(_) => panic!("a second key source must be refused"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("api_key_ref"), "{error}");
}

#[tokio::test]
async fn a_subscription_profile_refuses_a_non_responses_wire() {
    // The plan's access token is accepted by the Responses endpoint only, so
    // any other wire fails at the first request with a confusing error unless
    // it is refused here.
    let config = ProviderConfig {
        api_mode: super::ApiMode::ChatCompletions,
        ..base_config()
    };
    let error = match crate::create_subscription_provider("chatgpt", &config, false).await {
        Ok(_) => panic!("a non-Responses wire must be refused"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("responses"), "{error}");
}

/// A provider that authenticates with a rotating credential, which is what
/// puts it on the subscription route.
fn subscription_provider(config: ProviderConfig) -> OpenAIProvider {
    provider_with(config, None).with_rotating_credential(Arc::new(CountingCredential {
        calls: Arc::new(AtomicUsize::new(0)),
    }))
}

fn body_value(provider: &OpenAIProvider, messages: &[ChatMessage], stream: bool) -> Value {
    let body = provider
        .responses_request_body_with_tool_choice(messages, &[], stream, crate::ToolChoice::Auto)
        .expect("the body should build");
    serde_json::from_str(&body).expect("the body should be JSON")
}

fn opening_messages() -> Vec<ChatMessage> {
    vec![
        ChatMessage::text("system", "You are OxAgent."),
        ChatMessage::text("user", "hello"),
    ]
}

#[tokio::test]
async fn a_subscription_body_meets_the_route_requirements() {
    let provider = subscription_provider(base_config());
    let value = body_value(&provider, &opening_messages(), true);

    // The route rejects `temperature` outright, so it must be absent rather
    // than sent with any value — a null is no more acceptable than a number.
    assert!(value.get("temperature").is_none(), "{value}");
    // Both are mandated by the route.
    assert_eq!(value["store"], serde_json::json!(false));
    assert_eq!(value["stream"], serde_json::json!(true));
    // The opening rides the input as a `developer` item — the only part of a
    // plan-route request whose cached tokens the backend reports — and the
    // out-of-band field stays absent. An explicit *system* item is what the
    // route rejects.
    assert!(
        value.get("instructions").is_none(),
        "the opening must not sit in the uncached out-of-band field: {value}"
    );
    let input = value["input"].as_array().expect("input should be an array");
    assert_eq!(input.len(), 2, "{value}");
    assert_eq!(input[0]["role"], DEVELOPER_ROLE);
    assert_eq!(input[0]["content"], "You are OxAgent.");
    assert_eq!(input[1]["role"], "user");
}

#[tokio::test]
async fn a_subscription_body_asks_for_a_stream_even_when_the_caller_did_not() {
    // The route serves streaming responses only. A caller that asked for a
    // whole turn is served by assembling the stream, not by asking for one.
    let provider = subscription_provider(base_config());
    let value = body_value(&provider, &opening_messages(), false);
    assert_eq!(value["stream"], serde_json::json!(true));
}

#[tokio::test]
async fn an_ordinary_responses_body_keeps_its_own_shape() {
    // The subscription rules must not leak onto an ordinary Responses profile:
    // it still sends its temperature, keeps the system turn in the
    // conversation, and leaves `store` to the API default.
    let provider = provider_with(base_config(), None);
    let value = body_value(&provider, &opening_messages(), true);

    assert_eq!(value["temperature"], serde_json::json!(1.0));
    assert!(value.get("store").is_none(), "{value}");
    assert!(value.get("instructions").is_none(), "{value}");
    assert_eq!(
        value["input"].as_array().expect("input").len(),
        2,
        "{value}"
    );
}

fn chunk(content: Option<&str>, reasoning: Option<&str>) -> ChatChunk {
    let reasoning = reasoning.map(str::to_string);
    ChatChunk {
        delta: ChatDelta {
            content: content.map(str::to_string),
            tool_calls: None,
            role: None,
            reasoning_content: reasoning,
        },
        finish_reason: None,
        tool_calls: None,
        reasoning_content: None,
        usage: TokenUsage::default(),
    }
}

fn call_chunk(calls: Vec<ToolCall>) -> ChatChunk {
    ChatChunk {
        delta: ChatDelta {
            content: None,
            tool_calls: None,
            role: None,
            reasoning_content: None,
        },
        finish_reason: None,
        tool_calls: Some(calls),
        reasoning_content: None,
        usage: TokenUsage::default(),
    }
}

fn finish_chunk(reason: &str, usage: TokenUsage) -> ChatChunk {
    ChatChunk {
        delta: ChatDelta {
            content: None,
            tool_calls: None,
            role: None,
            reasoning_content: None,
        },
        finish_reason: Some(reason.to_string()),
        tool_calls: None,
        reasoning_content: None,
        usage,
    }
}

#[tokio::test]
async fn a_streamed_turn_assembles_for_a_non_streaming_caller() {
    let call = ToolCall {
        id: "call_1".to_string(),
        name: "read_file".to_string(),
        arguments: serde_json::json!({"path": "a"}),
    };
    let chunks: Vec<Result<ChatChunk>> = vec![
        Ok(chunk(Some("Hel"), None)),
        Ok(chunk(None, Some("think"))),
        Ok(call_chunk(vec![call.clone()])),
        // Streaming may repeat a completed call; a duplicate would be executed
        // twice, because the loop keys tool results on the id.
        Ok(call_chunk(vec![call.clone()])),
        Ok(chunk(Some("lo"), None)),
        Ok(finish_chunk(
            "tool_calls",
            TokenUsage {
                prompt_tokens: 10,
                completion_tokens: 4,
                total_tokens: 14,
                ..Default::default()
            },
        )),
    ];

    let assembled = assemble_streamed_response(Box::pin(futures::stream::iter(chunks)))
        .await
        .expect("the fixture stream should assemble");

    assert_eq!(assembled.content, "Hello");
    assert_eq!(assembled.reasoning_content.as_deref(), Some("think"));
    assert_eq!(assembled.finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(assembled.usage.total_tokens, 14);
    let calls = assembled.tool_calls.expect("the call should be carried");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "call_1");
}

#[tokio::test]
async fn an_unreported_usage_object_never_overwrites_real_counts() {
    // An all-zero usage object carrying no raw body means "not reported", not
    // a measured zero. Letting it win would erase real counts mid-stream.
    let chunks: Vec<Result<ChatChunk>> = vec![
        Ok(finish_chunk(
            "stop",
            TokenUsage {
                prompt_tokens: 100,
                completion_tokens: 20,
                total_tokens: 120,
                ..Default::default()
            },
        )),
        Ok(chunk(Some("late"), None)),
    ];

    let assembled = assemble_streamed_response(Box::pin(futures::stream::iter(chunks)))
        .await
        .expect("the fixture stream should assemble");

    assert_eq!(assembled.usage.total_tokens, 120);
    assert_eq!(assembled.usage.prompt_tokens, 100);
    assert_eq!(assembled.content, "late");
}

#[tokio::test]
async fn a_stream_error_surfaces_rather_than_assembling_a_partial_turn() {
    // A turn that failed mid-stream must not be handed back as a finished
    // answer with whatever text happened to arrive first.
    let chunks: Vec<Result<ChatChunk>> = vec![
        Ok(chunk(Some("half an ans"), None)),
        Err(Error::Llm("stream died".to_string())),
    ];

    let error = assemble_streamed_response(Box::pin(futures::stream::iter(chunks)))
        .await
        .expect_err("a failed stream must not assemble");
    assert!(error.to_string().contains("stream died"), "{error}");
}

#[tokio::test]
async fn a_tool_transcript_replays_as_native_items() {
    // The wire addresses a result to its call by `call_id`, so a call and its
    // result have to survive as their own items. Flattened into prose the model
    // sees a call described rather than made, and no result can be lined up with
    // the call that produced it.
    let provider = provider_with(base_config(), None);
    let messages = vec![
        ChatMessage::text("user", "read the readme"),
        ChatMessage {
            role: "assistant".to_string(),
            content: MessageContent::text("Reading it."),
            tool_calls: Some(vec![ToolCall {
                id: "call_abc".to_string(),
                name: "read_file".to_string(),
                arguments: serde_json::json!({"path": "README.md"}),
            }]),
            ..Default::default()
        },
        ChatMessage {
            role: "tool".to_string(),
            content: MessageContent::text("# OxAgent"),
            tool_call_id: Some("call_abc".to_string()),
            ..Default::default()
        },
    ];

    let value = body_value(&provider, &messages, true);
    let input = value["input"].as_array().expect("input should be an array");

    // user, the assistant's prose, the call, then its result.
    assert_eq!(input.len(), 4, "{value}");
    assert_eq!(input[0]["role"], "user");
    assert_eq!(input[1]["role"], "assistant");
    assert_eq!(input[1]["content"], "Reading it.");

    assert_eq!(input[2]["type"], "function_call");
    assert_eq!(input[2]["call_id"], "call_abc");
    assert_eq!(input[2]["name"], "read_file");
    assert_eq!(input[2]["arguments"], "{\"path\":\"README.md\"}");

    assert_eq!(input[3]["type"], "function_call_output");
    assert_eq!(input[3]["call_id"], "call_abc");
    assert_eq!(input[3]["output"], "# OxAgent");

    // The flattened shapes must be gone from the body entirely.
    let rendered = value.to_string();
    assert!(
        !rendered.contains("Assistant requested tools"),
        "{rendered}"
    );
    assert!(!rendered.contains("Tool result"), "{rendered}");
}

#[tokio::test]
async fn a_tool_result_with_no_call_id_is_refused() {
    // An unaddressable result cannot be replayed on this wire. Sending it with
    // an empty id would be a request the endpoint refuses, with an error that
    // points at the id rather than at the transcript that lost it.
    let provider = provider_with(base_config(), None);
    let messages = vec![ChatMessage {
        role: "tool".to_string(),
        content: MessageContent::text("orphan"),
        ..Default::default()
    }];

    let error = provider
        .responses_request_body_with_tool_choice(&messages, &[], true, crate::ToolChoice::Auto)
        .expect_err("a tool result with no call id must be refused");
    assert!(error.to_string().contains("call id"), "{error}");
}

/// The plan route's cache is keyed by routing headers, not by the prefix alone:
/// codex-rs names `session-id` as the affinity source ("ChatGPT derives cache
/// affinity from the Responses session-id header"). A run's scope must reach
/// that header, its `thread-id` sibling, and the body key from one value.
#[tokio::test]
async fn the_plan_route_carries_the_run_scope_as_its_affinity_identity() {
    let provider = subscription_provider(base_config()).scoped_for_prompt_cache("session-7f3a");
    let headers = provider.build_headers().await.expect("header build");
    assert_eq!(
        headers
            .get("session-id")
            .and_then(|value| value.to_str().ok()),
        Some("session-7f3a")
    );
    assert_eq!(
        headers
            .get("thread-id")
            .and_then(|value| value.to_str().ok()),
        Some("session-7f3a")
    );

    let body = body_value(&provider, &opening_messages(), true);
    assert_eq!(body["prompt_cache_key"], "session-7f3a");
}

/// The pool provider is never scoped — a request that carries no run scope
/// sends neither the headers nor the key, so the wire stays as it was.
#[tokio::test]
async fn an_unscoped_provider_sends_no_cache_identity() {
    let provider = subscription_provider(base_config());
    let headers = provider.build_headers().await.expect("header build");
    assert!(!headers.contains_key("session-id"));
    assert!(!headers.contains_key("thread-id"));

    let body = body_value(&provider, &opening_messages(), true);
    assert!(body.get("prompt_cache_key").is_none(), "{body}");
}

/// Every other OpenAI-compatible host matches its cache on the prefix itself
/// and may refuse an unknown body field, so a scope never reaches its wire —
/// neither as a header nor as a key. This is the property that keeps the
/// prefix-cached providers at their existing hit rates.
#[tokio::test]
async fn a_third_party_endpoint_keeps_its_wire_bytes() {
    let config = ProviderConfig {
        base_url: "https://openrouter.ai/api/v1".to_string(),
        auth_mode: super::AuthMode::ApiKey,
        ..base_config()
    };
    let provider = provider_with(config, None).scoped_for_prompt_cache("session-7f3a");
    let headers = provider.build_headers().await.expect("header build");
    assert!(!headers.contains_key("session-id"));
    assert!(!headers.contains_key("thread-id"));

    let body = body_value(&provider, &opening_messages(), true);
    assert!(body.get("prompt_cache_key").is_none(), "{body}");
}

/// The public API routes by the body key alone: it is OpenAI's own host, so it
/// gets the key, and it is not the plan route, so it gets no plan headers.
#[tokio::test]
async fn the_public_api_sends_the_key_without_plan_headers() {
    let config = ProviderConfig {
        auth_mode: super::AuthMode::ApiKey,
        ..base_config()
    };
    let provider = provider_with(config, None).scoped_for_prompt_cache("session-7f3a");
    let headers = provider.build_headers().await.expect("header build");
    assert!(!headers.contains_key("session-id"));

    let body = body_value(&provider, &opening_messages(), true);
    assert_eq!(body["prompt_cache_key"], "session-7f3a");

    // The chat-completions wire carries the same identity under its own body.
    let chat = provider
        .chat_completions_request_body(&opening_messages(), &[], true)
        .expect("the chat body should build");
    let chat: Value = serde_json::from_str(&chat).expect("the chat body should be JSON");
    assert_eq!(chat["prompt_cache_key"], "session-7f3a");
}

/// A scoped copy is the same conversation side, so the temperature and effort
/// overrides a run builds must carry the identity forward — an overridden turn
/// that dropped it would cold-start the cache mid-run.
#[tokio::test]
async fn scoped_copies_keep_the_run_scope() {
    let provider = subscription_provider(base_config()).scoped_for_prompt_cache("session-7f3a");
    let warmer = provider.with_temperature(0.2);

    let body = body_value(&warmer, &opening_messages(), true);
    assert_eq!(body["prompt_cache_key"], "session-7f3a");
    let headers = warmer.build_headers().await.expect("header build");
    assert_eq!(
        headers
            .get("session-id")
            .and_then(|value| value.to_str().ok()),
        Some("session-7f3a")
    );
}

/// The plan route's sticky-routing token: one served turn names the shard
/// holding its prefix in `x-codex-turn-state`, and the next request of the same
/// turn must carry it back. Without the replay every iteration of a turn can
/// route to a different shard and reuse no prefix — the second lever behind the
/// run-scope identity, which alone leaves the turn's later iterations free to
/// move.
#[tokio::test]
async fn a_plan_turn_replays_the_turn_state_token_a_served_response_named() {
    let (url, seen) = spawn_plan_route_replies(vec![
        ("HTTP/1.1 200 OK", Some("shard-a")),
        ("HTTP/1.1 200 OK", None),
    ])
    .await;
    let provider = subscription_provider(ProviderConfig {
        base_url: url,
        ..base_config()
    });

    let messages = opening_messages();
    provider
        .chat(&messages, &[])
        .await
        .expect("the opening turn is served");
    provider
        .chat(&messages, &[])
        .await
        .expect("the follow-up turn is served");

    let seen = seen.lock().expect("the recorder lock");
    assert_eq!(seen.len(), 2, "one request per turn, no retry");
    assert_eq!(seen[0], None, "the opening request has no token to replay");
    assert_eq!(
        seen[1].as_deref(),
        Some("shard-a"),
        "the token the served response named must ride the next request"
    );
}

/// A stale token can pin a dead shard, which costs more than the cache miss it
/// saves: a failed request drops it, so the next request routes freely instead
/// of re-paying for the same dead pin.
#[tokio::test]
async fn a_failed_plan_request_drops_the_turn_state_it_replayed() {
    let (url, seen) = spawn_plan_route_replies(vec![
        ("HTTP/1.1 200 OK", Some("shard-a")),
        ("HTTP/1.1 400 Bad Request", None),
        ("HTTP/1.1 200 OK", None),
    ])
    .await;
    let provider = subscription_provider(ProviderConfig {
        base_url: url,
        ..base_config()
    });

    let messages = opening_messages();
    provider
        .chat(&messages, &[])
        .await
        .expect("the opening turn is served");
    provider
        .chat(&messages, &[])
        .await
        .expect_err("the 400 is a rejection, not a retry");
    provider
        .chat(&messages, &[])
        .await
        .expect("a rejection must not end the turn");

    let seen = seen.lock().expect("the recorder lock");
    assert_eq!(seen.len(), 3);
    assert_eq!(
        seen[1].as_deref(),
        Some("shard-a"),
        "the rejection replayed the token it was given"
    );
    assert_eq!(
        seen[2], None,
        "the token must be forgotten once a request carrying it failed"
    );
}

/// The token belongs to the plan backend alone. A keyed profile on any other
/// endpoint must keep its wire bytes unchanged even if a response happens to
/// carry the header — replays are derived, never inherited.
#[tokio::test]
async fn a_keyed_profile_never_replays_a_turn_state_token() {
    let (url, seen) = spawn_plan_route_replies(vec![
        ("HTTP/1.1 200 OK", Some("shard-a")),
        ("HTTP/1.1 200 OK", None),
    ])
    .await;
    let provider = provider_with(
        ProviderConfig {
            base_url: url,
            api_key_ref: Some("env:OXAGENT_TURN_STATE_KEYED".to_string()),
            ..base_config()
        },
        Some("env:OXAGENT_TURN_STATE_KEYED".to_string()),
    );
    std::env::set_var("OXAGENT_TURN_STATE_KEYED", "keyed");

    let messages = opening_messages();
    provider.chat(&messages, &[]).await.expect("first turn");
    provider.chat(&messages, &[]).await.expect("second turn");

    let seen = seen.lock().expect("the recorder lock");
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1], None, "only the plan route replays this token");
}

/// A Responses-wire turn that completes cleanly: one text delta, then the
/// terminal event carrying usage.
const PLAN_SSE_BODY: &str = concat!(
    "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"hi\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",",
    "\"usage\":{\"input_tokens\":3,\"output_tokens\":1,\"total_tokens\":4}}}\n\n",
);

/// Serve one scripted answer per connection — a status line plus the
/// `x-codex-turn-state` value to issue — and record the token every request
/// replayed. Assertions read the wire the provider actually sent.
async fn spawn_plan_route_replies(
    replies: Vec<(&'static str, Option<&'static str>)>,
) -> (String, Arc<std::sync::Mutex<Vec<Option<String>>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let seen: Arc<std::sync::Mutex<Vec<Option<String>>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorder = Arc::clone(&seen);
    tokio::spawn(async move {
        for (status_line, issued) in replies {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut request = Vec::new();
            let mut chunk = [0u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                match socket.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&chunk[..read]),
                }
            }
            let head = String::from_utf8_lossy(&request).to_ascii_lowercase();
            let replayed = head.lines().find_map(|line| {
                line.strip_prefix("x-codex-turn-state:")
                    .map(|value| value.trim().to_string())
            });
            recorder.lock().expect("the recorder lock").push(replayed);

            let issued = issued
                .map(|token| format!("x-codex-turn-state: {token}\r\n"))
                .unwrap_or_default();
            let body = if status_line.contains(" 200 ") {
                PLAN_SSE_BODY
            } else {
                "{}"
            };
            let response = format!(
                "{status_line}\r\nContent-Type: text/event-stream\r\n{issued}\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        }
    });
    (format!("http://{addr}"), seen)
}

/// A transcript mid-run: the opening, a little history, then the volatile
/// "Session State" tail the runner appends after history on every iteration
/// (todos, git status, listening ports).
fn history_with_state_tail(tail: &str) -> Vec<ChatMessage> {
    vec![
        ChatMessage::text("system", "You are OxAgent."),
        ChatMessage::text("user", "hello"),
        ChatMessage::text("assistant", "working"),
        ChatMessage::text("system", tail),
        ChatMessage::text("user", "continue"),
    ]
}

/// The head of the request is what a provider's prefix cache keys on, so it may
/// only carry the byte-stable opening. It rides the input as a `developer` item
/// because the plan backend reports no cached tokens for the out-of-band
/// `instructions` field at all.
#[tokio::test]
async fn the_plan_route_keeps_its_head_stable_when_the_state_tail_changes() {
    let provider = subscription_provider(base_config());
    let first = body_value(
        &provider,
        &history_with_state_tail("Session State\nGit: clean"),
        true,
    );
    let second = body_value(
        &provider,
        &history_with_state_tail("Session State\nGit: 2 files dirty"),
        true,
    );

    let head = |body: &Value| {
        body["input"]
            .as_array()
            .expect("input is an array")
            .iter()
            .find(|item| item["role"] == DEVELOPER_ROLE)
            .cloned()
            .expect("the opening rides the input as a developer item")
    };
    assert_eq!(
        head(&first),
        head(&second),
        "a changing state tail must not move the head: it leads the request, so \
         moving it invalidates the provider's cached prefix every turn"
    );
    assert_eq!(head(&first)["content"], "You are OxAgent.");
    assert!(
        first.get("instructions").is_none(),
        "the opening rides the input, not the uncached out-of-band field: {first}"
    );
}

/// The tail still has to reach the model — it rides the input as an append
/// after history, which preserves the prefix instead of rewriting its head.
#[tokio::test]
async fn the_plan_route_keeps_a_post_history_state_tail_in_the_input() {
    let provider = subscription_provider(base_config());
    let tail = "Session State\nGit: clean";
    let body = body_value(&provider, &history_with_state_tail(tail), true);
    let input = body["input"].as_array().expect("input is an array");
    let item = input
        .iter()
        .find(|item| item["content"].as_str() == Some(tail))
        .expect("the state tail must ride the input");

    assert_eq!(
        item["role"], "user",
        "the plan route refuses a system item mid-conversation, so the tail \
         rides as user content rather than disappearing"
    );
    assert!(
        !input.iter().any(|item| item["role"] == "system"),
        "no system item may ride the plan route's input: {body}"
    );
}

/// The public Responses API keeps system turns in the conversation and sends
/// no `instructions` field at all — the opening split is a plan-route rule.
#[tokio::test]
async fn the_public_responses_api_keeps_system_turns_in_the_conversation() {
    let config = ProviderConfig {
        auth_mode: super::AuthMode::ApiKey,
        ..base_config()
    };
    let provider = provider_with(config, None);
    let body = body_value(
        &provider,
        &history_with_state_tail("Session State\nGit: clean"),
        true,
    );

    assert!(
        body.get("instructions").is_none(),
        "the public API carries system content as messages: {body}"
    );
    let roles: Vec<&str> = body["input"]
        .as_array()
        .expect("input is an array")
        .iter()
        .filter_map(|item| item["role"].as_str())
        .collect();
    assert!(
        roles.contains(&"system"),
        "system turns stay in the conversation here: {roles:?}"
    );
}

/// A backend that refused the developer-role head must never see it again: the
/// learned flag sends the opening out of band for the rest of the process.
#[tokio::test]
async fn a_learned_refusal_sends_the_opening_as_instructions() {
    let provider = subscription_provider(base_config());
    provider
        .plan_head_as_developer_item
        .store(false, std::sync::atomic::Ordering::Relaxed);
    let body = body_value(
        &provider,
        &history_with_state_tail("Session State\nGit: clean"),
        true,
    );

    let input = body["input"].as_array().expect("input is an array");
    assert!(
        !input.iter().any(|item| item["role"] == DEVELOPER_ROLE),
        "the refused role must not be re-sent: {body}"
    );
    assert_eq!(
        body["instructions"].as_str(),
        Some("You are OxAgent."),
        "the fallback carries the opening out of band, and only the opening"
    );
}

#[test]
fn the_plan_head_refusal_predicate_reads_the_role_and_a_rejection_verb() {
    assert!(super::OpenAIProvider::is_plan_head_role_rejection(
        &Error::Llm(
            "HTTP error: 400 Bad Request: Unsupported value: 'developer' is not \
             supported for input[0].role"
                .to_string()
        )
    ));
    assert!(!super::OpenAIProvider::is_plan_head_role_rejection(
        &Error::Llm(
            "HTTP error: 400 Bad Request: Missing required parameter: \
             'messages[6].reasoning_content'"
                .to_string()
        )
    ));
}

/// One refusal costs exactly one retry, and the retry carries the opening the
/// way the backend will take it — that is what keeps a wrong guess about the
/// role from costing a whole run.
#[tokio::test]
async fn a_refused_developer_head_retries_once_and_sticks() {
    const REFUSAL: &str = "{\"error\":{\"message\":\"Unsupported value: 'developer' \
                           is not supported for input[0].role\",\"type\":\
                           \"invalid_request_error\"}}";
    let (url, bodies) = spawn_plan_route_bodies(vec![
        ("HTTP/1.1 400 Bad Request", REFUSAL),
        ("HTTP/1.1 200 OK", PLAN_SSE_BODY),
    ])
    .await;
    let provider = subscription_provider(ProviderConfig {
        base_url: url,
        ..base_config()
    });

    provider
        .chat(&opening_messages(), &[])
        .await
        .expect("the fallback must land the call");

    let bodies = bodies.lock().expect("the recorder lock");
    assert_eq!(bodies.len(), 2, "one refusal, one retry, no loop");
    assert!(
        bodies[0].contains("\"developer\""),
        "the first request asks for the developer head: {}",
        bodies[0]
    );
    assert!(
        !bodies[1].contains("\"developer\""),
        "the retry must not re-send the refused role: {}",
        bodies[1]
    );
    assert!(
        bodies[1].contains("\"instructions\""),
        "the fallback carries the opening out of band: {}",
        bodies[1]
    );
    assert!(
        !provider
            .plan_head_as_developer_item
            .load(std::sync::atomic::Ordering::Relaxed),
        "the refusal is remembered for the process"
    );
}

/// Serve one scripted answer per connection and record each request body, so a
/// test can assert on the wire shape of the *retry* rather than on intent.
async fn spawn_plan_route_bodies(
    replies: Vec<(&'static str, &'static str)>,
) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let bodies: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorder = Arc::clone(&bodies);
    tokio::spawn(async move {
        for (status_line, reply_body) in replies {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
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
            recorder
                .lock()
                .expect("the recorder lock")
                .push(String::from_utf8_lossy(&raw).to_string());
            let content_type = if status_line.contains(" 200 ") {
                "text/event-stream"
            } else {
                "application/json"
            };
            let response = format!(
                "{status_line}\r\nContent-Type: {content_type}\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{reply_body}",
                reply_body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        }
    });
    (format!("http://{addr}"), bodies)
}
