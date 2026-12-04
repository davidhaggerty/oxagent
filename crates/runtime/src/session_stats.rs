//! Cumulative session-usage aggregation.
//!
//! The `/stats` slash command and the gateway's
//! `GET /api/v1/sessions/:id/stats` endpoint both reduce a session's persisted
//! `agent_runs` into run/token/tool totals with per-model and per-status
//! breakdowns. This module is the single source of truth for that reduction —
//! a pure DB aggregation, no LLM call — so the chat surface and the HTTP
//! surface can never drift.

use std::collections::BTreeMap;

use anyhow::Result;
use serde::Serialize;

use crate::OxAgentRuntime;

/// One model's contribution to the session totals.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ModelStats {
    /// Number of runs on this model.
    pub runs: usize,
    /// Summed prompt + completion tokens across those runs.
    pub tokens: usize,
    /// Summed prompt tokens across this model's runs.
    pub prompt_tokens: usize,
    /// Summed completion tokens across this model's runs.
    pub completion_tokens: usize,
    /// Summed provider-reported cache-hit input tokens (see
    /// [`SessionStats::cached_input_tokens`]) across this model's runs.
    pub cached_input_tokens: u64,
    /// Summed full-price (cache-miss) input tokens across this model's runs.
    pub cache_miss_tokens: u64,
    /// Summed provider-reported cache-write input tokens across this
    /// model's runs — the bill the hit rate alone hides (C3).
    pub cache_write_tokens: u64,
    /// LLM calls for this model whose usage carried a provider-reported
    /// cache breakdown — the per-model coverage signal that keeps "the
    /// provider doesn't report breakdowns" distinct from a measured 0%.
    pub cache_breakdown_calls: u64,
}

/// Cumulative usage over a session's persisted agent runs.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SessionStats {
    pub runs: usize,
    pub prompt_tokens: usize,
    pub completion_tokens: usize,
    pub total_tokens: usize,
    pub tool_calls: usize,
    /// Sum of provider-reported cached-prefix (cache-hit) input tokens across
    /// the session's runs — automatic prefix caching (DeepSeek's
    /// `prompt_cache_hit_tokens`, OpenRouter/GLM's nested `cached_tokens`).
    pub cached_input_tokens: u64,
    /// Sum of provider-reported cache-write tokens across the session's runs.
    pub cache_write_tokens: u64,
    /// Sum of provider-reported full-price (cache-miss) input tokens across
    /// the session's runs — accumulated only from calls where the provider
    /// reported a breakdown, so it never estimates.
    pub cache_miss_tokens: u64,
    /// Number of LLM calls (across all runs) whose usage carried any
    /// provider-reported cache breakdown. The coverage signal: a rate is
    /// only meaningful when this is > 0, which keeps "provider doesn't
    /// report breakdowns" distinguishable from a measured 0%.
    pub cache_breakdown_calls: u64,
    /// Cache-hit rate = cached ÷ total prompt tokens, in basis points
    /// (0–10000, so 9870 ≈ 98.7%). `Some` only when at least one call
    /// reported a breakdown — a provider that honestly reports zero cached
    /// tokens is a measured 0% (worth alarming over), while zero coverage
    /// stays `None` so the consumer renders "n/a" rather than 0%. `None` too
    /// when the cached total exceeds the prompt total (the subset relation a
    /// cache hit obeys), which means some run's stored columns come from
    /// different call sets: "n/a" says so instead of clamping to 100%.
    pub cache_hit_rate_bps: Option<u16>,
    /// Tool results persisted for this session (one per tool-call result
    /// message). The denominator of the success rate.
    pub tool_results: usize,
    /// Tool results where any `tool_results` entry carries a non-null
    /// `error` — the structured sibling of the transcript's error line.
    pub tool_errors: usize,
    /// Tool success rate = error-free results ÷ all results, in basis
    /// points. `None` when the session has no tool results yet, so the
    /// consumer renders "n/a" rather than a vacuous 100%.
    pub tool_success_rate_bps: Option<u16>,
    /// Sustained decode throughput over this session's measured steps:
    /// Σ completion tokens ÷ Σ measured decode window (first → last output
    /// chunk of each streamed call). `None` when no step carried a measured
    /// window — every response arrived whole, or the rows predate the timing
    /// columns — so the surface renders "n/a" rather than a rate computed
    /// from nothing. Numerator and denominator come from the measured cohort
    /// alone, so a partially measured session's figure describes the part it
    /// covers; `decode_steps` / `steps` disclose how much that is.
    pub decode_tokens_per_second: Option<f64>,
    /// Steps whose measured window fed the rate above.
    pub decode_steps: usize,
    /// Every per-iteration step row in the session — the coverage
    /// denominator the rate is disclosed against.
    pub steps: usize,
    /// Steps that measured a decode window but whose usage was never counted.
    /// They are the reason a session has no rate at all when it does, and the
    /// surface names them instead of claiming no window was measured.
    pub usage_less_steps: usize,
    /// Model name → that model's run count + token total.
    pub by_model: BTreeMap<String, ModelStats>,
    /// Terminal/intermediate status → run count.
    pub by_status: BTreeMap<String, usize>,
    /// Consults this session has had (Big-Brain child runs) — the operator's
    /// bill for reach-ups, beyond the per-turn budget the model sees.
    pub consults: usize,
    /// Summed prompt tokens across the session's consults.
    pub consult_prompt_tokens: usize,
    /// Summed completion tokens across the session's consults.
    pub consult_completion_tokens: usize,
    /// Summed total tokens across the session's consults.
    pub consult_total_tokens: usize,
}

/// The decode-throughput cohort a surface reports: the rate itself, the
/// cohort it covers, the whole session's steps, and the steps that measured
/// a window but whose usage was never counted.
///
/// The four travel together because they answer one question — *what does
/// this number cover?* — and a rate read apart from its cohort is a rate
/// with no meaning.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DecodeThroughput {
    /// The rate itself; `None` when no step joined the cohort.
    pub rate: Option<f64>,
    /// The steps the rate covers: a positive decode window whose usage was
    /// actually counted.
    pub decode_steps: usize,
    /// Every step behind the figure (the coverage denominator).
    pub steps: usize,
    /// Steps that measured a window but whose usage was never counted. Their
    /// absence is a different one from "no window was measured", and the
    /// surface names which it is reporting.
    pub usage_less_steps: usize,
}

/// The one-line decode-throughput read every surface prints: the `/stats`
/// slash command, the CLI's `sessions stats`, and (through the same numbers)
/// the desktop's session surfaces. One definition, so the surfaces cannot
/// word the same number differently — a second copy of the sentence is a
/// drift waiting to happen, because a change to the wording (a new "n/a"
/// reason, a different coverage clause) would move one surface and not the
/// others.
///
/// A session with no rate says WHICH absence it is reporting: no step
/// measured a window, or the steps that did never had their usage counted.
pub fn decode_throughput_text(cohort: DecodeThroughput) -> String {
    let Some(rate) = cohort.rate else {
        return if cohort.usage_less_steps > 0 {
            "n/a (provider reported no usage)".to_string()
        } else {
            "n/a (no streamed step measured a decode window)".to_string()
        };
    };
    let text = format_decode_rate(rate);
    if cohort.decode_steps < cohort.steps {
        return format!(
            "{text} ({} of {} steps measured)",
            cohort.decode_steps, cohort.steps
        );
    }
    text
}

/// The shared decode-rate policy: whole tok/s at 10 and above, one decimal
/// below it — "111 tok/s", "2.4 tok/s". A rate is a measurement, and a
/// measurement's rendered precision is not the measurement's precision:
/// "50.0 tok/s" claims a tenth of a tok/s that a whole-number rate never
/// had, and a sub-1 rate rounded up to a whole number reads as a different
/// speed (0.4 tok/s is not 1 tok/s).
///
/// The desktop's `formatDecodeRate` is the same rule, and both sides' tests
/// pin the same expected strings, so the surfaces cannot drift apart.
fn format_decode_rate(rate: f64) -> String {
    if rate >= 10.0 {
        format!("{} tok/s", rate.round())
    } else {
        format!("{rate:.1} tok/s")
    }
}

/// Aggregate a session's persisted `agent_runs` into cumulative usage. Pure DB
/// read (no LLM call). Returns `None` when the session has no runs yet, so the
/// caller can render an "empty" surface rather than a zeroed report. The sums
/// run SQL-side (`GROUP BY model` / `GROUP BY status` + scalar consult sums,
/// F-DP-33) so per-poll work is bounded by group count, not by the session's
/// run count.
pub async fn session_stats(
    runtime: &OxAgentRuntime,
    session_id: &str,
) -> Result<Option<SessionStats>> {
    let by_model_rows = runtime
        .store()
        .session_run_usage_by_model(&session_id.to_string())
        .await?;
    if by_model_rows.is_empty() {
        return Ok(None);
    }
    let mut prompt = 0usize;
    let mut completion = 0usize;
    let mut tool_calls = 0usize;
    let mut cached_input = 0u64;
    let mut cache_write = 0u64;
    let mut cache_miss = 0u64;
    let mut cache_breakdown_calls = 0u64;
    let mut runs = 0usize;
    let mut by_model: BTreeMap<String, ModelStats> = BTreeMap::new();
    for row in &by_model_rows {
        prompt += row.prompt_tokens as usize;
        completion += row.completion_tokens as usize;
        tool_calls += row.tool_calls as usize;
        cached_input = cached_input.saturating_add(row.cached_input_tokens as u64);
        cache_write = cache_write.saturating_add(row.cache_write_tokens as u64);
        cache_miss = cache_miss.saturating_add(row.cache_miss_tokens as u64);
        cache_breakdown_calls =
            cache_breakdown_calls.saturating_add(row.cache_breakdown_calls as u64);
        runs += row.runs as usize;
        by_model.insert(
            row.model.clone(),
            ModelStats {
                runs: row.runs as usize,
                tokens: row.total_tokens as usize,
                prompt_tokens: row.prompt_tokens as usize,
                completion_tokens: row.completion_tokens as usize,
                cached_input_tokens: row.cached_input_tokens as u64,
                cache_miss_tokens: row.cache_miss_tokens as u64,
                cache_write_tokens: row.cache_write_tokens as u64,
                cache_breakdown_calls: row.cache_breakdown_calls as u64,
            },
        );
    }
    let total_prompt = prompt as u64;
    // Coverage-gated, one definition with the usage-stats rollup
    // (`shared::api::cache_hit_rate_bps`): a session whose provider never
    // reports a breakdown renders "n/a", a provider reporting zeros renders an
    // honest 0%, and a session whose cached total does not fit inside its
    // prompt total — the two columns summing different call sets on some run —
    // renders "n/a" rather than a clamped 100%.
    let cache_hit_rate_bps =
        shared::api::cache_hit_rate_bps(cached_input, total_prompt, cache_breakdown_calls);
    // Tool success rate: the operator's "is it actually succeeding" read,
    // measured from the structured per-result errors instead of vibes.
    let (tool_results, tool_errors) = runtime
        .store()
        .tool_success_stats(&session_id.to_string())
        .await
        .unwrap_or((0, 0));
    let tool_success_rate_bps = (tool_results > 0)
        .then(|| (((tool_results - tool_errors) * 10_000) / tool_results).max(0) as u16);
    // Decode throughput over the session's measured steps. Coverage-gated the
    // same way the rates above are: a session whose every response arrived
    // whole (or whose step rows predate the timing columns) has no measured
    // window and renders "n/a", while a session that measured part of itself
    // gets the rate for that part with the counts saying so. A zero-length
    // window never joins the cohort, so it cannot drag an honest rate down —
    // and neither does a step whose usage was never counted: a zero numerator
    // over a real window is a fabricated speed, not a slow one.
    let decode = runtime
        .store()
        .session_decode_totals(&session_id.to_string())
        .await?;
    let decode_steps = decode.decode_steps.max(0) as u64;
    let decode_tokens_per_second = shared::api::decode_tokens_per_second(
        decode.decode_tokens.max(0) as u64,
        decode.decode_ms.max(0) as u64,
        decode_steps,
    );
    // The steps that measured a window but whose usage was never counted:
    // the absence the surface names when there is no rate at all.
    let usage_less_steps = decode.usage_less_steps.max(0) as usize;
    // The consult bill: Big-Brain child runs linked back through
    // sessions.parent_session_id (the same projection the /consult surfaces
    // read). Row-only — counts and tokens are all the operator needs here.
    let (consults, consult_prompt, consult_completion) = runtime
        .store()
        .session_consult_token_sums(&session_id.to_string())
        .await?;
    let by_status: BTreeMap<String, usize> = runtime
        .store()
        .session_run_counts_by_status(&session_id.to_string())
        .await?
        .into_iter()
        .map(|(status, count)| (status, count as usize))
        .collect();
    let (consult_prompt, consult_completion) =
        (consult_prompt as usize, consult_completion as usize);
    Ok(Some(SessionStats {
        runs,
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: prompt + completion,
        tool_calls,
        cached_input_tokens: cached_input,
        cache_write_tokens: cache_write,
        cache_miss_tokens: cache_miss,
        cache_breakdown_calls,
        cache_hit_rate_bps,
        tool_results: tool_results.max(0) as usize,
        tool_errors: tool_errors.max(0) as usize,
        tool_success_rate_bps,
        decode_tokens_per_second,
        decode_steps: decode.decode_steps.max(0) as usize,
        steps: decode.steps.max(0) as usize,
        usage_less_steps,
        by_model,
        by_status,
        consults: consults as usize,
        consult_prompt_tokens: consult_prompt,
        consult_completion_tokens: consult_completion,
        consult_total_tokens: consult_prompt + consult_completion,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    use crate::test_support::test_runtime;

    /// Parameters for [`seed_run`] — bundled to stay under clippy's argument
    /// cap.
    #[derive(Clone, Copy)]
    struct SeedRun<'a> {
        run_id: &'a str,
        model: &'a str,
        status: &'a str,
        prompt: usize,
        completion: usize,
        tools: usize,
        cached: u64,
        cache_write: u64,
    }

    async fn seed_run(store: &memory::Store, session_id: &str, run: SeedRun<'_>) {
        store
            .record_agent_run(memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: run.run_id.to_string(),
                session_id: session_id.to_string(),
                channel: "chat".to_string(),
                user_id: None,
                model: run.model.to_string(),
                thread_id: session_id.to_string(),
                route_mode: None,
                requested_agent: None,
                selected_agent: None,
                status: run.status.to_string(),
                started_at: Utc::now(),
                finished_at: Some(Utc::now()),
                final_response: Some("ok".to_string()),
                final_reasoning: None,
                error: None,
                total_tool_calls: run.tools,
                steps: Vec::new(),
                events: Vec::new(),
                command_approvals: Vec::new(),
                prompt_tokens: run.prompt,
                completion_tokens: run.completion,
                total_tokens: run.prompt + run.completion,
                reported_reasoning_tokens: 0,
                reasoning_tokens_complete: true,
                estimated_reasoning_tokens: 0,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                provider_retry_count: None,
                provider_attempts_complete: true,
                cached_input_tokens: run.cached,
                cache_write_tokens: run.cache_write,
                // Derived seed coverage: a seeded run with cache data counts
                // as one reporting call; miss backfills as prompt − cached —
                // the same shape real rows carry.
                cache_miss_tokens: if run.cached > 0 || run.cache_write > 0 {
                    (run.prompt as u64).saturating_sub(run.cached)
                } else {
                    0
                },
                cache_breakdown_calls: (run.cached > 0 || run.cache_write > 0) as u64,

                prompt_section_sizes: Vec::new(),
                tool_surface_bytes: None,
            })
            .await
            .unwrap();
    }

    /// A per-iteration step row whose only interesting fields are the decode
    /// window and the completion tokens measured against it; `decode_ms: None`
    /// models a whole-turn response (tokens, but no observable chunk
    /// boundaries) — the case the rate must exclude.
    fn streamed_step(
        iteration: usize,
        completion: usize,
        decode_ms: Option<u64>,
    ) -> memory::AgentRunStepRecord {
        memory::AgentRunStepRecord {
            iteration,
            llm_content: "answer".to_string(),
            llm_reasoning: None,
            finish_reason: Some("stop".to_string()),
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
            prompt_tokens: 100,
            completion_tokens: completion,
            total_tokens: 100 + completion,
            reasoning_tokens: None,
            reasoning_tokens_estimate: None,
            usage_source: "provider_reported".to_string(),
            provider_attempts: None,
            stream_open_ms: decode_ms.map(|_| 30),
            first_token_ms: decode_ms.map(|_| 250),
            stream_decode_ms: decode_ms,
            reasoning_decode_ms: None,
            content_decode_ms: None,
        }
    }

    /// A streamed call whose provider never sent the terminal usage chunk:
    /// a real window, a zero token count, and `unknown` provenance. Its
    /// window must not join a rate's denominator — a zero numerator over a
    /// real window is a fabricated speed, not a slow one.
    fn streamed_step_without_usage(
        iteration: usize,
        completion: usize,
        decode_ms: Option<u64>,
    ) -> memory::AgentRunStepRecord {
        let mut step = streamed_step(iteration, completion, decode_ms);
        step.usage_source = "unknown".to_string();
        step
    }

    /// Record one completed run carrying `steps` — the decode rate's only
    /// inputs are those step rows, so the run-level totals stay minimal.
    async fn seed_run_with_steps(
        store: &memory::Store,
        session_id: &str,
        run_id: &str,
        steps: Vec<memory::AgentRunStepRecord>,
    ) {
        let completion: usize = steps.iter().map(|step| step.completion_tokens).sum();
        store
            .record_agent_run(memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: run_id.to_string(),
                session_id: session_id.to_string(),
                channel: "chat".to_string(),
                user_id: None,
                model: "model-a".to_string(),
                thread_id: session_id.to_string(),
                route_mode: None,
                requested_agent: None,
                selected_agent: None,
                status: "completed".to_string(),
                started_at: Utc::now(),
                finished_at: Some(Utc::now()),
                final_response: Some("ok".to_string()),
                final_reasoning: None,
                error: None,
                total_tool_calls: 0,
                steps,
                events: Vec::new(),
                command_approvals: Vec::new(),
                prompt_tokens: 100,
                completion_tokens: completion,
                total_tokens: 100 + completion,
                reported_reasoning_tokens: 0,
                reasoning_tokens_complete: true,
                estimated_reasoning_tokens: 0,
                usage_source: "provider_reported".to_string(),
                provider_attempts: None,
                provider_retry_count: None,
                provider_attempts_complete: true,
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 0,
                cache_breakdown_calls: 0,

                prompt_section_sizes: Vec::new(),
                tool_surface_bytes: None,
            })
            .await
            .unwrap();
    }

    /// The session rate is measured over the steps that carried a window, and
    /// the coverage counts say how much of the session that is — a whole-turn
    /// call beside a streamed one must not dilute the rate it did not measure.
    #[tokio::test]
    async fn decode_throughput_covers_only_measured_steps() {
        let (runtime, store) = test_runtime().await;
        let session_id = "rate-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        // 1200 completion tokens over 24s of measured decode → 50 tok/s. The
        // second step is a whole-turn response: its 400 tokens joined the run
        // total without a window, and join no rate.
        seed_run_with_steps(
            &store,
            &session_id,
            "r-rate",
            vec![
                streamed_step(0, 1_200, Some(24_000)),
                streamed_step(1, 400, None),
            ],
        )
        .await;
        let stats = session_stats(&runtime, &session_id).await.unwrap().unwrap();
        assert_eq!(stats.decode_tokens_per_second, Some(50.0));
        assert_eq!(stats.decode_steps, 1);
        assert_eq!(stats.steps, 2);
    }

    /// A session that measured nothing reports no rate at all — not 0 tok/s,
    /// which would claim a speed for a response nobody timed.
    #[tokio::test]
    async fn decode_throughput_is_absent_without_a_measured_window() {
        let (runtime, store) = test_runtime().await;
        let session_id = "unmeasured-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        seed_run_with_steps(
            &store,
            &session_id,
            "r-unmeasured",
            vec![streamed_step(0, 900, None)],
        )
        .await;
        let stats = session_stats(&runtime, &session_id).await.unwrap().unwrap();
        assert_eq!(stats.decode_tokens_per_second, None);
        assert_eq!(stats.decode_steps, 0);
        assert_eq!(stats.steps, 1);
    }

    /// The printed `/stats` line carries the rate with its coverage, and says
    /// so plainly when nothing was measured.
    #[tokio::test]
    async fn decode_throughput_text_discloses_coverage() {
        let (runtime, store) = test_runtime().await;
        let session_id = "printed-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        seed_run_with_steps(
            &store,
            &session_id,
            "r-printed",
            vec![
                streamed_step(0, 1_200, Some(24_000)),
                streamed_step(1, 400, None),
            ],
        )
        .await;
        let stats = session_stats(&runtime, &session_id).await.unwrap().unwrap();
        assert_eq!(
            decode_throughput_text(DecodeThroughput {
                rate: stats.decode_tokens_per_second,
                decode_steps: stats.decode_steps,
                steps: stats.steps,
                usage_less_steps: stats.usage_less_steps,
            }),
            "50 tok/s (1 of 2 steps measured)"
        );

        let unmeasured_id = "printed-unmeasured".to_string();
        store
            .create_session(unmeasured_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        seed_run_with_steps(
            &store,
            &unmeasured_id,
            "r-printed-unmeasured",
            vec![streamed_step(0, 900, None)],
        )
        .await;
        let unmeasured = session_stats(&runtime, &unmeasured_id)
            .await
            .unwrap()
            .unwrap();
        let unmeasured_line = decode_throughput_text(DecodeThroughput {
            rate: unmeasured.decode_tokens_per_second,
            decode_steps: unmeasured.decode_steps,
            steps: unmeasured.steps,
            usage_less_steps: unmeasured.usage_less_steps,
        });
        assert!(unmeasured_line.starts_with("n/a"), "{unmeasured_line}");
    }

    /// The shared rate policy, pinned to the SAME expected strings the
    /// desktop's `formatDecodeRate` test pins — so the terminal and the app
    /// cannot drift apart on how a rate reads.
    #[test]
    fn the_rate_policy_reads_the_same_on_both_sides() {
        let rate = |rate| DecodeThroughput {
            rate: Some(rate),
            decode_steps: 1,
            steps: 1,
            usage_less_steps: 0,
        };
        assert_eq!(decode_throughput_text(rate(111.42)), "111 tok/s");
        assert_eq!(decode_throughput_text(rate(9.6)), "9.6 tok/s");
        assert_eq!(decode_throughput_text(rate(2.44)), "2.4 tok/s");
        // A sub-1 rate reads as itself: the floor this replaces read 0.4
        // tok/s as "1 tok/s" — a different speed, stated as a fact.
        assert_eq!(decode_throughput_text(rate(0.4)), "0.4 tok/s");
    }

    /// A session whose steps measured a window but whose usage was never
    /// counted has no rate — and the absence names ITSELF: the windows were
    /// measured, the provider just never reported the tokens.
    #[tokio::test]
    async fn a_session_whose_provider_reported_no_usage_says_so() {
        let (runtime, store) = test_runtime().await;
        let session_id = "usage-less-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        // A streamed call whose provider never sent the terminal usage chunk:
        // a real window, and a zero token count.
        seed_run_with_steps(
            &store,
            &session_id,
            "r-usage-less",
            vec![streamed_step_without_usage(0, 0, Some(5_000))],
        )
        .await;
        let stats = session_stats(&runtime, &session_id).await.unwrap().unwrap();
        assert_eq!(stats.decode_tokens_per_second, None);
        assert_eq!(stats.decode_steps, 0);
        assert_eq!(stats.usage_less_steps, 1);
        assert_eq!(
            decode_throughput_text(DecodeThroughput {
                rate: stats.decode_tokens_per_second,
                decode_steps: stats.decode_steps,
                steps: stats.steps,
                usage_less_steps: stats.usage_less_steps,
            }),
            "n/a (provider reported no usage)"
        );
    }

    #[tokio::test]
    async fn returns_none_when_the_session_has_no_runs() {
        let (runtime, _) = test_runtime().await;
        let stats = session_stats(&runtime, "empty-session").await.unwrap();
        assert!(stats.is_none());
    }

    /// The consult bill aggregates the Big-Brain child runs (channel
    /// `consult`, parent-linked) — the operator's reach-up spend.
    #[tokio::test]
    async fn consult_line_aggregates_child_consult_runs() {
        let (runtime, store) = test_runtime().await;
        let parent = "stats-parent".to_string();
        let child = "stats-consult-child".to_string();
        store
            .create_session(parent.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        let mut meta = shared::types::SessionMetadata::new();
        meta.channel = Some("consult".to_string());
        meta.parent_session_id = Some(parent.clone());
        store.create_session(child.clone(), meta).await.unwrap();
        let now = chrono::Utc::now();
        store
            .record_agent_run(memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: "parent-run".to_string(),
                session_id: parent.clone(),
                channel: "chat".to_string(),
                user_id: None,
                model: "small".to_string(),
                thread_id: parent.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: Some("small".to_string()),
                status: "completed".to_string(),
                started_at: now,
                finished_at: Some(now),
                final_response: None,
                final_reasoning: None,
                error: None,
                total_tool_calls: 0,
                steps: Vec::new(),
                events: Vec::new(),
                command_approvals: Vec::new(),
                prompt_tokens: 100,
                completion_tokens: 40,
                total_tokens: 140,
                reported_reasoning_tokens: 0,
                reasoning_tokens_complete: false,
                estimated_reasoning_tokens: 0,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                provider_retry_count: None,
                provider_attempts_complete: false,
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 0,
                cache_breakdown_calls: 0,

                prompt_section_sizes: Vec::new(),
                tool_surface_bytes: None,
            })
            .await
            .unwrap();
        store
            .record_agent_run(memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: "consult-run".to_string(),
                session_id: child,
                channel: "consult".to_string(),
                user_id: None,
                model: "big".to_string(),
                thread_id: parent.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: Some("big".to_string()),
                status: "completed".to_string(),
                started_at: now,
                finished_at: Some(now),
                final_response: Some("use jittered backoff".to_string()),
                final_reasoning: None,
                error: None,
                total_tool_calls: 0,
                steps: Vec::new(),
                events: Vec::new(),
                command_approvals: Vec::new(),
                prompt_tokens: 300,
                completion_tokens: 120,
                total_tokens: 420,
                reported_reasoning_tokens: 0,
                reasoning_tokens_complete: false,
                estimated_reasoning_tokens: 0,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                provider_retry_count: None,
                provider_attempts_complete: false,
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 0,
                cache_breakdown_calls: 0,

                prompt_section_sizes: Vec::new(),
                tool_surface_bytes: None,
            })
            .await
            .unwrap();

        let stats = session_stats(&runtime, &parent).await.unwrap().unwrap();
        assert_eq!(stats.consults, 1);
        assert_eq!(stats.consult_prompt_tokens, 300);
        assert_eq!(stats.consult_completion_tokens, 120);
        assert_eq!(stats.consult_total_tokens, 420);
        // The parent's own run stays out of the consult bill.
        assert_eq!(stats.runs, 1);
        assert_eq!(stats.total_tokens, 140);
    }

    #[tokio::test]
    async fn aggregates_token_tool_model_and_status_totals() {
        let (runtime, store) = test_runtime().await;
        let session_id = "stats-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        seed_run(
            &store,
            &session_id,
            SeedRun {
                run_id: "r1",
                model: "model-a",
                status: "completed",
                prompt: 1000,
                completion: 200,
                tools: 3,
                cached: 800,
                cache_write: 1200,
            },
        )
        .await;
        seed_run(
            &store,
            &session_id,
            SeedRun {
                run_id: "r2",
                model: "model-b",
                status: "failed",
                prompt: 5000,
                completion: 800,
                tools: 7,
                cached: 5000,
                cache_write: 0,
            },
        )
        .await;

        let stats = session_stats(&runtime, &session_id)
            .await
            .unwrap()
            .expect("two seeded runs");
        assert_eq!(stats.runs, 2);
        assert_eq!(stats.prompt_tokens, 6000);
        assert_eq!(stats.completion_tokens, 1000);
        assert_eq!(stats.total_tokens, 7000);
        assert_eq!(stats.tool_calls, 10);
        // Cache accounting: 800 + 5000 hit tokens of 6000 total → ~9667 bps.
        assert_eq!(stats.cached_input_tokens, 5800);
        assert_eq!(stats.cache_write_tokens, 1200);
        assert_eq!(stats.cache_hit_rate_bps, Some(9666));
        // Coverage + miss: both seeded runs reported a breakdown; miss
        // backfills as prompt − cached (r1: 1000 − 800, r2: 0).
        assert_eq!(stats.cache_breakdown_calls, 2);
        assert_eq!(stats.cache_miss_tokens, 200);
        // Per-model splits (§18's Context-float lens): the aggregation keys
        // prompt/completion/cached/miss beside the run+token totals, so two
        // models with neck-and-neck totals cannot flatten cache economics
        // away. r1: 1000/200 split, 800 cached / 200 miss; r2: 5000/800,
        // 5000 cached / 0 miss.
        assert_eq!(
            stats.by_model.get("model-a"),
            Some(&ModelStats {
                runs: 1,
                tokens: 1200,
                prompt_tokens: 1000,
                completion_tokens: 200,
                cached_input_tokens: 800,
                cache_miss_tokens: 200,
                cache_write_tokens: 1200,
                cache_breakdown_calls: 1,
            })
        );
        assert_eq!(
            stats.by_model.get("model-b"),
            Some(&ModelStats {
                runs: 1,
                tokens: 5800,
                prompt_tokens: 5000,
                completion_tokens: 800,
                cached_input_tokens: 5000,
                cache_miss_tokens: 0,
                cache_write_tokens: 0,
                cache_breakdown_calls: 1,
            })
        );
        assert_eq!(stats.by_status.get("completed"), Some(&1));
        assert_eq!(stats.by_status.get("failed"), Some(&1));
    }

    #[tokio::test]
    async fn tool_success_rate_counts_structured_errors() {
        let (runtime, store) = test_runtime().await;
        let session_id = "stats-tool-success".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        seed_run(
            &store,
            &session_id,
            SeedRun {
                run_id: "r-tools",
                model: "model-a",
                status: "completed",
                prompt: 100,
                completion: 10,
                tools: 3,
                cached: 0,
                cache_write: 0,
            },
        )
        .await;
        // Three persisted tool results: two clean, one with a structured
        // error — 2/3 success ≈ 6667 bps.
        let mut errored = shared::types::Message::tool("boom", "process_exec");
        errored.tool_results = Some(vec![shared::types::ToolResult {
            tool_name: "process_exec".to_string(),
            output: String::new(),
            error: Some("exit code 1".to_string()),
            data: None,
        }]);
        for message in [
            shared::types::Message::tool("ok one", "read"),
            shared::types::Message::tool("ok two", "workspace"),
            errored,
        ] {
            store.append_message(&session_id, message).await;
        }

        let stats = session_stats(&runtime, &session_id)
            .await
            .unwrap()
            .expect("seeded run");
        assert_eq!(stats.tool_results, 3);
        assert_eq!(stats.tool_errors, 1);
        assert_eq!(stats.tool_success_rate_bps, Some(6666));

        // A session with NO tool results renders n/a, not a vacuous 100%.
        let bare = "stats-no-tools".to_string();
        store
            .create_session(bare.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        seed_run(
            &store,
            &bare,
            SeedRun {
                run_id: "r-bare",
                model: "model-a",
                status: "completed",
                prompt: 10,
                completion: 1,
                tools: 0,
                cached: 0,
                cache_write: 0,
            },
        )
        .await;
        let stats = session_stats(&runtime, &bare).await.unwrap().unwrap();
        assert_eq!(stats.tool_results, 0);
        assert_eq!(stats.tool_success_rate_bps, None);
    }

    #[tokio::test]
    async fn coverage_gates_the_rate_unreported_is_not_zero_percent() {
        let (runtime, store) = test_runtime().await;
        let session_id = "stats-coverage".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        // One run whose provider honestly reports zero cached tokens on a
        // breakdown-carrying call — a measured 0%, worth alarming over, not
        // the "unreported" case the old `cached > 0` gate conflated it with.
        store
            .record_agent_run(memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: "r-measured-zero-direct".to_string(),
                session_id: session_id.clone(),
                channel: "chat".to_string(),
                user_id: None,
                model: "model-a".to_string(),
                thread_id: session_id.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: None,
                status: "completed".to_string(),
                started_at: chrono::Utc::now(),
                finished_at: Some(chrono::Utc::now()),
                final_response: None,
                final_reasoning: None,
                error: None,
                total_tool_calls: 0,
                steps: Vec::new(),
                events: Vec::new(),
                command_approvals: Vec::new(),
                prompt_tokens: 900,
                completion_tokens: 100,
                total_tokens: 1000,
                reported_reasoning_tokens: 0,
                reasoning_tokens_complete: false,
                estimated_reasoning_tokens: 0,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                provider_retry_count: None,
                provider_attempts_complete: false,
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 900,
                cache_breakdown_calls: 1,

                prompt_section_sizes: Vec::new(),
                tool_surface_bytes: None,
            })
            .await
            .unwrap();

        // Measured zero: coverage > 0 with no hits → an honest Some(0).
        let stats = session_stats(&runtime, &session_id)
            .await
            .unwrap()
            .expect("seeded runs");
        assert_eq!(stats.cache_breakdown_calls, 1);
        assert_eq!(stats.cache_hit_rate_bps, Some(0));
        assert_eq!(stats.cache_miss_tokens, 900);
    }
}
