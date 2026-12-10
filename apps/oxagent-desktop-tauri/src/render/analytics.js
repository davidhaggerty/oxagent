// The Analytics tab: two tabs over two different questions, not one long
// scroll of both.
//
//   • Individual usage — the operator's OWN runs: the token rollup (GET
//     /usage-stats) and the interactive run telemetry (GET /agent-analytics).
//     This is the default view: "how were my agent runs going" is the question
//     the tab is opened for. The rollup's estimated-cost fields stay
//     server-side and render nowhere — in this view or any other: a list-price
//     estimate is not what a provider bills, so the app reports tokens, cache
//     rate, and time instead.
//   • Benchmarks — the OxMark side: the 4-card score dashboard (GET
//     /benchmark-analytics), the pivot explorer (POST
//     /benchmark-analytics/pivot), and the all-runs explorer (paged through
//     GET /benchmark-runs).
//
// The benchmark half keeps its own Overview/Explore segmented control inside
// it. The all-runs explorer is benchmark run-list data, so it lives on the
// benchmarks tab only.

import {
  state,
  esc,
  dateText,
  chatTimeText,
  railTimeText,
  durationMsText,
  formatDecodeRate,
  scoreBand,
  pill,
  formatTokens,
  empty,
  PIVOT_DIMENSIONS,
  PIVOT_METRICS,
  PIVOT_CHART_TYPES,
  PIVOT_FILTER_KEYS,
  pivotActiveFilters,
  isProportionMetric,
  drillFilterKeyForDimension,
  runIdentity,
} from "../state.js";
import { renderErrorBanner } from "./_internal.js";
import { usagePanel } from "./usage.js";

// Tab wrapper, mirroring benchmarksTab(): the panel lives in #transcript so it
// owns the workspace's flexible scroll row (overflow:auto, min-height:0).
export function analyticsTab() {
  return `<section id="transcript" class="transcript transcript-benchmarks"><div class="centered benchmark-panel">${analyticsPanel()}</div></section>`;
}

// Loading placeholder with a visible spinner — the Analytics tab is the heaviest
// lazy load, and a bare grey "Loading…" line reads as dead space. Mirrors the
// project explorer's <span class="spinner"> Loading… affordance.
function loadingText(message) {
  return `<p class="empty"><span class="spinner" aria-hidden="true"></span> ${esc(message)}</p>`;
}

// Exported for direct unit testing (the tab wrapper just frames it in the
// transcript section).
export function analyticsPanel() {
  return `
    ${renderErrorBanner()}
    ${analyticsTabControl()}
    ${state.analyticsTab === "benchmarks" ? benchmarksTabPanel() : individualUsagePanel()}`;
}

// The Individual usage tab: spend first, then run health. Both payloads are
// about the operator's own runs — the benchmark dashboard has its own tab.
function individualUsagePanel() {
  return `
    ${analyticsHero("Individual usage", "Token usage, cache hit rate, and run health across your own agent runs.")}
    ${usagePanel("interactive")}
    ${agentAnalyticsPanel()}`;
}

// The Benchmarks tab: score dashboard or pivot explorer (the Overview/Explore
// control picks), then the benchmark surface's own spend breakdown, then the
// all-runs explorer under both.
function benchmarksTabPanel() {
  const data = state.benchmarkAnalytics;
  const page = state.analyticsRunsPage;
  return `
    ${analyticsHero("Benchmark Analytics", "Score trends, model rankings, and failure patterns across every run.")}
    ${analyticsSegmentedControl()}
    ${state.analyticsView === "explore" ? explorerPanel() : (data ? widgets(data) : analyticsLoadState())}
    ${usagePanel("benchmark")}
    <section class="benchmark-section">
      <div class="section-heading"><span>All runs</span>${runsCountLabel(page)}</div>
      ${runsExplorer(page)}
    </section>`;
}

// The two-tab control. `data-action="analytics-tab"` with `data-tab` carries
// the target; the action handler flips state.analyticsTab and lazy-loads the
// newly visible tab's payloads. Individual usage is the default.
function analyticsTabControl() {
  const tab = state.analyticsTab === "benchmarks" ? "benchmarks" : "usage";
  const button = (value, label) =>
    `<button type="button" class="seg ${tab === value ? "seg-active" : ""}" data-action="analytics-tab" data-tab="${value}" aria-pressed="${tab === value}">${label}</button>`;
  return `<div class="analytics-tabs" role="group" aria-label="Analytics view">${button("usage", "Individual usage")}${button("benchmarks", "Benchmarks")}</div>`;
}

// The tab's title block. The eyebrow stays ANALYTICS (the center tab's name);
// the heading and subhead name which of the two questions is on screen. The
// aside carries when the numbers were read and the button that re-reads them —
// a spend dashboard that silently caches is worse than no dashboard.
function analyticsHero(heading, subhead) {
  const stamp = state.analyticsRefreshedAt;
  return `
    <article class="benchmark-hero">
      <div class="benchmark-hero-main">
        <div>
          <span class="eyebrow">ANALYTICS</span>
          <h2>${esc(heading)}</h2>
          <p>${esc(subhead)}</p>
        </div>
        <div class="analytics-freshness">
          ${stamp ? `<span title="Data as of ${esc(dateText(stamp))}">Updated ${esc(chatTimeText(stamp))}</span>` : ""}
          <button type="button" class="ghost" data-action="refresh-analytics" title="Re-read this tab's stats from the gateway">Refresh</button>
        </div>
      </div>
    </article>`;
}

/* ─── Interactive run telemetry ─── */

// Durations render through the shared durationMsText policy (state/format.js):
// "820ms", "4.2s", "42s", "4m 57s" — the exact ms value rides each cell's
// hover title where it exists.

// Whether the agent itself lost a run is the runtime's own classification
// (the `failed` flag on the payload's run row) — the same one the success
// rate counts. A surface that keeps its own list of failure statuses drifts
// from that rate the moment a status the list does not know arrives.

// The Run cell's label: the thread title when the run has one, else a short
// id. The benchmark harness mints cell run ids shaped
// "benchmark-task:<uuid>:<task>:<cell>:s<n>" whose 8-char prefix is always
// "benchmar" — a column of a dozen identical "benchmar" cells reads as broken
// data, so those derive a cell label; anything else keeps the id prefix.
export function recentRunLabel(row) {
  if (row.session_title) return row.session_title;
  const id = row.run_id || "";
  const cell = id.match(/^benchmark-task:[0-9a-f-]+:(.+)$/);
  if (cell) return `cell ${cell[1].replace(/:/g, "·")}`;
  return id ? id.slice(0, 8) : "—";
}

function agentAnalyticsPanel() {
  const data = state.agentAnalytics;
  if (state.agentAnalyticsError) {
    return `<section class="analytics-section"><div class="analytics-card"><div class="empty">
      <p>Run telemetry unavailable.</p><p class="muted">${esc(state.agentAnalyticsError)}</p>
      <button type="button" class="ghost" data-action="retry-agent-analytics">Retry</button>
    </div></div></section>`;
  }
  if (!data) {
    return `<section class="analytics-section" role="status" aria-live="polite"><div class="analytics-card">${loadingText("Loading run telemetry…")}</div></section>`;
  }
  // Success rate over FINISHED runs only: an
  // in-flight run has no outcome yet, and a cancelled/interrupted run is
  // terminal but not a failure — neither belongs in the denominator. The
  // excluded counts are disclosed in a footnote, never silently dropped.
  const terminalRuns = data.successful_runs + data.failed_runs;
  const successRate = terminalRuns ? Math.round((data.successful_runs / terminalRuns) * 100) : 0;
  const excludedNote = data.active_runs || data.cancelled_runs
    ? `<p class="analytics-footnote">* success rate counts finished runs only — ${data.active_runs} active and ${data.cancelled_runs || 0} cancelled/interrupted excluded.</p>`
    : "";
  // The reported-reasoning total sums the window's runs, and a run whose
  // provider never reported a reasoning count contributes only part of its
  // own. The payload carries how many runs reported a complete count, so the
  // KPI names its coverage instead of presenting a partial sum as whole.
  const reasoningRuns = Number(data.run_count) || 0;
  const reasoningCompleteRuns = Number(data.reported_reasoning_complete_runs) || 0;
  const reasoningCoverage = reasoningRuns > 0 && reasoningCompleteRuns < reasoningRuns
    ? `<small>${reasoningCompleteRuns} of ${reasoningRuns} runs complete</small>`
    : "";
  // The token totals sum the window's runs, and a run whose provider never
  // reported usage contributes a zero, not a measurement — so the total
  // covers only the runs that reported. The payload carries that count, so
  // the KPI names its coverage instead of presenting a partial bill as
  // whole. A payload without the counter says nothing: an unknown coverage
  // is not a measured zero.
  const usageRuns = Number(data.run_count) || 0;
  const usageReportedRuns = data.usage_reported_runs == null
    ? null
    : Number(data.usage_reported_runs);
  const usageCoverage = usageReportedRuns != null && usageReportedRuns < usageRuns
    ? `<small>${usageReportedRuns} of ${usageRuns} runs reported usage</small>`
    : "";
  // A provider-retry count the panel could not fully observe renders "n/a" in
  // the row; the card head names what it means, so the absence never reads
  // as a model that never retried.
  const anyUnobservedProviderRetries = (data.models || [])
    .some((row) => row.provider_retry_count == null);
  // Provider response-time tracker: per-step streaming telemetry rolled into
  // first-token (TTFT), connect, and decode-throughput distributions.
  // Coverage-gated like every number here — zero measured steps renders "n/a"
  // (never a fabricated 0 ms); partial coverage adds the footnote legend.
  const latency = data.provider_latency;
  const latencyMeasured = !!latency && latency.steps_measured > 0;
  const firstTokenText = (ms) => (latencyMeasured ? durationMsText(ms) : "n/a");
  // The rate's own presence decides, not a count: the payload says `null`
  // when no step measured a decode window, and a measured zero is a
  // different thing entirely.
  const decodeThroughputText = latency && latency.decode_tokens_per_second != null
    ? formatDecodeRate(latency.decode_tokens_per_second)
    : "n/a";
  // The decode-throughput KPI states what it covers. The rate describes the
  // steps that measured a decode window, so a rate that covers part of the
  // run must say so beside it — a bare "50 tok/s" reads as the run's whole
  // speed. An absent rate names its reason instead of a bare "n/a".
  const latencyCoverageNotes = [];
  if (latency && latency.steps_measured > 0 && latency.steps_measured < latency.steps) {
    latencyCoverageNotes.push(
      `* first-token stats cover ${latency.steps_measured} of ${latency.steps} steps — whole-turn responses and pre-v83 runs are unmeasured, not instant.`,
    );
  }
  if (latency && latency.decode_steps > 0 && latency.decode_steps < latency.steps) {
    latencyCoverageNotes.push(
      `* decode throughput covers ${latency.decode_steps} of ${latency.steps} steps — the rest carried no decode window.`,
    );
  }
  if (latency && latency.decode_steps === 0) {
    latencyCoverageNotes.push(
      latency.usage_less_steps > 0
        ? "* decode throughput: n/a — the provider reported no usage."
        : (latency.steps > 0
          ? "* decode throughput: n/a — no step measured a decode window."
          : "* decode throughput: n/a — no steps recorded yet."),
    );
  }
  const latencyCoverageNote = latencyCoverageNotes.length
    ? `<p class="analytics-footnote">${latencyCoverageNotes.join(" ")}</p>`
    : "";
  // The models table shows the top ten by tokens. The panel says how many it
  // left out, so ten rows never read as the whole fleet — the row count is
  // the model's count, not the length of the rendered HTML.
  const modelTotal = (data.models || []).length;
  const modelShown = Math.min(modelTotal, 10);
  const modelRows = (data.models || []).slice(0, 10).map((row) => {    const lat = row.provider_latency;
    const latencyCell = lat && lat.steps_measured > 0
      ? `<td class="num" title="Request → first streamed token; avg / p95 over ${lat.steps_measured} measured steps">${esc(durationMsText(lat.first_token_avg_ms))} / ${esc(durationMsText(lat.first_token_p95_ms))}${lat.steps_measured < lat.steps ? ` (${lat.steps_measured} of ${lat.steps} steps)` : ""}</td>`
      : `<td class="num" title="No measured streaming steps — unmeasured, not fast">—</td>`;
    // A model whose runs did not all report usage has a partial token
    // total: the runs that reported nothing contribute a zero, not a
    // measurement, so the cell says so beside the number instead of
    // letting the total read as the model's whole spend.
    const reported = row.usage_reported_runs == null ? null : Number(row.usage_reported_runs);
    const partialUsage = reported != null && reported < Number(row.run_count || 0);
    const usageCell = `<td class="num"${partialUsage ? ` title="${reported} of ${row.run_count} runs reported usage"` : ""}>${esc(formatTokens(row.total_tokens || 0))}${partialUsage ? " (partial)" : ""}</td>`;
    // The reported-reasoning total covers only the runs whose provider
    // reported a complete count, so the cell names its cohort: "1 of 80
    // runs" says how much of the model's reasoning the number misses, and
    // "(partial)" alone cannot. A payload without the counter keeps the
    // older marker rather than inventing a denominator.
    const reasoningRuns = Number(row.run_count) || 0;
    const reasoningComplete = row.reasoning_complete_runs == null ? null : Number(row.reasoning_complete_runs);
    const reasoningNote = reasoningComplete == null
      ? (row.reasoning_tokens_complete ? "" : " (partial)")
      : (reasoningComplete < reasoningRuns ? ` (${reasoningComplete} of ${reasoningRuns} runs)` : "");
    const reasoningCell = `<td class="num" title="Provider-reported reasoning tokens${reasoningComplete == null ? "; partial when a turn omitted the field" : `; ${reasoningComplete} of ${reasoningRuns} runs reported a complete count`}">${esc(formatTokens(row.reported_reasoning_tokens || 0))}${reasoningNote}</td>`;
    return `<tr><td class="model-name" title="${esc(row.agent || "—")}">${esc(row.agent || "—")}</td><td class="model-name" title="${esc(row.model)}">${esc(row.model)}</td>
      <td class="num">${row.run_count}</td><td class="num">${row.successful_runs}/${row.failed_runs}${row.cancelled_runs ? ` <span class="analytics-cancelled" title="${row.cancelled_runs} cancelled/interrupted — not failures">+${row.cancelled_runs} cancelled</span>` : ""}${row.active_runs ? ` <span class="analytics-active" title="${row.active_runs} still running — no outcome yet">+${row.active_runs} in flight</span>` : ""}</td>
      ${usageCell}
      ${reasoningCell}
      <td class="num" title="Estimate from visible provider-emitted reasoning text only">~${esc(formatTokens(row.estimated_reasoning_tokens || 0))}</td>
      <td class="num"${row.provider_retry_count == null ? ' title="The provider\'s retry count was not fully observed for this model\'s runs"' : ""}>${row.retry_events || 0}/${row.provider_retry_count ?? "n/a"}</td>
      ${latencyCell}
      <td class="num">${esc(durationMsText(row.average_duration_ms))}</td></tr>`;
  }).join("");
  // The events list shows the eight most frequent event kinds. The card head
  // says how many kinds the window holds, so eight rows never read as the
  // whole telemetry vocabulary.
  const eventTotal = (data.events || []).length;
  const eventShown = Math.min(eventTotal, 8);
  const eventRows = (data.events || []).slice(0, 8).map((row) =>
    `<li><span>${esc(row.name)}</span><b>${row.count}</b><small>${row.run_count} runs</small></li>`).join("");
  // A channel's token total covers only the runs whose provider reported
  // usage; the rest contribute a zero, not a measurement. The row names its
  // coverage beside the number — the same question the aggregate's KPI and
  // the per-model row answer.
  const channelRows = (data.channels || []).map((row) => {
    const reported = row.usage_reported_runs == null ? null : Number(row.usage_reported_runs);
    const partialUsage = reported != null && reported < Number(row.run_count || 0);
    const coverage = partialUsage ? ` · ${reported} of ${row.run_count} runs reported usage` : "";
    return `<li><span>${esc(row.key)}</span><b>${row.run_count}</b><small>${esc(formatTokens(row.total_tokens || 0))} tokens${coverage}</small></li>`;
  }).join("");
  // The Run cell is the thread the run executed in — the operator's mental
// key — with the full run id on the hover title. Untitled and deleted
// sessions fall back to the short id, so the cell is never empty. The When
// cell is rail-recency ("now" → "5m" → "3h" → "2d" → date); the full
// instant rides its title. duration_ms exact value rides the duration
// cell's title, mirroring the labeled-estimates convention.
  // The recent-runs table shows the twelve most recent runs of the window.
  // The card head says how many runs the window holds, so twelve rows never
  // read as the whole window.
  const recentTotal = (data.recent_runs || []).length;
  const recentShown = Math.min(recentTotal, 12);
  const recentRows = (data.recent_runs || []).slice(0, 12).map((row) => {
    const label = recentRunLabel(row);
    const runTitle = row.session_title ? `${row.session_title} · ${row.run_id || ""}` : (row.run_id || "");
    const when = row.finished_at || row.started_at;
    const durationTitle = row.duration_ms != null ? ` title="${row.duration_ms} ms"` : "";
    const statusClass = row.failed ? ` class="analytics-failed"` : "";
    // The run cell is the drill-down's entry point — the thread is the
    // operator's mental key for "which run was that". It is a button (not a
    // bare cell) so the affordance is focusable and Enter/Space reach it
    // through the delegated click path; the tooltip keeps the full
    // thread · run-id pair a truncated label can lose.
    return `<tr><td class="model-name" title="${esc(runTitle)}"><button type="button" class="analytics-run-link" data-action="open-run-cost" data-run-id="${esc(row.run_id || "")}" title="${esc(runTitle)}">${esc(label)}</button></td>
      <td class="muted" title="${esc(dateText(when))}">${esc(railTimeText(when))}</td>
      <td>${esc(row.channel)}</td><td class="model-name" title="${esc(row.selected_agent || row.model)}">${esc(row.selected_agent || row.model)}</td>
      <td${statusClass}>${esc(row.status)}</td><td class="num"${durationTitle}>${esc(durationMsText(row.duration_ms))}</td>
      <td class="num"${row.usage_source === "unknown" ? ' title="The provider reported no usage for this run — its token count is unmeasured, not zero"' : ""}>${row.usage_source === "unknown" ? "—" : esc(formatTokens(row.total_tokens || 0))}</td>
      <td class="num">${row.total_tool_calls}</td>
      <td class="num">${row.retry_events || 0}</td></tr>`;
  }).join("");
  return `
    <section class="analytics-section">
      <div class="analytics-section-heading"><span>Interactive run health</span><small>${data.run_count} recent runs</small></div>
      <div class="analytics-kpis">
        <div><b>${data.run_count}</b><span>Runs</span></div><div><b>${successRate}%</b><span>Success rate</span></div>
        <div><b>${data.active_runs}</b><span>Active</span></div><div title="Tokens from the window's runs${usageReportedRuns != null ? `; ${usageReportedRuns} of ${usageRuns} runs reported usage` : ""}"><b>${esc(formatTokens(data.total_tokens || 0))}</b><span>Tokens</span>${usageCoverage}</div>
        <div><b>${data.total_tool_calls}</b><span>Tool calls</span></div><div><b>${data.retry_events}</b><span>Recovery retries</span></div>
        <div title="Provider-reported reasoning tokens${reasoningRuns > 0 ? `; ${reasoningCompleteRuns} of ${reasoningRuns} runs reported a complete count` : ""}"><b>${esc(formatTokens(data.reported_reasoning_tokens || 0))}</b><span>Reported reasoning</span>${reasoningCoverage}</div><div><b>~${esc(formatTokens(data.estimated_reasoning_tokens || 0))}</b><span>Visible reasoning est.</span></div>
        <div><b>${esc(durationMsText(data.average_duration_ms))}</b><span>Avg duration</span></div><div><b>${esc(durationMsText(data.p95_duration_ms))}</b><span>P95 duration</span></div>
        <div><b>${esc(firstTokenText(latency && latency.first_token_avg_ms))}</b><span>Avg first token</span></div><div><b>${esc(firstTokenText(latency && latency.first_token_p50_ms))}</b><span>P50 first token</span></div><div><b>${esc(firstTokenText(latency && latency.first_token_p95_ms))}</b><span>P95 first token</span></div><div><b>${esc(decodeThroughputText)}</b><span>Decode throughput</span></div>
      </div>
      ${latencyCoverageNote}
    </section>
    <section class="analytics-grid analytics-run-breakdowns">
      <div class="analytics-card span-full"><div class="card-head"><span>Profiles and models</span><small>provider counts; ~ visible-text estimates${anyUnobservedProviderRetries ? "; n/a = the provider's retry count was not fully observed" : ""}${modelShown < modelTotal ? `; the top ${modelShown} of ${modelTotal} models by tokens` : ""}</small></div>
        ${modelRows ? `<div class="analytics-table-scroll" tabindex="0"><table class="leaderboard-table" aria-label="Interactive runs by model"><thead><tr><th scope="col">Agent</th><th scope="col">Model</th><th scope="col">Runs</th><th scope="col">Pass/fail</th><th scope="col">Tokens</th><th scope="col">Reasoning</th><th scope="col">Visible est.</th><th scope="col">Recovery/provider retries</th><th scope="col">First token avg/p95</th><th scope="col">Avg duration</th></tr></thead><tbody>${modelRows}</tbody></table>${excludedNote}</div>` : empty("No interactive runs yet.")}
      </div>
      <div class="analytics-card span-full"><div class="card-head"><span>Channels and durable events</span><small>event-level telemetry${eventShown < eventTotal ? `; the ${eventShown} most frequent of ${eventTotal} event kinds` : ""}</small></div>
        <div class="analytics-lists"><ul>${channelRows || `<li>${empty("No channels yet.")}</li>`}</ul><ul>${eventRows || `<li>${empty("No events yet.")}</li>`}</ul></div>
      </div>
    </section>
    <section class="analytics-card analytics-recent-runs"><div class="card-head"><span>Recent run telemetry</span><small>thread · recency · exact provider fields · labeled estimates · retries${recentShown < recentTotal ? `; the ${recentShown} most recent of ${recentTotal} runs` : ""}</small></div>
      ${recentRows ? `<div class="analytics-table-scroll" tabindex="0"><table class="leaderboard-table" aria-label="Recent runs"><thead><tr><th scope="col">Run</th><th scope="col">When</th><th scope="col">Channel</th><th scope="col">Profile/model</th><th scope="col">Status</th><th scope="col">Duration</th><th scope="col">Tokens</th><th scope="col">Tools</th><th scope="col">Recovery retries</th></tr></thead><tbody>${recentRows}</tbody></table></div>` : empty("No interactive runs yet.")}
    </section>`;
}

// The Overview/Explore segmented control, inside the Benchmarks tab.
// `data-action="analytics-view"` with `data-view` carries the target; the
// action handler flips state.analyticsView (and, on entering Explore,
// triggers the first loadPivot + chart mount).
function analyticsSegmentedControl() {
  const view = state.analyticsView || "overview";
  const seg = (value, label) =>
    `<button type="button" class="seg ${view === value ? "seg-active" : ""}" data-action="analytics-view" data-view="${value}" aria-pressed="${view === value}">${label}</button>`;
  return `<div class="analytics-segments">${seg("overview", "Overview")}${seg("explore", "Explore")}</div>`;
}

// Dashboard section state: error with retry (rethrows into loadAnalytics) when
// a load failed, otherwise the initial "Loading…" placeholder. Distinct from
// analyticsRunsPage.error, which covers the All-runs explorer below.
function analyticsLoadState() {
  if (state.analyticsError) {
    return `<section class="benchmark-section" role="status" aria-live="polite">
      <div class="empty">
        <p>Couldn't load analytics.</p>
        <p class="muted">${esc(state.analyticsError)}</p>
        <button type="button" class="ghost" data-action="retry-analytics">Retry</button>
      </div>
    </section>`;
  }
  // role=status + aria-live=polite so a screen reader announces the swap from
  // "Loading…" to the populated dashboard — without it, a SR user tabbing into
  // the analytics tab after it lazy-loads hears nothing about the in-flight or
  // just-completed load.
  return `<section class="benchmark-section" role="status" aria-live="polite">${loadingText("Loading analytics…")}</section>`;
}

/* ─── Dashboard widgets (Overview) ─── */

function widgets(data) {
  return `
    <section class="analytics-grid">
      <div class="analytics-card analytics-trend">${trendWidget(data.trend || [])}</div>
      <div class="analytics-card analytics-leaderboard">${leaderboardWidget(data.leaderboard || [])}</div>
      <div class="analytics-card analytics-failures">${failuresWidget(data.failures || [])}</div>
      <div class="analytics-card analytics-tokens">${tokensWidget(data.leaderboard || [])}</div>
    </section>`;
}

// A score-over-time sparkline: one flex column per run, height scaled to its
// score, oldest → newest. No SVG; just a flex row of bars. Falls back to an
// empty state when there are no terminal runs yet.
function trendWidget(trend) {
  if (!trend.length) return `<div class="card-head"><span>Score over time</span></div>${empty("No finished runs yet — run an agent or a benchmark.")}`;
  const max = 100; // scores are 0..1 → percent
  const bars = trend.map((point) => {
    const pct = Math.round((point.score || 0) * 100);
    const pointLabel = esc(point.label || point.benchmark_id || point.run_id);
    // Each point carries its run's uncertainty (bootstrap CI over cells +
    // per-cell sample count, populated by analytics::aggregate). A single-
    // execution run renders the explicit "no CI" caveat so the point never
    // reads as a measurement; unknown points stay bare.
    const ci =
      typeof point.ci_low === "number" && typeof point.ci_high === "number"
        ? ` [${Math.round(point.ci_low * 100)}–${Math.round(point.ci_high * 100)}%]`
        : "";
    const n = point.samples > 1 ? ` (n=${point.samples})` : point.samples === 1 ? " (n=1, no CI)" : "";
    // Definition version (F16): a trend crossing a version boundary mixes
    // non-comparable task sets — mark the point so the chart reads as a
    // definition change, not model drift.
    const version = point.definition_version ? ` v${point.definition_version}` : "";
    const detail = `${pointLabel} ·${version} ${pct}%${ci}${n}`;
    return `<div class="spark-bar ${scoreBand(point.score)}" style="--h:${(pct / max) * 100}%" title="${detail}" aria-label="${detail} — open scorecard" role="button" tabindex="0" data-action="scorecard" data-run="${esc(point.run_id)}"></div>`;
  }).join("");
  return `
    <div class="card-head"><span>Score over time</span><small>${trend.length} run${trend.length === 1 ? "" : "s"}</small></div>
    <div class="spark-row">${bars}</div>
    <div class="spark-axis"><span>${esc(dateText(trend[0].started_at, true))}</span><span>${esc(dateText(trend[trend.length - 1].started_at, true))}</span></div>`;
}

// Per-model aggregate, ranked by avg score. A plain table — the "leaderboard"
// framing is just sort order + a rank column. The 95% CI column is a Wilson
// interval over each model's pass rate (server-computed via wilson_ci); it is
// blank when the backend didn't supply bounds for a row.
function leaderboardWidget(rows) {
  if (!rows.length) return `<div class="card-head"><span>Model leaderboard</span></div>${empty("No model-tagged task runs yet — run a benchmark to rank models here.")}`;
  const body = rows.map((row, i) => {
    // Same predicate as the pivot table's CI column: show the interval whenever
    // the backend supplied both bounds (a [0%–0%] CI is valid data, not an
    // absence). The old (ci_low || ci_high) > 0 rule rendered "—" for any
    // zero-low bound, inconsistently.
    const ci = row.ci_low != null && row.ci_high != null
      ? `[${Math.round((row.ci_low || 0) * 100)}%–${Math.round((row.ci_high || 0) * 100)}%]`
      : "—";
    return `
    <tr>
      <td class="rank">${i + 1}</td>
      <td class="model-name" title="${esc(row.model)}">${esc(row.model)}</td>
      <td class="num">${Math.round((row.avg_score || 0) * 100)}%</td>
      <td class="num">${Math.round((row.pass_rate || 0) * 100)}%</td>
      <td class="num">${ci}</td>
      <td class="num">${row.run_count}</td>
      <td class="num">${row.task_count}</td>
      <td class="num">${esc(formatTokens(row.total_tokens || 0))}</td>
    </tr>`;
  }).join("");
  return `
    <div class="card-head"><span>Model leaderboard</span><small>by avg score</small></div>
    <div class="analytics-table-scroll" tabindex="0"><table class="leaderboard-table" aria-label="Model leaderboard">
      <thead><tr><th scope="col">Rank</th><th scope="col">Model</th><th scope="col">Avg</th><th scope="col">Pass</th><th scope="col">95% CI</th><th scope="col">Runs</th><th scope="col">Tasks</th><th scope="col">Tokens</th></tr></thead>
      <tbody>${body}</tbody>
    </table></div>`;
}

// Failure-category breakdown as a stacked horizontal bar. Each category is a
// colored segment whose width is its share of total failures.
function failuresWidget(slices) {
  const palette = { timeout: "bad", error: "bad", mismatch: "live" };
  const total = slices.reduce((sum, s) => sum + s.count, 0);
  if (!total) return `<div class="card-head"><span>Failure breakdown</span></div>${empty("No failures recorded.")}`;
  const segments = slices.map((slice) => {
    const widthPct = (slice.count / total) * 100;
    return `<div class="stack-seg ${palette[slice.category] || ""}" style="width:${widthPct}%" title="${esc(slice.category)}: ${slice.count}"></div>`;
  }).join("");
  const legend = slices.map((slice) =>
    `<span class="stack-legend"><i class="stack-dot ${palette[slice.category] || ""}"></i>${esc(slice.category)} <b>${slice.count}</b></span>`
  ).join("");
  return `
    <div class="card-head"><span>Failure breakdown</span><small>${total} failure${total === 1 ? "" : "s"}</small></div>
    <div class="stack-bar">${segments}</div>
    <div class="stack-legend-row">${legend}</div>`;
}

// High-level token usage grouped by model. Per-run and per-benchmark detail is
// already available in the clickable All Runs explorer below the dashboard.
function tokensWidget(models) {
  const bars = models.filter((model) => model.total_tokens > 0).sort((a, b) => b.total_tokens - a.total_tokens);
  if (!bars.length) return `<div class="card-head"><span>Token usage by model</span></div>${empty("No model-tagged token data yet — run a benchmark to break usage down by model.")}`;
  const max = Math.max(1, ...bars.map((bar) => bar.total_tokens));
  const rows = bars.slice(0, 10).map((bar) => {
    const totalPct = (bar.total_tokens / max) * 100;
    return `<div class="token-row">
      <span class="token-label" title="${esc(bar.model)}">${esc(bar.model)}</span>
      <div class="token-bar-track" style="--w:${totalPct}%">
        <div class="token-bar-prompt"></div>
      </div>
      <span class="token-total">${esc(formatTokens(bar.total_tokens))}</span>
    </div>`;
  }).join("");
  return `
    <div class="card-head"><span>Token usage by model</span><small>all task runs</small></div>
    <div class="token-rows">${rows}</div>`;
}

/* ─── Pivot explorer (Explore) ─── */

// The exploratory view: a control bar (dimension × metric × filters × chart
// type), a chart host (an empty div Chart.js mounts into post-render), and a
// sortable data table. The chart host is deliberately empty in the HTML string
// — render/chart.js owns the canvas inside it, mirroring the xterm stable-host
// pattern so morphdom doesn't tear it down on re-render.
function explorerPanel() {
  const p = state.pivot;
  const filters = pivotActiveFilters();
  return `
    <section class="explorer-panel">
      <div class="explorer-controls">
        <label class="ctrl">
          <span class="ctrl-label">Group by</span>
          ${select("pivot-group-by", PIVOT_DIMENSIONS, p.groupBy)}
        </label>
        <label class="ctrl">
          <span class="ctrl-label">Metric</span>
          ${select("pivot-metric", PIVOT_METRICS, p.metric)}
        </label>
        <label class="ctrl">
          <span class="ctrl-label">Chart</span>
          ${select("pivot-chart-type", PIVOT_CHART_TYPES, p.chartType)}
        </label>
        <div class="ctrl ctrl-filter">
          <span class="ctrl-label">Filter</span>
          <div class="filter-input-row">
            <input class="filter-input" type="text" placeholder="model:qwen-coder" aria-label="Filter value" data-input="pivot-filter-value" spellcheck="false" />
            ${filterKeySelect()}
            <button type="button" class="ghost" data-action="pivot-add-filter">Add</button>
          </div>
        </div>
      </div>
      ${filters.length ? `<div class="filter-chips">${filters.map(filterChip).join("")}${clearAllChips()}</div>` : ""}
      ${p.error ? `<div class="empty"><p>Couldn't run pivot.</p><p class="muted">${esc(p.error)}</p><button type="button" class="ghost" data-action="retry-pivot">Retry</button></div>` : pivotBody(p)}
    </section>`;
}

// A styled <select> bound to a pivot mutator. The `data-action` carries the
// control; the action handler reads `value` and routes to the right mutator.
function select(action, options, current) {
  const opts = options.map((o) =>
    `<option value="${esc(o.value)}"${o.value === current ? " selected" : ""}>${esc(o.label)}</option>`
  ).join("");
  return `<select class="pivot-select" data-action="${action}" data-commit="change">${opts}</select>`;
}

// The filter-key dropdown picks which axis the typed filter value applies to.
// Derived from PIVOT_FILTER_KEYS (the same list that drives chip labels and
// the request body) so the dropdown, chips, and payload can never drift apart.
function filterKeySelect() {
  const opts = PIVOT_FILTER_KEYS
    .map(({ key, label }) => `<option value="${key}">${esc(label)}</option>`)
    .join("");
  return `<select class="filter-key-select" aria-label="Filter axis" data-input="pivot-filter-key">${opts}</select>`;
}

function filterChip(f) {
  return `<span class="filter-chip">${esc(f.label)}: ${esc(f.value)} <button type="button" class="filter-chip-x" data-action="pivot-remove-filter" data-key="${esc(f.key)}" aria-label="Remove filter">×</button></span>`;
}

function clearAllChips() {
  return `<button type="button" class="filter-chip filter-chip-clear" data-action="pivot-clear-filters">Clear all</button>`;
}

// The chart + table, or a loading/empty placeholder. The chart host div is the
// stable mount target; it's emitted empty every render so morphdom leaves the
// Chart.js canvas inside it alone.
function pivotBody(p) {
  if (p.loading && !p.data) return loadingText("Running pivot…");
  // For the time dimension, chronological order is what makes the trend
  // legible — the backend sorts by metric value (right for every other
  // dimension), so re-sort a copy into ascending-day order here. Falls through
  // untouched for all other dimensions.
  let rows = p.data?.rows || [];
  if (p.data?.group_by === "started_at_day") {
    rows = [...rows].sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
  }
  const footer = `<div class="explorer-footer">
    <small class="muted">${p.data?.run_count ?? 0} runs · ${p.data?.task_run_count ?? 0} task runs</small>
    <div class="explorer-footer-actions">
      <button type="button" class="ghost" data-action="pivot-export" data-format="csv">Export CSV</button>
      <button type="button" class="ghost" data-action="pivot-export" data-format="json">Export JSON</button>
      <button type="button" class="ghost" data-action="pivot-ask">Ask about this</button>
    </div>
  </div>`;
  // Keep the footer (export/Ask) visible even for a legitimate empty result, so
  // the "Ask about this" path into chat stays reachable after a filter change
  // matches nothing — the old early-return dropped every control.
  if (!rows.length) return `${empty("No task runs match this pivot — adjust its selections.")}${footer}`;
  const isTable = p.chartType === "table";
  return `
    ${isTable ? "" : `<div id="pivotChartHost" class="chart-host" role="img" aria-label="${esc(p.data?.group_by || "")} by ${esc(p.data?.metric || "")} chart"></div>`}
    ${pivotTable(rows, p.metric, p.data?.group_by, p.data?.task_run_count)}
    ${footer}`;
}

// The sortable data table beneath the chart. Value formatting mirrors the
// chart's proportion handling so pass_rate reads "78%" in both places. Rows
// are clickable when the dimension maps to a filter key — clicking drills into
// that group by setting it as a filter and re-running the pivot.
function pivotTable(rows, metric, groupBy, taskRunCount) {
  const proportion = isProportionMetric(metric);
  const fmt = (v) => proportion ? `${Math.round(v * 100)}%` : (v >= 1000 ? Math.round(v).toLocaleString() : String(Math.round(v * 100) / 100));
  const ciHeader = metric === "pass_rate" ? `<th scope="col">95% CI</th>` : "";
  const drillKey = drillFilterKeyForDimension(groupBy);
  const body = rows.map((r) => {
    const ci = metric === "pass_rate" && (r.ci_low != null && r.ci_high != null)
      ? `<td class="num">[${Math.round((r.ci_low || 0) * 100)}%–${Math.round((r.ci_high || 0) * 100)}%]</td>`
      : metric === "pass_rate" ? `<td class="num">—</td>` : "";
    // Share needs a denominator: without one (the response's task_run_count
    // absent or zero while rows exist) the share is unknowable — "0%" would
    // say "none of the runs are this row's" about rows that exist. The CI
    // column already speaks this dialect.
    const share = taskRunCount ? Math.round((r.count / taskRunCount) * 100) : null;
    // A drillable row carries the filter key + value and renders as a button-
    // like link; non-drillable dimensions (task/failure_category/day) render
    // as plain rows so the click target is honest about what it does.
    const drillAttrs = drillKey
      ? ` data-action="pivot-drill" data-key="${esc(drillKey)}" data-value="${esc(r.key)}" role="button" tabindex="0" title="Drill into ${esc(r.key)}"`
      : "";
    const keyCell = drillKey
      ? `<td class="explorer-key explorer-key--drillable">${esc(r.key)}</td>`
      : `<td class="explorer-key">${esc(r.key)}</td>`;
    return `<tr${drillAttrs}>
      ${keyCell}
      <td class="num">${fmt(r.value)}</td>
      <td class="num">${r.count}</td>
      <td class="num muted">${share == null ? "—" : `${share}%`}</td>
      ${ci}
    </tr>`;
  }).join("");
  const hint = drillKey
    ? ` <small class="muted">click a row to drill in</small>`
    : "";
  return `<div class="explorer-table-wrap">
    <table class="explorer-table" aria-label="Pivot results by ${esc((groupBy || "").replace(/_/g, " ")) || "group"}">
      <thead><tr><th scope="col">${esc((groupBy || "").replace(/_/g, " ")) || "group"}${hint}</th><th scope="col">${esc(metric.replace(/_/g, " "))}</th><th scope="col">Count</th><th scope="col">Share</th>${ciHeader}</tr></thead>
      <tbody>${body}</tbody>
    </table>
  </div>`;
}

/* ─── All-runs explorer ─── */

// The "N shown" count beside the All-runs heading. Suppressed while the first
// page is still loading (the body below shows "Loading runs…"), so the heading
// doesn't read "0 shown · more available" — which contradicts the spinner and
// reads as "there are runs but none are shown" rather than "loading."
function runsCountLabel(page) {
  if (page.loading && !page.runs.length) return "";
  if (!page.runs.length) return "";
  return `<small>${page.runs.length} shown${page.hasMore ? " · more available" : ""}</small>`;
}

// A paginated table of every run, not just the recent window. "Load more"
// appends the next page; a short page hides the button. Rows open the
// scorecard on click. The page is loaded lazily (loadAnalyticsRuns) so the
// dashboard isn't gated on it.
function runsExplorer(page) {
  if (page.error && !page.runs.length) {
    return `<div class="empty">
      <p>Couldn't load runs.</p>
      <p class="muted">${esc(page.error)}</p>
      <button type="button" class="ghost" data-action="retry-analytics-runs">Retry</button>
    </div>`;
  }
  if (page.loading && !page.runs.length) return loadingText("Loading runs…");
  if (!page.runs.length) return empty("No runs recorded yet — run an agent or a benchmark.");
  const body = page.runs.map(runRow).join("");
  const loadMore = page.hasMore
    ? `<button type="button" class="load-more" data-action="load-more-analytics-runs" ${page.loading ? "disabled" : ""}>${page.loading ? "Loading…" : "Load more"}</button>`
    : "";
  return `<div class="explorer-table-wrap">
    <table class="explorer-table" aria-label="Benchmark runs">
      <thead><tr><th scope="col">Run</th><th scope="col">Benchmark</th><th scope="col">Status</th><th scope="col">Score</th><th scope="col">Passed</th><th scope="col">Finished</th></tr></thead>
      <tbody>${body}</tbody>
    </table>
  </div>
  ${loadMore}`;
}

function runRow(run) {
  // The honest line is drawn by ATTEMPTED cells: a run with none yet
  // (queued/running, or human-review cells awaiting verdicts) has no score
  // to show — "0%" and "0/0" would say "it ran and passed nothing" about a
  // run that has not run. A completed run's genuine zero stays numeric.
  const attempted = (run.passed || 0) + (run.failed || 0);
  const scored = attempted > 0;
  const score = Math.round((run.score || 0) * 100);
  // The explorer names a run the way every other run surface names it: the
  // operator's own label, else the model the run measured, else the suite
  // (the shared `runIdentity`). The run column carries the RUN — the suite
  // has its own column beside it — so two runs of one suite never wear the
  // same name in the operator's list of every run.
  const identity = runIdentity(run);
  const label = identity.label;
  const band = scored ? scoreBand(run.score) : "unscored";
  // tabindex+role make the row keyboard-focusable and announce it as a control;
  // the global keydown handler dispatches the data-action on Enter/Space so a
  // keyboard user can open a scorecard without reaching for the mouse.
  // Chat-appropriate recency: a run finished this morning must
  // Read as fresh next to an older row. This
  // comment lives OUTSIDE the template literal on purpose — inside one it is
  // literal page text, and stray text inside a <tr> is foster-parented out of
  // the table by the HTML parser, which is how a wall of prose replaced the
  // All-runs rows.
  return `<tr class="explorer-row" tabindex="0" role="button" aria-label="Open scorecard for ${esc(label)}" data-action="scorecard" data-run="${esc(run.run_id)}">
    <td class="explorer-label">${esc(label)}</td>
    <td>${esc(run.benchmark_name || run.benchmark_id)}</td>
    <td>${pill(run.status)}</td>
    <td class="num score-cell ${band}">${scored ? `${score}%` : "—"}</td>
    <td class="num">${scored ? `${run.passed}/${attempted}` : "—"}</td>
    <td class="muted">${esc(chatTimeText(run.finished_at || run.updated_at))}</td>
  </tr>`;
}
