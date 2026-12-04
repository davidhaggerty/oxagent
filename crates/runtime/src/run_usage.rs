//! Durable per-run cost lines.
//!
//! The transcript's run-cost line (tokens, cache hit, tok/s, provider latency,
//! spend) is accumulated live from the loop's `usage_captured` activities —
//! an in-memory accumulator that dies with the stream, so the line vanished
//! the moment a run ended, a thread was switched, or the window reloaded.
//!
//! This module reduces the same figures from the run row and the run's
//! per-call usage frames, so the line outlives the run. It ships the desktop
//! the SAME field names its live accumulator produces, which is what lets one
//! builder render both surfaces: a durable line and a live line for the same
//! run cannot disagree, because they are the same shape rendered by the same
//! function.
//!
//! The call COUNT rides the run's usage captures — the same frames the live
//! accumulator counted while the run streamed. The step rows are a different
//! set: a reconciliation turn reports usage without writing a step, and a
//! failed or cancelled run writes few or no steps, so a count taken from
//! them moves under the operator's eyes when the run ends.
//!
//! The RATES ride the same frames, and for the same reason: a line reduced
//! from the step rows reported a different speed than the live line it
//! replaced (measured: 284 of 1,115 runs with a measured call), because a
//! run that failed mid-flight wrote few or no step rows. The frames are the
//! per-call ground truth — one per provider call, carrying that call's
//! windows and tokens — so the durable line names the same cohort the live
//! one measured, and the coverage clause it prints cannot change when the
//! run ends.
//!
//! The TOTALS ride the same frames, for the same reason. The run row holds
//! only the LAST execution of a run that was executed more than once (its
//! step rows are keyed by iteration, so a re-execution overwrites them), so
//! totals read from the row bill a different set of calls than the line
//! counts — and a run whose last execution never reported usage reads as 0
//! tokens (measured: 98 of 2,172 runs disagreed with their frames, 19 of
//! them with a row total of zero). A run with no frames at all keeps the
//! row's totals: it is the only record that run has.

use std::collections::HashMap;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::OxAgentRuntime;
use memory::{AgentRunRecord, AgentUsageCaptureFrame, Store, Timestamp};

/// One run's durable cost line. camelCase on the wire: it feeds the desktop's
/// live accumulator shape verbatim (see the module doc).
///
/// Cost is deliberately absent. A run's spend is resolved at the emit site
/// from `[cost]` config and is not persisted, so pricing it again here would
/// be a second definition of the same number — one that could disagree with
/// the line the operator watched accumulate. An absent `costUsd` renders no
/// spend on the persisted line rather than a different figure.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunUsageLine {
    /// Provider-reported prompt tokens, summed over the run's usage frames —
    /// the same calls the count and the rates cover.
    pub prompt: u64,
    /// Provider-reported completion tokens, over the same calls.
    pub completion: u64,
    /// Provider-reported total tokens, over the same calls.
    pub total: u64,
    /// Provider-reported cache-hit input tokens.
    pub cached: u64,
    /// Provider-reported cache-write input tokens (hover breakdown only).
    pub writes: u64,
    /// Provider-reported reasoning tokens for the run.
    pub reasoning: u64,
    /// Provider attempts beyond the first, summed over the run's calls. Only
    /// surfaced when nonzero, so an unreported ladder reads like one that
    /// never retried.
    pub retries: u64,
    /// Model calls behind the line — one per usage capture, the same frames
    /// the live accumulator counted.
    pub calls: u64,
    /// Summed phase windows over the calls that carried one. `decode_ms` is
    /// the blended tok/s denominator; the reasoning/content windows split it.
    pub decode_ms: u64,
    pub reasoning_ms: u64,
    pub content_ms: u64,
    /// Completion tokens of the calls that carried a decode window — the
    /// blended tok/s numerator.
    ///
    /// The cohort rule: a rate's numerator holds exactly the tokens of the
    /// calls whose windows form its denominator. A call that was never
    /// timed contributes no time, so its tokens may not contribute to the
    /// speed it was never measured against.
    pub decode_tokens: u64,
    /// The calls that joined the blended rate's cohort — those that carried
    /// a decode window AND a counted usage. The line prints it beside the
    /// rate when it covers only part of the run's calls, so a speed measured
    /// over three of forty calls never reads as the run's whole speed.
    pub decode_calls: u64,
    /// Reasoning tokens of the calls that carried a reasoning-phase window.
    pub phase_reasoning_tokens: u64,
    /// Content tokens (completion − reasoning) of the calls that carried a
    /// content-phase window.
    pub phase_content_tokens: u64,
    /// The run's EARLIEST measured first-token wait — the wait the operator
    /// actually sat through before the first output arrived.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_token_ms: Option<u64>,
    /// Provider-latency cohort: calls that measured BOTH the connect window
    /// and the first-token window. A call missing either window is excluded
    /// whole, because padding it with a zero would understate the wait.
    pub latency_sum_ms: u64,
    pub connect_sum_ms: u64,
    pub first_token_sum_ms: u64,
    pub latency_calls: u64,
}

/// One run's line plus the transcript row it hangs under.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunUsageEntry {
    pub run_id: String,
    /// The assistant row holding this run's answer (`agent_runs.final_message_id`).
    /// Absent for a run that produced no answer text — cancelled, errored,
    /// tool-only — and for rows written before the column existed. The
    /// transcript renders no line for those rather than hanging one on
    /// whichever turn happens to be nearby.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<i64>,
    pub usage: RunUsageLine,
}

/// Reduce one durable cost line per run, in the order given.
///
/// One grouped usage-frame read covers every run; a run with no frames still
/// renders its token totals and cache line (the run row carries those), it
/// just has no rate — absence, never a fabricated speed.
pub async fn session_run_usage(
    runtime: &OxAgentRuntime,
    runs: &[AgentRunRecord],
) -> Result<Vec<RunUsageEntry>> {
    if runs.is_empty() {
        return Ok(Vec::new());
    }
    let run_ids: Vec<String> = runs.iter().map(|run| run.run_id.clone()).collect();
    // The run's usage captures — the frames the live accumulator counted
    // while the run streamed. The step rows are a different set (a
    // reconciliation turn reports usage without writing a step; a failed run
    // writes few or none), so a line reduced from them is not the line the
    // operator watched.
    let frames: HashMap<String, Vec<AgentUsageCaptureFrame>> = runtime
        .store()
        .agent_usage_capture_frames_for_runs(run_ids)
        .await?;
    Ok(runs
        .iter()
        .map(|run| RunUsageEntry {
            run_id: run.run_id.clone(),
            message_id: run.final_message_id,
            usage: reduce_run(run, frames.get(&run.run_id)),
        })
        .collect())
}

/// Fold one run's row and usage frames into its cost line. Mirrors the live
/// accumulator's arithmetic turn for turn: each phase window sums
/// independently, the run's first token is the EARLIEST call's, and the
/// latency cohort takes only fully-measured calls.
fn reduce_run(run: &AgentRunRecord, frames: Option<&Vec<AgentUsageCaptureFrame>>) -> RunUsageLine {
    // A run with no usage frames: the row is the only record of its usage.
    // The line renders that record's totals and no rate — absence, never a
    // fabricated speed.
    let Some(frames) = frames else {
        return RunUsageLine {
            prompt: run.prompt_tokens as u64,
            completion: run.completion_tokens as u64,
            total: run.total_tokens as u64,
            cached: run.cached_input_tokens,
            writes: run.cache_write_tokens,
            reasoning: run.reported_reasoning_tokens,
            retries: run.provider_retry_count.unwrap_or(0) as u64,
            ..Default::default()
        };
    };
    // The line measures ONE set of calls: the run's usage frames. The run
    // row holds only the LAST execution of a run that was executed more than
    // once (its step rows are keyed by iteration, so a re-execution
    // overwrites them) — a different population from the frames' every
    // execution, and a run whose last execution never reported usage leaves
    // a row of zero tokens.
    let mut line = RunUsageLine {
        // The calls the run made: the usage captures the live line counted,
        // not the step rows (a different set — see the module doc).
        calls: frames.len() as u64,
        ..Default::default()
    };
    for frame in frames {
        // The call's own token figures — the same ones the live accumulator
        // folds, so the live line and this one are one number.
        line.prompt += frame.prompt_tokens as u64;
        line.total += frame.total_tokens as u64;
        line.completion += frame.completion_tokens as u64;
        line.reasoning += frame.reasoning_tokens as u64;
        line.cached += frame.cached_input_tokens as u64;
        line.writes += frame.cache_write_tokens as u64;
        line.retries += frame.provider_retry_count as u64;
        let decode_ms = frame.stream_decode_ms.unwrap_or(0);
        let reasoning_ms = frame.reasoning_decode_ms.unwrap_or(0);
        let content_ms = frame.content_decode_ms.unwrap_or(0);
        // The cohort: a call joins a rate only when it carried that rate's
        // positive window AND its usage was actually counted. A call whose
        // provider never sent the terminal usage chunk carries a zero token
        // count, and a zero numerator over a real window is a fabricated
        // speed, not a slow one — so the window leaves with the tokens.
        let counted = shared::api::usage_counted(&frame.usage_source);
        if decode_ms > 0 && counted {
            line.decode_ms += decode_ms;
            line.decode_tokens += frame.completion_tokens as u64;
            line.decode_calls += 1;
        }
        if reasoning_ms > 0 && counted {
            line.reasoning_ms += reasoning_ms;
            line.phase_reasoning_tokens += frame.reasoning_tokens as u64;
        }
        if content_ms > 0 && counted {
            line.content_ms += content_ms;
            line.phase_content_tokens += frame
                .completion_tokens
                .saturating_sub(frame.reasoning_tokens)
                as u64;
        }
        if line.first_token_ms.is_none() {
            line.first_token_ms = frame.first_token_ms;
        }
        if let (Some(connect), Some(first_token)) = (frame.stream_open_ms, frame.first_token_ms) {
            line.latency_sum_ms += connect + first_token;
            line.connect_sum_ms += connect;
            line.first_token_sum_ms += first_token;
            line.latency_calls += 1;
        }
    }
    line
}

/// One provider call in a run's cost drill-down: that call's own token
/// figures and the windows measured against them, in the order the durable
/// line folded them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunUsageCall {
    /// 1-based position of the call within the run.
    pub call: u64,
    pub prompt: u64,
    pub completion: u64,
    pub total: u64,
    pub cached: u64,
    pub writes: u64,
    pub reasoning: u64,
    /// Provider attempts beyond the first on this call.
    pub retries: u64,
    /// Whether the provider's usage reached this call's frame. A call whose
    /// usage was never reported carries zero tokens — absence, not a measured
    /// zero — and joins no rate, so its row renders an em dash rather than a
    /// bill.
    pub usage_counted: bool,
    /// The wait before this call's first output, when it measured one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_token_ms: Option<u64>,
    /// The connect window, when it measured one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connect_ms: Option<u64>,
    /// The streaming decode window, when it measured one — the denominator
    /// this call contributes to the lines that rate it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decode_ms: Option<u64>,
}

/// One run's cost drill-down: its identity, the SAME durable line the
/// transcript hangs under that run's answer, and the per-call rows that line
/// was folded from.
///
/// `usage` is not a second reduction of the run's cost. It is `reduce_run`
/// over the same usage frames the transcript's line folds, so the drill-down
/// and the transcript cannot disagree about what the run cost.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunUsageDetail {
    pub run_id: String,
    pub session_id: String,
    /// The thread's title, absent when the session has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_title: Option<String>,
    pub channel: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_agent: Option<String>,
    pub status: String,
    /// Whether the agent itself lost the run — the aggregate's one definition
    /// of a failed run, so the drill-down's status and the panel's failure
    /// count cannot disagree.
    pub failed: bool,
    pub started_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    pub total_tool_calls: usize,
    /// The run's durable cost line — the transcript's line for this run.
    pub usage: RunUsageLine,
    /// The calls the line counted, in its own fold order. A run with no usage
    /// frames keeps none: its line is the run row's totals, the only record
    /// that run has, and an empty list says so.
    pub calls: Vec<RunUsageCall>,
}

/// Read one run's cost drill-down, or `None` when no such run exists.
pub async fn run_usage_detail(store: &Store, run_id: &str) -> Result<Option<RunUsageDetail>> {
    let Some(run) = store.agent_run_row(run_id).await? else {
        return Ok(None);
    };
    // The same grouped usage-frame read the transcript's line folds, scoped to
    // one run: the drill-down's line and that line are one number by
    // construction, not by agreement.
    let mut frames = store
        .agent_usage_capture_frames_for_runs(vec![run.run_id.clone()])
        .await?;
    let run_frames = frames.remove(&run.run_id);
    let calls = run_frames
        .iter()
        .flatten()
        .enumerate()
        .map(|(index, frame)| RunUsageCall {
            call: index as u64 + 1,
            prompt: frame.prompt_tokens as u64,
            completion: frame.completion_tokens as u64,
            total: frame.total_tokens as u64,
            cached: frame.cached_input_tokens as u64,
            writes: frame.cache_write_tokens as u64,
            reasoning: frame.reasoning_tokens as u64,
            retries: frame.provider_retry_count as u64,
            usage_counted: shared::api::usage_counted(&frame.usage_source),
            first_token_ms: frame.first_token_ms,
            connect_ms: frame.stream_open_ms,
            decode_ms: frame.stream_decode_ms,
        })
        .collect();
    let session_title = store
        .session_titles_store(vec![run.session_id.clone()])
        .await?
        .remove(&run.session_id)
        .flatten();
    Ok(Some(RunUsageDetail {
        run_id: run.run_id.clone(),
        session_id: run.session_id.clone(),
        session_title,
        channel: run.channel.clone(),
        model: run.model.clone(),
        selected_agent: run.selected_agent.clone(),
        status: run.status.clone(),
        failed: crate::analytics::is_failed_agent_run(&run.status),
        started_at: run.started_at,
        finished_at: run.finished_at,
        duration_ms: crate::analytics::duration_ms(&run),
        total_tool_calls: run.total_tool_calls,
        usage: reduce_run(&run, run_frames.as_ref()),
        calls,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The event the loop records a call's provider usage under — the same
    /// frame the desktop's live accumulator counts, and the same per-call
    /// ground truth the durable cache backfill reads.
    const USAGE_CAPTURED_EVENT: &str = "oxloop.usage.captured";

    fn frame(
        connect_ms: Option<u64>,
        first_token_ms: Option<u64>,
        decode_ms: Option<u64>,
        completion: usize,
    ) -> AgentUsageCaptureFrame {
        phase_frame(
            connect_ms,
            first_token_ms,
            decode_ms,
            None,
            None,
            completion,
            0,
        )
    }

    /// A call with the reasoning/content phase windows and the reasoning
    /// tokens behind them, so the phase cohorts can be exercised.
    fn phase_frame(
        connect_ms: Option<u64>,
        first_token_ms: Option<u64>,
        decode_ms: Option<u64>,
        reasoning_ms: Option<u64>,
        content_ms: Option<u64>,
        completion: usize,
        reasoning: usize,
    ) -> AgentUsageCaptureFrame {
        phase_frame_with_usage(
            connect_ms,
            first_token_ms,
            decode_ms,
            reasoning_ms,
            content_ms,
            completion,
            reasoning,
            "provider_reported",
        )
    }

    /// The same call, with the usage provenance spelled out: a call whose
    /// provider never sent the terminal usage chunk carries a zero token
    /// count, and its window cannot join a rate's denominator.
    #[allow(clippy::too_many_arguments)]
    fn phase_frame_with_usage(
        connect_ms: Option<u64>,
        first_token_ms: Option<u64>,
        decode_ms: Option<u64>,
        reasoning_ms: Option<u64>,
        content_ms: Option<u64>,
        completion: usize,
        reasoning: usize,
        usage_source: &str,
    ) -> AgentUsageCaptureFrame {
        AgentUsageCaptureFrame {
            run_id: "r1".to_string(),
            stream_open_ms: connect_ms,
            first_token_ms,
            stream_decode_ms: decode_ms,
            reasoning_decode_ms: reasoning_ms,
            content_decode_ms: content_ms,
            prompt_tokens: 0,
            total_tokens: completion,
            completion_tokens: completion,
            reasoning_tokens: reasoning,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            provider_retry_count: 0,
            usage_source: usage_source.to_string(),
            provider_attempts: Some(1),
            cache_miss_tokens: 0,
            visible_reasoning_tokens_estimate: 0,
            reasoning_reported: true,
            cache_breakdown_reported: false,
        }
    }

    /// A call with the provider's own token figures — the totals the line
    /// folds over the calls it counts.
    fn token_frame(
        prompt: usize,
        total: usize,
        completion: usize,
        cached: usize,
        writes: usize,
        retries: usize,
    ) -> AgentUsageCaptureFrame {
        AgentUsageCaptureFrame {
            run_id: "r1".to_string(),
            stream_open_ms: None,
            first_token_ms: None,
            stream_decode_ms: None,
            reasoning_decode_ms: None,
            content_decode_ms: None,
            prompt_tokens: prompt,
            total_tokens: total,
            completion_tokens: completion,
            reasoning_tokens: 0,
            cached_input_tokens: cached,
            cache_write_tokens: writes,
            provider_retry_count: retries,
            usage_source: "provider_reported".to_string(),
            provider_attempts: Some(1),
            cache_miss_tokens: 0,
            visible_reasoning_tokens_estimate: 0,
            reasoning_reported: true,
            cache_breakdown_reported: true,
        }
    }

    fn run() -> AgentRunRecord {
        AgentRunRecord {
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            final_message_id: Some(42),
            run_id: "r1".to_string(),
            session_id: "s1".to_string(),
            channel: "chat".to_string(),
            user_id: None,
            model: "model-a".to_string(),
            thread_id: "s1".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "completed".to_string(),
            started_at: chrono::Utc::now(),
            finished_at: Some(chrono::Utc::now()),
            final_response: Some("ok".to_string()),
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 2_000,
            completion_tokens: 1_600,
            total_tokens: 3_600,
            reported_reasoning_tokens: 600,
            reasoning_tokens_complete: true,
            estimated_reasoning_tokens: 0,
            usage_source: "provider_reported".to_string(),
            provider_attempts: Some(3),
            provider_retry_count: Some(2),
            provider_attempts_complete: true,
            cached_input_tokens: 1_800,
            cache_write_tokens: 200,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 2,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        }
    }

    #[test]
    fn folds_tokens_cache_and_retries_from_the_run_row_alone() {
        // No usage captures at all: the totals and the cache line still come
        // from the run row, and the rate/latency halves stay empty rather
        // than invented.
        let line = reduce_run(&run(), None);
        assert_eq!(line.total, 3_600);
        assert_eq!(line.cached, 1_800);
        assert_eq!(line.writes, 200);
        assert_eq!(line.reasoning, 600);
        assert_eq!(line.retries, 2);
        assert_eq!(line.calls, 0);
        assert_eq!(line.decode_ms, 0);
        assert_eq!(line.decode_calls, 0);
        assert_eq!(line.first_token_ms, None);
        assert_eq!(line.latency_calls, 0);
    }

    /// A run that was executed more than once: the run row holds the LAST
    /// execution's totals (its step rows are keyed by iteration, so a
    /// re-execution overwrites them) while the frames carry every
    /// execution's calls. The line measures one set of calls — the ones it
    /// counts and rates — so its totals are the frames'.
    #[test]
    fn the_totals_ride_the_calls_the_line_counts() {
        let mut run = run();
        // The row's slice: the last execution alone.
        run.prompt_tokens = 2_000;
        run.completion_tokens = 1_600;
        run.total_tokens = 3_600;
        run.cached_input_tokens = 1_800;
        run.cache_write_tokens = 200;
        run.reported_reasoning_tokens = 600;
        run.provider_retry_count = Some(2);
        // The frames: every execution's calls.
        let frames = vec![
            token_frame(1_000, 1_100, 100, 500, 0, 1),
            token_frame(2_000, 2_200, 200, 900, 40, 0),
        ];
        let line = reduce_run(&run, Some(&frames));
        assert_eq!(line.calls, 2);
        assert_eq!(line.prompt, 3_000);
        assert_eq!(line.completion, 300);
        assert_eq!(line.total, 3_300);
        assert_eq!(line.cached, 1_400);
        assert_eq!(line.writes, 40);
        assert_eq!(line.retries, 1);
    }

    /// A run whose last execution reported no usage leaves a row of zero
    /// tokens — while the calls the line counts did report theirs. Reading
    /// the row would render a run that spent 12 million tokens as "0
    /// tokens".
    #[test]
    fn a_run_whose_row_lost_its_totals_still_reports_the_calls_it_made() {
        let mut run = run();
        run.prompt_tokens = 0;
        run.completion_tokens = 0;
        run.total_tokens = 0;
        run.cached_input_tokens = 0;
        run.cache_write_tokens = 0;
        run.reported_reasoning_tokens = 0;
        let frames = vec![token_frame(12_000_000, 12_500_000, 500_000, 0, 0, 0)];
        let line = reduce_run(&run, Some(&frames));
        assert_eq!(line.calls, 1);
        assert_eq!(line.prompt, 12_000_000);
        assert_eq!(line.total, 12_500_000);
        assert_eq!(line.completion, 500_000);
    }

    #[test]
    fn sums_measured_windows_and_keeps_the_earliest_first_token() {
        // Two measured calls (1_000 + 4_000 ms of decode) beside a whole-turn
        // call that measured nothing: the windows sum, the first-token wait is
        // the earliest one, and the unmeasured call joins neither.
        let frames = vec![
            frame(Some(40), Some(100), Some(1_000), 100),
            frame(None, None, None, 50),
            frame(Some(60), Some(300), Some(4_000), 400),
        ];
        let line = reduce_run(&run(), Some(&frames));
        // The call count is the run's usage captures — the frames the live
        // line counted while the run streamed.
        assert_eq!(line.calls, 3);
        assert_eq!(line.decode_ms, 5_000);
        assert_eq!(line.first_token_ms, Some(100));
        // The latency cohort holds only the two fully-measured calls.
        assert_eq!(line.latency_calls, 2);
        assert_eq!(line.connect_sum_ms, 100);
        assert_eq!(line.first_token_sum_ms, 400);
        assert_eq!(line.latency_sum_ms, 500);
        // The rate's cohort: the two calls that measured a decode window —
        // the count the line's coverage clause names.
        assert_eq!(line.decode_calls, 2);
    }

    #[test]
    fn a_half_measured_call_joins_no_latency_cohort() {
        // Connect without a first token (and vice versa) is not a wait anybody
        // measured; excluding it whole keeps the average honest.
        let frames = vec![frame(Some(40), None, Some(1_000), 100)];
        let line = reduce_run(&run(), Some(&frames));
        assert_eq!(line.latency_calls, 0);
        assert_eq!(line.latency_sum_ms, 0);
        // The decode window is still a measured window for the rate.
        assert_eq!(line.decode_ms, 1_000);
        assert_eq!(line.decode_calls, 1);
    }

    #[test]
    fn the_rate_numerator_holds_only_the_calls_the_window_measured() {
        // The seeded mixed-cohort fixture: one streamed call (1_000 ms of
        // decode, 100 completion tokens) beside a whole-turn call that
        // measured no window but still reported 500 completion tokens.
        //
        // The blended rate is 100 tokens over 1_000 ms — 100 tok/s. The
        // cross-cohort figure (600 tokens over 1_000 ms) would report a speed
        // the provider never delivered, because the untimed call's tokens
        // were divided by a window it did not contribute to.
        let frames = vec![
            frame(Some(40), Some(100), Some(1_000), 100),
            frame(None, None, None, 500),
        ];
        let line = reduce_run(&run(), Some(&frames));
        assert_eq!(line.decode_ms, 1_000);
        assert_eq!(line.decode_tokens, 100);
        // The line's totals ride the calls it counts: both calls really did
        // produce their tokens, they just never join a rate they were not
        // timed for.
        assert_eq!(line.completion, 600);
        let rate = line.decode_tokens as f64 / (line.decode_ms as f64 / 1000.0);
        assert_eq!(rate, 100.0);
    }

    #[test]
    fn a_zero_length_window_joins_no_rate_cohort() {
        // A zero-length window has no throughput meaning: it contributes no
        // time, so its tokens may not contribute to a speed.
        let frames = vec![frame(Some(40), Some(100), Some(0), 700)];
        let line = reduce_run(&run(), Some(&frames));
        assert_eq!(line.decode_ms, 0);
        assert_eq!(line.decode_tokens, 0);
        assert_eq!(line.decode_calls, 0);
    }

    #[test]
    fn the_phase_rates_read_their_own_cohorts() {
        // One call measured both phase windows (120 reasoning + 180 content
        // over 5s and 3s); the second call measured neither (200 completion
        // tokens, 80 of them reasoning, over no window at all).
        //
        // The reasoning rate is 120 tokens over 5s (24 tok/s) and the content
        // rate is 180 over 3s (60 tok/s) — the untimed call's tokens join
        // neither, so a phase's rate cannot be inflated by a call that phase
        // never measured.
        let frames = vec![
            phase_frame(
                Some(40),
                Some(100),
                Some(8_000),
                Some(5_000),
                Some(3_000),
                300,
                120,
            ),
            phase_frame(None, None, None, None, None, 200, 80),
        ];
        let line = reduce_run(&run(), Some(&frames));
        assert_eq!(line.reasoning_ms, 5_000);
        assert_eq!(line.phase_reasoning_tokens, 120);
        assert_eq!(line.content_ms, 3_000);
        assert_eq!(line.phase_content_tokens, 180);
        assert_eq!(line.decode_tokens, 300);
    }

    /// A call whose provider never sent the terminal usage chunk carries a
    /// real window and a ZERO token count. It leaves the cohort whole — the
    /// window with the tokens — because a zero numerator over a real window
    /// is a fabricated speed, not a slow one.
    #[test]
    fn a_call_whose_usage_was_never_counted_leaves_the_cohort() {
        let frames = vec![
            phase_frame_with_usage(
                Some(40),
                Some(100),
                Some(1_000),
                None,
                None,
                100,
                0,
                "provider_reported",
            ),
            // A 10s window whose usage was never counted: zero tokens.
            phase_frame_with_usage(None, None, Some(10_000), None, None, 0, 0, "unknown"),
        ];
        let line = reduce_run(&run(), Some(&frames));
        // The counted call's window and tokens only — the uncounted call's
        // 10s window is not in the denominator either.
        assert_eq!(line.decode_ms, 1_000);
        assert_eq!(line.decode_tokens, 100);
        // Nor does it join the cohort the coverage clause names.
        assert_eq!(line.decode_calls, 1);
        assert_eq!(line.calls, 2);
    }

    /// The store-level fixture: the real grouped usage-frame read plus the
    /// real reducer, so the SQL mapping and the cohort rule are proven
    /// together. A hand-built frame struct would not catch a payload field
    /// read in the wrong order — the frame's reasoning tokens and its
    /// windows have to land in the right fields for the phase cohorts to
    /// hold.
    #[tokio::test]
    async fn the_stored_line_reads_the_cohort_through_the_real_sql() {
        use crate::test_support::test_runtime;

        let (runtime, store) = test_runtime().await;
        let session_id = "cohort-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        // A streamed call (220 completion tokens, 120 of them reasoning, over
        // a 1s decode window) beside a whole-turn call that measured no
        // window but still reported 500 completion tokens.
        let record = seed_run(
            &store,
            &session_id,
            "r-cohort",
            vec![
                stored_step(0, 220, Some(1_000), Some(500), Some(500), Some(120)),
                stored_step(1, 500, None, None, None, None),
            ],
            vec![
                captured_call(220, Some(1_000), Some(500), Some(500), Some(120)),
                captured_call(500, None, None, None, None),
            ],
        )
        .await;
        let lines = session_run_usage(&runtime, &[record]).await.unwrap();
        assert_eq!(lines.len(), 1);
        let line = &lines[0].usage;
        // The decode cohort: the streamed call's tokens over its window.
        assert_eq!(line.decode_ms, 1_000);
        assert_eq!(line.decode_tokens, 220);
        // The cohort the coverage clause names: one measured call of two.
        assert_eq!(line.decode_calls, 1);
        assert_eq!(line.calls, 2);
        // The phase cohorts, read from the frame's own payload fields.
        assert_eq!(line.reasoning_ms, 500);
        assert_eq!(line.phase_reasoning_tokens, 120);
        assert_eq!(line.content_ms, 500);
        assert_eq!(line.phase_content_tokens, 100);
        // The run's own totals are untouched: the whole-turn call's tokens
        // were really produced.
        assert_eq!(line.completion, 720);
        // The line's totals ride the frames — the calls it counts: the run
        // row carries one call's prompt, the frames carry every call's.
        assert_eq!(line.prompt, 200);
        assert_eq!(line.total, 920);
    }

    /// The token totals through the real grouped frame read: the line's
    /// totals, cache figure and retry count are the frames' sums — the calls
    /// the line counts — not the run row's slice of the last execution.
    #[tokio::test]
    async fn the_stored_totals_ride_the_usage_frames() {
        use crate::test_support::test_runtime;

        let (runtime, store) = test_runtime().await;
        let session_id = "totals-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        // Two calls, each with its own cache figure and retry count, and a
        // run row that holds a single call's prompt.
        let record = seed_run(
            &store,
            &session_id,
            "r-totals",
            vec![stored_step(0, 100, Some(1_000), None, None, None)],
            vec![
                captured_call_with_cache(100, Some(1_000), None, None, None, 40, 2),
                captured_call_with_cache(200, Some(1_000), None, None, None, 60, 1),
            ],
        )
        .await;
        let lines = session_run_usage(&runtime, &[record]).await.unwrap();
        let line = &lines[0].usage;
        assert_eq!(line.calls, 2);
        // The frames' sums: two calls, two prompts.
        assert_eq!(line.prompt, 200);
        assert_eq!(line.completion, 300);
        assert_eq!(line.total, 500);
        assert_eq!(line.cached, 100);
        assert_eq!(line.retries, 3);
    }

    /// The drill-down's line IS the transcript's line for the same run — the
    /// same reducer over the same usage frames — and the per-call rows are the
    /// calls that line counted: their figures add up to its totals. The
    /// identity rides the same run row the panel's table reads.
    #[tokio::test]
    async fn the_drill_down_reads_the_same_line_and_its_calls_sum_to_it() {
        use crate::test_support::test_runtime;

        let (runtime, store) = test_runtime().await;
        let session_id = "drilldown-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        let record = seed_run(
            &store,
            &session_id,
            "r-drill",
            vec![stored_step(0, 300, Some(2_000), None, None, None)],
            vec![
                captured_call_with_cache(300, Some(2_000), None, None, None, 40, 1),
                captured_call_with_cache(100, Some(1_000), None, None, None, 60, 0),
            ],
        )
        .await;
        let transcript = session_run_usage(&runtime, &[record]).await.unwrap();
        let detail = run_usage_detail(&store, "r-drill").await.unwrap().unwrap();

        // One number, one definition: the drill-down's headline is the line
        // the transcript hangs under this run's answer.
        assert_eq!(detail.usage, transcript[0].usage);
        assert_eq!(detail.usage.calls, 2);
        // The rows are the line's own inputs, in its fold order.
        assert_eq!(detail.calls.len(), 2);
        assert_eq!(detail.calls[0].call, 1);
        assert_eq!(detail.calls[1].call, 2);
        assert_eq!(
            detail.calls.iter().map(|call| call.prompt).sum::<u64>(),
            detail.usage.prompt
        );
        assert_eq!(
            detail.calls.iter().map(|call| call.completion).sum::<u64>(),
            detail.usage.completion
        );
        assert_eq!(
            detail.calls.iter().map(|call| call.total).sum::<u64>(),
            detail.usage.total
        );
        assert_eq!(
            detail.calls.iter().map(|call| call.cached).sum::<u64>(),
            detail.usage.cached
        );
        assert_eq!(
            detail.calls.iter().map(|call| call.retries).sum::<u64>(),
            detail.usage.retries
        );
        assert_eq!(detail.session_id, session_id);
        assert_eq!(detail.model, "model-a");
        assert_eq!(detail.status, "completed");
        assert!(!detail.failed);
        assert!(detail.calls.iter().all(|call| call.usage_counted));
    }

    /// A run that kept no usage frames keeps no call rows: its line is the run
    /// row's totals — the only record it has — and the drill-down ships an
    /// empty list rather than inventing calls. An unknown run is absence, not
    /// an error.
    #[tokio::test]
    async fn a_run_without_frames_drills_down_to_no_calls() {
        use crate::test_support::test_runtime;

        let (_runtime, store) = test_runtime().await;
        let session_id = "drilldown-noframes".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        seed_run(&store, &session_id, "r-noframes", Vec::new(), Vec::new()).await;
        let detail = run_usage_detail(&store, "r-noframes")
            .await
            .unwrap()
            .unwrap();
        assert!(detail.calls.is_empty());
        assert_eq!(detail.usage.calls, 0);
        // The row's own totals stand in, so the drill-down is never blank.
        assert_eq!(detail.usage.prompt, 100);
        assert_eq!(detail.usage.total, 100);
        assert!(run_usage_detail(&store, "no-such-run")
            .await
            .unwrap()
            .is_none());
    }

    /// The call count is the run's USAGE CAPTURES — the frames the live line
    /// counted while the run streamed — and not the step rows. The two sets
    /// differ: a reconciliation turn reports usage without writing a step,
    /// and a failed or cancelled run writes few or no steps at all. A count
    /// taken from the step rows is not the count the operator watched, and
    /// the line's own count moves under their eyes when the run ends.
    #[tokio::test]
    async fn the_call_count_is_the_usage_captures_not_the_step_rows() {
        use crate::test_support::test_runtime;

        let (runtime, store) = test_runtime().await;
        let session_id = "capture-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        // Two step rows, three usage captures: the third call reported its
        // usage without writing a step.
        let reconciled = seed_run(
            &store,
            &session_id,
            "r-captures",
            vec![
                stored_step(0, 100, Some(1_000), None, None, None),
                stored_step(1, 100, Some(1_000), None, None, None),
            ],
            vec![
                captured_call(100, Some(1_000), None, None, None),
                captured_call(100, Some(1_000), None, None, None),
                captured_call(100, Some(1_000), None, None, None),
            ],
        )
        .await;
        // No step rows at all, two usage captures: a failed run still made
        // two calls, and the line must say so.
        let failed = seed_run(
            &store,
            &session_id,
            "r-failed",
            Vec::new(),
            vec![
                captured_call(100, Some(1_000), None, None, None),
                captured_call(100, Some(1_000), None, None, None),
            ],
        )
        .await;
        let lines = session_run_usage(&runtime, &[reconciled, failed])
            .await
            .unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].usage.calls, 3);
        assert_eq!(lines[1].usage.calls, 2);
    }

    /// A run that failed mid-flight writes few or no step rows, so a line
    /// reduced from the steps reported a DIFFERENT speed than the live line
    /// it replaced (measured: 284 of 1,115 runs with a measured call). The
    /// frames are the per-call ground truth: a run with no step rows at all
    /// still reports the calls it made and the rate they measured.
    #[tokio::test]
    async fn a_run_with_no_step_rows_still_reports_its_measured_rate() {
        use crate::test_support::test_runtime;

        let (runtime, store) = test_runtime().await;
        let session_id = "failed-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        // Two streamed calls, no step rows: the run died before it could
        // write them.
        let record = seed_run(
            &store,
            &session_id,
            "r-failed-fast",
            Vec::new(),
            vec![
                captured_call(100, Some(1_000), None, None, None),
                captured_call(300, Some(3_000), None, None, None),
            ],
        )
        .await;
        let lines = session_run_usage(&runtime, &[record]).await.unwrap();
        let line = &lines[0].usage;
        assert_eq!(line.calls, 2);
        assert_eq!(line.decode_ms, 4_000);
        assert_eq!(line.decode_tokens, 400);
        assert_eq!(line.decode_calls, 2);
    }

    /// A stored step row: the only interesting fields are the windows and the
    /// tokens measured against them. `decode_ms: None` models a whole-turn
    /// response — tokens, but no observable chunk boundaries.
    fn stored_step(
        iteration: usize,
        completion: usize,
        decode_ms: Option<u64>,
        reasoning_ms: Option<u64>,
        content_ms: Option<u64>,
        reasoning: Option<u64>,
    ) -> memory::AgentRunStepRecord {
        memory::AgentRunStepRecord {
            iteration,
            llm_content: "answer".to_string(),
            llm_reasoning: None,
            finish_reason: Some("stop".to_string()),
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            started_at: chrono::Utc::now(),
            finished_at: Some(chrono::Utc::now()),
            prompt_tokens: 100,
            completion_tokens: completion,
            total_tokens: 100 + completion,
            reasoning_tokens: reasoning,
            reasoning_tokens_estimate: None,
            usage_source: "provider_reported".to_string(),
            provider_attempts: None,
            stream_open_ms: decode_ms.map(|_| 30),
            first_token_ms: decode_ms.map(|_| 250),
            stream_decode_ms: decode_ms,
            reasoning_decode_ms: reasoning_ms,
            content_decode_ms: content_ms,
        }
    }

    /// One captured call, as the emit site writes it into the
    /// `oxloop.usage.captured` payload: the windows and the tokens measured
    /// against them.
    fn captured_call(
        completion: usize,
        decode_ms: Option<u64>,
        reasoning_ms: Option<u64>,
        content_ms: Option<u64>,
        reasoning: Option<u64>,
    ) -> CapturedCall {
        captured_call_with_cache(
            completion,
            decode_ms,
            reasoning_ms,
            content_ms,
            reasoning,
            0,
            0,
        )
    }

    /// A captured call that also reports a cache figure and a retry count —
    /// the fields the line's cache line and retry count fold.
    fn captured_call_with_cache(
        completion: usize,
        decode_ms: Option<u64>,
        reasoning_ms: Option<u64>,
        content_ms: Option<u64>,
        reasoning: Option<u64>,
        cached: usize,
        retries: usize,
    ) -> CapturedCall {
        CapturedCall {
            completion,
            decode_ms,
            reasoning_ms,
            content_ms,
            reasoning,
            cached,
            retries,
            usage_source: "provider_reported",
        }
    }

    /// A captured call's payload fields, as the loop writes them.
    struct CapturedCall {
        completion: usize,
        decode_ms: Option<u64>,
        reasoning_ms: Option<u64>,
        content_ms: Option<u64>,
        reasoning: Option<u64>,
        cached: usize,
        retries: usize,
        usage_source: &'static str,
    }

    /// Record one completed run carrying `steps` and `calls` usage frames,
    /// and hand back the record, so the caller can reduce the same run the
    /// store holds.
    async fn seed_run(
        store: &memory::Store,
        session_id: &str,
        run_id: &str,
        steps: Vec<memory::AgentRunStepRecord>,
        calls: Vec<CapturedCall>,
    ) -> AgentRunRecord {
        let completion: usize = calls.iter().map(|call| call.completion).sum();
        let record = AgentRunRecord {
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            final_message_id: Some(42),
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
            started_at: chrono::Utc::now(),
            finished_at: Some(chrono::Utc::now()),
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
        };
        store.record_agent_run(record.clone()).await.unwrap();
        // The usage frames the live accumulator counted: one per provider call
        // whose usage was reported. They live in the run's event trail, not
        // in the run row.
        for (iteration, call) in calls.iter().enumerate() {
            store
                .record_agent_run_event(memory::AgentRunEventRecord {
                    event_id: format!("{run_id}-usage-{iteration}"),
                    run_id: run_id.to_string(),
                    session_id: session_id.to_string(),
                    name: USAGE_CAPTURED_EVENT.to_string(),
                    iteration: Some(iteration),
                    message: "Captured provider usage for this model turn".to_string(),
                    payload: serde_json::json!({
                        "prompt_tokens": 100,
                        "completion_tokens": call.completion,
                        "total_tokens": 100 + call.completion,
                        "total_tokens_source": call.usage_source,
                        "reasoning_tokens": call.reasoning,
                        "cached_input_tokens": call.cached,
                        "cache_write_tokens": 0,
                        "provider_retry_count": call.retries,
                        "stream_open_ms": call.decode_ms.map(|_| 30),
                        "first_token_ms": call.decode_ms.map(|_| 250),
                        "stream_decode_ms": call.decode_ms,
                        "reasoning_decode_ms": call.reasoning_ms,
                        "content_decode_ms": call.content_ms,
                    }),
                    created_at: chrono::Utc::now(),
                })
                .await
                .unwrap();
        }
        record
    }
}
