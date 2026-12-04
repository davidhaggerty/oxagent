//! Keyless replay gate: drives committed recorded scenarios through
//! `ReplayProvider` with no key, no network, and no live model.
//!
//! A scenario is two committed files under `fixtures/replay/<name>/`:
//! `scenario.json` — the requests to drive plus the turn shape they must
//! produce — and `cassette.jsonl` — the recorded provider answers. The gate
//! replays every request in order and fails when a request's fingerprint has
//! drifted, the cassette runs short, the replayed tool-call sequence differs
//! from the one the scenario declares, or the turn does not end on the declared
//! finish reason. Every failure names the scenario, because a gate that only
//! says "mismatch" leaves the next agent re-deriving which scenario moved.
//!
//! What this gate covers: the recorded-answer replay path end to end, the
//! wire-shape fingerprint, and the tool-call sequence a scenario turns into.
//! What it does not cover yet: requests built by the live loop from a real
//! brief and tool catalog, and the persisted `agent_runs` totals an OxMark run
//! writes — those need the loop driver, which is not built yet.
//! A scenario's requests are committed data, so a
//! change to the loop's prompt assembly does not fail this gate; it fails the
//! moment the scenario is re-recorded from that loop, which is what the
//! recorder is for.

use std::path::{Path, PathBuf};

use llm_providers::replay::{Cassette, ReplayProvider};
use llm_providers::{ChatMessage, LLMProvider, MessageContent, ToolSchema};
use serde::{Deserialize, Serialize};
use shared::error::{Error, Result};

/// One committed scenario.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Scenario {
    pub name: String,
    /// The finish reason the replayed turn must end on.
    pub terminal_finish_reason: String,
    /// Tool names the replayed turn must call, in order.
    #[serde(default)]
    pub tool_sequence: Vec<String>,
    pub calls: Vec<ScenarioCall>,
}

/// One provider call the scenario drives.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ScenarioCall {
    pub messages: Vec<ScenarioMessage>,
    /// Tool names offered to the provider on this call.
    #[serde(default)]
    pub tools: Vec<String>,
}

/// One committed message in a scenario call.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ScenarioMessage {
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ScenarioToolCall>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
}

/// One tool call carried by a committed message.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ScenarioToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

/// What a replayed scenario actually produced.
#[derive(Debug, Clone)]
pub struct ReplayedRun {
    pub answers: Vec<String>,
    pub tool_sequence: Vec<String>,
    pub terminal_finish_reason: Option<String>,
}

impl Scenario {
    /// Read `<directory>/scenario.json`.
    pub fn load(directory: &Path) -> Result<Self> {
        let path = directory.join("scenario.json");
        let text = std::fs::read_to_string(&path).map_err(|error| {
            Error::Benchmark(format!("replay scenario {}: {error}", path.display()))
        })?;
        serde_json::from_str(&text).map_err(|error| {
            Error::Benchmark(format!("replay scenario {}: {error}", path.display()))
        })
    }

    /// Read the scenario's `<directory>/cassette.jsonl`.
    pub fn cassette(&self, directory: &Path) -> Result<Cassette> {
        let path = directory.join("cassette.jsonl");
        let text = std::fs::read_to_string(&path).map_err(|error| {
            Error::Benchmark(format!(
                "replay scenario `{}` cassette {}: {error}",
                self.name,
                path.display()
            ))
        })?;
        Cassette::parse(&self.name, &text)
    }

    /// Every scenario directory under `root`, sorted so a gate run reads the
    /// same order every time.
    pub fn directories(root: &Path) -> Result<Vec<PathBuf>> {
        let entries = std::fs::read_dir(root).map_err(|error| {
            Error::Benchmark(format!("replay fixtures {}: {error}", root.display()))
        })?;
        let mut directories: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.join("scenario.json").is_file())
            .collect();
        directories.sort();
        Ok(directories)
    }
}

/// The wire request one committed call turns into — the same conversion both
/// the gate and the fixture recorder use, so a recorded cassette and the
/// request the gate drives cannot drift apart.
fn request_of(call: &ScenarioCall) -> (Vec<ChatMessage>, Vec<ToolSchema>) {
    let messages: Vec<ChatMessage> = call
        .messages
        .iter()
        .map(|message| ChatMessage {
            role: message.role.clone(),
            content: MessageContent::Text(message.content.clone()),
            tool_calls: (!message.tool_calls.is_empty()).then(|| {
                message
                    .tool_calls
                    .iter()
                    .map(|call| shared::types::ToolCall {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    })
                    .collect()
            }),
            tool_call_id: message.tool_call_id.clone(),
            reasoning_content: None,
        })
        .collect();
    let tools: Vec<ToolSchema> = call
        .tools
        .iter()
        .map(|name| ToolSchema {
            name: name.clone(),
            description: String::new(),
            parameters: serde_json::json!({ "type": "object" }).into(),
        })
        .collect();
    (messages, tools)
}

/// Replay one scenario against its cassette and report what came back.
pub async fn replay_scenario(scenario: &Scenario, cassette: Cassette) -> Result<ReplayedRun> {
    let provider = ReplayProvider::new(cassette);
    let mut answers = Vec::new();
    let mut tool_sequence = Vec::new();
    let mut terminal_finish_reason = None;
    for call in &scenario.calls {
        let (messages, tools) = request_of(call);
        let response = provider.chat(&messages, &tools).await?;
        answers.push(response.content);
        if let Some(calls) = response.tool_calls {
            tool_sequence.extend(calls.into_iter().map(|call| call.name));
        }
        terminal_finish_reason = response.finish_reason;
    }
    Ok(ReplayedRun {
        answers,
        tool_sequence,
        terminal_finish_reason,
    })
}

/// Fail unless the replayed run matches what the scenario declares.
pub fn assert_scenario_matches(scenario: &Scenario, run: &ReplayedRun) -> Result<()> {
    if run.tool_sequence != scenario.tool_sequence {
        return Err(Error::Benchmark(format!(
            "replay scenario `{}`: tool sequence {:?} does not match the declared {:?}",
            scenario.name, run.tool_sequence, scenario.tool_sequence
        )));
    }
    if run.terminal_finish_reason.as_deref() != Some(scenario.terminal_finish_reason.as_str()) {
        return Err(Error::Benchmark(format!(
            "replay scenario `{}`: turn ended on {:?}, not the declared `{}`",
            scenario.name, run.terminal_finish_reason, scenario.terminal_finish_reason
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::Stream;
    use llm_providers::replay::RecordingProvider;
    use llm_providers::{
        ChatChunk, ChatDelta, ChatResponse, LLMProvider, ProviderType, TokenUsage,
    };
    use shared::ReasoningEffort;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replay")
    }

    #[tokio::test]
    async fn every_committed_scenario_replays_keylessly() {
        let directories = Scenario::directories(&fixtures()).unwrap();
        assert!(!directories.is_empty(), "no replay fixtures committed");
        for directory in directories {
            let scenario = Scenario::load(&directory).unwrap();
            let cassette = scenario.cassette(&directory).unwrap();
            assert_eq!(
                cassette.records.len(),
                scenario.calls.len(),
                "scenario `{}` and its cassette disagree on the call count",
                scenario.name
            );
            let run = replay_scenario(&scenario, cassette).await.unwrap();
            assert_scenario_matches(&scenario, &run).unwrap();
            assert!(
                run.answers.last().is_some_and(|answer| !answer.is_empty()),
                "scenario `{}` replayed no final answer",
                scenario.name
            );
        }
    }

    #[tokio::test]
    async fn a_renamed_wire_field_fails_naming_the_scenario() {
        let directory = fixtures().join("tool-ladder-nudge");
        let scenario = Scenario::load(&directory).unwrap();
        let mut drifted = scenario.clone();
        // The offered tool list is part of the fingerprint: renaming one tool
        // is exactly the wire change this gate exists to catch.
        drifted.calls[0].tools = vec!["read_file".to_string()];
        let cassette = drifted.cassette(&directory).unwrap();
        let error = replay_scenario(&drifted, cassette).await.unwrap_err();
        let message = error.to_string();
        assert!(message.contains("tool-ladder-nudge"), "{message}");
        assert!(message.contains("call 0"), "{message}");
        assert!(message.contains("request shape changed"), "{message}");
    }

    #[tokio::test]
    async fn a_short_cassette_fails_naming_the_scenario() {
        let directory = fixtures().join("plain-chat");
        let scenario = Scenario::load(&directory).unwrap();
        let mut truncated = scenario.cassette(&directory).unwrap();
        truncated.records.clear();
        let error = replay_scenario(&scenario, truncated).await.unwrap_err();
        let message = error.to_string();
        assert!(message.contains("plain-chat"), "{message}");
        assert!(message.contains("no record for call 0"), "{message}");
    }

    #[tokio::test]
    async fn a_changed_tool_sequence_fails_the_declaration_check() {
        let directory = fixtures().join("tool-ladder-nudge");
        let scenario = Scenario::load(&directory).unwrap();
        let cassette = scenario.cassette(&directory).unwrap();
        let run = replay_scenario(&scenario, cassette).await.unwrap();
        let mut wrong = scenario.clone();
        wrong.tool_sequence = vec!["grep".to_string()];
        let error = assert_scenario_matches(&wrong, &run).unwrap_err();
        assert!(error.to_string().contains("tool sequence"), "{error}");
    }

    /// Re-records every committed scenario from the answers below. Run with
    /// `cargo test -p benchmarks replay -- --ignored record_fixtures` after
    /// changing a scenario's requests or recorded answers; the gate then pins
    /// the new cassette.
    #[tokio::test]
    #[ignore = "writes committed fixtures; run deliberately"]
    async fn record_fixtures() {
        let root = fixtures();
        for (scenario, script) in committed_scenarios() {
            let directory = root.join(&scenario.name);
            std::fs::create_dir_all(&directory).unwrap();
            let path = directory.join("cassette.jsonl");
            if path.exists() {
                std::fs::remove_file(&path).unwrap();
            }
            let recorder = RecordingProvider::new(
                Arc::new(ScriptedProvider {
                    script,
                    cursor: Mutex::new(0),
                }),
                &scenario.name,
                &path,
            );
            for call in &scenario.calls {
                let (messages, tools) = request_of(call);
                recorder.chat(&messages, &tools).await.unwrap();
            }
            let text = serde_json::to_string_pretty(&scenario).unwrap();
            std::fs::write(directory.join("scenario.json"), text + "\n").unwrap();
        }
    }

    /// Answers a fixed script, standing in for the live model while fixtures
    /// are recorded.
    struct ScriptedProvider {
        script: Vec<ScriptedAnswer>,
        cursor: Mutex<usize>,
    }

    #[async_trait::async_trait]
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
            let mut cursor = self.cursor.lock().unwrap();
            let index = *cursor;
            *cursor += 1;
            let (content, tool_calls) = self
                .script
                .get(index)
                .cloned()
                .ok_or_else(|| Error::Llm(format!("script exhausted at call {index}")))?;
            Ok(ChatResponse {
                content,
                tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
                finish_reason: Some("stop".to_string()),
                usage: TokenUsage::default(),
                reasoning_content: None,
            })
        }

        async fn chat_stream(
            &self,
            messages: &[ChatMessage],
            tools: &[ToolSchema],
        ) -> Result<Pin<Box<dyn Stream<Item = Result<ChatChunk>> + Send>>> {
            let response = self.chat(messages, tools).await?;
            Ok(Box::pin(futures::stream::iter(vec![Ok(ChatChunk {
                delta: ChatDelta {
                    content: Some(response.content),
                    tool_calls: response.tool_calls,
                    role: Some("assistant".to_string()),
                    reasoning_content: None,
                },
                finish_reason: response.finish_reason,
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            })])))
        }

        fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
            Arc::new(ScriptedProvider {
                script: self.script.clone(),
                cursor: Mutex::new(*self.cursor.lock().unwrap()),
            })
        }

        fn with_reasoning_effort(&self, _effort: ReasoningEffort) -> Arc<dyn LLMProvider> {
            Arc::new(ScriptedProvider {
                script: self.script.clone(),
                cursor: Mutex::new(*self.cursor.lock().unwrap()),
            })
        }
    }

    fn message(role: &str, content: &str) -> ScenarioMessage {
        ScenarioMessage {
            role: role.to_string(),
            content: content.to_string(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    fn read_call() -> shared::types::ToolCall {
        shared::types::ToolCall {
            id: "call_read_1".to_string(),
            name: "read".to_string(),
            arguments: serde_json::json!({ "path": "a.txt" }),
        }
    }

    /// One recorded answer: the assistant text plus the tool calls it made.
    type ScriptedAnswer = (String, Vec<shared::types::ToolCall>);
    /// A scenario and the answers it was recorded against.
    type CommittedScenario = (Scenario, Vec<ScriptedAnswer>);

    /// The committed scenarios: a plain turn, a tool-ladder turn whose second
    /// call carries the tool result back, and a compaction summary turn.
    fn committed_scenarios() -> Vec<CommittedScenario> {
        let plain = Scenario {
            name: "plain-chat".to_string(),
            terminal_finish_reason: "stop".to_string(),
            tool_sequence: Vec::new(),
            calls: vec![ScenarioCall {
                messages: vec![
                    message("system", "You are OxLoop. Answer in one sentence."),
                    message("user", "Say hello in five words."),
                ],
                tools: Vec::new(),
            }],
        };
        let plain_script = vec![("Hello there, dear friend.".to_string(), Vec::new())];

        let ladder = Scenario {
            name: "tool-ladder-nudge".to_string(),
            terminal_finish_reason: "stop".to_string(),
            tool_sequence: vec!["read".to_string()],
            calls: vec![
                ScenarioCall {
                    messages: vec![
                        message("system", "You are OxLoop. Inspect before answering."),
                        message("user", "What does a.txt say?"),
                    ],
                    tools: vec!["read".to_string(), "grep".to_string()],
                },
                ScenarioCall {
                    messages: vec![
                        message("system", "You are OxLoop. Inspect before answering."),
                        message("user", "What does a.txt say?"),
                        ScenarioMessage {
                            role: "assistant".to_string(),
                            content: String::new(),
                            tool_calls: vec![ScenarioToolCall {
                                id: "call_read_1".to_string(),
                                name: "read".to_string(),
                                arguments: serde_json::json!({ "path": "a.txt" }),
                            }],
                            tool_call_id: None,
                        },
                        ScenarioMessage {
                            role: "tool".to_string(),
                            content: "alpha beta".to_string(),
                            tool_calls: Vec::new(),
                            tool_call_id: Some("call_read_1".to_string()),
                        },
                    ],
                    tools: vec!["read".to_string(), "grep".to_string()],
                },
            ],
        };
        let ladder_script = vec![
            (String::new(), vec![read_call()]),
            ("a.txt says alpha beta.".to_string(), Vec::new()),
        ];

        let compaction = Scenario {
            name: "compaction-summary".to_string(),
            terminal_finish_reason: "stop".to_string(),
            tool_sequence: Vec::new(),
            calls: vec![ScenarioCall {
                messages: vec![
                    message(
                        "system",
                        "Summarize the conversation below. Keep decisions and open items.",
                    ),
                    message("user", "Turn 12: shipped the cassette format. Turn 13: the recorder tees streams. Open: the run driver."),
                ],
                tools: Vec::new(),
            }],
        };
        let compaction_script = vec![(
            "Decisions: cassette format and recorder shipped. Open: the run driver.".to_string(),
            Vec::new(),
        )];

        vec![
            (plain, plain_script),
            (ladder, ladder_script),
            (compaction, compaction_script),
        ]
    }
}
