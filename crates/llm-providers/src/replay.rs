//! Keyless recorded-session replay.
//!
//! A cassette is one JSON record per line — the normalized request
//! fingerprint plus the recorded assistant text. [`ReplayProvider`] serves
//! those records in call order and refuses any call whose request does not
//! fingerprint to the recorded one: a wire change then fails loudly, naming
//! the scenario and the call index, instead of quietly replaying a stale
//! fixture. Replay never reads a key and never touches the network.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    ChatChunk, ChatDelta, ChatMessage, ChatResponse, LLMProvider, ProviderType, ReasoningEffort,
    ThinkingState, TokenUsage, ToolChoice, ToolSchema,
};
use shared::error::{Error, Result};
use shared::types::ToolCall;

/// Turns cassette recording on for a run: unset or empty is off, and a value
/// names the directory cassettes are written to. Recording is diagnostic, so
/// it is run-scoped and never a config field or a model-facing surface.
pub const RECORD_CASSETTE_ENV: &str = "OXAGENT_RECORD_CASSETTE";

/// One recorded provider call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CassetteRecord {
    /// [`request_fingerprint`] of the call this record answers.
    pub fingerprint: String,
    /// The assistant text the recorded provider returned.
    pub response: String,
    /// Tool calls the recorded turn asked for — a tool-using scenario replays
    /// as more than text, so the record carries them. Absent in cassettes
    /// written before they were recorded, which parse as an empty list.
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
}

/// A scenario's records, in the order the calls were made.
#[derive(Debug, Clone)]
pub struct Cassette {
    pub scenario: String,
    pub records: Vec<CassetteRecord>,
}

impl Cassette {
    /// Parse one JSON record per line. A malformed line names its number so a
    /// hand-edited cassette fails at the edit, not mid-replay.
    pub fn parse(scenario: &str, jsonl: &str) -> Result<Self> {
        let mut records = Vec::new();
        for (index, line) in jsonl.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let record: CassetteRecord = serde_json::from_str(line).map_err(|error| {
                Error::Llm(format!(
                    "replay cassette `{scenario}` line {}: {error}",
                    index + 1
                ))
            })?;
            records.push(record);
        }
        Ok(Self {
            scenario: scenario.to_string(),
            records,
        })
    }
}

/// Deterministic fingerprint of a request's wire-relevant content. The model
/// and profile identity are the caller's configuration, so what a regression
/// moves here is the messages (role + text, and the tool-call/result fields)
/// and the tool names — hashed verbatim, because a whitespace change in the
/// prompt is exactly the kind of drift this gate exists to catch.
pub fn request_fingerprint(messages: &[ChatMessage], tools: &[ToolSchema]) -> String {
    let mut hasher = Sha256::new();
    for message in messages {
        hasher.update(message.role.as_bytes());
        hasher.update([0u8]);
        hasher.update(message.content.text_content().as_bytes());
        if let Some(calls) = &message.tool_calls {
            for call in calls {
                hasher.update(call.name.as_bytes());
                hasher.update([3u8]);
                hasher.update(call.arguments.to_string().as_bytes());
                hasher.update([4u8]);
            }
        }
        if let Some(id) = &message.tool_call_id {
            hasher.update(id.as_bytes());
        }
        hasher.update([1u8]);
    }
    for tool in tools {
        hasher.update(tool.name.as_bytes());
        hasher.update([2u8]);
    }
    format!("{:x}", hasher.finalize())
}

/// Serves a [`Cassette`] as a provider. Every `chat` call advances the cursor
/// exactly once; a mismatch or an exhausted cassette is a typed failure that
/// names the scenario and call index.
#[derive(Debug)]
pub struct ReplayProvider {
    cassette: Arc<Cassette>,
    cursor: Arc<Mutex<usize>>,
    temperature: f32,
    reasoning_effort: ReasoningEffort,
}

impl ReplayProvider {
    pub fn new(cassette: Cassette) -> Self {
        Self {
            cassette: Arc::new(cassette),
            cursor: Arc::new(Mutex::new(0)),
            temperature: 0.0,
            reasoning_effort: ReasoningEffort::default(),
        }
    }

    /// The number of calls served so far — the gate asserts a run consumed
    /// the whole cassette.
    pub fn calls_served(&self) -> usize {
        *self.cursor.lock().expect("replay cursor lock")
    }

    fn next_record(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
    ) -> Result<CassetteRecord> {
        let scenario = &self.cassette.scenario;
        let index = {
            let mut cursor = self.cursor.lock().expect("replay cursor lock");
            let index = *cursor;
            *cursor += 1;
            index
        };
        let Some(record) = self.cassette.records.get(index) else {
            return Err(Error::Llm(format!(
                "replay cassette `{scenario}` has no record for call {index} — the run made more \
                 calls than were recorded ({} records)",
                self.cassette.records.len()
            )));
        };
        let observed = request_fingerprint(messages, tools);
        if observed != record.fingerprint {
            return Err(Error::Llm(format!(
                "replay cassette `{scenario}` call {index}: request fingerprint {observed} does \
                 not match the recorded {} — the request shape changed since the cassette was \
                 recorded",
                record.fingerprint
            )));
        }
        Ok(record.clone())
    }
}

#[async_trait]
impl LLMProvider for ReplayProvider {
    fn model(&self) -> &str {
        "replay"
    }

    fn provider_name(&self) -> &str {
        "replay"
    }

    fn provider_type(&self) -> ProviderType {
        ProviderType::Local
    }

    async fn health_check(&self) -> bool {
        true
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
    ) -> Result<Pin<Box<dyn Stream<Item = Result<ChatChunk>> + Send>>> {
        // A recorded turn replays as one content chunk plus a terminal finish
        // chunk: the cassette stores the assembled answer, which is all a
        // streaming consumer can distinguish from the real wire once the
        // provider's chunk boundaries are gone.
        let record = self.next_record(messages, tools)?;
        let tool_calls = if record.tool_calls.is_empty() {
            None
        } else {
            Some(record.tool_calls.clone())
        };
        let answered = ChatChunk {
            delta: ChatDelta {
                content: Some(record.response),
                tool_calls,
                role: Some("assistant".to_string()),
                reasoning_content: None,
            },
            finish_reason: None,
            tool_calls: None,
            reasoning_content: None,
            usage: TokenUsage::default(),
        };
        let finished = ChatChunk {
            delta: ChatDelta {
                content: None,
                tool_calls: None,
                role: None,
                reasoning_content: None,
            },
            finish_reason: Some("stop".to_string()),
            tool_calls: None,
            reasoning_content: None,
            usage: TokenUsage::default(),
        };
        Ok(Box::pin(futures::stream::iter(vec![
            Ok(answered),
            Ok(finished),
        ])))
    }

    async fn chat(&self, messages: &[ChatMessage], tools: &[ToolSchema]) -> Result<ChatResponse> {
        let record = self.next_record(messages, tools)?;
        let tool_calls = if record.tool_calls.is_empty() {
            None
        } else {
            Some(record.tool_calls)
        };
        Ok(ChatResponse {
            content: record.response,
            tool_calls,
            finish_reason: Some("stop".to_string()),
            usage: TokenUsage::default(),
            reasoning_content: None,
        })
    }

    fn with_temperature(&self, temperature: f32) -> Arc<dyn LLMProvider> {
        Arc::new(Self {
            cassette: Arc::clone(&self.cassette),
            cursor: Arc::clone(&self.cursor),
            temperature,
            reasoning_effort: self.reasoning_effort,
        })
    }

    fn with_reasoning_effort(&self, effort: ReasoningEffort) -> Arc<dyn LLMProvider> {
        Arc::new(Self {
            cassette: Arc::clone(&self.cassette),
            cursor: Arc::clone(&self.cursor),
            temperature: self.temperature,
            reasoning_effort: effort,
        })
    }
}

/// Append one record to a cassette file. Recording opens the file per write,
/// so a run holds no cassette handle across turns and a crash leaves the
/// records already written intact.
fn append_record(path: &Path, scenario: &str, record: CassetteRecord) -> Result<()> {
    let mut line = serde_json::to_string(&record)
        .map_err(|error| Error::Llm(format!("recording cassette `{scenario}`: {error}")))?;
    line.push('\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| {
            Error::Llm(format!(
                "recording cassette `{scenario}` to {}: {error}",
                path.display()
            ))
        })?;
    file.write_all(line.as_bytes()).map_err(|error| {
        Error::Llm(format!(
            "recording cassette `{scenario}` to {}: {error}",
            path.display()
        ))
    })
}

/// The file a scenario's cassette is written to: `<directory>/<scenario>.jsonl`,
/// with the scenario name reduced to characters a path can carry.
pub fn cassette_path(directory: &Path, scenario: &str) -> PathBuf {
    let safe: String = scenario
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                character
            } else {
                '-'
            }
        })
        .collect();
    directory.join(format!("{safe}.jsonl"))
}

/// Wrap a provider so every call it serves is appended to a cassette —
/// recording half of the replay gate, so a cassette is produced by exactly the
/// call shapes the gate later replays.
///
/// A call that errors appends nothing: a partial turn is not a record, and a
/// short cassette fails replay by name instead of replaying a lie.
impl std::fmt::Debug for RecordingProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RecordingProvider")
            .field("scenario", &self.scenario)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

pub struct RecordingProvider {
    inner: Arc<dyn LLMProvider>,
    scenario: String,
    path: PathBuf,
}
impl RecordingProvider {
    pub fn new(inner: Arc<dyn LLMProvider>, scenario: &str, path: impl Into<PathBuf>) -> Self {
        Self {
            inner,
            scenario: scenario.to_string(),
            path: path.into(),
        }
    }

    fn append(
        &self,
        fingerprint: String,
        response: String,
        tool_calls: Vec<ToolCall>,
    ) -> Result<()> {
        append_record(
            &self.path,
            &self.scenario,
            CassetteRecord {
                fingerprint,
                response,
                tool_calls,
            },
        )
    }

    fn append_response(&self, fingerprint: String, response: &ChatResponse) -> Result<()> {
        self.append(
            fingerprint,
            response.content.clone(),
            response.tool_calls.clone().unwrap_or_default(),
        )
    }

    fn recorded_stream(
        &self,
        fingerprint: String,
        inner: Pin<Box<dyn Stream<Item = Result<ChatChunk>> + Send>>,
    ) -> Pin<Box<dyn Stream<Item = Result<ChatChunk>> + Send>> {
        let state = TeeState {
            inner,
            scenario: self.scenario.clone(),
            path: self.path.clone(),
            fingerprint,
            content: String::new(),
            tool_calls: Vec::new(),
            closed: false,
        };
        Box::pin(futures::stream::unfold(state, |mut state| async move {
            if state.closed {
                return None;
            }
            match state.inner.next().await {
                Some(Ok(chunk)) => {
                    state.absorb(&chunk);
                    Some((Ok(chunk), state))
                }
                Some(Err(error)) => {
                    state.closed = true;
                    Some((Err(error), state))
                }
                None => {
                    state.closed = true;
                    match state.write_record() {
                        Ok(()) => None,
                        Err(error) => Some((Err(error), state)),
                    }
                }
            }
        }))
    }
}

/// A stream being passed through to its consumer while its assembled answer
/// accumulates for the cassette.
struct TeeState {
    inner: Pin<Box<dyn Stream<Item = Result<ChatChunk>> + Send>>,
    scenario: String,
    path: PathBuf,
    fingerprint: String,
    content: String,
    tool_calls: Vec<ToolCall>,
    closed: bool,
}

impl TeeState {
    fn absorb(&mut self, chunk: &ChatChunk) {
        if let Some(text) = &chunk.delta.content {
            self.content.push_str(text);
        }
        if let Some(calls) = &chunk.delta.tool_calls {
            self.tool_calls.extend(calls.iter().cloned());
        }
        if let Some(calls) = &chunk.tool_calls {
            self.tool_calls.extend(calls.iter().cloned());
        }
    }

    fn write_record(&self) -> Result<()> {
        append_record(
            &self.path,
            &self.scenario,
            CassetteRecord {
                fingerprint: self.fingerprint.clone(),
                response: self.content.clone(),
                tool_calls: self.tool_calls.clone(),
            },
        )
    }
}

#[async_trait]
impl LLMProvider for RecordingProvider {
    fn model(&self) -> &str {
        self.inner.model()
    }

    fn provider_name(&self) -> &str {
        self.inner.provider_name()
    }

    fn provider_type(&self) -> ProviderType {
        self.inner.provider_type()
    }

    fn thinking_state(&self) -> Option<ThinkingState> {
        self.inner.thinking_state()
    }

    fn recover_leaked_tool_calls(&self) -> bool {
        self.inner.recover_leaked_tool_calls()
    }

    async fn health_check(&self) -> bool {
        self.inner.health_check().await
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
    ) -> Result<Pin<Box<dyn Stream<Item = Result<ChatChunk>> + Send>>> {
        let fingerprint = request_fingerprint(messages, tools);
        let inner = self.inner.chat_stream(messages, tools).await?;
        Ok(self.recorded_stream(fingerprint, inner))
    }

    async fn chat_stream_with_tool_choice(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
        tool_choice: ToolChoice,
    ) -> Result<Pin<Box<dyn Stream<Item = Result<ChatChunk>> + Send>>> {
        let fingerprint = request_fingerprint(messages, tools);
        let inner = self
            .inner
            .chat_stream_with_tool_choice(messages, tools, tool_choice)
            .await?;
        Ok(self.recorded_stream(fingerprint, inner))
    }

    async fn chat(&self, messages: &[ChatMessage], tools: &[ToolSchema]) -> Result<ChatResponse> {
        let fingerprint = request_fingerprint(messages, tools);
        let response = self.inner.chat(messages, tools).await?;
        self.append_response(fingerprint, &response)?;
        Ok(response)
    }

    async fn chat_with_tool_choice(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
        tool_choice: ToolChoice,
    ) -> Result<ChatResponse> {
        let fingerprint = request_fingerprint(messages, tools);
        let response = self
            .inner
            .chat_with_tool_choice(messages, tools, tool_choice)
            .await?;
        self.append_response(fingerprint, &response)?;
        Ok(response)
    }

    async fn chat_with_output_cap(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
        max_output_tokens: u64,
    ) -> Result<ChatResponse> {
        let fingerprint = request_fingerprint(messages, tools);
        let response = self
            .inner
            .chat_with_output_cap(messages, tools, max_output_tokens)
            .await?;
        self.append_response(fingerprint, &response)?;
        Ok(response)
    }

    fn with_temperature(&self, temperature: f32) -> Arc<dyn LLMProvider> {
        Arc::new(Self {
            inner: self.inner.with_temperature(temperature),
            scenario: self.scenario.clone(),
            path: self.path.clone(),
        })
    }

    fn with_reasoning_effort(&self, effort: ReasoningEffort) -> Arc<dyn LLMProvider> {
        Arc::new(Self {
            inner: self.inner.with_reasoning_effort(effort),
            scenario: self.scenario.clone(),
            path: self.path.clone(),
        })
    }
}

/// Wrap `provider` for recording when this run set [`RECORD_CASSETTE_ENV`].
///
/// Off (unset or empty) returns the provider untouched. On, the value names a
/// directory — created if missing — and the cassette lands at
/// [`cassette_path`] for this scenario. A directory that cannot be created
/// fails the build of the provider rather than leaving a run that believes it
/// is recording.
pub fn record_if_enabled(
    scenario: &str,
    provider: Arc<dyn LLMProvider>,
) -> Result<Arc<dyn LLMProvider>> {
    let Some(directory) = std::env::var_os(RECORD_CASSETTE_ENV) else {
        return Ok(provider);
    };
    if directory.is_empty() {
        return Ok(provider);
    }
    record_into(scenario, provider, &PathBuf::from(directory))
}

/// The decision behind [`record_if_enabled`], for a caller that already
/// resolves the cassette directory itself.
pub fn record_into(
    scenario: &str,
    provider: Arc<dyn LLMProvider>,
    directory: &Path,
) -> Result<Arc<dyn LLMProvider>> {
    std::fs::create_dir_all(directory).map_err(|error| {
        Error::Llm(format!(
            "recording cassette `{scenario}`: {} cannot be created: {error}",
            directory.display()
        ))
    })?;
    let path = cassette_path(directory, scenario);
    Ok(Arc::new(RecordingProvider::new(provider, scenario, path)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MessageContent;
    fn message(role: &str, text: &str) -> ChatMessage {
        ChatMessage {
            role: role.to_string(),
            content: MessageContent::Text(text.to_string()),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }
    }

    fn cassette_for(messages: &[ChatMessage], response: &str) -> Cassette {
        Cassette {
            scenario: "pin".to_string(),
            records: vec![CassetteRecord {
                fingerprint: request_fingerprint(messages, &[]),
                response: response.to_string(),
                tool_calls: Vec::new(),
            }],
        }
    }

    #[tokio::test]
    async fn a_matching_request_replays_its_recorded_answer() {
        let messages = vec![message("user", "say hi")];
        let provider = ReplayProvider::new(cassette_for(&messages, "hi"));
        let response = provider.chat(&messages, &[]).await.unwrap();
        assert_eq!(response.content, "hi");
        assert_eq!(provider.calls_served(), 1);
    }

    #[tokio::test]
    async fn a_changed_request_fails_naming_the_scenario_and_call() {
        let recorded = vec![message("user", "say hi")];
        let provider = ReplayProvider::new(cassette_for(&recorded, "hi"));
        let drifted = vec![message("user", "say hi!")];
        let error = provider.chat(&drifted, &[]).await.unwrap_err().to_string();
        assert!(error.contains("replay cassette `pin` call 0"), "{error}");
        assert!(error.contains("request shape changed"), "{error}");
    }

    #[tokio::test]
    async fn an_exhausted_cassette_fails_naming_the_call() {
        let messages = vec![message("user", "say hi")];
        let provider = ReplayProvider::new(cassette_for(&messages, "hi"));
        provider.chat(&messages, &[]).await.unwrap();
        let error = provider.chat(&messages, &[]).await.unwrap_err().to_string();
        assert!(error.contains("no record for call 1"), "{error}");
        assert!(error.contains("1 records"), "{error}");
    }

    #[test]
    fn a_malformed_line_names_its_number() {
        let error = Cassette::parse("bad", "{\"fingerprint\":\"x\"}\n").unwrap_err();
        assert!(error.to_string().contains("line 1"), "{error}");
    }

    #[test]
    fn the_fingerprint_moves_with_the_wire_shape() {
        let base = vec![message("user", "hello")];
        let same = vec![message("user", "hello")];
        let reordered = vec![message("system", "hello")];
        let with_tool = vec![ToolSchema {
            name: "read".to_string(),
            description: String::new(),
            parameters: serde_json::json!({"type": "object"}).into(),
        }];
        assert_eq!(
            request_fingerprint(&base, &[]),
            request_fingerprint(&same, &[])
        );
        assert_ne!(
            request_fingerprint(&base, &[]),
            request_fingerprint(&reordered, &[])
        );
        assert_ne!(
            request_fingerprint(&base, &[]),
            request_fingerprint(&base, &with_tool)
        );
    }

    /// Answers from a script — the recorder is tested against a real
    /// `LLMProvider` impl rather than a mock of its own seam.
    struct ScriptedProvider {
        script: Vec<ScriptedAnswer>,
        cursor: Mutex<usize>,
    }

    #[derive(Clone)]
    enum ScriptedAnswer {
        Answer(String, Vec<ToolCall>),
        Fail(String),
    }

    impl ScriptedProvider {
        fn next(&self) -> Result<ScriptedAnswer> {
            let mut cursor = self.cursor.lock().expect("script cursor");
            let index = *cursor;
            *cursor += 1;
            self.script
                .get(index)
                .cloned()
                .ok_or_else(|| Error::Llm(format!("script exhausted at call {index}")))
        }
    }

    fn scripted(script: Vec<ScriptedAnswer>) -> Arc<dyn LLMProvider> {
        Arc::new(ScriptedProvider {
            script,
            cursor: Mutex::new(0),
        })
    }

    fn answer(content: &str, tool_calls: Vec<ToolCall>) -> ScriptedAnswer {
        ScriptedAnswer::Answer(content.to_string(), tool_calls)
    }

    fn chunk(content: Option<&str>, finish: Option<&str>) -> ChatChunk {
        ChatChunk {
            delta: ChatDelta {
                content: content.map(str::to_string),
                tool_calls: None,
                role: Some("assistant".to_string()),
                reasoning_content: None,
            },
            finish_reason: finish.map(str::to_string),
            tool_calls: None,
            reasoning_content: None,
            usage: TokenUsage::default(),
        }
    }

    #[async_trait]
    impl LLMProvider for ScriptedProvider {
        fn model(&self) -> &str {
            "scripted"
        }

        fn provider_name(&self) -> &str {
            "scripted"
        }

        fn provider_type(&self) -> ProviderType {
            ProviderType::Local
        }

        async fn health_check(&self) -> bool {
            true
        }

        async fn chat(
            &self,
            _messages: &[ChatMessage],
            _tools: &[ToolSchema],
        ) -> Result<ChatResponse> {
            match self.next()? {
                ScriptedAnswer::Answer(content, tool_calls) => Ok(ChatResponse {
                    content,
                    tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
                    finish_reason: Some("stop".to_string()),
                    usage: TokenUsage::default(),
                    reasoning_content: None,
                }),
                ScriptedAnswer::Fail(message) => Err(Error::Llm(message)),
            }
        }

        async fn chat_stream(
            &self,
            _messages: &[ChatMessage],
            _tools: &[ToolSchema],
        ) -> Result<Pin<Box<dyn Stream<Item = Result<ChatChunk>> + Send>>> {
            match self.next()? {
                ScriptedAnswer::Answer(content, tool_calls) => {
                    let mut first = chunk(Some(&content), None);
                    first.delta.tool_calls = (!tool_calls.is_empty()).then_some(tool_calls);
                    Ok(Box::pin(futures::stream::iter(vec![
                        Ok(first),
                        Ok(chunk(None, Some("stop"))),
                    ])))
                }
                ScriptedAnswer::Fail(message) => Err(Error::Llm(message)),
            }
        }

        fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
            Arc::new(ScriptedProvider {
                script: self.script.clone(),
                cursor: Mutex::new(*self.cursor.lock().expect("script cursor")),
            })
        }

        fn with_reasoning_effort(&self, _effort: ReasoningEffort) -> Arc<dyn LLMProvider> {
            Arc::new(ScriptedProvider {
                script: self.script.clone(),
                cursor: Mutex::new(*self.cursor.lock().expect("script cursor")),
            })
        }
    }

    fn tool_call(name: &str) -> ToolCall {
        ToolCall {
            id: format!("call_{name}"),
            name: name.to_string(),
            arguments: serde_json::json!({"path": "a.txt"}),
        }
    }

    /// `ToolCall` carries no `PartialEq`, so identity is compared on its wire
    /// shape — which is also what replayed calls must match.
    fn as_wire(calls: &[ToolCall]) -> serde_json::Value {
        serde_json::to_value(calls).expect("tool calls serialize")
    }

    #[test]
    fn a_scenario_name_becomes_a_safe_file_name() {
        let path = cassette_path(Path::new("/tmp/cassettes"), "claude/sonnet 4");
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("claude-sonnet-4.jsonl")
        );
    }

    #[test]
    fn recording_is_off_unless_the_run_asks_for_it() {
        if std::env::var_os(RECORD_CASSETTE_ENV).is_some() {
            return;
        }
        let inner = scripted(vec![]);
        let wrapped = record_if_enabled("pin", Arc::clone(&inner)).unwrap();
        assert!(Arc::ptr_eq(&inner, &wrapped));
    }

    #[tokio::test]
    async fn recording_into_a_directory_creates_it_and_writes_there() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("nested/cassettes");
        let messages = vec![message("user", "say hi")];
        let wrapped = record_into(
            "claude/sonnet 4",
            scripted(vec![answer("hi", vec![])]),
            &directory,
        )
        .unwrap();

        wrapped.chat(&messages, &[]).await.unwrap();

        let path = directory.join("claude-sonnet-4.jsonl");
        let cassette =
            Cassette::parse("claude/sonnet 4", &std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(cassette.records.len(), 1);
        assert_eq!(cassette.records[0].response, "hi");
    }

    #[tokio::test]
    async fn a_recorded_streamed_run_replays_identically() {
        let directory = tempfile::tempdir().unwrap();
        let messages = vec![message("user", "read a.txt")];
        let call = tool_call("read");
        let path = cassette_path(directory.path(), "pin");
        let recorder = RecordingProvider::new(
            scripted(vec![answer("reading", vec![call.clone()])]),
            "pin",
            &path,
        );

        let mut recorded = recorder.chat_stream(&messages, &[]).await.unwrap();
        let mut recorded_text = String::new();
        let mut recorded_calls = Vec::new();
        while let Some(chunk) = recorded.next().await {
            let chunk = chunk.unwrap();
            if let Some(text) = chunk.delta.content {
                recorded_text.push_str(&text);
            }
            if let Some(calls) = chunk.delta.tool_calls {
                recorded_calls.extend(calls);
            }
        }
        assert_eq!(recorded_text, "reading");
        assert_eq!(
            as_wire(&recorded_calls),
            as_wire(std::slice::from_ref(&call))
        );

        let written = std::fs::read_to_string(&path).unwrap();
        let cassette = Cassette::parse("pin", &written).unwrap();
        assert_eq!(cassette.records.len(), 1, "one call, one record");
        assert_eq!(cassette.records[0].response, "reading");
        assert_eq!(cassette.records[0].tool_calls.len(), 1);

        let replay = ReplayProvider::new(cassette);
        let mut replayed = replay.chat_stream(&messages, &[]).await.unwrap();
        let mut replayed_text = String::new();
        let mut replayed_calls = Vec::new();
        while let Some(chunk) = replayed.next().await {
            let chunk = chunk.unwrap();
            if let Some(text) = chunk.delta.content {
                replayed_text.push_str(&text);
            }
            if let Some(calls) = chunk.delta.tool_calls {
                replayed_calls.extend(calls);
            }
        }
        assert_eq!(replayed_text, recorded_text, "the answer replays verbatim");
        assert_eq!(as_wire(&replayed_calls), as_wire(&[call]));
        assert_eq!(replay.calls_served(), 1);
    }

    #[tokio::test]
    async fn a_recorded_chat_run_replays_identically() {
        let directory = tempfile::tempdir().unwrap();
        let messages = vec![message("user", "read a.txt")];
        let call = tool_call("read");
        let path = cassette_path(directory.path(), "pin");
        let recorder = RecordingProvider::new(
            scripted(vec![answer("reading", vec![call.clone()])]),
            "pin",
            &path,
        );

        let recorded = recorder.chat(&messages, &[]).await.unwrap();
        assert_eq!(recorded.content, "reading");

        let cassette = Cassette::parse("pin", &std::fs::read_to_string(&path).unwrap()).unwrap();
        let replay = ReplayProvider::new(cassette);
        let replayed = replay.chat(&messages, &[]).await.unwrap();
        assert_eq!(replayed.content, recorded.content);
        assert_eq!(
            as_wire(&replayed.tool_calls.unwrap_or_default()),
            as_wire(&[call])
        );
    }

    #[tokio::test]
    async fn a_failed_call_appends_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let messages = vec![message("user", "say hi")];
        let path = cassette_path(directory.path(), "pin");
        let recorder = RecordingProvider::new(
            scripted(vec![ScriptedAnswer::Fail("provider exploded".to_string())]),
            "pin",
            &path,
        );

        let error = recorder.chat(&messages, &[]).await.unwrap_err().to_string();
        assert!(error.contains("provider exploded"), "{error}");
        let written = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(written.trim().is_empty(), "a failed turn is not a record");
    }
}
