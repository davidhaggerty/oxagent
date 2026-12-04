//! Backends for the decision seam ([`shared::decisions::DecisionProvider`]).
//!
//! Three v1 backends, one question grammar:
//! - **Jev** — the hosted TypeSafe System One endpoint (`POST /v1/systemone`,
//!   wire shape from docs.typesafe.ai quickstart): calibrated (RLCD), online,
//!   supports Noul/Choice/Score (no Extract — the API defines three question
//!   types). Version = the pinned model id; config rejects moving aliases.
//! - **Sidecar** — a local stdio process speaking the decision JSON protocol
//!   (hello handshake declares version/supports/calibration; ask runs state +
//!   questions). GLiNER2/SetFit/embedding servers live here: offline,
//!   deterministic once `model_file_hash` pins the model.
//! - **Deterministic rules** — the degrade floor: Choice-only keyword
//!   scoring, honest uniform probabilities when the state carries no signal,
//!   `Calibration::None` by construction.
//!
//! The builder (`build_decision_provider`) turns `[decision.providers.*]`
//! config into a live provider — resolving `file:`/`env:`/`keyring:` secret
//! refs and the `{workspace}` placeholder — and performs the sidecar handshake
//! eagerly so slot capability checks see the real descriptor.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use shared::decisions::{
    Answer, AnswerValue, Calibration, DecisionDescriptor,
    DecisionProvider as DecisionProviderTrait, DecisionProviderConfig, DecisionProviderKind,
    Question, QuestionKind,
};
use shared::error::{Error, Result};

use crate::secrets::resolve_secret_ref;

/// The default User-Agent on decision backends' outbound requests — the same
/// Cloudflare-fronting reason the provider clients carry one.
const USER_AGENT_PRODUCT: &str = concat!("oxagent/", env!("CARGO_PKG_VERSION"));

pub const JEV_DEFAULT_BASE_URL: &str = "https://api.typesafe.ai/v1";
const JEV_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Build the JSON body TypeSafe's quickstart documents:
/// `{state, model, questions: {q<i>: {type, instructions, criteria?}}}`.
/// Question keys are `q<i>` so answer indices round-trip without heuristics.
pub fn jev_request_body(
    model: &str,
    state: &str,
    questions: &[Question],
) -> Result<serde_json::Value> {
    let mut map = serde_json::Map::new();
    for (index, question) in questions.iter().enumerate() {
        question.validate()?;
        let mut entry = serde_json::Map::new();
        match question {
            Question::Noul { prompt } => {
                entry.insert("type".into(), serde_json::json!("noul"));
                entry.insert("instructions".into(), prompt.clone().into());
            }
            Question::Choice { prompt, options } => {
                entry.insert("type".into(), serde_json::json!("choice"));
                entry.insert("instructions".into(), prompt.clone().into());
                // Criteria = the option -> description map. We carry labels
                // only, so each label describes itself; a caller with richer
                // descriptions belongs in a future question extension, not a
                // silent rewrite here.
                let criteria: serde_json::Map<String, serde_json::Value> = options
                    .iter()
                    .map(|option| (option.clone(), serde_json::Value::String(option.clone())))
                    .collect();
                entry.insert("criteria".into(), serde_json::Value::Object(criteria));
            }
            Question::Score { prompt, levels } => {
                entry.insert("type".into(), serde_json::json!("score"));
                entry.insert("instructions".into(), prompt.clone().into());
                let criteria: Vec<serde_json::Value> = (0..*levels)
                    .map(|level| serde_json::Value::String(format!("level {level}")))
                    .collect();
                entry.insert("criteria".into(), serde_json::Value::Array(criteria));
            }
            Question::Extract { .. } => {
                return Err(Error::Config(
                    "the jev backend answers Noul/Choice/Score — Extract needs a sidecar \
                     backend that declares it"
                        .to_string(),
                ));
            }
        }
        map.insert(format!("q{index}"), serde_json::Value::Object(entry));
    }
    Ok(serde_json::json!({
        "state": state,
        "model": model,
        "questions": serde_json::Value::Object(map),
    }))
}

/// Map a `systemone` response's `answers` object back to typed answers,
/// one per question index (`q<i>` keys must echo — the API documents key
/// echo). Probabilities are clamped; a missing key, a type mismatch, or an
/// unknown choice label is an error, never a guessed default.
pub fn parse_jev_answers(questions: &[Question], body: &serde_json::Value) -> Result<Vec<Answer>> {
    let answers = body
        .get("answers")
        .and_then(|value| value.as_object())
        .ok_or_else(|| Error::Gateway("jev response carried no answers object".to_string()))?;
    let clamp = |p: f64| p.clamp(0.0, 1.0);
    let mut out = Vec::with_capacity(questions.len());
    for (index, question) in questions.iter().enumerate() {
        let answer = answers.get(&format!("q{index}")).ok_or_else(|| {
            Error::Gateway(format!(
                "jev response missing q{index} — partial answers are never dropped silently"
            ))
        })?;
        let value = match question {
            Question::Noul { .. } => AnswerValue::Bool {
                probability: clamp(answer.get("noul").and_then(|v| v.as_f64()).ok_or_else(
                    || Error::Gateway("noul answer missing its probability".to_string()),
                )?),
            },
            Question::Choice { options, .. } => {
                let choice = answer
                    .get("choice")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| Error::Gateway("choice answer missing its label".to_string()))?;
                let index_in_options = options
                    .iter()
                    .position(|option| option == choice)
                    .ok_or_else(|| {
                        Error::Gateway(format!(
                            "jev returned choice '{choice}' outside the offered options"
                        ))
                    })?;
                // RFC 6901 escaping — a label containing `/` or `~` must
                // reach the JSON Pointer intact or the lookup silently
                // misses and the confidence fabricates as 0.
                let pointer_key = choice.replace('~', "~0").replace('/', "~1");
                let probability = clamp(
                    answer
                        .pointer(&format!("/probabilities/{pointer_key}"))
                        .and_then(|v| v.as_f64())
                        .ok_or_else(|| {
                            Error::Gateway(format!(
                                "jev probabilities missing '{choice}' — a chosen option always \
                                 carries its probability, never a zero default"
                            ))
                        })?,
                );
                AnswerValue::Choice {
                    index: index_in_options,
                    probability,
                }
            }
            Question::Score { levels, .. } => {
                let probabilities = answer
                    .get("probabilities")
                    .and_then(|v| v.as_object())
                    .ok_or_else(|| {
                        Error::Gateway("score answer missing its level probabilities".to_string())
                    })?;
                // The probability-weighted mean of the levels — our documented
                // Score semantics (the raw `score` field is an argmax index,
                // not a mean, so it is never used here). Every level must be
                // present (a missing level zero-filled would drag the mean
                // toward 0 and present as a real answer) and the mass must
                // sum to ~1 (a greater mass could push the mean past the top
                // level) — both are provider-contract errors, never guessed.
                let mut mean = 0.0f64;
                let mut total = 0.0f64;
                for level in 0..*levels {
                    let p = probabilities
                        .get(&level.to_string())
                        .and_then(|v| v.as_f64())
                        .ok_or_else(|| {
                            Error::Gateway(format!(
                                "score answer missing level {level} — partial probabilities \
                                 are never zero-filled"
                            ))
                        })?;
                    total += p;
                    mean += f64::from(level) * clamp(p);
                }
                if !(0.98..=1.02).contains(&total) {
                    return Err(Error::Gateway(format!(
                        "score probabilities sum to {total:.3}, not 1 — refusing to render a \
                         mean from uncalibrated mass"
                    )));
                }
                AnswerValue::Score { level_mean: mean }
            }
            Question::Extract { .. } => {
                return Err(Error::Gateway(
                    "jev cannot answer extract questions — the request builder must reject \
                     them before any answer is parsed"
                        .to_string(),
                ));
            }
        };
        out.push(Answer {
            question: index,
            value,
        });
    }
    Ok(out)
}

/// The hosted TypeSafe System One (Jev) backend.
pub struct JevDecisionProvider {
    client: reqwest::Client,
    base_url: String,
    model: String,
    api_key: Option<String>,
}

impl JevDecisionProvider {
    /// Build a provider. `api_key_ref` resolves through the standard
    /// `file:`/`env:`/`keyring:` rules; no ref = no auth header (a local
    /// bridge case), which the endpoint will reject loudly if wrong.
    pub fn build(config: &DecisionProviderConfig) -> Result<Self> {
        let api_key = resolve_secret_ref(config.api_key_ref.as_deref())?;
        let model = config
            .model
            .clone()
            .unwrap_or_else(|| "jev-1.13.0".to_string());
        Ok(Self {
            client: reqwest::Client::builder()
                .user_agent(USER_AGENT_PRODUCT)
                .build()
                .map_err(|error| Error::Gateway(format!("jev client build: {error}")))?,
            base_url: config
                .base_url
                .clone()
                .unwrap_or_else(|| JEV_DEFAULT_BASE_URL.to_string()),
            model,
            api_key,
        })
    }
}

#[async_trait]
impl DecisionProviderTrait for JevDecisionProvider {
    fn descriptor(&self) -> DecisionDescriptor {
        DecisionDescriptor {
            kind: "jev".to_string(),
            version: self.model.clone(),
            offline: false,
            deterministic: false,
            // Vendor-calibrated (RLCD) — claims a seat at the Calibrated
            // table; `decisions audit` re-checks it against local corpora
            // before any gate trusts the class.
            calibration: Calibration::Calibrated,
            supports: vec![
                QuestionKind::Noul,
                QuestionKind::Choice,
                QuestionKind::Score,
            ],
        }
    }

    async fn ask(&self, state: &str, questions: &[Question]) -> Result<Vec<Answer>> {
        let body = jev_request_body(&self.model, state, questions)?;
        let url = format!("{}/systemone", self.base_url.trim_end_matches('/'));
        let mut request = self
            .client
            .post(&url)
            .header("Content-Type", "application/json")
            .timeout(JEV_REQUEST_TIMEOUT);
        if let Some(key) = &self.api_key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        let response = request
            .json(&body)
            .send()
            .await
            .map_err(|error| Error::Gateway(format!("jev request failed: {error}")))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| Error::Gateway(format!("jev response read failed: {error}")))?;
        if !status.is_success() {
            let snippet: String = text.chars().take(500).collect();
            return Err(Error::Gateway(format!("jev HTTP {status}: {snippet}")));
        }
        let parsed: serde_json::Value = serde_json::from_str(&text)
            .map_err(|error| Error::Gateway(format!("jev response parse: {error}")))?;
        parse_jev_answers(questions, &parsed)
    }
}

/// Rule-table backend — the degrade floor. Choice-only by construction: an
/// honest `supports` list beats a rules engine pretending to answer Noulos.
#[derive(Debug, Default, Clone, Copy)]
pub struct RulesDecisionProvider;

#[async_trait]
impl DecisionProviderTrait for RulesDecisionProvider {
    fn descriptor(&self) -> DecisionDescriptor {
        DecisionDescriptor {
            kind: "deterministic".to_string(),
            version: "builtin".to_string(),
            offline: true,
            deterministic: true,
            calibration: Calibration::None,
            supports: vec![QuestionKind::Choice],
        }
    }

    async fn ask(&self, state: &str, questions: &[Question]) -> Result<Vec<Answer>> {
        let state_lower = state.to_lowercase();
        let mut out = Vec::with_capacity(questions.len());
        for (index, question) in questions.iter().enumerate() {
            question.validate()?;
            match question {
                Question::Choice { options, .. } => {
                    // Keyword scoring: options whose label appears in the
                    // state are hits. One hit = strong signal (0.9); several
                    // = uniform over the hits; none = uniform over everything
                    // — pure ignorance must read as pure ignorance, which is
                    // why this backend never claims calibration.
                    let hits: Vec<usize> = options
                        .iter()
                        .enumerate()
                        .filter(|(_, option)| state_lower.contains(&option.to_lowercase()))
                        .map(|(i, _)| i)
                        .collect();
                    let (chosen, probability) = match hits.len() {
                        0 => {
                            let n = options.len().max(1);
                            (0usize, 1.0 / n as f64)
                        }
                        1 => (hits[0], 0.9),
                        _ => {
                            let n = hits.len() as f64;
                            (hits[0], 1.0 / n)
                        }
                    };
                    out.push(Answer {
                        question: index,
                        value: AnswerValue::Choice {
                            index: chosen,
                            probability,
                        },
                    });
                }
                other => {
                    return Err(Error::Config(format!(
                        "the deterministic backend answers Choice only (it supports [choice]); \
                         question {index} is a {:?}",
                        other.kind()
                    )));
                }
            }
        }
        Ok(out)
    }
}

/// Local stdio backend. One process per operation: the build-time handshake
/// declares what the process answers (`hello`), and each `ask` spawns a
/// fresh process (stateless, no stale-model risk; startup cost is the
/// tradeoff v1 accepts).
pub struct SidecarDecisionProvider {
    command: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    model_file_hash: Option<String>,
    version: String,
    supports: Vec<QuestionKind>,
    calibration: Calibration,
}

/// What an `ask` replies: the answers list under its own key (the same
/// envelope shape the docs' hosted response uses).
#[derive(Debug, serde::Deserialize)]
struct AskReply {
    answers: Vec<Answer>,
}

/// What a sidecar declares on `{"op":"hello"}`.
#[derive(Debug, serde::Deserialize)]
struct SidecarHello {
    version: String,
    supports: Vec<String>,
    #[serde(default)]
    calibration: Option<String>,
}

fn parse_question_kinds(kinds: &[String]) -> Result<Vec<QuestionKind>> {
    kinds
        .iter()
        .map(|kind| match kind.as_str() {
            "noul" => Ok(QuestionKind::Noul),
            "choice" => Ok(QuestionKind::Choice),
            "score" => Ok(QuestionKind::Score),
            "extract" => Ok(QuestionKind::Extract),
            other => Err(Error::Gateway(format!(
                "sidecar declared unknown question kind '{other}'"
            ))),
        })
        .collect()
}

impl SidecarDecisionProvider {
    /// Resolve config into a live provider: `{workspace}` placeholder
    /// substitution, then a `hello` handshake so the descriptor carries the
    /// process's real version/supports before any slot binds it.
    pub async fn build(config: &DecisionProviderConfig, workspace: &Path) -> Result<Self> {
        let workspace_str = workspace.to_string_lossy().to_string();
        let substitute = |value: &str| value.replace("{workspace}", &workspace_str);
        let command = substitute(
            config
                .command
                .as_deref()
                .ok_or_else(|| Error::Config("sidecar command missing".to_string()))?,
        );
        let args: Vec<String> = config.args.iter().map(|arg| substitute(arg)).collect();
        let env: Vec<(String, String)> = config
            .env
            .iter()
            .map(|(key, value)| (key.clone(), substitute(value)))
            .collect();
        let provider = Self {
            command,
            args,
            env,
            model_file_hash: config.model_file_hash.clone(),
            version: String::new(),
            supports: Vec::new(),
            calibration: Calibration::None,
        };
        let hello: SidecarHello = provider.talk(serde_json::json!({"op": "hello"})).await?;
        let supports = parse_question_kinds(&hello.supports)?;
        // The handshake reports what the process claims; a configured
        // calibration is the operator's post-audit vouch and outranks it —
        // the config field was documented as that override but was never
        // read before.
        let calibration = config
            .calibration
            .unwrap_or(match hello.calibration.as_deref() {
                Some("calibrated") => Calibration::Calibrated,
                Some("score") => Calibration::Score,
                _ => Calibration::None,
            });
        Ok(Self {
            version: hello.version,
            supports,
            calibration,
            ..provider
        })
    }

    /// One request/response round-trip on a fresh child process.
    async fn talk<T: serde::de::DeserializeOwned>(&self, line: serde_json::Value) -> Result<T> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let mut child = tokio::process::Command::new(&self.command)
            .args(&self.args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .envs(self.env.iter().cloned())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                Error::Gateway(format!(
                    "sidecar '{}' failed to start: {error}",
                    self.command
                ))
            })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Gateway("sidecar stdin unavailable".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Gateway("sidecar stdout unavailable".to_string()))?;
        let mut payload = serde_json::to_string(&line)
            .map_err(|error| Error::Gateway(format!("sidecar request encode: {error}")))?;
        payload.push('\n');
        stdin
            .write_all(payload.as_bytes())
            .await
            .map_err(|error| Error::Gateway(format!("sidecar write: {error}")))?;
        stdin
            .flush()
            .await
            .map_err(|error| Error::Gateway(format!("sidecar flush: {error}")))?;
        drop(stdin);
        let mut reader = BufReader::new(stdout);
        let mut response = String::new();
        tokio::time::timeout(Duration::from_secs(30), reader.read_line(&mut response))
            .await
            .map_err(|_| Error::Gateway("sidecar response timed out (30s)".to_string()))?
            .map_err(|error| Error::Gateway(format!("sidecar read: {error}")))?;
        serde_json::from_str(response.trim()).map_err(|error| {
            Error::Gateway(format!(
                "sidecar response parse: {error} (line: {})",
                response.trim().chars().take(200).collect::<String>()
            ))
        })
    }
}

#[async_trait]
impl DecisionProviderTrait for SidecarDecisionProvider {
    fn descriptor(&self) -> DecisionDescriptor {
        DecisionDescriptor {
            kind: "sidecar".to_string(),
            version: self.version.clone(),
            offline: true,
            // Deterministic only when the model bytes are pinned — an
            // unpinned sidecar may drift under its own feet.
            deterministic: self.model_file_hash.is_some(),
            calibration: self.calibration,
            supports: self.supports.clone(),
        }
    }

    async fn ask(&self, state: &str, questions: &[Question]) -> Result<Vec<Answer>> {
        for question in questions {
            question.validate()?;
            if !self.descriptor().supports(question.kind()) {
                return Err(Error::Config(format!(
                    "sidecar '{}' does not support {:?} (declared: {:?})",
                    self.version,
                    question.kind(),
                    self.descriptor().supports
                )));
            }
        }
        let line = serde_json::json!({
            "op": "ask",
            "state": state,
            "questions": questions,
        });
        let reply: AskReply = self.talk(line).await?;
        let answers = reply.answers;
        if answers.len() != questions.len() {
            return Err(Error::Gateway(format!(
                "sidecar returned {} answer(s) for {} question(s) — partial answers are an error",
                answers.len(),
                questions.len()
            )));
        }
        for answer in &answers {
            if answer.question >= questions.len() {
                return Err(Error::Gateway(format!(
                    "sidecar answered index {} out of range",
                    answer.question
                )));
            }
        }
        Ok(answers)
    }
}

/// Turn `[decision.providers.<name>]` config into a live provider (the
/// construction seam runtime/gateway/router callers bind slots against).
pub async fn build_decision_provider(
    config: &DecisionProviderConfig,
    workspace: &Path,
) -> Result<Arc<dyn DecisionProviderTrait>> {
    match config.kind {
        DecisionProviderKind::Jev => Ok(Arc::new(JevDecisionProvider::build(config)?)),
        DecisionProviderKind::Deterministic => Ok(Arc::new(RulesDecisionProvider)),
        DecisionProviderKind::Sidecar => Ok(Arc::new(
            SidecarDecisionProvider::build(config, workspace).await?,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::decisions::DecisionProviderConfig as Config;

    fn question_set() -> Vec<Question> {
        vec![
            Question::Noul {
                prompt: "the message conveys urgency".to_string(),
            },
            Question::Choice {
                prompt: "which team".to_string(),
                options: vec![
                    "billing".to_string(),
                    "technical".to_string(),
                    "sales".to_string(),
                ],
            },
            Question::Score {
                prompt: "frustration".to_string(),
                levels: 3,
            },
        ]
    }

    #[test]
    fn jev_body_and_answers_round_trip_the_documented_wire_shape() {
        // The docs' own example, in our grammar: keyed q<i>, typed criteria,
        // typed answers with probabilities echoing the keys.
        let questions = question_set();
        let body = jev_request_body("jev-1.13.0", "state text", &questions).unwrap();
        assert_eq!(body["model"], "jev-1.13.0");
        assert_eq!(body["questions"]["q0"]["type"], "noul");
        assert_eq!(body["questions"]["q1"]["type"], "choice");
        assert_eq!(
            body["questions"]["q1"]["criteria"]["technical"],
            "technical"
        );
        assert_eq!(body["questions"]["q2"]["type"], "score");
        assert_eq!(
            body["questions"]["q2"]["criteria"]
                .as_array()
                .unwrap()
                .len(),
            3
        );

        let response = serde_json::json!({
            "model": "jev-1.13.0",
            "answers": {
                "q0": { "type": "noul", "noul": 1.0 },
                "q1": {
                    "type": "choice",
                    "choice": "technical",
                    "confidence": 0.78,
                    "probabilities": { "billing": 0.15, "technical": 0.85, "sales": 0.0 }
                },
                "q2": {
                    "type": "score",
                    "score": 1.0,
                    "confidence": 1.0,
                    "probabilities": { "0": 0.0, "1": 1.0, "2": 0.0 }
                }
            },
            "usage": { "input_tokens": 392, "output_tokens": 65 }
        });
        let answers = parse_jev_answers(&questions, &response).unwrap();
        assert_eq!(answers.len(), 3);
        assert_eq!(answers[0].question, 0);
        assert!(
            matches!(answers[0].value, AnswerValue::Bool { probability } if probability == 1.0)
        );
        // Choice maps back through OUR option order (technical = index 1).
        assert!(matches!(
            answers[1].value,
            AnswerValue::Choice { index: 1, probability } if (probability - 0.85).abs() < 1e-9
        ));
        // Score = probability-weighted mean (0*0 + 1*1 + 2*0 = 1.0 here, and a
        // split distribution must not collapse to an argmax).
        assert!(
            matches!(answers[2].value, AnswerValue::Score { level_mean } if (level_mean - 1.0).abs() < 1e-9)
        );

        let split = serde_json::json!({
            "answers": {
                "q0": { "type": "noul", "noul": 0.5 },
                "q1": { "type": "choice", "choice": "sales", "probabilities": { "billing": 0.2, "technical": 0.3, "sales": 0.5 } },
                "q2": { "type": "score", "probabilities": { "0": 0.5, "1": 0.5, "2": 0.0 } }
            }
        });
        let split_answers = parse_jev_answers(&questions, &split).unwrap();
        assert!(matches!(
            split_answers[1].value,
            AnswerValue::Choice { index: 2, probability } if (probability - 0.5).abs() < 1e-9
        ));
        // Weighted mean: 0*0.5 + 1*0.5 + 2*0 = 0.5 — NOT the argmax index.
        assert!(matches!(
            split_answers[2].value,
            AnswerValue::Score { level_mean } if (level_mean - 0.5).abs() < 1e-9
        ));
    }

    #[test]
    fn jev_rejects_extract_and_incomplete_or_foreign_answers() {
        let extract = vec![Question::Extract {
            prompt: "x".to_string(),
            schema: serde_json::json!({"type": "object"}),
        }];
        assert!(jev_request_body("jev-1.13.0", "s", &extract).is_err());

        let questions = question_set();
        // Missing key = incomplete = error (never a silent drop).
        let partial = serde_json::json!({ "answers": { "q0": { "type": "noul", "noul": 1.0 } } });
        assert!(parse_jev_answers(&questions, &partial).is_err());
        // A choice outside our offered options is rejected.
        let foreign = serde_json::json!({
            "answers": {
                "q0": { "type": "noul", "noul": 1.0 },
                "q1": { "type": "choice", "choice": "ops", "probabilities": { "ops": 1.0 } },
                "q2": { "type": "score", "probabilities": { "0": 1.0, "1": 0.0, "2": 0.0 } }
            }
        });
        assert!(parse_jev_answers(&questions, &foreign).is_err());
    }

    #[test]
    fn jev_honesty_missing_or_lying_numbers_error_never_zero_fill() {
        // A chosen option whose probability is missing must error — the old
        // `unwrap_or(0.0)` fabricated a zero-confidence answer for a choice
        // the provider DID make.
        let questions = vec![Question::Choice {
            prompt: "team".to_string(),
            options: vec!["billing".to_string(), "tech/sales".to_string()],
        }];
        let missing = serde_json::json!({
            "answers": { "q0": { "type": "choice", "choice": "billing", "probabilities": {} } }
        });
        let err = parse_jev_answers(&questions, &missing).expect_err("missing probability");
        assert!(err.to_string().contains("billing"), "{err}");

        // A label containing the JSON-pointer escape characters must still
        // find its probability (RFC 6901: `~` -> `~0`, `/` -> `~1`).
        let slashed = serde_json::json!({
            "answers": { "q0": { "type": "choice", "choice": "tech/sales",
                                 "probabilities": { "tech/sales": 0.7 } } }
        });
        let answers = parse_jev_answers(&questions, &slashed).unwrap();
        assert!(matches!(
            answers[0].value,
            AnswerValue::Choice { index: 1, probability } if (probability - 0.7).abs() < 1e-9
        ));

        // A score answer with a level missing must error — zero-filling a
        // level drags the mean toward 0 and presents as a real answer.
        let score = vec![Question::Score {
            prompt: "s".to_string(),
            levels: 3,
        }];
        let partial_levels = serde_json::json!({
            "answers": { "q0": { "type": "score", "probabilities": { "0": 0.5, "1": 0.5 } } }
        });
        let err = parse_jev_answers(&score, &partial_levels).expect_err("missing level");
        assert!(err.to_string().contains("level"), "{err}");

        // Probability mass far from 1 cannot render a mean.
        let inflated = serde_json::json!({
            "answers": { "q0": { "type": "score", "probabilities": { "0": 1.5, "1": 1.5, "2": 1.5 } } }
        });
        let err = parse_jev_answers(&score, &inflated).expect_err("uncalibrated mass");
        assert!(err.to_string().contains("sum"), "{err}");
    }

    #[tokio::test]
    async fn rules_backend_scans_keywords_and_admits_ignorance() {
        let provider = RulesDecisionProvider;
        assert_eq!(provider.descriptor().calibration, Calibration::None);
        assert!(!provider.descriptor().allows_threshold());

        let question = |options: &[&str]| Question::Choice {
            prompt: "team".to_string(),
            options: options.iter().map(|s| s.to_string()).collect(),
        };
        // Exactly one label in the state -> strong signal.
        let answers = provider
            .ask(
                "the build broke in the technical docs pipeline",
                &[question(&["billing", "technical", "sales"])],
            )
            .await
            .unwrap();
        assert!(matches!(
            answers[0].value,
            AnswerValue::Choice { index: 1, probability } if (probability - 0.9).abs() < 1e-9
        ));
        // No label present -> uniform over options (honest ignorance).
        let answers = provider
            .ask("nothing relevant here", &[question(&["alpha", "beta"])])
            .await
            .unwrap();
        assert!(matches!(
            answers[0].value,
            AnswerValue::Choice { index: 0, probability } if (probability - 0.5).abs() < 1e-9
        ));
        // Noul is out of contract, loudly.
        let err = provider
            .ask(
                "s",
                &[Question::Noul {
                    prompt: "p".to_string(),
                }],
            )
            .await
            .expect_err("rules cannot answer noul");
        assert!(err.to_string().contains("Choice only"), "{err}");
    }

    /// The sidecar fixture: a python process speaking the NDJSON protocol.
    fn write_fixture(dir: &Path, script: &str) -> PathBufFixture {
        let path = dir.join("sidecar.py");
        std::fs::write(&path, script).unwrap();
        PathBufFixture(path)
    }
    struct PathBufFixture(std::path::PathBuf);

    #[tokio::test]
    async fn sidecar_handshake_declares_and_ask_round_trips() {
        let dir = std::env::temp_dir().join(format!("oxdec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fixture = write_fixture(
            &dir,
            r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if msg.get("op") == "hello":
        print(json.dumps({"version": "fixture-1.0", "supports": ["noul", "choice", "score"], "calibration": "score"}), flush=True)
    elif msg.get("op") == "ask":
        answers = []
        for i, q in enumerate(msg["questions"]):
            kind = q["kind"]
            if kind == "noul":
                value = {"bool": {"probability": 0.75}}
            elif kind == "choice":
                value = {"choice": {"index": 0, "probability": 1.0 / len(q["options"])}}
            else:
                value = {"score": {"level_mean": 1.5}}
            answers.append({"question": i, "value": value})
        print(json.dumps({"answers": answers}), flush=True)
"#,
        );
        let config = Config {
            kind: DecisionProviderKind::Sidecar,
            base_url: None,
            model: None,
            api_key_ref: None,
            command: Some("python3".to_string()),
            args: vec![fixture.0.to_string_lossy().to_string()],
            env: std::collections::BTreeMap::new(),
            model_file_hash: Some("sha256:pinned".to_string()),
            calibration: None,
        };
        let provider = SidecarDecisionProvider::build(&config, &dir)
            .await
            .expect("handshake");
        let descriptor = provider.descriptor();
        assert_eq!(descriptor.version, "fixture-1.0");
        assert!(descriptor.offline && descriptor.deterministic);
        assert_eq!(descriptor.calibration, Calibration::Score);
        assert!(descriptor.supports(QuestionKind::Choice));
        assert!(!descriptor.allows_threshold(), "score class never gates");

        let answers = provider.ask("state", &question_set()).await.expect("ask");
        assert_eq!(answers.len(), 3);
        assert!(matches!(
            answers[0].value,
            AnswerValue::Bool { probability } if (probability - 0.75).abs() < 1e-9
        ));
        assert!(matches!(
            answers[1].value,
            AnswerValue::Choice { index: 0, .. }
        ));
        assert!(matches!(
            answers[2].value,
            AnswerValue::Score { level_mean } if (level_mean - 1.5).abs() < 1e-9
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn builder_dispatches_by_kind_and_surfaces_bad_configs() {
        let dir = std::env::temp_dir().join(format!("oxdec-build-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let rules = Config {
            kind: DecisionProviderKind::Deterministic,
            base_url: None,
            model: None,
            api_key_ref: None,
            command: None,
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            model_file_hash: None,
            calibration: None,
        };
        let built = build_decision_provider(&rules, &dir).await.unwrap();
        assert_eq!(built.descriptor().kind, "deterministic");

        let jev = Config {
            kind: DecisionProviderKind::Jev,
            base_url: None,
            model: Some("jev-1.13.0".to_string()),
            // Unresolvable ref: env var that must not exist in the test env.
            api_key_ref: Some("env:OXDEC_TEST_UNSET_KEY_12345".to_string()),
            command: None,
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            model_file_hash: None,
            calibration: None,
        };
        // resolve_secret_ref returns Ok(None) for unset env (per its tests) —
        // so a missing key builds without a header; assert the build succeeds
        // and the descriptor pins the exact model id.
        let built = build_decision_provider(&jev, &dir).await.unwrap();
        let descriptor = built.descriptor();
        assert_eq!(descriptor.kind, "jev");
        assert_eq!(descriptor.version, "jev-1.13.0");
        assert_eq!(descriptor.calibration, Calibration::Calibrated);

        let sidecar = Config {
            kind: DecisionProviderKind::Sidecar,
            base_url: None,
            model: None,
            api_key_ref: None,
            command: Some("definitely-not-a-real-sidecar-binary".to_string()),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            model_file_hash: None,
            calibration: None,
        };
        let err = match build_decision_provider(&sidecar, &dir).await {
            Ok(_) => panic!("missing binary must error"),
            Err(error) => error,
        };
        assert!(err.to_string().contains("failed to start"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
