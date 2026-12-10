use super::*;
use async_trait::async_trait;
use llm_providers::{
    ChatChunk, ChatDelta, ChatMessage, ChatResponse, ProviderType, TokenUsage, ToolSchema,
};
use shared::error::Error;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

/// Minimal streaming-only provider for `StreamingTurn` tests. Emits a
/// fixed sequence of chunks on the first `chat_stream` call — content
/// deltas (zero usage), then a terminal usage chunk with an empty choices
/// array (the shape OpenAI sends when `stream_options.include_usage` is
/// set) — so we can assert the consumer keeps the last non-zero usage.
/// A provider whose stream body emits one chunk and then stalls forever
/// (a live mid-body stall). Stateless — each call mints a fresh stalled
/// stream, so no Clone over a pinned stream is needed.
struct StalledStreamProvider;

fn one_chunk_then_stall() -> std::pin::Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>
{
    let first = futures::stream::once(async {
        Ok::<_, Error>(ChatChunk {
            delta: ChatDelta {
                content: Some("partial".to_string()),
                tool_calls: None,
                role: None,
                reasoning_content: None,
            },
            finish_reason: None,
            tool_calls: Some(Vec::new()),
            reasoning_content: None,
            usage: TokenUsage::default(),
        })
    });
    Box::pin(first.chain(futures::stream::pending()))
}

#[async_trait]
impl LLMProvider for StalledStreamProvider {
    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolSchema],
    ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        Ok(one_chunk_then_stall())
    }

    async fn chat(&self, _messages: &[ChatMessage], _tools: &[ToolSchema]) -> Result<ChatResponse> {
        Err(Error::Llm("not used".to_string()))
    }

    fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
        Arc::new(StalledStreamProvider)
    }
    fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
        Arc::new(StalledStreamProvider)
    }

    fn model(&self) -> &str {
        "test-model"
    }
    fn provider_name(&self) -> &str {
        "test"
    }
    fn provider_type(&self) -> ProviderType {
        ProviderType::Cloud
    }
    async fn health_check(&self) -> bool {
        true
    }
}

struct TerminalUsageProvider {
    chunks: Vec<Result<ChatChunk>>,
    calls: AtomicUsize,
    chat_delay: std::time::Duration,
    stream_delay: std::time::Duration,
}

impl TerminalUsageProvider {
    fn new(chunks: Vec<Result<ChatChunk>>) -> Self {
        Self {
            chunks,
            calls: AtomicUsize::new(0),
            chat_delay: std::time::Duration::ZERO,
            stream_delay: std::time::Duration::ZERO,
        }
    }

    fn with_chat_delay(mut self, delay: std::time::Duration) -> Self {
        self.chat_delay = delay;
        self
    }

    fn with_stream_delay(mut self, delay: std::time::Duration) -> Self {
        self.stream_delay = delay;
        self
    }
}

#[async_trait]
impl LLMProvider for TerminalUsageProvider {
    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolSchema],
    ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(self.stream_delay).await;
        let chunks: Vec<Result<ChatChunk>> = self
            .chunks
            .iter()
            .map(|c| match c {
                Ok(chunk) => Ok(chunk.clone()),
                Err(e) => Err(clone_error(e)),
            })
            .collect();
        Ok(Box::pin(futures::stream::iter(chunks)))
    }

    async fn chat(&self, _messages: &[ChatMessage], _tools: &[ToolSchema]) -> Result<ChatResponse> {
        tokio::time::sleep(self.chat_delay).await;
        Err(Error::Llm("not used".to_string()))
    }

    fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
        Arc::new(
            TerminalUsageProvider::new(self.chunks.clone())
                .with_chat_delay(self.chat_delay)
                .with_stream_delay(self.stream_delay),
        )
    }
    fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
        Arc::new(
            TerminalUsageProvider::new(self.chunks.clone())
                .with_chat_delay(self.chat_delay)
                .with_stream_delay(self.stream_delay),
        )
    }

    fn model(&self) -> &str {
        "test-model"
    }
    fn provider_name(&self) -> &str {
        "test"
    }
    fn provider_type(&self) -> ProviderType {
        ProviderType::Cloud
    }
    async fn health_check(&self) -> bool {
        true
    }
}

// Preserve variants exercised by stream tests; unrelated errors only need
// their diagnostic text.
fn clone_error(e: &Error) -> Error {
    match e {
        Error::Llm(msg) => Error::Llm(msg.clone()),
        Error::StreamOutputLimit {
            emitted_bytes,
            cap_bytes,
        } => Error::StreamOutputLimit {
            emitted_bytes: *emitted_bytes,
            cap_bytes: *cap_bytes,
        },
        other => Error::Llm(other.to_string()),
    }
}

/// Emit the canonical end-of-stream shape: two content deltas (zero
/// usage), a finish-reason chunk (still zero usage), then a terminal
/// usage chunk with empty choices carrying the real token counts. This
/// mirrors what OpenAI sends when `stream_options.include_usage` is set.
fn content_then_terminal_usage() -> Vec<Result<ChatChunk>> {
    vec![
        Ok(ChatChunk {
            delta: ChatDelta {
                content: Some("Hello".to_string()),
                tool_calls: None,
                role: Some("assistant".to_string()),
                reasoning_content: None,
            },
            finish_reason: None,
            tool_calls: None,
            reasoning_content: None,
            usage: TokenUsage::default(),
        }),
        Ok(ChatChunk {
            delta: ChatDelta {
                content: Some(", world".to_string()),
                tool_calls: None,
                role: None,
                reasoning_content: None,
            },
            finish_reason: Some("stop".to_string()),
            tool_calls: None,
            reasoning_content: None,
            usage: TokenUsage::default(),
        }),
        // Terminal usage chunk: empty choices, non-zero usage. This is the
        // shape providers send once at end-of-stream.
        Ok(ChatChunk {
            delta: ChatDelta {
                content: None,
                tool_calls: None,
                role: None,
                reasoning_content: None,
            },
            finish_reason: None,
            tool_calls: None,
            reasoning_content: None,
            usage: TokenUsage {
                prompt_tokens: 12,
                completion_tokens: 7,
                total_tokens: 19,
                reasoning_tokens: None,
                total_tokens_source: llm_providers::TokenCountSource::ProviderReported,
                cached_input_tokens: None,
                cache_write_tokens: None,
                cache_miss_tokens: None,
                raw_usage: None,
                provider_attempts: Some(1),
            },
        }),
    ]
}

#[tokio::test]
async fn streaming_turn_captures_terminal_usage_chunk() {
    let provider = Arc::new(TerminalUsageProvider::new(content_then_terminal_usage()));
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };

    let turn = source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");

    // Content arrived from the non-terminal chunks.
    assert_eq!(turn.content, "Hello, world");
    assert_eq!(turn.finish_reason.as_deref(), Some("stop"));
    // The terminal usage chunk's counts propagate to the model turn —
    // this is the whole point: streaming token accounting is real now.
    assert_eq!(turn.usage.total_tokens, 19);
    assert_eq!(turn.usage.prompt_tokens, 12);
    assert_eq!(turn.usage.completion_tokens, 7);
}

#[tokio::test]
async fn streaming_turn_keeps_reasoning_usage_when_total_is_zero() {
    // Some providers expose a reasoning-only usage detail without a
    // usable total. The old `total_tokens > 0` gate discarded this exact
    // provider data; the parser handles complete prompt/completion
    // components separately and derives their total only when both exist.
    let chunks = vec![Ok(ChatChunk {
        delta: ChatDelta {
            content: Some("answer".to_string()),
            tool_calls: None,
            role: Some("assistant".to_string()),
            reasoning_content: None,
        },
        finish_reason: Some("stop".to_string()),
        tool_calls: None,
        reasoning_content: None,
        usage: TokenUsage {
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reasoning_tokens: Some(7),
            total_tokens_source: llm_providers::TokenCountSource::Unknown,
            cached_input_tokens: None,
            cache_write_tokens: None,
            cache_miss_tokens: None,
            raw_usage: Some(serde_json::json!({"reasoning_tokens": 7})),
            provider_attempts: Some(2),
        },
    })];
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: Arc::new(TerminalUsageProvider::new(chunks)),
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };

    let turn = source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");
    assert_eq!(turn.usage.prompt_tokens, 0);
    assert_eq!(turn.usage.completion_tokens, 0);
    assert_eq!(turn.usage.total_tokens, 0);
    assert_eq!(turn.usage.reasoning_tokens, Some(7));
    assert_eq!(turn.usage.provider_attempts, Some(2));
}

#[tokio::test]
async fn streaming_turn_measures_reasoning_duration() {
    // Two reasoning chunks separated by a real delay: the measured span
    // must cover the gap. The TerminalUsageProvider replays chunks as an
    // eager stream, so the delay is injected by wrapping it.
    struct DelayedReasoningProvider;
    #[async_trait]
    impl LLMProvider for DelayedReasoningProvider {
        async fn chat_stream(
            &self,
            _messages: &[ChatMessage],
            _tools: &[ToolSchema],
        ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>>
        {
            let first = Ok(ChatChunk {
                delta: ChatDelta {
                    content: None,
                    tool_calls: None,
                    role: Some("assistant".to_string()),
                    reasoning_content: Some("thinking".to_string()),
                },
                finish_reason: None,
                tool_calls: None,
                reasoning_content: Some("thinking".to_string()),
                usage: TokenUsage::default(),
            });
            let final_chunk = Ok(ChatChunk {
                delta: ChatDelta {
                    content: Some("answer".to_string()),
                    tool_calls: None,
                    role: None,
                    reasoning_content: Some("more".to_string()),
                },
                finish_reason: Some("stop".to_string()),
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            });
            let stream = futures::stream::iter(vec![first]).chain(futures::stream::once(async {
                tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                final_chunk
            }));
            Ok(Box::pin(stream))
        }

        async fn chat(
            &self,
            _messages: &[ChatMessage],
            _tools: &[ToolSchema],
        ) -> Result<ChatResponse> {
            Err(Error::Llm("not used".to_string()))
        }

        fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
            Arc::new(DelayedReasoningProvider)
        }
        fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
            Arc::new(DelayedReasoningProvider)
        }

        fn model(&self) -> &str {
            "test-model"
        }
        fn provider_name(&self) -> &str {
            "test"
        }
        fn provider_type(&self) -> ProviderType {
            ProviderType::Cloud
        }
        async fn health_check(&self) -> bool {
            true
        }
    }

    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: Arc::new(DelayedReasoningProvider),
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };
    let turn = source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");

    assert_eq!(turn.reasoning_content.as_deref(), Some("thinkingmore"));
    let ms = turn.reasoning_ms.expect("reasoning span measured");
    assert!(
        ms >= 100,
        "span covers the 120ms gap between reasoning deltas (got {ms}ms)"
    );
}

#[tokio::test]
async fn streaming_turn_drops_an_echoed_reasoning_placeholder() {
    // A thinking-mode provider reading the reasoning-back placeholder in its
    // replayed history answers with that sentence as its reasoning, split
    // across deltas. Persisting it would print it as the turn's thinking and
    // re-feed it to the model next turn, so the turn carries no reasoning and
    // no measured span — and the answer itself is untouched.
    struct EchoPlaceholderProvider;
    #[async_trait]
    impl LLMProvider for EchoPlaceholderProvider {
        async fn chat_stream(
            &self,
            _messages: &[ChatMessage],
            _tools: &[ToolSchema],
        ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>>
        {
            let first = Ok(ChatChunk {
                delta: ChatDelta {
                    content: None,
                    tool_calls: None,
                    role: Some("assistant".to_string()),
                    reasoning_content: Some("(no reasoning content".to_string()),
                },
                finish_reason: None,
                tool_calls: None,
                reasoning_content: Some("(no reasoning content".to_string()),
                usage: TokenUsage::default(),
            });
            let final_chunk = Ok(ChatChunk {
                delta: ChatDelta {
                    content: Some("answer".to_string()),
                    tool_calls: None,
                    role: None,
                    reasoning_content: Some(" for this turn)".to_string()),
                },
                finish_reason: Some("stop".to_string()),
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            });
            Ok(Box::pin(futures::stream::iter(vec![first, final_chunk])))
        }

        async fn chat(
            &self,
            _messages: &[ChatMessage],
            _tools: &[ToolSchema],
        ) -> Result<ChatResponse> {
            Err(Error::Llm("not used".to_string()))
        }

        fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
            Arc::new(EchoPlaceholderProvider)
        }
        fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
            Arc::new(EchoPlaceholderProvider)
        }

        fn model(&self) -> &str {
            "test-model"
        }
        fn provider_name(&self) -> &str {
            "test"
        }
        fn provider_type(&self) -> ProviderType {
            ProviderType::Cloud
        }
        async fn health_check(&self) -> bool {
            true
        }
    }

    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: Arc::new(EchoPlaceholderProvider),
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };
    let turn = source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");

    assert_eq!(
        turn.reasoning_content, None,
        "an echoed placeholder is not reasoning"
    );
    assert_eq!(
        turn.reasoning_ms, None,
        "and reports no thinking span, so no thought row renders"
    );
    assert_eq!(turn.content, "answer");
}

#[tokio::test]
async fn streaming_turn_measures_split_phase_stream_windows() {
    // Heartbeat → reasoning (120ms apart) → content (60ms apart). The
    // heartbeat proves the stream is warm but must NOT start the
    // first-token clock: if it did, first_token_ms would read ~0 instead
    // of covering the 120ms gap to the first real chunk. The phase
    // windows must each cover their own gaps, and the blended decode
    // window must span everything the phase windows cover.
    struct SplitPhaseProvider;
    #[async_trait]
    impl LLMProvider for SplitPhaseProvider {
        async fn chat_stream(
            &self,
            _messages: &[ChatMessage],
            _tools: &[ToolSchema],
        ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>>
        {
            let heartbeat = Ok(ChatChunk::heartbeat());
            let reasoning_1 = Ok(ChatChunk {
                delta: ChatDelta {
                    content: None,
                    tool_calls: None,
                    role: Some("assistant".to_string()),
                    reasoning_content: Some("thinking".to_string()),
                },
                finish_reason: None,
                tool_calls: None,
                reasoning_content: Some("thinking".to_string()),
                usage: TokenUsage::default(),
            });
            let reasoning_2 = Ok(ChatChunk {
                delta: ChatDelta {
                    content: None,
                    tool_calls: None,
                    role: None,
                    reasoning_content: Some("more".to_string()),
                },
                finish_reason: None,
                tool_calls: None,
                reasoning_content: Some("more".to_string()),
                usage: TokenUsage::default(),
            });
            let content_1 = Ok(ChatChunk {
                delta: ChatDelta {
                    content: Some("answer".to_string()),
                    tool_calls: None,
                    role: None,
                    reasoning_content: None,
                },
                finish_reason: None,
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            });
            let content_2 = Ok(ChatChunk {
                delta: ChatDelta {
                    content: Some("!".to_string()),
                    tool_calls: None,
                    role: None,
                    reasoning_content: None,
                },
                finish_reason: Some("stop".to_string()),
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            });
            let gap = |ms: u64, chunk: Result<ChatChunk>| {
                futures::stream::once(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                    chunk
                })
            };
            let stream = futures::stream::iter(vec![heartbeat])
                .chain(gap(120, reasoning_1))
                .chain(gap(120, reasoning_2))
                .chain(gap(60, content_1))
                .chain(gap(60, content_2));
            Ok(Box::pin(stream))
        }

        async fn chat(
            &self,
            _messages: &[ChatMessage],
            _tools: &[ToolSchema],
        ) -> Result<ChatResponse> {
            Err(Error::Llm("not used".to_string()))
        }

        fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
            Arc::new(SplitPhaseProvider)
        }
        fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
            Arc::new(SplitPhaseProvider)
        }

        fn model(&self) -> &str {
            "test-model"
        }
        fn provider_name(&self) -> &str {
            "test"
        }
        fn provider_type(&self) -> ProviderType {
            ProviderType::Cloud
        }
        async fn health_check(&self) -> bool {
            true
        }
    }

    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: Arc::new(SplitPhaseProvider),
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };
    let turn = source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");

    let timing = turn.stream_timing;
    let first_token = timing
        .first_token_ms
        .expect("first output chunk starts the clock");
    assert!(
        first_token >= 100,
        "heartbeat must not start the first-token clock (got {first_token}ms)"
    );
    let reasoning = timing
        .reasoning_decode_ms
        .expect("reasoning phase measured");
    assert!(
        reasoning >= 100,
        "reasoning window covers the 120ms gap (got {reasoning}ms)"
    );
    let content = timing.content_decode_ms.expect("content phase measured");
    assert!(
        content >= 40,
        "content window covers the 60ms gap (got {content}ms)"
    );
    let blended = timing.decode_ms.expect("decode window measured");
    assert!(
        blended >= reasoning.saturating_add(content),
        "blended window spans both phases ({blended}ms vs {reasoning}+{content}ms)"
    );
    assert!(
        timing.open_ms.is_some(),
        "open window measured on the streaming path"
    );
}

#[tokio::test]
async fn whole_turn_reports_no_stream_windows() {
    // The non-streaming response arrives whole — no observable chunk
    // boundaries, so every timing window stays None rather than pretending
    // a measurement the path cannot make.
    struct WholeProvider;
    #[async_trait]
    impl LLMProvider for WholeProvider {
        async fn chat_stream(
            &self,
            _messages: &[ChatMessage],
            _tools: &[ToolSchema],
        ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>>
        {
            Err(Error::Llm("not used".to_string()))
        }

        async fn chat(
            &self,
            _messages: &[ChatMessage],
            _tools: &[ToolSchema],
        ) -> Result<ChatResponse> {
            Ok(ChatResponse {
                content: "whole answer".to_string(),
                tool_calls: None,
                finish_reason: Some("stop".to_string()),
                usage: TokenUsage::default(),
                reasoning_content: None,
            })
        }

        fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
            Arc::new(WholeProvider)
        }
        fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
            Arc::new(WholeProvider)
        }

        fn model(&self) -> &str {
            "test-model"
        }
        fn provider_name(&self) -> &str {
            "test"
        }
        fn provider_type(&self) -> ProviderType {
            ProviderType::Cloud
        }
        async fn health_check(&self) -> bool {
            true
        }
    }
    let source = WholeTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: Arc::new(WholeProvider),
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        turn_deadline: None,
    };
    let turn = source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("turn should complete");
    assert_eq!(turn.content, "whole answer");
    assert_eq!(timing_default_fields(&turn.stream_timing), [None; 5]);
}

fn timing_default_fields(timing: &super::TurnStreamTiming) -> [Option<u64>; 5] {
    [
        timing.open_ms,
        timing.first_token_ms,
        timing.decode_ms,
        timing.reasoning_decode_ms,
        timing.content_decode_ms,
    ]
}

#[tokio::test]
async fn streaming_turn_reasoning_ms_none_without_reasoning() {
    // Content-only stream: no reasoning phase, no duration to report.
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: Arc::new(TerminalUsageProvider::new(content_then_terminal_usage())),
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };
    let turn = source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");
    assert_eq!(turn.content, "Hello, world");
    assert!(turn.reasoning_ms.is_none());
}

#[tokio::test]
async fn whole_turn_cancellation_interrupts_an_inflight_provider_call() {
    let provider = Arc::new(
        TerminalUsageProvider::new(Vec::new()).with_chat_delay(std::time::Duration::from_secs(30)),
    );
    let cancellation = Arc::new(AtomicBool::new(false));
    let source = WholeTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: cancellation.clone(),
        binding_cancellation: None,
        turn_deadline: None,
    };
    let task = tokio::spawn(async move { source.fetch_turn(&[], &[], ToolChoice::Auto).await });

    // The spawned turn reaches the provider call before the flag flips. The
    // test double exposes no "call started" hook, and the cancellation is
    // checked before dispatch either way.
    // negative-wait: no event announces "the provider call is in flight".
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    cancellation.store(true, std::sync::atomic::Ordering::SeqCst);
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), task)
        .await
        .expect("cancellation must not wait for the provider timeout")
        .expect("turn task should join");
    assert!(matches!(result, Err(Error::Agent(message)) if message.contains("cancelled")));
}

#[tokio::test]
async fn whole_turn_cancel_reports_how_long_it_waited() {
    // The reason a run was cancelled has to carry how long the call had been
    // in flight: "cancelled while waiting for the model" is equally true of a
    // 2-second impatience and a 25-minute stall inside a provider's retry
    // ladder, and nothing else in the record separates them. Measured on this
    // machine's own sessions: 23 cancels today, the longest 1,483 s, with the
    // duration available only by joining `started_at`/`finished_at` by hand.
    let cancellation = Arc::new(AtomicBool::new(false));
    let provider = Arc::new(
        TerminalUsageProvider::new(Vec::new()).with_chat_delay(std::time::Duration::from_secs(30)),
    );
    let source = WholeTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: cancellation.clone(),
        binding_cancellation: None,
        turn_deadline: None,
    };

    let canceller = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        cancellation.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let error = match source.fetch_turn(&[], &[], ToolChoice::Auto).await {
        Err(error) => error,
        Ok(_) => panic!("a cancelled fetch must fail"),
    };
    canceller.await.unwrap();

    assert!(
        matches!(&error, Error::Agent(message)
            if message.contains("cancelled while waiting for the model")
                && message.contains("waited")),
        "the cancel reason must carry the wait it reports: {error:?}"
    );
}

#[tokio::test]
async fn streaming_turn_cancel_reports_how_long_it_waited() {
    // The streaming path is the one a desktop session uses, so its cancel
    // reason has to carry the wait too — same contract, separate call site.
    let cancellation = Arc::new(AtomicBool::new(false));
    let provider = Arc::new(
        TerminalUsageProvider::new(Vec::new())
            .with_stream_delay(std::time::Duration::from_secs(30)),
    );
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: cancellation.clone(),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };

    let canceller = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        cancellation.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let error = match source.fetch_turn(&[], &[], ToolChoice::Auto).await {
        Err(error) => error,
        Ok(_) => panic!("a cancelled stream must fail"),
    };
    canceller.await.unwrap();

    assert!(
        matches!(&error, Error::Agent(message)
            if message.contains("cancelled while waiting for the model")
                && message.contains("waited")),
        "the streaming cancel reason must carry the wait it reports: {error:?}"
    );
}

#[tokio::test]
async fn whole_turn_watchdog_fires_on_stalled_provider() {
    // A provider that accepts the request and then never answers, while
    // its internal retry ladder grinds — the silence deadline fails the
    // turn loudly instead of parking the run for the ladder's whole
    // duration (observed live: an hour of silent "in-flight" turns).
    let provider = Arc::new(
        TerminalUsageProvider::new(Vec::new()).with_chat_delay(std::time::Duration::from_secs(30)),
    );
    let source = WholeTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        turn_deadline: Some(std::time::Duration::from_millis(50)),
    };
    let result = source.fetch_turn(&[], &[], ToolChoice::Auto).await;
    assert!(
        matches!(result, Err(Error::Llm(message))
        if message.contains("Turn watchdog fired")
            && message.contains("agent.loop.max_turn_seconds")),
        "watchdog must fail the stalled turn with the config key named"
    );
}

#[tokio::test]
async fn streaming_turn_watchdog_fires_on_stalled_stream_open() {
    // Same contract on the streaming path: the deadline covers the stream
    // open too, not just the chunk drain.
    let provider = Arc::new(
        TerminalUsageProvider::new(Vec::new())
            .with_stream_delay(std::time::Duration::from_secs(30)),
    );
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: Some(std::time::Duration::from_millis(50)),
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };
    let result = source.fetch_turn(&[], &[], ToolChoice::Auto).await;
    assert!(
        matches!(result, Err(Error::Llm(message))
        if message.contains("Turn watchdog fired")),
        "watchdog must fail the stalled stream open"
    );
}

#[tokio::test]
async fn streaming_turn_watchdog_fires_mid_drain() {
    // A stream that opens, emits a chunk, then stalls forever mid-body: the
    // deadline is a silence budget, and after that one chunk the stream says
    // nothing for the whole budget, so the drain is bounded.
    let provider = Arc::new(StalledStreamProvider);
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: Some(std::time::Duration::from_millis(50)),
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };
    let result = source.fetch_turn(&[], &[], ToolChoice::Auto).await;
    assert!(
        matches!(result, Err(Error::Llm(message))
        if message.contains("Turn watchdog fired")),
        "watchdog must fail the mid-drain stall"
    );
}

#[tokio::test]
async fn local_reasoning_stream_can_outlive_tripled_turn_budget() {
    use std::time::Duration;

    let timeout = Duration::from_millis(100);
    assert_eq!(
        effective_turn_timeout(Some(timeout), ProviderType::Local),
        Some(timeout * 3)
    );
    assert_eq!(
        effective_turn_timeout(Some(timeout), ProviderType::Cloud),
        Some(timeout)
    );
    let reasoning = ChatChunk {
        delta: ChatDelta {
            reasoning_content: Some("still thinking ".to_string()),
            content: None,
            tool_calls: None,
            role: None,
        },
        finish_reason: None,
        tool_calls: None,
        reasoning_content: None,
        usage: TokenUsage::default(),
    };
    let mut script = vec![reasoning; 9];
    script.extend(
        content_then_terminal_usage()
            .into_iter()
            .map(Result::unwrap),
    );
    let provider = PacedStreamProvider {
        provider_type: ProviderType::Local,
        ..PacedStreamProvider::new(script, Duration::from_millis(45))
    };
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: Arc::new(provider),
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: Some(timeout),
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };
    let turn = source.fetch_turn(&[], &[], ToolChoice::Auto).await.unwrap();
    assert_eq!(turn.content, "Hello, world");
    assert_eq!(turn.reasoning_content.unwrap(), "still thinking ".repeat(9));
}

#[tokio::test]
async fn cloud_reasoning_stream_can_outlive_the_turn_budget() {
    // A hosted thinking model is never cut off for taking longer than the
    // turn budget: the budget bounds silence, and reasoning that keeps
    // arriving — however slowly — slides the deadline. A long think on a
    // slow endpoint must reach its answer instead of being aborted and
    // re-prompted from scratch.
    use std::time::Duration;

    let timeout = Duration::from_millis(100);
    assert_eq!(
        effective_turn_timeout(Some(timeout), ProviderType::Cloud),
        Some(timeout)
    );
    let reasoning = ChatChunk {
        delta: ChatDelta {
            reasoning_content: Some("still thinking ".to_string()),
            content: None,
            tool_calls: None,
            role: None,
        },
        finish_reason: None,
        tool_calls: None,
        reasoning_content: None,
        usage: TokenUsage::default(),
    };
    let mut script = vec![reasoning; 9];
    script.extend(
        content_then_terminal_usage()
            .into_iter()
            .map(Result::unwrap),
    );
    let provider = PacedStreamProvider {
        provider_type: ProviderType::Cloud,
        ..PacedStreamProvider::new(script, Duration::from_millis(45))
    };
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: Arc::new(provider),
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: Some(timeout),
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };
    let started = std::time::Instant::now();
    let turn = source.fetch_turn(&[], &[], ToolChoice::Auto).await.unwrap();
    assert!(
        started.elapsed() > timeout,
        "the turn must outlast the budget for this assertion to mean anything"
    );
    assert_eq!(turn.content, "Hello, world");
    assert_eq!(turn.reasoning_content.unwrap(), "still thinking ".repeat(9));
}

#[tokio::test]
async fn streaming_turn_usage_zero_when_provider_sends_none() {
    // A provider that never emits a usage chunk (e.g. a local server that
    // ignores `stream_options.include_usage`) leaves usage at zero —
    // best-effort, never fabricated.
    let chunks = vec![
        Ok(ChatChunk {
            delta: ChatDelta {
                content: Some("no usage here".to_string()),
                tool_calls: None,
                role: Some("assistant".to_string()),
                reasoning_content: None,
            },
            finish_reason: Some("stop".to_string()),
            tool_calls: None,
            reasoning_content: None,
            usage: TokenUsage::default(),
        }),
        // Second chunk still has no usage (no terminal usage chunk at all).
        Ok(ChatChunk {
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
        }),
    ];
    let provider = Arc::new(TerminalUsageProvider::new(chunks));
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };

    let turn = source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");

    assert_eq!(turn.content, "no usage here");
    assert_eq!(
        turn.usage.total_tokens, 0,
        "usage stays zero when unreported"
    );
}

#[tokio::test]
async fn stream_cutoff_retains_text_but_discards_incomplete_tool_batch() {
    let chunks = vec![
        Ok(ChatChunk {
            delta: ChatDelta {
                content: Some("partial answer".into()),
                reasoning_content: Some("planning notes".into()),
                tool_calls: None,
                role: None,
            },
            finish_reason: None,
            tool_calls: Some(vec![shared::types::ToolCall {
                id: "call_partial_batch".into(),
                name: "read".into(),
                arguments: serde_json::json!({"path": "README.md"}),
            }]),
            reasoning_content: None,
            usage: TokenUsage::default(),
        }),
        Err(Error::StreamOutputLimit {
            emitted_bytes: 2_001,
            cap_bytes: 2_000,
        }),
    ];
    let source = StreamingTurn {
        text_cap_bytes: 4_000,
        llm: Arc::new(TerminalUsageProvider::new(chunks)),
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };
    let turn = source.fetch_turn(&[], &[], ToolChoice::Auto).await.unwrap();
    assert!(turn.text_truncated);
    assert_eq!(turn.stream_cap_bytes, Some(2_000));
    assert_eq!(turn.content, "partial answer");
    assert_eq!(turn.reasoning_content.as_deref(), Some("planning notes"));
    assert!(turn.tool_calls.is_empty());
}

#[tokio::test]
async fn streaming_turn_bounds_pathological_provider_text() {
    let oversized = "🙂".repeat(shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP);
    let chunks = vec![Ok(ChatChunk {
        delta: ChatDelta {
            content: Some(oversized),
            tool_calls: None,
            role: Some("assistant".to_string()),
            reasoning_content: None,
        },
        finish_reason: Some("stop".to_string()),
        tool_calls: None,
        reasoning_content: None,
        usage: TokenUsage::default(),
    })];
    let provider = Arc::new(TerminalUsageProvider::new(chunks));
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };

    let turn = source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");

    assert!(turn.text_truncated);
    assert!(turn.content.len() <= shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP);
    assert!(turn.content.is_char_boundary(turn.content.len()));
}

#[test]
fn live_snapshot_matches_the_naive_prefix_and_count_on_every_boundary() {
    // The frozen-prefix snapshot must compute exactly what the old
    // per-delta full walk computed — first MAX_LIVE_ACCUMULATED_CHARS
    // chars plus the exceeds-bound flag — across char boundaries,
    // multibyte payloads, and chunkings. Red-first for F-DP-20.
    let cases: Vec<String> = vec![
        "x".repeat(1023),
        "x".repeat(1024),
        "x".repeat(1025),
        "x".repeat(4096),
        "漢".repeat(1024),
        "\u{1F525}".repeat(700),
        format!("{}\u{1F525}", "a".repeat(1020)),
    ];
    for case in cases {
        let naive_prefix: String = case.chars().take(MAX_LIVE_ACCUMULATED_CHARS).collect();
        let naive_truncated = case.chars().count() > MAX_LIVE_ACCUMULATED_CHARS;
        let chars: Vec<char> = case.chars().collect();
        for chunk_size in [1usize, 3, 7] {
            let mut snapshot = LiveAccumulatedSnapshot::new();
            for chunk in chars.chunks(chunk_size) {
                let piece: String = chunk.iter().collect();
                snapshot.push(&piece);
            }
            let (prefix, truncated) = snapshot.snapshot_owned();
            assert_eq!(prefix, naive_prefix, "prefix diverged (chunk {chunk_size})");
            assert_eq!(
                truncated, naive_truncated,
                "flag diverged (chunk {chunk_size})"
            );
        }
    }
}

#[tokio::test]
async fn streaming_turn_bounds_live_accumulated_snapshots() {
    let chunks = (0..128)
        .map(|_| {
            Ok(ChatChunk {
                delta: ChatDelta {
                    content: Some("x".repeat(1024)),
                    tool_calls: None,
                    role: Some("assistant".to_string()),
                    reasoning_content: None,
                },
                finish_reason: Some("stop".to_string()),
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            })
        })
        .collect();
    let provider = Arc::new(TerminalUsageProvider::new(chunks));
    let snapshots = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = Arc::clone(&snapshots);
    let emitter = ActivityEmitter::new(
        Arc::new(move |event| {
            if let AgentActivity::ContentDelta {
                accumulated,
                accumulated_truncated,
                ..
            } = event.activity
            {
                captured
                    .lock()
                    .unwrap()
                    .push((accumulated.len(), accumulated_truncated));
            }
        }),
        Default::default(),
    );
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter,
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };

    source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");

    let snapshots = snapshots.lock().unwrap();
    assert!(!snapshots.is_empty());
    assert!(snapshots
        .iter()
        .all(|(length, _)| *length <= MAX_LIVE_ACCUMULATED_CHARS));
    assert!(snapshots.iter().any(|(_, truncated)| *truncated));
}

#[tokio::test]
async fn streaming_turn_respects_mid_stream_cancellation() {
    let provider = Arc::new(TerminalUsageProvider::new(content_then_terminal_usage()));
    let cancellation = Arc::new(AtomicBool::new(false));
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: cancellation.clone(),
        binding_cancellation: None,
        emitter: ActivityEmitter::none(),
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };

    // Cancel before any chunk is read. The loop breaks immediately and
    // returns whatever accumulated (empty content, zero usage) so the
    // caller can persist the partial turn.
    cancellation.store(true, std::sync::atomic::Ordering::SeqCst);
    let turn = source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should still complete on cancel");

    assert_eq!(
        turn.content, "",
        "cancellation before first chunk yields no content"
    );
    assert_eq!(
        turn.usage.total_tokens, 0,
        "no usage chunk reached on cancel"
    );
}

/// A streaming provider that yields its scripted chunks `pace` apart —
/// the clock for the output-silence tests, which need real time between
/// chunks (an `iter` stream delivers everything instantly and never goes
/// silent).
#[derive(Clone)]
struct PacedStreamProvider {
    script: Arc<Vec<ChatChunk>>,
    pace: std::time::Duration,
    provider_type: ProviderType,
}

impl PacedStreamProvider {
    fn new(script: Vec<ChatChunk>, pace: std::time::Duration) -> Self {
        Self {
            script: Arc::new(script),
            pace,
            provider_type: ProviderType::Cloud,
        }
    }
}

#[async_trait]
impl LLMProvider for PacedStreamProvider {
    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolSchema],
    ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        let script = Arc::clone(&self.script);
        let pace = self.pace;
        Ok(Box::pin(futures::stream::unfold(0usize, move |i| {
            let script = Arc::clone(&script);
            async move {
                if i >= script.len() {
                    return None;
                }
                tokio::time::sleep(pace).await;
                Some((Ok::<_, Error>(script[i].clone()), i + 1))
            }
        })))
    }

    async fn chat(&self, _messages: &[ChatMessage], _tools: &[ToolSchema]) -> Result<ChatResponse> {
        Err(Error::Llm("not used".to_string()))
    }

    fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
        Arc::new(self.clone())
    }
    fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
        Arc::new(self.clone())
    }

    fn model(&self) -> &str {
        "test-model"
    }
    fn provider_name(&self) -> &str {
        "test"
    }
    fn provider_type(&self) -> ProviderType {
        self.provider_type
    }
    async fn health_check(&self) -> bool {
        true
    }
}

/// A provider that takes `open_delay` to hand back its stream: the pre-stream
/// window (request sent, provider retry ladder, first byte pending) that no
/// chunk can announce because no chunk exists yet.
#[derive(Clone)]
struct SlowOpenProvider {
    open_delay: std::time::Duration,
    script: Arc<Vec<ChatChunk>>,
}

impl SlowOpenProvider {
    fn new(script: Vec<ChatChunk>, open_delay: std::time::Duration) -> Self {
        Self {
            script: Arc::new(script),
            open_delay,
        }
    }
}

#[async_trait]
impl LLMProvider for SlowOpenProvider {
    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolSchema],
    ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        tokio::time::sleep(self.open_delay).await;
        let chunks = self.script.as_ref().clone();
        Ok(Box::pin(futures::stream::iter(
            chunks.into_iter().map(Ok::<ChatChunk, Error>),
        )))
    }

    async fn chat(&self, _messages: &[ChatMessage], _tools: &[ToolSchema]) -> Result<ChatResponse> {
        Err(Error::Llm("not used".to_string()))
    }

    fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
        Arc::new(self.clone())
    }
    fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
        Arc::new(self.clone())
    }

    fn model(&self) -> &str {
        "test-model"
    }
    fn provider_name(&self) -> &str {
        "test"
    }
    fn provider_type(&self) -> ProviderType {
        ProviderType::Cloud
    }
    async fn health_check(&self) -> bool {
        true
    }
}

fn content_chunk(text: &str) -> ChatChunk {
    ChatChunk {
        delta: ChatDelta {
            content: Some(text.to_string()),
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

fn capturing_emitter() -> (ActivityEmitter, Arc<std::sync::Mutex<Vec<AgentActivity>>>) {
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = Arc::clone(&events);
    let emitter = ActivityEmitter::new(
        Arc::new(move |event| captured.lock().unwrap().push(event.activity)),
        Default::default(),
    );
    (emitter, events)
}

#[tokio::test]
async fn streaming_turn_announces_output_silence_as_stream_waiting() {
    // One real delta, then 8 heartbeats 10 ms apart against a 25 ms
    // announce window: the heartbeats prove the stream is warm while the
    // model says nothing, and the turn must forward that — StreamWaiting
    // frames carrying the growing silence, none under the threshold.
    let script = std::iter::once(content_chunk("a"))
        .chain(std::iter::repeat_n(ChatChunk::heartbeat(), 8))
        .collect();
    let provider = Arc::new(PacedStreamProvider::new(
        script,
        std::time::Duration::from_millis(10),
    ));
    let (emitter, events) = capturing_emitter();
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter,
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };

    let turn = source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");

    let waiting: Vec<u64> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|activity| match activity {
            AgentActivity::StreamWaiting { silent_ms } => Some(*silent_ms),
            _ => None,
        })
        .collect();
    assert!(
        waiting.len() >= 2,
        "an 80 ms warm silence must announce more than once, got {waiting:?}"
    );
    assert!(
        waiting.iter().all(|ms| *ms >= 25),
        "no announcement may precede the announce window: {waiting:?}"
    );
    assert!(
        waiting.windows(2).all(|pair| pair[1] >= pair[0]),
        "announced silence must be non-decreasing while the pause lasts: {waiting:?}"
    );
    assert_eq!(
        turn.content, "a",
        "content must survive alongside the announcements"
    );
}

#[tokio::test]
async fn streaming_turn_announces_a_wait_before_the_stream_opens() {
    // The provider takes 120 ms to hand back a stream against a 25 ms
    // announce window. No chunk exists yet, so the open window is the only
    // honest thing to announce: before this, announcements started at stream
    // open and a request that never returned its first byte read exactly like
    // a dead stream — the state that had operators watching a frozen
    // transcript on a healthy run.
    let provider = Arc::new(SlowOpenProvider::new(
        vec![content_chunk("a")],
        std::time::Duration::from_millis(120),
    ));
    let (emitter, events) = capturing_emitter();
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter,
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };

    let turn = source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");

    let waiting: Vec<u64> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|activity| match activity {
            AgentActivity::StreamWaiting { silent_ms } => Some(*silent_ms),
            _ => None,
        })
        .collect();
    assert!(
        !waiting.is_empty(),
        "a 120 ms open window must announce before the stream exists"
    );
    assert!(
        waiting.iter().all(|ms| *ms >= 25),
        "no announcement may precede the announce window: {waiting:?}"
    );
    assert_eq!(
        turn.content, "a",
        "the opened stream must still decode after the announcements"
    );
}

#[tokio::test]
async fn streaming_turn_silence_clock_resets_on_output() {
    // delta, 2 heartbeats (20 ms — an order of magnitude under the announce
    // window), delta, 40 heartbeats (400 ms): announcements may only fire in
    // the second stretch, after the first delta restarted the clock. The
    // under-window stretch runs real timers, so its margin has to dwarf
    // scheduler overshoot — a 20 ms stretch against a 25 ms window announced
    // spuriously under parallel load.
    let script = std::iter::once(content_chunk("a"))
        .chain(std::iter::repeat_n(ChatChunk::heartbeat(), 2))
        .chain(std::iter::once(content_chunk("b")))
        .chain(std::iter::repeat_n(ChatChunk::heartbeat(), 40))
        .collect();
    let provider = Arc::new(PacedStreamProvider::new(
        script,
        std::time::Duration::from_millis(10),
    ));
    let (emitter, events) = capturing_emitter();
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter,
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy {
            announce_after: std::time::Duration::from_millis(200),
            repeat_every: std::time::Duration::from_millis(25),
        },
    };

    source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");

    let events = events.lock().unwrap();
    let second_delta_index = events
        .iter()
        .enumerate()
        .filter(|(_, activity)| matches!(activity, AgentActivity::ContentDelta { .. }))
        .map(|(index, _)| index)
        .nth(1)
        .expect("both deltas must be emitted");
    let waiting_before = events[..second_delta_index]
        .iter()
        .filter(|activity| matches!(activity, AgentActivity::StreamWaiting { .. }))
        .count();
    let waiting_after = events[second_delta_index..]
        .iter()
        .filter(|activity| matches!(activity, AgentActivity::StreamWaiting { .. }))
        .count();
    assert_eq!(
        waiting_before, 0,
        "a 20 ms quiet stretch is under the announce window"
    );
    assert!(
        waiting_after >= 2,
        "the 400 ms post-delta silence must announce repeatedly, got {waiting_after}"
    );
}

#[tokio::test]
async fn streaming_turn_never_announces_during_steady_output() {
    // Real deltas every 10 ms for 100 ms total — far past the announce
    // window in wall time, but the silence clock keeps resetting, so not
    // one StreamWaiting may surface.
    let script: Vec<ChatChunk> = (0..10).map(|_| content_chunk("t")).collect();
    let provider = Arc::new(PacedStreamProvider::new(
        script,
        std::time::Duration::from_millis(10),
    ));
    let (emitter, events) = capturing_emitter();
    let source = StreamingTurn {
        text_cap_bytes: shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP,
        llm: provider,
        cancellation: Arc::new(AtomicBool::new(false)),
        binding_cancellation: None,
        emitter,
        turn_deadline: None,
        stream_waiting: StreamWaitingPolicy::for_tests(),
    };

    source
        .fetch_turn(&[], &[], ToolChoice::Auto)
        .await
        .expect("stream should complete");

    let announcements = events
        .lock()
        .unwrap()
        .iter()
        .filter(|activity| matches!(activity, AgentActivity::StreamWaiting { .. }))
        .count();
    assert_eq!(
        announcements, 0,
        "steady output must never read as output silence"
    );
}
