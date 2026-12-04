//! Voice dictation polish — the one-shot rewrite pass behind the composer
//! mic. Raw whisper output reads like spoken text (filler, run-ons, no
//! punctuation); this pass turns it into the prompt the operator meant,
//! riding the fleet's configured providers through the same `AgentPool` the
//! loop dispatches with. Never load-bearing: callers fall back to the raw
//! transcript on any error, so a slow or missing provider degrades the
//! polish, never the dictation.

use std::time::{Duration, Instant};

use agent::AgentPool;
use config::Config;
use llm_providers::ChatMessage;
use shared::error::{Error, Result};

use crate::OxAgentRuntime;

/// Whole-pass budget, shared across the candidate walk — dictation latency is
/// the product here, so a dead primary must not eat the transcript's arrival.
const POLISH_DEADLINE: Duration = Duration::from_secs(8);

/// Longer than any sane dictated prompt; the bound keeps a runaway paste into
/// the mic queue from turning into a billed mega-request.
const MAX_POLISH_INPUT_CHARS: usize = 20_000;

pub(crate) fn polish_system_prompt() -> &'static str {
    "You rewrite dictated text into a clear, well-structured prompt for a coding agent. \
     Remove filler and disfluencies; fix grammar and run-on structure; add punctuation. \
     Keep the operator's intent, ordering, tone, and every constraint exactly — preserve \
     code identifiers, paths, and names verbatim. Never answer the prompt, never add \
     requests the operator did not make, never drop content. Output ONLY the rewritten \
     prompt text: no preamble, no quotes, no markdown fences."
}

/// Strip the two wrapper shapes models reach for around "output only the
/// text": one fenced code block, and one layer of matching quotes.
fn normalize_polished(raw: &str) -> String {
    let trimmed = raw.trim();
    let unwrapped = if let Some(rest) = trimmed
        .strip_prefix("```")
        .and_then(|rest| rest.split_once('\n').map(|(_, body)| body))
    {
        rest.strip_suffix("```").unwrap_or(rest).trim()
    } else {
        trimmed
    };
    let unwrapped = unwrapped.trim();
    if unwrapped.len() >= 2
        && (unwrapped.starts_with('"') && unwrapped.ends_with('"')
            || unwrapped.starts_with('“') && unwrapped.ends_with('”'))
    {
        unwrapped[1..unwrapped.len() - 1].trim()
    } else {
        unwrapped
    }
    .to_string()
}

/// Best-first candidates for a polish call: the configured default agent (the
/// operator's stated preference) then the rest of the fleet in name order.
/// A polish call is not picky about which brain serves it — the walk exists
/// so a dead slug degrades to another provider instead of dropping the pass.
fn polish_candidates(
    config: &Config,
    pool: &AgentPool,
) -> Vec<(String, std::sync::Arc<dyn llm_providers::LLMProvider>)> {
    let mut wanted: Vec<String> = Vec::new();
    if let Some(default) = config.multi_agent.default_agent.as_deref() {
        let default = default.trim();
        if !default.is_empty() {
            wanted.push(default.to_string());
        }
    }
    let mut names: Vec<&String> = config.multi_agent.agents.keys().collect();
    names.sort();
    wanted.extend(names.into_iter().cloned());
    let mut candidates = Vec::new();
    for name in wanted {
        if candidates.iter().any(|(existing, _)| *existing == name) {
            continue;
        }
        if let Ok(provider) = pool.provider_for(&name) {
            candidates.push((name, provider));
        }
    }
    candidates
}

/// Rewrite dictated text through the fleet. The whole walk shares one
/// deadline: each candidate gets whatever budget remains, and the first
/// non-empty response wins.
pub async fn polish_voice_text(runtime: &OxAgentRuntime, text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::Config(
            "nothing to polish — the text was empty".to_string(),
        ));
    }
    if text.chars().count() > MAX_POLISH_INPUT_CHARS {
        return Err(Error::Config(format!(
            "dictated text exceeds the {MAX_POLISH_INPUT_CHARS}-character polish bound"
        )));
    }
    let generation = runtime.generation();
    let config = generation.config.clone();
    let candidates = polish_candidates(&config, &generation.agents);
    polish_with_candidates(candidates, text).await
}

/// The candidate walk, split from selection so the profileless-fleet branch
/// stays testable: `Config::validate` refuses an empty fleet at build time,
/// so a built runtime can only reach it when every configured profile fails
/// to resolve into a provider.
async fn polish_with_candidates(
    candidates: Vec<(String, std::sync::Arc<dyn llm_providers::LLMProvider>)>,
    text: &str,
) -> Result<String> {
    if candidates.is_empty() {
        return Err(Error::Config(
            "no provider profiles are configured — dictation polish has no model to ask"
                .to_string(),
        ));
    }
    let messages = vec![
        ChatMessage::text("system", polish_system_prompt()),
        ChatMessage::text("user", text),
    ];
    let deadline = Instant::now() + POLISH_DEADLINE;
    let mut last_error: Option<String> = None;
    for (name, provider) in &candidates {
        let budget = deadline.saturating_duration_since(Instant::now());
        if budget.is_zero() {
            break;
        }
        match tokio::time::timeout(budget, provider.chat(&messages, &[])).await {
            Ok(Ok(response)) => {
                let polished = normalize_polished(&response.content);
                if polished.is_empty() {
                    last_error = Some(format!("{name}: empty response"));
                } else {
                    return Ok(polished);
                }
            }
            Ok(Err(error)) => last_error = Some(format!("{name}: {error}")),
            Err(_) => last_error = Some(format!("{name}: timed out")),
        }
    }
    Err(Error::Gateway(format!(
        "voice polish failed on every candidate: {}",
        last_error.unwrap_or_else(|| "no candidate was tried".to_string())
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_one_fence_and_one_quote_layer() {
        assert_eq!(normalize_polished("plain text"), "plain text");
        assert_eq!(normalize_polished("  padded  "), "padded");
        assert_eq!(normalize_polished("```\nrewritten\n```"), "rewritten");
        assert_eq!(normalize_polished("```rust\nrewritten\n```"), "rewritten");
        assert_eq!(normalize_polished("\"quoted output\""), "quoted output");
        // A quote that is PART of the rewritten prompt survives — only a
        // fully-wrapped layer comes off.
        assert_eq!(normalize_polished("he said \"stay\""), "he said \"stay\"");
    }

    #[test]
    fn rejects_empty_input() {
        let error = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async {
                let (runtime, _store) = crate::test_support::test_runtime().await;
                polish_voice_text(&runtime, "   ").await
            })
            .unwrap_err();
        assert!(error.to_string().contains("empty"));
    }

    #[tokio::test]
    async fn a_fleet_with_no_profiles_is_a_config_error_not_a_panic() {
        // A built runtime always carries at least one profile —
        // `Config::validate` refuses an empty fleet at build time — so the
        // profileless branch is driven directly: it must stay a clean config
        // error, never a panic.
        let error = polish_with_candidates(Vec::new(), "add a retry")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("no provider profiles"));
    }
}
