//! Operator usage-stats rollup: all-time (or windowed) token + cache spend
//! across the two surfaces an operator actually pays for — the interactive
//! surface (chat / coding agent / consult / swarm runs) and the benchmark
//! surface (task cells) — plus the day-bucketed activity series behind a
//! GitHub-style calendar.
//!
//! This module is the single source of truth for that reduction (the same
//! discipline as [`crate::session_stats`]): the gateway's
//! `GET /api/v1/usage-stats`, the desktop usage panel, and the CLI `oxagent
//! usage` all reduce through it, so the surfaces can never drift.
//!
//! Contracts preserved:
//! - **Cache coverage honesty** (the prompt-cache-observability family): a
//!   rate is `Some` only when at least one provider call reported a breakdown
//!   AND the cached total fits inside the prompt it was measured against — the
//!   subset a cache hit obeys; zero coverage, or a row whose two cache bases
//!   disagree (which otherwise read as a clamped 100% above the run's own
//!   total), is `None`, rendered "n/a", never a faked 0% or 100%. Per-model
//!   rows gate on that model's reported-call count, not the global.
//! - **Terminal runs only**: in-flight (`running`/`blocked`) runs are excluded
//!   so totals don't thrash mid-run, but failed/interrupted runs' spend counts
//!   (tokens were really burned) — `runs_by_status` discloses the composition.
//! - **Benchmark bookkeeping stays out of the interactive bill**: hidden
//!   benchmark sessions carry channel `benchmark`; their cells' spend is the
//!   benchmark surface's rows, keyed by the cell's actual `model` column (the
//!   same key the benchmark-analytics leaderboard uses).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use memory::{BenchmarkUsageModelDayRow, Store, UsageModelDayRow, UsageStatusRow};
use shared::api::{
    SurfaceUsage, UsageDay, UsageModelRow, UsagePeakWindow, UsagePeaks, UsageProviderRow,
    UsageStats,
};
use shared::error::Result;

/// The rolling-window lengths the usage peaks report: one hour, five hours
/// and one day — the three horizons a subscription's rate limits and a
/// provider's burst capacity are argued in.
pub const USAGE_PEAK_WINDOW_SECONDS: [u64; 3] = [3600, 18000, 86400];

/// The day-bucket keys are UTC calendar dates produced by SQLite's
/// `date(started_at)`; both bound columns compare the same shape.
/// `cost` prices the rows at read time (override → catalog → unpriced).
pub async fn usage_stats(
    memory: &Arc<Store>,
    since: Option<String>,
    until: Option<String>,
    cost: &config::CostConfig,
) -> Result<UsageStats> {
    let (interactive, statuses, benchmark, recent_runs, provider_rows, steps) = tokio::join!(
        memory.usage_interactive_model_days(since.clone(), until.clone()),
        memory.usage_interactive_status(since.clone(), until.clone()),
        memory.usage_benchmark_model_days(since.clone(), until.clone()),
        memory.usage_benchmark_recent_runs(since.clone(), until.clone()),
        memory.usage_by_provider_profile(since.clone(), until.clone()),
        memory.usage_step_series(since.clone(), until.clone()),
    );
    let mut stats = aggregate_usage(&interactive?, &statuses?, &benchmark?, since, until, cost);
    // Attach after the aggregate (zero churn to its signature and tests):
    // the per-run list is presentation, not part of the rollup math.
    stats.benchmark.recent_runs = recent_runs?;
    stats.providers = fold_provider_rows(provider_rows?.into_iter());
    stats.peaks = peak_windows(steps?, &USAGE_PEAK_WINDOW_SECONDS);
    Ok(stats)
}

/// The shared column shape both surfaces' rows fold through. Benchmark rows
/// fill the cache fields with zeros — this rollup reads token columns only;
/// per-cell cache quads live on the task rows for per-cell surfaces.
#[derive(Default)]
struct ModelAccumulator {
    runs: u64,
    prompt: u64,
    completion: u64,
    total: u64,
    cached: u64,
    writes: u64,
    misses: u64,
    reported_calls: u64,
}

/// One flat row fed to [`fold_model_rows`].
struct UsageFoldRow {
    model: String,
    runs: u64,
    prompt: u64,
    completion: u64,
    total: u64,
    cached: u64,
    writes: u64,
    misses: u64,
    reported_calls: u64,
}

fn fold_model_rows(
    rows: impl Iterator<Item = UsageFoldRow>,
) -> (SurfaceUsageAccumulator, Vec<UsageModelRow>) {
    let mut surface = SurfaceUsageAccumulator::default();
    let mut models: HashMap<String, ModelAccumulator> = HashMap::new();
    for row in rows {
        surface.runs += row.runs;
        surface.prompt += row.prompt;
        surface.completion += row.completion;
        surface.total += row.total;
        surface.cached += row.cached;
        surface.writes += row.writes;
        surface.misses += row.misses;
        surface.reported_calls += row.reported_calls;
        let entry = models.entry(row.model.clone()).or_default();
        entry.runs += row.runs;
        entry.prompt += row.prompt;
        entry.completion += row.completion;
        entry.total += row.total;
        entry.cached += row.cached;
        entry.writes += row.writes;
        entry.misses += row.misses;
        entry.reported_calls += row.reported_calls;
    }
    let mut model_rows: Vec<UsageModelRow> = models
        .into_iter()
        .map(|(model, acc)| UsageModelRow {
            cache_hit_rate_bps: shared::api::cache_hit_rate_bps(
                acc.cached,
                acc.prompt,
                acc.reported_calls,
            ),
            model,
            run_count: acc.runs,
            prompt_tokens: acc.prompt,
            completion_tokens: acc.completion,
            total_tokens: acc.total,
            cached_tokens: acc.cached,
            cache_write_tokens: acc.writes,
            cache_miss_tokens: acc.misses,
            cache_reported_calls: acc.reported_calls,
            estimated_cost_usd: None,
        })
        .collect();
    model_rows.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then(a.model.cmp(&b.model))
    });
    (surface, model_rows)
}

#[derive(Default)]
struct SurfaceUsageAccumulator {
    runs: u64,
    prompt: u64,
    completion: u64,
    total: u64,
    cached: u64,
    writes: u64,
    misses: u64,
    reported_calls: u64,
}

impl SurfaceUsageAccumulator {
    fn finish(
        self,
        models: Vec<UsageModelRow>,
        runs_by_status: BTreeMap<String, u64>,
    ) -> SurfaceUsage {
        SurfaceUsage {
            run_count: self.runs,
            prompt_tokens: self.prompt,
            completion_tokens: self.completion,
            total_tokens: self.total,
            cached_tokens: self.cached,
            cache_write_tokens: self.writes,
            cache_miss_tokens: self.misses,
            cache_reported_calls: self.reported_calls,
            cache_hit_rate_bps: shared::api::cache_hit_rate_bps(
                self.cached,
                self.prompt,
                self.reported_calls,
            ),
            runs_by_status,
            estimated_cost_usd: 0.0,
            unpriced_tokens: 0,
            models,
            // The per-run spend list attaches in `usage_stats` (post-aggregate):
            // it is a read of its own, not part of this reduction.
            recent_runs: Vec::new(),
        }
    }
}

/// Pure reduction over the store rows — the seam the unit tests drive without
/// a database.
pub fn aggregate_usage(
    interactive: &[UsageModelDayRow],
    statuses: &[UsageStatusRow],
    benchmark: &[BenchmarkUsageModelDayRow],
    since: Option<String>,
    until: Option<String>,
    cost: &config::CostConfig,
) -> UsageStats {
    // Merge both row sets into one ascending day series — the calendar's rows.
    let mut days: HashMap<String, (u64, u64, u64, u64)> = HashMap::new();
    for r in interactive {
        let entry = days.entry(r.day.clone()).or_default();
        entry.0 += r.runs.max(0) as u64;
        entry.1 += r.total_tokens.max(0) as u64;
    }
    for r in benchmark {
        let entry = days.entry(r.day.clone()).or_default();
        entry.2 += r.cells.max(0) as u64;
        entry.3 += r.total_tokens.max(0) as u64;
    }
    let mut day_rows: Vec<UsageDay> = days
        .into_iter()
        .map(|(date, (i_runs, i_tokens, b_runs, b_tokens))| UsageDay {
            date,
            interactive_runs: i_runs,
            interactive_tokens: i_tokens,
            benchmark_runs: b_runs,
            benchmark_tokens: b_tokens,
        })
        .collect();
    day_rows.sort_by(|a, b| a.date.cmp(&b.date));

    let (interactive_acc, interactive_models) =
        fold_model_rows(interactive.iter().map(|r| UsageFoldRow {
            model: r.model.clone(),
            runs: r.runs.max(0) as u64,
            prompt: r.prompt_tokens.max(0) as u64,
            completion: r.completion_tokens.max(0) as u64,
            total: r.total_tokens.max(0) as u64,
            cached: r.cached_input_tokens.max(0) as u64,
            writes: r.cache_write_tokens.max(0) as u64,
            misses: r.cache_miss_tokens.max(0) as u64,
            reported_calls: r.cache_breakdown_calls.max(0) as u64,
        }));
    let runs_by_status: BTreeMap<String, u64> = statuses
        .iter()
        .map(|s| (s.status.clone(), s.runs.max(0) as u64))
        .collect();
    let mut interactive = interactive_acc.finish(interactive_models, runs_by_status);

    let (benchmark_acc, benchmark_models) =
        fold_model_rows(benchmark.iter().map(|r| UsageFoldRow {
            model: r.model.clone(),
            runs: r.cells.max(0) as u64,
            prompt: r.prompt_tokens.max(0) as u64,
            completion: r.completion_tokens.max(0) as u64,
            total: r.total_tokens.max(0) as u64,
            cached: 0,
            writes: 0,
            misses: 0,
            reported_calls: 0,
        }));
    // The benchmark rollup reads token columns only: every cache field is an
    // honest zero and the rate is None (n/a) — never a fabricated 0%. The
    // per-cell cache quad and frozen cost live on the task rows.
    let mut benchmark = benchmark_acc.finish(benchmark_models, BTreeMap::new());

    attach_costs(&mut interactive, cost);
    attach_costs(&mut benchmark, cost);

    UsageStats {
        since,
        until,
        interactive,
        benchmark,
        days: day_rows,
        providers: Vec::new(),
        peaks: None,
    }
}

/// The endpoint a profile's connection points at, reduced to a provider label
/// and a bare host. Attribution is by host, never by the model string: a model
/// alias (`deepseek-flash` on an OpenRouter connection) says nothing about
/// who served it. A profile with no resolvable base URL (deleted after the
/// run, or an inline local provider with an unparsable URL) keeps `host`
/// `None` and the caller labels it "(profile removed)"/by its connection name.
pub(crate) fn endpoint_provider(base_url: Option<&str>) -> (String, Option<String>) {
    let Some(url) = base_url.map(str::trim).filter(|u| !u.is_empty()) else {
        return ("(profile removed)".to_string(), None);
    };
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let authority = rest.split(['/']).next().unwrap_or(rest);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    if host.is_empty() {
        return ("(profile removed)".to_string(), None);
    }
    let label = match host.as_str() {
        "openrouter.ai" => "OpenRouter",
        "api.z.ai" | "api.bigmodel.cn" => "Z.ai",
        "api.deepseek.com" => "DeepSeek",
        "opencode.ai" => "OpenCode",
        "api.openai.com" => "ChatGPT",
        "api.anthropic.com" => "Anthropic",
        "api.moonshot.cn" | "api.moonshot.ai" => "Moonshot",
        "api.minimax.io" | "api.minimaxi.com" => "MiniMax",
        "api.stepfun.com" => "StepFun",
        "dashscope.aliyuncs.com" => "Alibaba",
        "127.0.0.1" | "localhost" | "[::1]" | "::1" | "0.0.0.0" => "Local",
        other => return (other.to_string(), Some(host)),
    };
    (label.to_string(), Some(host))
}

/// Fold the (profile, model) rollup rows into (provider host, model) rows,
/// sorted by total tokens descending. `attempts` sums only runs that reported
/// an attempt count; `uncached` is prompt minus cached, floored at zero (a
/// row whose two cache bases disagree must never render a negative spend).
pub(crate) fn fold_provider_rows(
    rows: impl Iterator<Item = memory::UsageProviderRow>,
) -> Vec<UsageProviderRow> {
    let mut folded: BTreeMap<(String, Option<String>, String), UsageProviderRow> = BTreeMap::new();
    for row in rows {
        let (provider, host) = endpoint_provider(row.base_url.as_deref());
        let key = (provider, host.clone(), row.model);
        let entry = folded
            .entry(key)
            .or_insert_with_key(|(provider, host, model)| UsageProviderRow {
                provider: provider.clone(),
                host: host.clone(),
                model: model.clone(),
                runs: 0,
                completed_runs: 0,
                attempts: 0,
                attempts_reported_runs: 0,
                prompt_tokens: 0,
                uncached_input_tokens: 0,
                cached_input_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
            });
        let pos = |n: i64| n.max(0) as u64;
        entry.runs += pos(row.runs);
        entry.completed_runs += pos(row.completed_runs);
        entry.attempts += pos(row.attempts);
        entry.attempts_reported_runs += pos(row.attempts_reported_runs);
        entry.prompt_tokens += pos(row.prompt_tokens);
        entry.cached_input_tokens += pos(row.cached_input_tokens);
        entry.completion_tokens += pos(row.completion_tokens);
        entry.total_tokens += pos(row.total_tokens);
    }
    for entry in folded.values_mut() {
        entry.uncached_input_tokens = entry
            .prompt_tokens
            .saturating_sub(entry.cached_input_tokens);
    }
    let mut rows: Vec<_> = folded.into_values().collect();
    rows.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.model.cmp(&b.model))
    });
    rows
}

/// The rolling-window peaks of a counted-turn series: for each window length
/// (seconds), the maximum number of turns and — over its own, independent
/// window — the maximum token sum, each with the UTC instant that peak window
/// ended. Two-pointer over the series sorted by epoch; `steps` need not be
/// sorted on entry. Windows are inclusive on both ends, so a window's turn
/// count includes turns sharing the boundary instant.
pub(crate) fn peak_windows(
    steps: impl IntoIterator<Item = memory::UsageStepRow>,
    windows_seconds: &[u64],
) -> Option<UsagePeaks> {
    let mut series: Vec<(i64, i64)> = steps
        .into_iter()
        .map(|step| (step.epoch, step.total_tokens.max(0)))
        .collect();
    if series.is_empty() {
        return None;
    }
    series.sort_by_key(|(epoch, _)| *epoch);
    let epochs: Vec<i64> = series.iter().map(|(epoch, _)| *epoch).collect();
    let prefix: Vec<i64> = series
        .iter()
        .scan(0i64, |acc, (_, tokens)| {
            *acc += *tokens;
            Some(*acc)
        })
        .collect();
    let window_end = |epoch: i64| {
        chrono::DateTime::<chrono::Utc>::from_timestamp(epoch, 0)
            .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .unwrap_or_default()
    };
    let windows = windows_seconds
        .iter()
        .map(|seconds| {
            let span = *seconds as i64;
            let mut start = 0usize;
            let mut best_requests = (0u64, 0usize);
            let mut best_tokens = (0i64, 0usize);
            for (end, epoch) in epochs.iter().enumerate() {
                while epochs[start] < *epoch - span {
                    start += 1;
                }
                let requests = (end - start + 1) as u64;
                if requests > best_requests.0 {
                    best_requests = (requests, end);
                }
                let tokens = prefix[end] - if start == 0 { 0 } else { prefix[start - 1] };
                if tokens > best_tokens.0 {
                    best_tokens = (tokens, end);
                }
            }
            UsagePeakWindow {
                seconds: *seconds,
                max_requests: best_requests.0,
                max_requests_window_end: window_end(epochs[best_requests.1]),
                max_tokens: best_tokens.0.max(0) as u64,
                max_tokens_window_end: window_end(epochs[best_tokens.1]),
            }
        })
        .collect();
    Some(UsagePeaks { windows })
}

#[cfg(test)]
mod provider_attribution_tests {
    use super::*;
    use memory::{UsageProviderRow as Row, UsageStepRow as Step};

    fn row(
        profile: &str,
        base_url: Option<&str>,
        model: &str,
        runs: i64,
        prompt: i64,
        cached: i64,
    ) -> Row {
        Row {
            profile_id: Some(profile.to_string()),
            profile_name: String::new(),
            base_url: base_url.map(str::to_string),
            connection_name: String::new(),
            model: model.to_string(),
            runs,
            completed_runs: runs,
            attempts: runs,
            attempts_reported_runs: runs,
            prompt_tokens: prompt,
            completion_tokens: 10,
            total_tokens: prompt + 10,
            cached_input_tokens: cached,
            cache_breakdown_calls: runs,
        }
    }

    #[test]
    fn endpoint_label_follows_the_host_not_the_model_string() {
        // A DeepSeek model id on an OpenRouter connection is OpenRouter spend.
        assert_eq!(
            endpoint_provider(Some("https://openrouter.ai/api/v1")).0,
            "OpenRouter"
        );
        assert_eq!(
            endpoint_provider(Some("https://api.z.ai/api/coding/paas/v4")),
            ("Z.ai".to_string(), Some("api.z.ai".to_string()))
        );
        assert_eq!(
            endpoint_provider(Some("http://127.0.0.1:8000/v1")).0,
            "Local"
        );
        assert_eq!(
            endpoint_provider(Some("https://api.example.test/v1")),
            (
                "api.example.test".to_string(),
                Some("api.example.test".to_string())
            )
        );
        assert_eq!(
            endpoint_provider(None),
            ("(profile removed)".to_string(), None)
        );
        assert_eq!(endpoint_provider(Some("   ")).0, "(profile removed)");
    }

    #[test]
    fn fold_merges_profiles_by_host_and_floors_uncached_at_zero() {
        let rows = vec![
            row(
                "a",
                Some("https://openrouter.ai/api/v1"),
                "deepseek/deepseek-v4.1-flash",
                2,
                1000,
                900,
            ),
            row(
                "b",
                Some("https://openrouter.ai/api/v1"),
                "deepseek/deepseek-v4.1-flash",
                1,
                500,
                500,
            ),
            // A profile whose two cache bases disagree must not render negative uncached spend.
            row(
                "c",
                Some("https://api.z.ai/api/coding/paas/v4"),
                "glm-5.3-flash",
                1,
                100,
                150,
            ),
            row("d", None, "glm-5.3-flash", 1, 40, 0),
        ];
        let folded = fold_provider_rows(rows.into_iter());
        assert_eq!(folded.len(), 3);
        let openrouter = &folded[0];
        assert_eq!(openrouter.provider, "OpenRouter");
        assert_eq!(
            (
                openrouter.runs,
                openrouter.prompt_tokens,
                openrouter.uncached_input_tokens
            ),
            (3, 1500, 100)
        );
        assert_eq!(folded[1].provider, "Z.ai");
        assert_eq!(folded[1].uncached_input_tokens, 0);
        assert_eq!(folded[2].provider, "(profile removed)");
        assert_eq!(folded[2].host, None);
    }

    #[test]
    fn peaks_pick_request_and_token_windows_independently() {
        let steps = vec![
            Step {
                epoch: 0,
                prompt_tokens: 10,
                completion_tokens: 0,
                total_tokens: 10,
            },
            Step {
                epoch: 10,
                prompt_tokens: 10,
                completion_tokens: 0,
                total_tokens: 10,
            },
            Step {
                epoch: 20,
                prompt_tokens: 10,
                completion_tokens: 0,
                total_tokens: 10,
            },
            // One huge turn fifty minutes later: inside the hour window, so the
            // hour's request and token peaks coincide; the minute's do not.
            Step {
                epoch: 3000,
                prompt_tokens: 9_000,
                completion_tokens: 0,
                total_tokens: 9_000,
            },
        ];
        let peaks = peak_windows(steps, &[60, 3600]).expect("series is non-empty");
        let minute = &peaks.windows[0];
        // The request peak is the three quick turns; the token peak is the big
        // one alone — different windows, as intended.
        assert_eq!((minute.max_requests, minute.max_tokens), (3, 9_000));
        assert_eq!(minute.max_requests_window_end, "1970-01-01T00:00:20Z");
        assert_eq!(minute.max_tokens_window_end, "1970-01-01T00:50:00Z");
        let hour = &peaks.windows[1];
        assert_eq!((hour.max_requests, hour.max_tokens), (4, 9_030));
        assert_eq!(hour.max_tokens_window_end, "1970-01-01T00:50:00Z");
        // Turns an hour apart never share a trailing 1-hour window.
        let gapped = peak_windows(
            vec![
                Step {
                    epoch: 0,
                    prompt_tokens: 10,
                    completion_tokens: 0,
                    total_tokens: 10,
                },
                Step {
                    epoch: 4000,
                    prompt_tokens: 10,
                    completion_tokens: 0,
                    total_tokens: 10,
                },
            ],
            &[3600],
        )
        .expect("series is non-empty");
        assert_eq!(gapped.windows[0].max_requests, 1);
        assert!(peak_windows([], &[60]).is_none());
    }
}

/// Price each model row at its resolved list price and fold the surface
/// totals: `estimated_cost_usd` sums priced rows only, and an unpriced
/// model's tokens land in `unpriced_tokens` so the surface can render the
/// sum as a floor with its unknown remainder quantified — never a silent
/// zero, never a partial total presented as complete.
fn attach_costs(surface: &mut SurfaceUsage, cost: &config::CostConfig) {
    let mut priced = 0.0f64;
    let mut unpriced = 0u64;
    for row in &mut surface.models {
        match cost.resolve(&row.model) {
            Some(pricing) => {
                let estimate = pricing.estimate_cost(
                    row.prompt_tokens as usize,
                    row.completion_tokens as usize,
                    row.cached_tokens as usize,
                    row.cache_miss_tokens as usize,
                );
                row.estimated_cost_usd = Some(estimate);
                priced += estimate;
            }
            None => unpriced += row.total_tokens,
        }
    }
    surface.estimated_cost_usd = priced;
    surface.unpriced_tokens = unpriced;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row whose cached total exceeds its prompt total sums two different
    /// call sets, and a cache hit is a subset of the prompt — so there is no
    /// rate to report. It renders "n/a" instead of a clamped 100% sitting
    /// above the run's own total; the token columns stay exactly as stored,
    /// since fabricating them would hide the disagreement.
    #[test]
    fn cache_rate_is_absent_for_a_row_whose_bases_disagree() {
        let interactive = vec![interactive_row(
            "model-a",
            "2026-09-01",
            1,
            1000,
            200,
            1200,
            1,
        )];
        let pricing = config::CostConfig::default();
        let stats = aggregate_usage(&interactive, &[], &[], None, None, &pricing);

        let model = &stats.interactive.models[0];
        assert_eq!(model.cached_tokens, 1200);
        assert_eq!(model.cache_hit_rate_bps, None);
        assert_eq!(stats.interactive.cache_hit_rate_bps, None);
    }

    fn interactive_row(
        model: &str,
        day: &str,
        runs: i64,
        prompt: i64,
        completion: i64,
        cached: i64,
        reported: i64,
    ) -> UsageModelDayRow {
        UsageModelDayRow {
            model: model.to_string(),
            day: day.to_string(),
            runs,
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
            cached_input_tokens: cached,
            cache_write_tokens: 0,
            cache_miss_tokens: if reported > 0 {
                (prompt - cached).max(0)
            } else {
                0
            },
            cache_breakdown_calls: reported,
        }
    }

    fn benchmark_row(
        model: &str,
        day: &str,
        cells: i64,
        prompt: i64,
        completion: i64,
    ) -> BenchmarkUsageModelDayRow {
        BenchmarkUsageModelDayRow {
            model: model.to_string(),
            day: day.to_string(),
            cells,
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
        }
    }

    #[test]
    fn aggregates_both_surfaces_with_per_model_coverage_gating() {
        let interactive = vec![
            interactive_row("model-a", "2026-08-01", 2, 1000, 200, 800, 2),
            interactive_row("model-b", "2026-08-01", 1, 500, 100, 0, 0),
            interactive_row("model-a", "2026-08-02", 1, 900, 100, 0, 1),
        ];
        let statuses = vec![
            UsageStatusRow {
                status: "completed".into(),
                runs: 3,
            },
            UsageStatusRow {
                status: "failed".into(),
                runs: 1,
            },
        ];
        let benchmark = vec![benchmark_row("model-a", "2026-08-03", 4, 2000, 400)];
        let pricing = config::CostConfig::default();
        let stats = aggregate_usage(&interactive, &statuses, &benchmark, None, None, &pricing);

        // Interactive totals: prompt 2400, completion 400, cached 800 across
        // 3 reporting calls → 800/2400 = 3333 bps.
        assert_eq!(stats.interactive.run_count, 4);
        assert_eq!(stats.interactive.prompt_tokens, 2400);
        assert_eq!(stats.interactive.completion_tokens, 400);
        assert_eq!(stats.interactive.total_tokens, 2800);
        assert_eq!(stats.interactive.cached_tokens, 800);
        assert_eq!(stats.interactive.cache_reported_calls, 3);
        assert_eq!(stats.interactive.cache_hit_rate_bps, Some(3333));
        assert_eq!(stats.interactive.runs_by_status.get("completed"), Some(&3));
        assert_eq!(stats.interactive.runs_by_status.get("failed"), Some(&1));

        // Per-model gating: model-b never reported a breakdown → None, even
        // though the global rate exists.
        let a = stats
            .interactive
            .models
            .iter()
            .find(|m| m.model == "model-a")
            .unwrap();
        assert_eq!(a.run_count, 3);
        // model-a: 800 cached of 1000 + 900 prompt = 4210 bps.
        assert_eq!(a.cache_hit_rate_bps, Some(4210));
        let b = stats
            .interactive
            .models
            .iter()
            .find(|m| m.model == "model-b")
            .unwrap();
        assert_eq!(b.cache_hit_rate_bps, None);

        // Benchmark totals: cells are the run count; cache fields are honest
        // zeros with a None rate (never 0%).
        assert_eq!(stats.benchmark.run_count, 4);
        assert_eq!(stats.benchmark.total_tokens, 2400);
        assert_eq!(stats.benchmark.cached_tokens, 0);
        assert_eq!(stats.benchmark.cache_hit_rate_bps, None);
        assert!(stats.benchmark.runs_by_status.is_empty());

        // Day series: one row per active UTC day, ascending, both surfaces.
        assert_eq!(
            stats.days,
            vec![
                UsageDay {
                    date: "2026-08-01".into(),
                    interactive_runs: 3,
                    interactive_tokens: 1800,
                    benchmark_runs: 0,
                    benchmark_tokens: 0,
                },
                UsageDay {
                    date: "2026-08-02".into(),
                    interactive_runs: 1,
                    interactive_tokens: 1000,
                    benchmark_runs: 0,
                    benchmark_tokens: 0,
                },
                UsageDay {
                    date: "2026-08-03".into(),
                    interactive_runs: 0,
                    interactive_tokens: 0,
                    benchmark_runs: 4,
                    benchmark_tokens: 2400,
                },
            ]
        );
    }

    #[test]
    fn measured_zero_coverage_is_some_zero_and_unreported_is_none() {
        // A provider that honestly reports zero cached tokens on a
        // breakdown-carrying call is a measured 0% — worth alarming over.
        let measured = vec![interactive_row("model-a", "2026-08-01", 1, 900, 100, 0, 1)];
        let pricing = config::CostConfig::default();
        let stats = aggregate_usage(&measured, &[], &[], None, None, &pricing);
        assert_eq!(stats.interactive.cache_hit_rate_bps, Some(0));

        // No breakdown anywhere → None (renders "n/a").
        let unreported = vec![interactive_row("model-a", "2026-08-01", 1, 900, 100, 0, 0)];
        let pricing = config::CostConfig::default();
        let stats = aggregate_usage(&unreported, &[], &[], None, None, &pricing);
        assert_eq!(stats.interactive.cache_hit_rate_bps, None);
    }

    #[test]
    fn empty_store_yields_zeroed_report() {
        let pricing = config::CostConfig::default();
        let stats = aggregate_usage(&[], &[], &[], Some("2026-08-01".into()), None, &pricing);
        assert_eq!(stats.interactive.run_count, 0);
        assert_eq!(stats.benchmark.run_count, 0);
        assert_eq!(stats.interactive.cache_hit_rate_bps, None);
        assert_eq!(stats.since.as_deref(), Some("2026-08-01"));
        assert!(stats.days.is_empty());
    }

    /// The store-level path: seeded runs land in the right surface (the
    /// benchmark bookkeeping channel stays out of the interactive rollup),
    /// terminal filtering holds, and the UTC day bucket matches the run's
    /// started_at date.
    #[tokio::test]
    async fn store_reduction_separates_surfaces_and_filters_terminal() {
        let workspace = tempfile::tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(workspace.path().join("memory.db"))
                .await
                .unwrap(),
        ));

        // Interactive chat run on 2026-08-01 (UTC) — terminal, counts.
        store
            .create_session("chat-s".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        let mut chat_run = agent_run("chat-run", "chat-s", "chat", "model-a", "completed");
        chat_run.started_at = "2026-08-01T10:00:00Z".parse().unwrap();
        chat_run.finished_at = Some(chat_run.started_at);
        chat_run.prompt_tokens = 1000;
        chat_run.completion_tokens = 200;
        chat_run.total_tokens = 1200;
        chat_run.cached_input_tokens = 800;
        chat_run.cache_breakdown_calls = 1;
        chat_run.cache_miss_tokens = 200;
        store.record_agent_run(chat_run).await.unwrap();

        // In-flight run — excluded until terminal.
        store
            .create_session("live-s".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        let mut live = agent_run("live-run", "live-s", "chat", "model-a", "running");
        live.started_at = "2026-08-01T11:00:00Z".parse().unwrap();
        live.prompt_tokens = 99_999;
        live.total_tokens = 99_999;
        store.record_agent_run(live).await.unwrap();

        // Benchmark bookkeeping run (channel 'benchmark') — excluded from the
        // interactive surface even though it is terminal interactive-shaped.
        store
            .create_session("bench-s".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        let mut bookkeeping =
            agent_run("bench-run", "bench-s", "benchmark", "model-a", "completed");
        bookkeeping.started_at = "2026-08-01T12:00:00Z".parse().unwrap();
        bookkeeping.prompt_tokens = 88_888;
        bookkeeping.total_tokens = 88_888;
        store.record_agent_run(bookkeeping).await.unwrap();

        // A benchmark run with two model-tagged cells on 2026-08-02, plus one
        // in-flight benchmark run whose cells must not count. The canonical
        // definition seeds the benchmark_tasks rows the task-run FK targets.
        let definition = benchmarks::default_benchmark();
        let task_ids: Vec<String> = definition.tasks.iter().map(|t| t.task_id.clone()).collect();
        store.upsert_benchmark(definition).await.unwrap();
        let task_a = task_ids[0].clone();
        let task_b = task_ids.get(1).cloned().unwrap_or_else(|| task_a.clone());
        store
            .upsert_benchmark_run(memory::BenchmarkRun {
                run_id: "brun-1".to_string(),
                benchmark_id: "oxmark-14".to_string(),
                status: "complete".to_string(),
                target_agents: vec!["model-a".to_string()],
                started_at: "2026-08-02T09:00:00Z".parse().unwrap(),
                finished_at: Some("2026-08-02T09:30:00Z".parse().unwrap()),
                score: 1.0,
                passed: 2,
                failed: 0,
                metadata: serde_json::json!({}),
                created_at: "2026-08-02T09:00:00Z".parse().unwrap(),
                updated_at: "2026-08-02T09:30:00Z".parse().unwrap(),
                label: None,
                definition_version: None,
                task_runs: vec![
                    memory::BenchmarkTaskRun {
                        cached_input_tokens: 0,
                        cache_write_tokens: 0,
                        cache_miss_tokens: 0,
                        cache_breakdown_calls: 0,
                        estimated_cost_usd: None,
                        pricing_revision: None,

                        task_run_id: "cell-1".to_string(),
                        run_id: "brun-1".to_string(),
                        task_id: task_a.clone(),
                        target_agent: "model-a".to_string(),
                        requested_agent: None,
                        selected_agent: None,
                        model: Some("model-a".to_string()),
                        provider_type: None,
                        receipt_id: None,
                        status: "passed".to_string(),
                        score: 1.0,
                        passed: true,
                        duration_ms: None,
                        tool_call_count: 0,
                        disallowed_tool_attempt_count: 0,
                        verification_count: 0,
                        verification_failed_count: 0,
                        changed_file_count: 0,
                        failure_reason: None,
                        failure_category: None,
                        prompt_tokens: 2000,
                        completion_tokens: 500,
                        total_tokens: 2500,
                        scoring_details: serde_json::json!({}),
                        review_state: None,
                        review_note: None,
                        reviewed_at: None,
                        created_at: "2026-08-02T09:00:00Z".parse().unwrap(),
                        updated_at: "2026-08-02T09:10:00Z".parse().unwrap(),
                    },
                    memory::BenchmarkTaskRun {
                        cached_input_tokens: 0,
                        cache_write_tokens: 0,
                        cache_miss_tokens: 0,
                        cache_breakdown_calls: 0,

                        estimated_cost_usd: None,
                        pricing_revision: None,

                        task_run_id: "cell-2".to_string(),
                        run_id: "brun-1".to_string(),
                        task_id: task_b.clone(),
                        target_agent: "model-b".to_string(),
                        requested_agent: None,
                        selected_agent: None,
                        model: Some("model-b".to_string()),
                        provider_type: None,
                        receipt_id: None,
                        status: "passed".to_string(),
                        score: 1.0,
                        passed: true,
                        duration_ms: None,
                        tool_call_count: 0,
                        disallowed_tool_attempt_count: 0,
                        verification_count: 0,
                        verification_failed_count: 0,
                        changed_file_count: 0,
                        failure_reason: None,
                        failure_category: None,
                        prompt_tokens: 3000,
                        completion_tokens: 500,
                        total_tokens: 3500,
                        scoring_details: serde_json::json!({}),
                        review_state: None,
                        review_note: None,
                        reviewed_at: None,
                        created_at: "2026-08-02T09:00:00Z".parse().unwrap(),
                        updated_at: "2026-08-02T09:20:00Z".parse().unwrap(),
                    },
                ],
            })
            .await
            .unwrap();
        store
            .upsert_benchmark_run(memory::BenchmarkRun {
                run_id: "brun-queued".to_string(),
                benchmark_id: "oxmark-14".to_string(),
                status: "running".to_string(),
                target_agents: vec![],
                started_at: "2026-08-02T10:00:00Z".parse().unwrap(),
                finished_at: None,
                score: 0.0,
                passed: 0,
                failed: 0,
                metadata: serde_json::json!({}),
                created_at: "2026-08-02T10:00:00Z".parse().unwrap(),
                updated_at: "2026-08-02T10:00:00Z".parse().unwrap(),
                label: None,
                definition_version: None,
                task_runs: vec![memory::BenchmarkTaskRun {
                    cached_input_tokens: 0,
                    cache_write_tokens: 0,
                    cache_miss_tokens: 0,
                    cache_breakdown_calls: 0,

                    estimated_cost_usd: None,
                    pricing_revision: None,

                    task_run_id: "cell-live".to_string(),
                    run_id: "brun-queued".to_string(),
                    task_id: task_a.clone(),
                    target_agent: "model-a".to_string(),
                    requested_agent: None,
                    selected_agent: None,
                    model: Some("model-a".to_string()),
                    provider_type: None,
                    receipt_id: None,
                    status: "running".to_string(),
                    score: 0.0,
                    passed: false,
                    duration_ms: None,
                    tool_call_count: 0,
                    disallowed_tool_attempt_count: 0,
                    verification_count: 0,
                    verification_failed_count: 0,
                    changed_file_count: 0,
                    failure_reason: None,
                    failure_category: None,
                    prompt_tokens: 77_777,
                    completion_tokens: 0,
                    total_tokens: 77_777,
                    scoring_details: serde_json::json!({}),
                    review_state: None,
                    review_note: None,
                    reviewed_at: None,
                    created_at: "2026-08-02T10:00:00Z".parse().unwrap(),
                    updated_at: "2026-08-02T10:00:00Z".parse().unwrap(),
                }],
            })
            .await
            .unwrap();

        let pricing = config::CostConfig::default();
        let stats = usage_stats(&store, None, None, &pricing).await.unwrap();

        assert_eq!(stats.interactive.run_count, 1);
        assert_eq!(stats.interactive.total_tokens, 1200);
        assert_eq!(stats.interactive.cached_tokens, 800);
        assert_eq!(stats.interactive.cache_hit_rate_bps, Some(8000));
        assert_eq!(stats.interactive.runs_by_status.get("completed"), Some(&1));

        assert_eq!(stats.benchmark.run_count, 2);
        assert_eq!(stats.benchmark.total_tokens, 6000);
        let models: Vec<&str> = stats
            .benchmark
            .models
            .iter()
            .map(|m| m.model.as_str())
            .collect();
        assert_eq!(models, vec!["model-b", "model-a"]); // 3500 > 2500

        assert_eq!(stats.days.len(), 2);
        assert_eq!(stats.days[0].date, "2026-08-01");
        assert_eq!(stats.days[0].interactive_tokens, 1200);
        assert_eq!(stats.days[1].date, "2026-08-02");
        assert_eq!(stats.days[1].benchmark_runs, 2);
        assert_eq!(stats.days[1].benchmark_tokens, 6000);

        // The window filter applies to both surfaces.
        let pricing = config::CostConfig::default();
        let windowed = usage_stats(&store, Some("2026-08-02".into()), None, &pricing)
            .await
            .unwrap();
        assert_eq!(windowed.interactive.run_count, 0);
        assert_eq!(windowed.benchmark.run_count, 2);
    }

    fn agent_run(
        run_id: &str,
        session_id: &str,
        channel: &str,
        model: &str,
        status: &str,
    ) -> memory::AgentRunRecord {
        memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.to_string(),
            session_id: session_id.to_string(),
            channel: channel.to_string(),
            user_id: None,
            model: model.to_string(),
            thread_id: session_id.to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: status.to_string(),
            started_at: chrono::Utc::now(),
            finished_at: Some(chrono::Utc::now()),
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: true,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: true,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        }
    }

    #[test]
    fn prices_priced_models_and_quantifies_the_unpriced_remainder() {
        // A catalog-priced model resolves a cost; an unknown model leaves
        // its rows unpriced and its tokens counted as unpriced remainder —
        // the surface sum is a floor with the unknown quantified beside it.
        let interactive = vec![
            interactive_row(
                "claude-sonnet-4-5",
                "2026-08-01",
                1,
                1_000_000,
                100_000,
                0,
                1,
            ),
            interactive_row("mystery-model", "2026-08-01", 1, 500, 100, 0, 0),
        ];
        let pricing = config::CostConfig::default();
        let stats = aggregate_usage(&interactive, &[], &[], None, None, &pricing);
        let priced = stats
            .interactive
            .models
            .iter()
            .find(|m| m.model == "claude-sonnet-4-5")
            .unwrap();
        // 1M miss at $3 + 100k completion at $15 = $3.00 + $1.50.
        let cost = priced.estimated_cost_usd.expect("catalog price");
        assert!((cost - 4.5).abs() < 1e-9, "cost was {cost}");
        let mystery = stats
            .interactive
            .models
            .iter()
            .find(|m| m.model == "mystery-model")
            .unwrap();
        assert!(mystery.estimated_cost_usd.is_none());
        // Floor + remainder: priced sum stands alone, unpriced tokens disclosed.
        assert!((stats.interactive.estimated_cost_usd - 4.5).abs() < 1e-9);
        assert_eq!(stats.interactive.unpriced_tokens, 600);
    }

    #[test]
    fn every_token_unpriced_renders_the_sum_as_a_floor_not_a_total() {
        let interactive = vec![interactive_row(
            "no-such-model",
            "2026-08-01",
            1,
            1000,
            100,
            0,
            0,
        )];
        let pricing = config::CostConfig::default();
        let stats = aggregate_usage(&interactive, &[], &[], None, None, &pricing);
        assert_eq!(stats.interactive.estimated_cost_usd, 0.0);
        assert_eq!(stats.interactive.unpriced_tokens, 1100);
    }
}
