//! `oxagent decisions` — the decision-seam operator surface:
//! audit what is configured, what has been
//! shadowed, and how a provider scores the hold corpus. Pure DB reads plus
//! optional provider calls — no gateway required.
//!
//! Honesty rules carried from the seam: descriptors report their own
//! calibration class and the threshold verdict that follows from it; replay
//! labels are documented PROXIES (a follow-up tool-carrying turn after the
//! hold), never dressed as ground truth; a skipped section says why it
//! skipped instead of rendering zeros.

use std::path::PathBuf;

use clap::Subcommand;

use super::*;

#[derive(Subcommand, Debug)]
pub(crate) enum DecisionsAction {
    /// Audit decision providers: descriptors + threshold verdicts,
    /// oxloop.decision.shadow agreement, and a hold-corpus replay with
    /// Brier/accuracy under documented proxy labels (offline: no gateway).
    Audit {
        /// Provider to replay with (default: [decision.slots] shadow_gates,
        /// else the first configured provider).
        #[arg(long)]
        provider: Option<String>,
        /// Report descriptors + shadow stats only (no provider calls).
        #[arg(long)]
        no_replay: bool,
        /// Cap on shadow events, held turns, and replay calls.
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },
}

pub(crate) async fn command_decisions(
    config_path: Option<PathBuf>,
    action: DecisionsAction,
) -> anyhow::Result<()> {
    let config_manager = ConfigManager::new(config_path).await?;
    let config = config_manager.get().await.clone();
    match action {
        DecisionsAction::Audit {
            provider,
            no_replay,
            limit,
            json,
        } => audit(config, provider, no_replay, limit, json).await,
    }
}

/// The shadow-event payload contract (emitted by the completion-gate shadow):
/// `probability` = P(a hold was warranted); `gate_action` = what the
/// deterministic gate actually did ("hold" | "pass"). Audit compares them at
/// the 0.5 threshold and says so — agreement with the gate is NOT accuracy
/// against truth (the gate is not ground truth either); it is the shadow's
/// first calibration smell-test until outcome labels exist.
const SHADOW_EVENT: &str = "oxloop.decision.shadow";

/// Char-boundary-safe state bound for decision calls (state budgets are
/// characters, never mid-codepoint slices).
fn bound(text: &str, max_chars: usize) -> &str {
    if text.chars().count() <= max_chars {
        return text;
    }
    match text.char_indices().nth(max_chars) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

/// The replay label's proxy: after the held turn, did the NEXT assistant
/// turn carry tool calls (the hold bought real follow-up work)?
/// `None` = no follow-up assistant turn exists (the run terminated) — those
/// are EXCLUDED from the statistics and reported separately, because
/// termination-after-hold is ambiguous (productive stop vs dead run) and a
/// proxy must not pretend otherwise.
pub(crate) fn hold_followup_label(
    messages: &[shared::types::Message],
    held_index: usize,
) -> Option<bool> {
    messages
        .iter()
        .skip(held_index + 1)
        .find(|message| message.role == shared::types::MessageRole::Assistant)
        .map(|message| {
            message
                .tool_calls
                .as_ref()
                .is_some_and(|calls| !calls.is_empty())
        })
}

async fn audit(
    config: config::Config,
    provider_name: Option<String>,
    no_replay: bool,
    limit: usize,
    json: bool,
) -> anyhow::Result<()> {
    use crate::cli_util::load_memory;
    use shared::decisions::Question;

    let memory = load_memory(&config).await?;
    let mut report = serde_json::Map::new();

    // ── 1. Descriptors: what is configured, and what each may threshold on ──
    let mut providers = Vec::new();
    for (name, provider_config) in &config.decision.providers {
        match runtime::llm_providers::build_decision_provider(
            provider_config,
            &config.agent.workspace,
        )
        .await
        {
            Ok(built) => {
                let descriptor = built.descriptor();
                providers.push(serde_json::json!({
                    "name": name,
                    "kind": descriptor.kind,
                    "version": descriptor.version,
                    "offline": descriptor.offline,
                    "deterministic": descriptor.deterministic,
                    "calibration": match descriptor.calibration {
                        shared::decisions::Calibration::Calibrated => "calibrated",
                        shared::decisions::Calibration::Score => "score",
                        shared::decisions::Calibration::None => "unvalidated",
                    },
                    "supports": descriptor
                        .supports
                        .iter()
                        .map(|kind| format!("{kind:?}").to_lowercase())
                        .collect::<Vec<_>>(),
                    "allows_threshold": descriptor.allows_threshold(),
                    "error": serde_json::Value::Null,
                }));
            }
            Err(error) => providers.push(serde_json::json!({
                "name": name,
                "error": error.to_string(),
            })),
        }
    }
    report.insert("providers".into(), serde_json::Value::Array(providers));

    // ── 2. Shadow agreement (grows once shadow events exist) ──
    let shadow_events = memory
        .read_agent_run_events_by_name(SHADOW_EVENT.to_string(), limit)
        .await?;
    let mut comparable = 0u64;
    let mut agree = 0u64;
    let mut p_sum = 0.0f64;
    let mut with_p = 0u64;
    for event in &shadow_events {
        let probability = event.payload.get("probability").and_then(|v| v.as_f64());
        let gate_action = event.payload.get("gate_action").and_then(|v| v.as_str());
        if let Some(p) = probability {
            p_sum += p;
            with_p += 1;
        }
        if let (Some(p), Some(action)) = (probability, gate_action) {
            comparable += 1;
            let predicted_hold = p >= 0.5;
            if predicted_hold == (action == "hold") {
                agree += 1;
            }
        }
    }
    report.insert(
        "shadow".into(),
        serde_json::json!({
            "events": shadow_events.len(),
            "with_probability": with_p,
            "mean_probability": if with_p > 0 { Some(p_sum / with_p as f64) } else { None },
            "comparable": comparable,
            "gate_agreement": if comparable > 0 { Some(agree as f64 / comparable as f64) } else { None },
        }),
    );

    // ── 3. Hold-corpus replay ──
    let mut replay =
        serde_json::json!({ "skipped": true, "reason": "replay disabled (--no-replay)" });
    if !no_replay {
        let chosen = provider_name
            .as_deref()
            .or_else(|| {
                config
                    .decision
                    .slots
                    .get("shadow_gates")
                    .map(|name| name.as_str())
            })
            .or_else(|| {
                config
                    .decision
                    .providers
                    .keys()
                    .next()
                    .map(|name| name.as_str())
            });
        match chosen {
            None => {
                replay = serde_json::json!({
                    "skipped": true,
                    "reason": "no [decision.providers] entry configured — add one (or pass --provider)",
                });
            }
            Some(name) => {
                let provider_config = config.decision.providers.get(name).ok_or_else(|| {
                    anyhow::anyhow!(
                        "provider '{name}' is not configured under [decision.providers]"
                    )
                })?;
                let provider = runtime::llm_providers::build_decision_provider(
                    provider_config,
                    &config.agent.workspace,
                )
                .await?;
                let refs = memory.read_held_message_refs(limit).await?;
                let held_seen = refs.len();
                let mut brier_sum = 0.0f64;
                let mut scored = 0u64;
                let mut correct = 0u64;
                let mut positives = 0u64;
                let mut excluded_no_followup = 0u64;
                let mut failures = 0u64;
                for (session_id, message_id) in refs {
                    let messages = memory.read_messages(&session_id).await?;
                    let Some(held_index) = messages
                        .iter()
                        .position(|m| m.id == Some(message_id) && m.held)
                    else {
                        excluded_no_followup += 1;
                        continue;
                    };
                    let Some(label) = hold_followup_label(&messages, held_index) else {
                        excluded_no_followup += 1;
                        continue;
                    };
                    let state = bound(&messages[held_index].content, 8_000).to_string();
                    let question = Question::Noul {
                        prompt: "The loop held this assistant answer and asked the model to \
                             complete real work. Given the answer as state: was finishing \
                             here premature — was work still owed? Return the probability \
                             that YES, the hold was warranted."
                            .to_string(),
                    };
                    let answers = match provider.ask(&state, &[question]).await {
                        Ok(answers) => answers,
                        Err(_) => {
                            failures += 1;
                            continue;
                        }
                    };
                    let Some(p) = answers.first().and_then(|answer| match &answer.value {
                        shared::decisions::AnswerValue::Bool { probability } => Some(*probability),
                        _ => None,
                    }) else {
                        failures += 1;
                        continue;
                    };
                    let label_f = if label { 1.0 } else { 0.0 };
                    brier_sum += (p - label_f) * (p - label_f);
                    scored += 1;
                    if label {
                        positives += 1;
                    }
                    if (p >= 0.5) == label {
                        correct += 1;
                    }
                }
                replay = serde_json::json!({
                    "skipped": false,
                    "provider": name,
                    "held_seen": held_seen,
                    "scored": scored,
                    "positives": positives,
                    "excluded_no_followup": excluded_no_followup,
                    "provider_failures": failures,
                    "brier": if scored > 0 { Some(brier_sum / scored as f64) } else { None },
                    "accuracy_at_half": if scored > 0 { Some(correct as f64 / scored as f64) } else { None },
                    "label": "proxy: 1 = the next assistant turn after the hold carried tool \
                               calls (the hold bought real work); 0 = prose-only follow-up. \
                               Terminated-without-follow-up is excluded, not guessed.",
                });
            }
        }
    }
    report.insert("hold_replay".into(), replay);

    let value = serde_json::Value::Object(report);
    if json {
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    print!("{}", render_audit(&value));
    Ok(())
}

/// Prose rendering for `decisions audit` (pure — the JSON branch prints the
/// same value).
fn render_audit(value: &serde_json::Value) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(out, "Decision providers:");
    match value.get("providers").and_then(|v| v.as_array()) {
        Some(providers) if providers.is_empty() => {
            let _ = writeln!(out, "  (none configured — [decision.providers] is empty)");
        }
        Some(providers) => {
            for provider in providers {
                let name = provider.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                if let Some(error) = provider.get("error").and_then(|v| v.as_str()) {
                    let _ = writeln!(out, "  {name}: FAILED to build — {error}");
                    continue;
                }
                let calibration = provider
                    .get("calibration")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unvalidated");
                let allows = provider
                    .get("allows_threshold")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let supports = provider
                    .get("supports")
                    .and_then(|v| v.as_array())
                    .map(|kinds| {
                        kinds
                            .iter()
                            .filter_map(|k| k.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                let transport = if provider
                    .get("offline")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    "offline"
                } else {
                    "online"
                };
                let version = provider
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?");
                let kind = provider.get("kind").and_then(|v| v.as_str()).unwrap_or("?");
                let verdict = if allows { "ALLOWED" } else { "NOT allowed" };
                let _ = writeln!(
                    out,
                    "  {name} [{version}] kind={kind} {transport} · calibration={calibration} · \
                     supports [{supports}] · thresholds {verdict}",
                );
            }
        }
        _ => {}
    }

    let shadow = value.get("shadow");
    let events = shadow
        .and_then(|s| s.get("events"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if events == 0 {
        let _ = writeln!(
            out,
            "Shadow: no {SHADOW_EVENT} events yet — bind [decision.slots] shadow_gates and run a completion-gated turn to start the corpus."
        );
    } else {
        let mean = shadow
            .and_then(|s| s.get("mean_probability"))
            .and_then(|v| v.as_f64())
            .map(|p| format!("{p:.3}"))
            .unwrap_or_else(|| "n/a".to_string());
        let agreement = shadow
            .and_then(|s| s.get("gate_agreement"))
            .and_then(|v| v.as_f64())
            .map(|a| format!("{:.1}%", a * 100.0))
            .unwrap_or_else(|| "n/a".to_string());
        let comparable = shadow
            .and_then(|s| s.get("comparable"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let _ = writeln!(
            out,
            "Shadow: {events} event(s), mean p={mean}, gate agreement@0.5 = {agreement} ({comparable} comparable) — agreement with the gate is a smell-test, not accuracy."
        );
    }

    let replay = value.get("hold_replay");
    let skipped = replay
        .and_then(|r| r.get("skipped"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    if skipped {
        let reason = replay
            .and_then(|r| r.get("reason"))
            .and_then(|v| v.as_str())
            .unwrap_or("skipped");
        let _ = writeln!(out, "Hold replay: skipped — {reason}");
    } else {
        let provider = replay
            .and_then(|r| r.get("provider"))
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let scored = replay
            .and_then(|r| r.get("scored"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let brier = replay
            .and_then(|r| r.get("brier"))
            .and_then(|v| v.as_f64())
            .map(|b| format!("{b:.4}"))
            .unwrap_or_else(|| "n/a".to_string());
        let accuracy = replay
            .and_then(|r| r.get("accuracy_at_half"))
            .and_then(|v| v.as_f64())
            .map(|a| format!("{:.1}%", a * 100.0))
            .unwrap_or_else(|| "n/a".to_string());
        let excluded = replay
            .and_then(|r| r.get("excluded_no_followup"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let failures = replay
            .and_then(|r| r.get("provider_failures"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let positives = replay
            .and_then(|r| r.get("positives"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let label = replay
            .and_then(|r| r.get("label"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let held_seen = replay
            .and_then(|r| r.get("held_seen"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let _ = writeln!(
            out,
            "Hold replay via {provider}: held seen={held_seen}, scored={scored} ({positives} positive), Brier={brier}, accuracy@0.5={accuracy}, excluded no-follow-up={excluded}, provider failures={failures}"
        );
        let _ = writeln!(out, "  labels: {label}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{bound, hold_followup_label, render_audit};
    use shared::types::{Message, MessageRole};

    fn message(role: MessageRole, held: bool, with_tools: bool) -> Message {
        Message {
            id: None,
            role,
            content: "text".to_string(),
            timestamp: chrono::Utc::now(),
            origin: None,
            tool_calls: if with_tools {
                Some(vec![shared::types::ToolCall {
                    id: "t1".to_string(),
                    name: "read".to_string(),
                    arguments: serde_json::json!({}),
                }])
            } else {
                None
            },
            tool_results: None,
            attachments: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            reasoning_ms: None,
            model: None,
            held,
        }
    }

    #[test]
    fn hold_label_reads_the_followup_work_and_excludes_termination() {
        let work_followup = vec![
            message(MessageRole::Assistant, true, false),
            message(MessageRole::Assistant, false, true),
        ];
        assert_eq!(hold_followup_label(&work_followup, 0), Some(true));

        let prose_followup = vec![
            message(MessageRole::Assistant, true, false),
            message(MessageRole::User, false, false),
            message(MessageRole::Assistant, false, false),
        ];
        assert_eq!(hold_followup_label(&prose_followup, 0), Some(false));

        // No assistant follow-up at all = ambiguous termination, excluded.
        let terminated = vec![message(MessageRole::Assistant, true, false)];
        assert_eq!(hold_followup_label(&terminated, 0), None);
    }

    #[test]
    fn state_bound_never_slices_a_codepoint() {
        let text = "héllo wörld";
        for max in 0..=text.chars().count() {
            let bounded = bound(text, max);
            assert!(bounded.chars().count() <= max);
        }
        assert_eq!(bound("abc", 10), "abc");
    }

    #[test]
    fn render_reports_skips_honestly_and_scores_when_present() {
        let empty = serde_json::json!({
            "providers": [],
            "shadow": {"events": 0},
            "hold_replay": {"skipped": true, "reason": "replay disabled (--no-replay)"},
        });
        let out = render_audit(&empty);
        assert!(out.contains("none configured"), "{out}");
        assert!(
            out.contains("no oxloop.decision.shadow events yet"),
            "{out}"
        );
        assert!(
            out.contains("Hold replay: skipped — replay disabled"),
            "{out}"
        );

        let full = serde_json::json!({
            "providers": [{
                "name": "jev", "kind": "jev", "version": "jev-1.13.0",
                "offline": false, "deterministic": false,
                "calibration": "calibrated", "supports": ["noul", "choice", "score"],
                "allows_threshold": true, "error": null,
            }],
            "shadow": {"events": 4, "with_probability": 4, "mean_probability": 0.625,
                       "comparable": 4, "gate_agreement": 0.75},
            "hold_replay": {
                "skipped": false, "provider": "jev", "held_seen": null,
                "scored": 8, "positives": 5, "excluded_no_followup": 2,
                "provider_failures": 0, "brier": 0.1875, "accuracy_at_half": 0.75,
                "label": "proxy: 1 = follow-up carried tool calls.",
            },
        });
        let out = render_audit(&full);
        assert!(out.contains("jev [jev-1.13.0]"), "{out}");
        assert!(out.contains("calibration=calibrated"), "{out}");
        assert!(out.contains("thresholds ALLOWED"), "{out}");
        assert!(out.contains("mean p=0.625"), "{out}");
        assert!(out.contains("gate agreement@0.5 = 75.0%"), "{out}");
        assert!(out.contains("Brier=0.1875"), "{out}");
        assert!(out.contains("accuracy@0.5=75.0%"), "{out}");
        assert!(out.contains("proxy: 1 = follow-up"), "{out}");
        // Threshold verdict flips on the score class.
        let mut score_class = full.clone();
        score_class["providers"][0]["calibration"] = serde_json::json!("score");
        score_class["providers"][0]["allows_threshold"] = serde_json::json!(false);
        assert!(render_audit(&score_class).contains("thresholds NOT allowed"));
    }
}
