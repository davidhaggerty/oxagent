//! The decision seam: typed, calibrated questions answered OUTSIDE the model
//! loop — the multi-provider classifier layer. The trait lives in `shared` so
//! every layer can name it; backends
//! plug in behind `[decision.providers]` (a hosted Jev endpoint, an offline
//! sidecar, deterministic rules), consumers bind slots
//! (`[decision.slots] router = …`), and the calibration class gates who may
//! threshold on an answer: only `Calibrated` providers may set decision
//! thresholds. Bench legality note: a bound slot provider currently RIDES
//! scoped scored runs — pin it yourself (offline backends are deterministic
//! and model-file-hash pinnable; a hosted backend is a live network call
//! inside a scored cell).
//!
//! Design rules that make multiple providers possible at all:
//! - one question grammar (Noul/Choice/Score/Extract), not per-backend APIs;
//! - answers carry probabilities but the PROVIDER declares calibration —
//!   never infer trust from a number that may be unvalidated;
//! - every backend reports a descriptor (kind, version, offline,
//!   deterministic) so the audit trail and the ablation snapshots can name
//!   exactly what decided.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::Deserialize;

use crate::error::{Error, Result};

/// The four question shapes a decision provider may answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuestionKind {
    Noul,
    Choice,
    Score,
    Extract,
}

/// One question. Prompts are provider-agnostic prose; the value carries the
/// shape (options/levels/schema) each backend must honor exactly — a backend
/// that cannot honor a kind declares it out of `supports` rather than
/// approximating.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Question {
    /// Boolean as a probability in `[0, 1]`.
    Noul { prompt: String },
    /// Pick exactly one of up to 255 options, probability per option.
    Choice {
        prompt: String,
        options: Vec<String>,
    },
    /// Position on an ordered scale of 2–=10 levels; answer is the
    /// probability-weighted mean of the levels.
    Score { prompt: String, levels: u8 },
    /// Structured extraction against a JSON-schema-shaped contract.
    Extract {
        prompt: String,
        schema: serde_json::Value,
    },
}

impl Question {
    pub fn kind(&self) -> QuestionKind {
        match self {
            Question::Noul { .. } => QuestionKind::Noul,
            Question::Choice { .. } => QuestionKind::Choice,
            Question::Score { .. } => QuestionKind::Score,
            Question::Extract { .. } => QuestionKind::Extract,
        }
    }

    /// Authoring-time validation — a malformed question must fail before a
    /// paid call, the same discipline as the ablation lever parser.
    pub fn validate(&self) -> Result<()> {
        let prompt = match self {
            Question::Noul { prompt } => prompt,
            Question::Choice { prompt, options } => {
                if options.is_empty() {
                    return Err(Error::Config(
                        "decision Choice needs at least one option".to_string(),
                    ));
                }
                if options.len() > 255 {
                    return Err(Error::Config(format!(
                        "decision Choice allows at most 255 options, got {}",
                        options.len()
                    )));
                }
                prompt
            }
            Question::Score { prompt, levels } => {
                if !(*levels >= 2 && *levels <= 10) {
                    return Err(Error::Config(format!(
                        "decision Score levels must be in 2..=10, got {levels}"
                    )));
                }
                prompt
            }
            Question::Extract { prompt, schema } => {
                if schema.is_null() {
                    return Err(Error::Config(
                        "decision Extract needs a non-null schema".to_string(),
                    ));
                }
                prompt
            }
        };
        if prompt.trim().is_empty() {
            return Err(Error::Config(
                "decision question prompt cannot be empty".to_string(),
            ));
        }
        Ok(())
    }
}

/// What the provider promises about its own probabilities. `Score` = monotone
/// but UNVALIDATED (ranking is fine, thresholds are not); `None` = raw model
/// output, trust nothing. [`DecisionDescriptor::allows_threshold`] is the
/// predicate any threshold consumer must gate on — nothing sets thresholds
/// today, so the gate is unexercised rather than enforced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Calibration {
    Calibrated,
    Score,
    /// The human-facing docs and the audit CLI call this class
    /// "unvalidated"; the alias lets config spell it either way.
    #[serde(alias = "unvalidated")]
    None,
}

/// The typed payload of one answer, shaped to its question kind.
/// Externally tagged on the wire: `{"bool": {"probability": …}}` /
/// `{"choice": {"index": …}}` / `{"score": {"level_mean": …}}` /
/// `{"extract": {"data": …}}` — the shape the sidecar protocol documents
/// (lowercase keys; python-side producers write exactly this).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnswerValue {
    Bool { probability: f64 },
    Choice { index: usize, probability: f64 },
    Score { level_mean: f64 },
    Extract { data: serde_json::Value },
}

/// One answer, keyed back to the question's index in the ask batch.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Answer {
    /// Index into the `questions` slice of the matching `ask`.
    pub question: usize,
    pub value: AnswerValue,
}

/// What a backend IS — the identity the audit trail and the harness snapshot
/// record. Capability against a slot's question kinds is the sidecar's own
/// ask-time check; no build-time slot-capability gate exists yet.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DecisionDescriptor {
    /// Backend kind: `"jev"`, `"sidecar"`, `"deterministic"`.
    pub kind: String,
    /// Exact version pinned for the run (hosted API id like `jev-1.13.0`;
    /// sidecar's declared version; `"builtin"` for rules). Scored runs never
    /// accept a moving alias here.
    pub version: String,
    /// True when no network leaves the machine (offline doctrine + bench
    /// legality: deterministic + offline + model-file hash = reproducible).
    pub offline: bool,
    /// Same inputs -> same answers (hosted models claim this only per
    /// exact version pin).
    pub deterministic: bool,
    pub calibration: Calibration,
    /// Question kinds this backend can honor exactly.
    pub supports: Vec<QuestionKind>,
}

impl DecisionDescriptor {
    pub fn supports(&self, kind: QuestionKind) -> bool {
        self.supports.contains(&kind)
    }

    /// Whether callers may threshold on this backend's probabilities.
    pub fn allows_threshold(&self) -> bool {
        matches!(self.calibration, Calibration::Calibrated)
    }
}

/// One decision backend. Implementations live with their transport (hosted
/// HTTP, stdio sidecar, in-process rules); consumers hold
/// `Arc<dyn DecisionProvider>` through slot bindings.
#[async_trait]
pub trait DecisionProvider: Send + Sync {
    fn descriptor(&self) -> DecisionDescriptor;

    /// Answer a batch of questions over one state. Order of the returned
    /// answers may differ from the questions; each carries its index. An
    /// answer set must be complete (one per question) or the call errors —
    /// partial answers are never silently dropped by callers.
    async fn ask(&self, state: &str, questions: &[Question]) -> Result<Vec<Answer>>;
}

/// Backend kinds `[decision.providers.*]` may declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecisionProviderKind {
    /// Hosted TypeSafe AI System One endpoint (Jev) — calibrated, online.
    Jev,
    /// Local stdio process speaking the decision JSON protocol — offline,
    /// deterministic given a pinned model (GLiNER2/SetFit/embedding servers
    /// live here).
    Sidecar,
    /// In-process rule table — the degrade floor, offline + deterministic.
    Deterministic,
}

/// One configured decision provider, `[decision.providers.<name>]`.
#[derive(Debug, Clone, serde::Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DecisionProviderConfig {
    pub kind: DecisionProviderKind,
    /// Hosted endpoint base URL (Jev). Default: the TypeSafe System One
    /// endpoint. Literal-only — no env expansion (the harness-computed auth
    /// header always wins).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Exact hosted model id (Jev). Moving aliases (`*-latest`, `*-preview`)
    /// are rejected: a silently-updating model breaks scored-run
    /// comparability the way a moving definition_version would.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Secret reference (`file:<name>` | `env:VAR` | `keyring:svc/acct`) for
    /// the hosted key — same rules as provider secrets; never an inline key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_ref: Option<String>,
    /// Sidecar executable + args (`{workspace}` placeholder, MCP pattern).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The sidecar's model-file hash — the bench-legality stamp that makes
    /// an offline backend reproducible across machines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_file_hash: Option<String>,
    /// Declared calibration override for sidecars (the operator vouches after
    /// running `decisions audit`; rules backends are `None` by construction
    /// and hosted Jev claims `calibrated`). Invalid for `deterministic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration: Option<Calibration>,
}

/// The slots consumers bind: slot name -> provider name.
/// v1 slots: `router`, `shadow_gates`, `recovery_triage`, `bench_judge`
/// ([`DECISION_SLOTS`]) — an unknown slot name is a typo, not a new feature.
pub type DecisionSlots = BTreeMap<String, String>;

/// The v1 slot set. Adding a slot means a consumer exists for it.
pub const DECISION_SLOTS: &[&str] = &["router", "shadow_gates", "recovery_triage", "bench_judge"];

/// `[decision]` — providers + slot bindings.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DecisionConfig {
    pub providers: BTreeMap<String, DecisionProviderConfig>,
    pub slots: DecisionSlots,
}

impl DecisionConfig {
    /// Structural validation at config load: slot names, slot targets,
    /// hosted-model pinning, sidecar shape, key-reference shape. Capability
    /// (a provider answering a slot's question kinds) is checked at backend
    /// build, where the real descriptor exists.
    pub fn validate(&self) -> Result<()> {
        for (slot, provider) in &self.slots {
            if !DECISION_SLOTS.contains(&slot.as_str()) {
                return Err(Error::Config(format!(
                    "decision.slots '{slot}' is not a known slot (known: {})",
                    DECISION_SLOTS.join(", ")
                )));
            }
            if !self.providers.contains_key(provider) {
                return Err(Error::Config(format!(
                    "decision.slots '{slot}' names unknown provider '{provider}'"
                )));
            }
        }
        for (name, provider) in &self.providers {
            if name.trim().is_empty() {
                return Err(Error::Config(
                    "decision.providers: provider name cannot be empty".to_string(),
                ));
            }
            match provider.kind {
                DecisionProviderKind::Jev => {
                    if let Some(model) = &provider.model {
                        if model.ends_with("-latest") || model.ends_with("-preview") {
                            return Err(Error::Config(format!(
                                "decision.providers['{name}'].model '{model}' is a moving alias; \
                                 pin the exact id (e.g. jev-1.13.0) — a silently-updating model \
                                 breaks scored-run comparability"
                            )));
                        }
                    }
                    if let Some(reference) = &provider.api_key_ref {
                        let shaped = reference.starts_with("file:")
                            || reference.starts_with("env:")
                            || reference.starts_with("keyring:");
                        if !shaped {
                            return Err(Error::Config(format!(
                                "decision.providers['{name}'].api_key_ref must be file:<name> | \
                                 env:VAR | keyring:svc/acct, got '{reference}'"
                            )));
                        }
                    }
                    if let Some(url) = &provider.base_url {
                        // Parsed-host check, not a string prefix —
                        // `http://localhost.attacker.tld` would otherwise
                        // pass and the backend would send the key to a
                        // remote host over cleartext http
                        // (`validate_canvas_url` is the house precedent).
                        let parsed = url::Url::parse(url);
                        let scheme_and_host_ok = parsed.as_ref().is_ok_and(|parsed| {
                            let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
                            let loopback = matches!(
                                host.as_str(),
                                "localhost" | "127.0.0.1" | "::1" | "[::1]"
                            ) || parsed.host()
                                == Some(url::Host::Ipv6(std::net::Ipv6Addr::LOCALHOST));
                            parsed.scheme() == "https" || (parsed.scheme() == "http" && loopback)
                        });
                        if !scheme_and_host_ok {
                            return Err(Error::Config(format!(
                                "decision.providers['{name}'].base_url must be https (or \
                                 loopback for a local bridge), got '{url}'"
                            )));
                        }
                    }
                }
                DecisionProviderKind::Sidecar => {
                    if provider
                        .command
                        .as_deref()
                        .map(str::trim)
                        .unwrap_or_default()
                        .is_empty()
                    {
                        return Err(Error::Config(format!(
                            "decision.providers['{name}'] (sidecar) needs a non-empty command"
                        )));
                    }
                }
                DecisionProviderKind::Deterministic => {
                    if provider.calibration.is_some() {
                        return Err(Error::Config(format!(
                            "decision.providers['{name}']: the deterministic backend cannot \
                             claim calibration — rules do not become calibrated by declaring it"
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noul(prompt: &str) -> Question {
        Question::Noul {
            prompt: prompt.to_string(),
        }
    }

    #[test]
    fn question_validation_rejects_malformed_shapes() {
        assert!(noul("is it done?").validate().is_ok());
        assert!(noul("   ").validate().is_err());
        assert!(Question::Choice {
            prompt: "pick".to_string(),
            options: vec![],
        }
        .validate()
        .is_err());
        assert!(Question::Choice {
            prompt: "pick".to_string(),
            options: vec!["a".to_string()],
        }
        .validate()
        .is_ok());
        let too_many = Question::Choice {
            prompt: "pick".to_string(),
            options: (0..256).map(|i| format!("o{i}")).collect(),
        };
        assert!(too_many.validate().is_err());
        assert!(Question::Score {
            prompt: "s".to_string(),
            levels: 1,
        }
        .validate()
        .is_err());
        assert!(Question::Score {
            prompt: "s".to_string(),
            levels: 11,
        }
        .validate()
        .is_err());
        assert!(Question::Score {
            prompt: "s".to_string(),
            levels: 10,
        }
        .validate()
        .is_ok());
        assert!(Question::Extract {
            prompt: "x".to_string(),
            schema: serde_json::Value::Null,
        }
        .validate()
        .is_err());
    }

    #[test]
    fn thresholding_is_gated_on_the_calibrated_class_only() {
        let base = DecisionDescriptor {
            kind: "stub".to_string(),
            version: "1".to_string(),
            offline: true,
            deterministic: true,
            calibration: Calibration::Calibrated,
            supports: vec![QuestionKind::Noul],
        };
        assert!(base.allows_threshold());
        let mut score = base.clone();
        score.calibration = Calibration::Score;
        assert!(!score.allows_threshold());
        let mut raw = base;
        raw.calibration = Calibration::None;
        assert!(!raw.allows_threshold());
    }

    #[test]
    fn config_validation_enforces_slots_pins_and_shapes() {
        let mut config = DecisionConfig::default();
        config.providers.insert(
            "jev".to_string(),
            DecisionProviderConfig {
                kind: DecisionProviderKind::Jev,
                base_url: None,
                model: Some("jev-latest".to_string()),
                api_key_ref: Some("file:jev_key".to_string()),
                command: None,
                args: Vec::new(),
                env: BTreeMap::new(),
                model_file_hash: None,
                calibration: None,
            },
        );
        // A moving alias is rejected at authoring time.
        let err = config.validate().expect_err("jev-latest rejected");
        assert!(err.to_string().contains("moving alias"), "{err}");
        config.providers.get_mut("jev").unwrap().model = Some("jev-1.13.0".to_string());
        assert!(config.validate().is_ok());

        // Slot targets must exist; unknown slot names are typos.
        config
            .slots
            .insert("router".to_string(), "missing".to_string());
        assert!(config.validate().is_err());
        config.slots.clear();
        config.slots.insert("routre".to_string(), "jev".to_string());
        assert!(config.validate().is_err());
        config.slots.clear();

        // Inline key-shaped strings are rejected (file:/env:/keyring: only).
        config.providers.get_mut("jev").unwrap().api_key_ref =
            Some("sk-literal-inline".to_string());
        assert!(config.validate().is_err());
        config.providers.get_mut("jev").unwrap().api_key_ref = None;

        // Sidecar needs a command; deterministic cannot claim calibration.
        config.providers.insert(
            "off".to_string(),
            DecisionProviderConfig {
                kind: DecisionProviderKind::Sidecar,
                base_url: None,
                model: None,
                api_key_ref: None,
                command: Some("  ".to_string()),
                args: Vec::new(),
                env: BTreeMap::new(),
                model_file_hash: None,
                calibration: None,
            },
        );
        assert!(config.validate().is_err());
        config.providers.get_mut("off").unwrap().command = Some("uv".to_string());
        config.providers.get_mut("off").unwrap().model_file_hash = Some("sha256:abc".to_string());
        assert!(config.validate().is_ok());

        config.providers.insert(
            "rules".to_string(),
            DecisionProviderConfig {
                kind: DecisionProviderKind::Deterministic,
                base_url: None,
                model: None,
                api_key_ref: None,
                command: None,
                args: Vec::new(),
                env: BTreeMap::new(),
                model_file_hash: None,
                calibration: Some(Calibration::Calibrated),
            },
        );
        let err = config
            .validate()
            .expect_err("rules cannot claim calibration");
        assert!(err.to_string().contains("cannot"), "{err}");
    }

    #[test]
    fn base_url_loopback_check_parses_the_host_not_the_prefix() {
        // A string-prefix check admits `http://localhost.attacker.tld` —
        // and this backend sends the API key on every call. The parsed-host
        // check is the canvas house pattern.
        let mut config = DecisionConfig::default();
        config.providers.insert(
            "jev".to_string(),
            DecisionProviderConfig {
                kind: DecisionProviderKind::Jev,
                base_url: Some("http://localhost.evil.example".to_string()),
                model: Some("jev-1.13.0".to_string()),
                api_key_ref: Some("file:jev_key".to_string()),
                command: None,
                args: Vec::new(),
                env: BTreeMap::new(),
                model_file_hash: None,
                calibration: None,
            },
        );
        let err = config
            .validate()
            .expect_err("lookalike loopback hostname rejected");
        assert!(err.to_string().contains("loopback"), "{err}");

        let set_base = |config: &mut DecisionConfig, url: &str| {
            config.providers.get_mut("jev").unwrap().base_url = Some(url.to_string());
        };
        set_base(&mut config, "http://127.0.0.1:8080/v1");
        assert!(config.validate().is_ok());
        set_base(&mut config, "http://localhost/v1");
        assert!(config.validate().is_ok());
        set_base(&mut config, "https://decisions.example.com");
        assert!(config.validate().is_ok());
    }

    #[test]
    fn calibration_accepts_the_documented_unvalidated_spelling() {
        // The docs and the audit CLI call Calibration::None "unvalidated";
        // config must accept both spellings for the same class.
        let canonical: Calibration = serde_json::from_value(serde_json::json!("none")).unwrap();
        let aliased: Calibration =
            serde_json::from_value(serde_json::json!("unvalidated")).unwrap();
        assert_eq!(canonical, aliased);
        assert_eq!(canonical, Calibration::None);
    }

    #[test]
    fn question_kind_round_trips_through_serde() {
        let questions = vec![
            noul("q"),
            Question::Choice {
                prompt: "q".to_string(),
                options: vec!["a".to_string(), "b".to_string()],
            },
            Question::Score {
                prompt: "q".to_string(),
                levels: 5,
            },
            Question::Extract {
                prompt: "q".to_string(),
                schema: serde_json::json!({"type": "object"}),
            },
        ];
        for question in questions {
            let json = serde_json::to_string(&question).expect("serialize");
            let back: Question = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back, question);
            assert!(back.validate().is_ok());
        }
    }
}
