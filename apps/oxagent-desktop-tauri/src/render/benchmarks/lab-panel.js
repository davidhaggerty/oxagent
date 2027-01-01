// The Benchmark Lab tab: one clear page header, the live run queue, reusable
// definitions, and run history. Empty accounts get one onboarding surface
// instead of repeated zero-state cards and competing calls to action.

import {
  state,
  esc,
  dateTimeText,
  scoreBand,
  pill,
  empty,
  humanDuration,
  visibleBenchmarkRuns,
  pendingReviewCount,
  benchmarkTaskCount,
  benchmarkEta,
  benchmarkMatrix,
  selectedBenchmarkDefinition,
  definitionTaskFor,
  isPendingReview,
  groupByBenchmarkModel,
  runModel,
  runIdentity,
} from "../../state.js";
import { shimmerCards, benchmarkRunMenuItems, menuItemButton } from "../_internal.js";
import { benchmarkDefinitionCard } from "./definition.js";
import { benchmarkMatrixHtml } from "./matrix.js";
import { failureCauseLine } from "./failure-why.js";
import { benchmarkLeaderboard } from "./leaderboard.js";
import { icon } from "../../lib/icons.js";

const ONE_DAY_MS = 24 * 60 * 60 * 1000;

function isOlderRun(run, now = Date.now()) {
  const updatedAt = Date.parse(run.updated_at);
  return Number.isFinite(updatedAt) && updatedAt < now - ONE_DAY_MS;
}

export function benchmarkPanel() {
  const allDefinitions = state.benchmarkResults?.benchmarks || [];
  const allRuns = visibleBenchmarkRuns();
  // Lab name filter: definitions and
  // runs filter by name/id/description so a long catalog stays scannable.
  // The unfiltered lists gate the input's presence; the filtered ones drive
  // every section below (counts included).
  const q = (state.labSearch || "").trim().toLowerCase();
  const matches = (...fields) => q === "" || fields.some((f) => String(f || "").toLowerCase().includes(q));
  const definitions = allDefinitions.filter((d) => matches(d.name, d.benchmark_id, d.description));
  // A run also matches when its benchmark's NAME does — searching "python"
  // must find the Python lint suite's runs, not just the definition card.
  const runDefName = (r) => {
    const d = allDefinitions.find((x) => x.benchmark_id === r.benchmark_id);
    return d ? `${d.name} ${d.description}` : "";
  };
  // The run's own model fact is searchable: the
  // leaderboard's drill-down filters BY model, and the run card + comparison
  // already name runs by model — the filter must find what they name.
  const runs = allRuns.filter((r) => matches(r.label, r.benchmark_id, r.run_id, runDefName(r), runModel(r)));
  const showLabFilter = allDefinitions.length > 0 || allRuns.length > 0;
  // A non-matching filter is distinct from an empty account: the welcome
  // panel must not invite creation over a query that matched nothing.
  const noMatch = q !== "" && !definitions.length && !runs.length;
  // Terminal-status runs only for the recent/older groups: an active run is
  // owned by the Queue section above, and rendering it a second time as a
  // completed-style card gave it a misleading 0% score orb and a full kebab
  // (Rename/Re-run/Compare/Hide/Delete) — you could Hide or Delete a run that
  // was still running.
  const terminalRuns = runs.filter((run) => run.status !== "running" && run.status !== "queued");
  const recentRuns = terminalRuns.filter((run) => !isOlderRun(run));
  const olderRuns = terminalRuns.filter((run) => isOlderRun(run));
  // The Lab's summary answer: models by average score
  // across the FILTERED terminal runs, best first — the filter narrows every
  // section, this one included. It renders LAST, under the definitions and the
  // runs: an average ranks suites against each other, so it is the closing
  // summary rather than the first thing standing between the operator and the
  // suites they came to run. Analytics → Benchmarks carries the model ranking
  // for the whole account.
  const leaderboard = benchmarkLeaderboard(runs.filter((run) => run.status !== "running" && run.status !== "queued"));
  const isFirstLoad = state.loading && allRuns.length === 0 && allDefinitions.length === 0;
  const queue = runs.filter((run) => run.status === "running" || run.status === "queued");
  const hiddenCount = state.hiddenBenchmarkRunIds.size;
  // Jump chips: the Lab is one vertical stack, so with a
  // real catalog the results sit below the fold with nothing but raw
  // scrolling to reach them. One chip per RENDERED section, in panel order —
  // a chip scrolls the section to the pane top and moves focus with it.
  //
  // Panel order is Definitions → Queue → Recent runs → Leaderboard: the
  // definitions are what an operator comes here to pick, run and edit, so they
  // open the tab; the leaderboard is a DERIVED average (and Analytics →
  // Benchmarks already ranks models), so it closes the tab instead of
  // shouldering the definitions below the fold.
  const jumpNav = [
    definitions.length ? { id: "lab-definitions", label: `Definitions · ${definitions.length}` } : null,
    queue.length ? { id: "lab-queue", label: `Queue · ${queue.length}` } : null,
    runs.length ? { id: "lab-recent-runs", label: `Recent runs · ${runs.length}` } : null,
    leaderboard ? { id: "lab-leaderboard", label: "Leaderboard" } : null,
  ].filter(Boolean);
  // The comparison bar says HOW MANY runs are selected. It also says WHICH:
  // the run cards carry no "selected" mark of their own, so a bar that only
  // counts leaves the operator unable to see what they picked. The names are
  // the shared run identity (the operator's label, else the model) — the same
  // words the comparison's columns carry.
  const comparisonNames = state.comparisonRunIds
    .map((id) => allRuns.find((run) => run.run_id === id))
    .filter(Boolean)
    .map((run) => runIdentity(run).label)
    .join(" · ");
  const showHiddenToggle = hiddenCount > 0 ? `
    <div class="show-hidden-toggle">
      <label class="check">
        <input type="checkbox" data-action="toggle-show-hidden" ${state.showHiddenBenchmarkRuns ? "checked" : ""}>
        Show ${hiddenCount} hidden run${hiddenCount === 1 ? "" : "s"}
      </label>
    </div>` : "";
  // A catalog fetch failure must not masquerade as an empty account: with the
  // data unknown, the sections below (welcome panel included) would invite
  // creation over a broken load. The error state replaces the whole body and
  // Carries its own retry.
  if (state.benchmarksError) {
    return `
    <header class="benchmark-page-header">
      <div><span class="eyebrow">MODEL EVALUATION</span><h2>Benchmarks</h2><p>Design task suites, run them against models, and inspect the evidence.</p></div>
    </header>
    <section class="benchmark-section">
      <div class="section-heading"><span>Benchmark data</span></div>
      <div class="empty" role="alert">
        <p>Couldn't load benchmark data.</p>
        <p class="muted">${esc(state.benchmarksError)}</p>
        <button type="button" class="ghost" data-action="retry-benchmarks">Retry</button>
      </div>
    </section>`;
  }
  return `
    <header class="benchmark-page-header">
      <div><span class="eyebrow">MODEL EVALUATION</span><h2>Benchmarks</h2><p>Design task suites, run them against models, and inspect the evidence.</p></div>
      ${allRuns.length ? `<button type="button" class="ghost" data-action="open-storage">Storage…</button>` : ""}
      ${definitions.length ? `<button type="button" class="ghost" data-action="new-benchmark-form" title="Open the suite editor and fill in the fields by hand">Build by hand…</button>` : ""}
      ${definitions.length ? `<button type="button" class="primary" data-action="new-benchmark" title="Opens a benchmark-mode chat where the agent drafts the suite">New Benchmark</button>` : ""}
    </header>
    ${jumpNav.length ? `
    <nav class="lab-jump" aria-label="Jump to a Lab section">
      ${jumpNav.map((chip) => `<button type="button" data-action="lab-jump" data-target="${chip.id}">${esc(chip.label)}</button>`).join("")}
    </nav>` : ""}
    ${showLabFilter && !isFirstLoad ? `
    <div class="button-row">
      <input class="archive-search" data-input="lab-search" placeholder="Filter benchmarks…" aria-label="Filter benchmarks" value="${esc(state.labSearch || "")}" />
    </div>` : ""}
    ${!isFirstLoad && noMatch ? `<div class="empty-stack">${empty(`No benchmarks match “${esc(state.labSearch)}”.`)}</div>` : ""}
    ${!isFirstLoad && !noMatch && !definitions.length && !runs.length ? benchmarkWelcome() : ""}
    ${!noMatch && (definitions.length || isFirstLoad) ? `<section id="lab-definitions" tabindex="-1" class="benchmark-section benchmark-definitions-section">
      <div class="section-heading"><span>Definitions</span><small>${definitions.length} reusable suite${definitions.length === 1 ? "" : "s"}</small></div>
      ${isFirstLoad ? `<div role="status" aria-live="polite">${shimmerCards(3)}</div>` : `<div class="definition-grid" role="list" aria-label="Benchmark definitions">${definitions.map(benchmarkDefinitionCard).join("")}</div>`}
    </section>` : ""}
    ${!noMatch && (queue.length || isFirstLoad) ? `<section id="lab-queue" tabindex="-1" class="benchmark-section benchmark-queue-section">
      <div class="section-heading"><span>Queue</span><small>${queue.length ? `${queue.length} active` : "Idle"}</small></div>
      ${isFirstLoad ? `<div role="status" aria-live="polite" aria-label="Loading benchmarks">${shimmerCards(2)}</div>` : `<div class="queue-list" role="list" aria-label="Active benchmark runs">${queue.map(benchmarkQueueCard).join("")}</div>`}
    </section>` : ""}
    ${!noMatch && (runs.length || definitions.length || isFirstLoad || hiddenCount > 0) ? `<section id="lab-recent-runs" tabindex="-1" class="benchmark-section">
      <div class="section-heading"><span>Recent runs</span><small>${runs.length} total run${runs.length === 1 ? "" : "s"}</small></div>
      ${state.comparisonRunIds.length ? `<div class="comparison-bar"><span>${state.comparisonRunIds.length} run${state.comparisonRunIds.length === 1 ? "" : "s"} selected for comparison${state.comparisonRunIds.length < 2 ? " · select one more" : ""}${comparisonNames ? ` · ${esc(comparisonNames)}` : ""}</span><button type="button" class="primary" data-action="compare-runs" ${state.comparisonRunIds.length < 2 ? "disabled" : ""}>Compare Runs</button><button type="button" data-action="clear-comparison">Clear</button></div>` : ""}
      ${showHiddenToggle}
      ${isFirstLoad ? shimmerCards(4) : renderRunGroups(recentRuns, olderRuns, definitions)}
    </section>` : ""}
    ${!isFirstLoad && !noMatch ? leaderboard : ""}`;
}

// Exported for the welcome-card tests.
export function benchmarkWelcome() {
  return `<section class="benchmark-welcome">
    <div><h3>Create your first benchmark</h3><p>Describe what to measure in chat — the agent drafts the suite, you review it. Or start from a proven suite.</p></div>
    <div class="benchmark-welcome-actions">
      <button type="button" class="primary" data-action="new-benchmark"><strong>Describe it in chat</strong><small>A benchmark-mode thread — say what to measure, review the drafted suite</small></button>
      <button type="button" data-action="create-example"><strong>Starter suite</strong><small>A compact general evaluation</small></button>
      <button type="button" data-action="create-template-benchmark" data-template="jade-pagoda-garden"><strong>Jade pagoda</strong><small>One art brief, several models — build an orbitable voxel diorama, then compare</small></button>
      <button type="button" data-action="create-template-benchmark" data-template="harmonic-wonderland"><strong>Harmonic wonderland</strong><small>A playable musical world — a lead you build in code, procedural score, human review</small></button>
      <button type="button" data-action="create-template-benchmark" data-template="abyssal-bloom"><strong>Abyssal bloom</strong><small>A living reef — procedural ecology, interaction, and observation</small></button>
      <button type="button" data-action="create-template-benchmark" data-template="clockwork-cascade"><strong>Clockwork cascade</strong><small>An animated marble machine — motion, mechanics, and spatial coherence</small></button>
      <button type="button" data-action="create-python-benchmark"><strong>Python coding</strong><small>Implementation and verification tasks</small></button>
      <button type="button" data-action="create-template-benchmark" data-template="long-horizon-agentic"><strong>Long-horizon workflow</strong><small>Plan, edit, recover, verify — fixture-backed repo task</small></button>
      <button type="button" data-action="create-template-benchmark" data-template="harness-abilities"><strong>Harness abilities</strong><small>Swarm, consult, and routing probes with construct gates</small></button>
      <button type="button" data-action="create-template-benchmark" data-template="oxharness-6"><strong>OxHarness 6</strong><small>Tool-surface capability ladder — search, exec, write, edit</small></button>
      <button type="button" data-action="new-benchmark-form"><strong>Build by hand</strong><small>Open the editor and write the tasks and scoring yourself</small></button>
    </div>
  </section>`;
}

// Groups runs by their benchmark definition, preserving first-seen order. Recent
// and older runs are grouped separately so each bucket can render its own empty
// state or disclosure.
function renderRunGroups(recentRuns, olderRuns, filterableDefinitions = []) {
  if (!recentRuns.length && !olderRuns.length) {
    // The empty state carries its own Run CTA: definitions exist
    // but nothing has run yet — the wizard should be one click from here,
    // not buried behind the panel header. Targets the first definition.
    const first = filterableDefinitions[0] ?? state.benchmarkResults?.benchmarks?.[0];
    const cta = first
      ? `<button type="button" class="ghost empty-run-cta" data-action="run-benchmark" data-benchmark="${esc(first.benchmark_id)}">Run ${esc(first.name || first.benchmark_id)}…</button>`
      : "";
    return `<div class="empty-stack">${empty("Run a benchmark to see scores and task results.")}${cta}</div>`;
  }

  const recentGroups = groupRunsByBenchmark(recentRuns);
  const olderGroups = groupRunsByBenchmark(olderRuns);
  // Compute the model comparison once for ALL runs (not per-group) so the
  // memoized groupByBenchmarkModel hits once instead of missing N times —
  // each per-group call passed a different array reference, defeating the cache.
  const allModelRows = groupByBenchmarkModel([...recentRuns, ...olderRuns]);
  let html = [...recentGroups.entries()].map(([benchmarkId, runs]) => benchmarkRunGroup(benchmarkId, runs, false, allModelRows)).join("");

  if (olderRuns.length) {
    html += `
      <details class="older-runs" ${state.showOlderBenchmarkRuns ? "open" : ""}>
        <summary data-action="toggle-older-benchmark-runs" aria-expanded="${state.showOlderBenchmarkRuns}"><span>Older runs</span><small>${olderRuns.length} run${olderRuns.length === 1 ? "" : "s"} older than 24 hours</small></summary>
        <div class="older-run-list">${[...olderGroups.entries()].map(([benchmarkId, runs]) => benchmarkRunGroup(benchmarkId, runs, true, allModelRows)).join("")}</div>
      </details>`;
  }
  return html;
}

function groupRunsByBenchmark(runs) {
  const map = new Map();
  for (const run of runs) {
    const id = run.benchmark_id || "Unknown";
    if (!map.has(id)) map.set(id, []);
    map.get(id).push(run);
  }
  return map;
}

// Per-benchmark model comparison: a vertical bar chart of each model's pass
// rate, sitting inline between the group head and the run list. Mirrors the
// CLI scorecard's chart (same grouping via groupByBenchmarkModel). Hidden when
// fewer than two distinct models ran this benchmark — a single model has
// nothing to compare and a lone bar would just repeat the group's avg score.
//
// Fill is a continuous accent-gold gradient driven by --s (score 0-100): the
// bar brightens and gains a glow as the score rises, so the eye reads score
// from brightness without the green/amber/red churn that fights the theme.
// (A text label is always present for exact values and colorblind users.)
function modelComparisonChart(allModelRows, benchmarkId) {
  const rows = allModelRows.filter((c) => c.benchmarkId === benchmarkId);
  if (rows.length < 2) return "";
  const bars = rows
    .map((c) => {
      const pct = Math.round(c.passRate * 100);
      return `<div class="model-compare-col" title="${esc(c.model)}: ${c.passed}/${c.total} passed">
        <span class="model-compare-pct">${pct}%</span>
        <div class="model-compare-bar-track">
          <div class="model-compare-bar" style="--h:${pct}%;--s:${pct}"></div>
        </div>
        <span class="model-compare-label">${esc(c.model)}</span>
      </div>`;
    })
    .join("");
  return `<div class="model-compare">${bars}</div>`;
}

function benchmarkRunGroup(benchmarkId, runs, isOlder = false, allModelRows = []) {
  const definition = selectedBenchmarkDefinition(benchmarkId);
  const name = definition?.name || benchmarkId;
  const tasks = definition?.tasks?.length || 0;
  const totalPassed = runs.reduce((sum, run) => sum + (run.passed || 0), 0);
  const totalFailed = runs.reduce((sum, run) => sum + (run.failed || 0), 0);
  // Average over SCORED runs only — an unscored run (failed before scoring)
  // Must not drag the average to a fiction. When nothing scored,
  // say so instead of "0%".
  const scoredRuns = runs.filter((r) => typeof r.score === "number");
  const avgScore = scoredRuns.length
    ? Math.round((scoredRuns.reduce((sum, r) => sum + r.score, 0) / scoredRuns.length) * 100)
    : null;
  const avgNote = scoredRuns.length && scoredRuns.length < runs.length ? ` · ${scoredRuns.length} of ${runs.length} scored` : "";
  const avgLine = avgScore === null
    ? `<span class="benchmark-group-stat">No scores yet</span>`
    : `<span class="benchmark-group-stat">Avg score <strong>${avgScore}%</strong>${avgNote}</span>`;
  const runCountLabel = `${runs.length} run${runs.length === 1 ? "" : "s"}`;
  const taskLabel = tasks ? `${tasks} tasks · ` : "";
  return `
    <div class="benchmark-group ${isOlder ? "older" : ""}">
      <div class="benchmark-group-head">
        <div class="benchmark-group-title">
          <strong title="${esc(name)}">${esc(name)}</strong>
          <small>${taskLabel}${runCountLabel}</small>
        </div>
        <div class="benchmark-group-stats">
          ${avgLine}
          <span class="benchmark-group-stat">Passed <strong class="good">${totalPassed}</strong></span>
          <span class="benchmark-group-stat">Failed <strong class="bad">${totalFailed}</strong></span>
        </div>
      </div>
      ${modelComparisonChart(allModelRows, benchmarkId)}
      <div class="benchmark-group-runs" role="list">${runs.map(benchmarkRunCard).join("")}</div>
    </div>`;
}

// The live run card. A benchmark run is a MATRIX — `targets × tasks` cells — so
// the card is laid out as one lane per model racing the same task order (see
// render/benchmarks/matrix.js) instead of a single aggregate bar over cells
// nobody can attribute. Every number on the card is a CELL count and the shape
// line spells out the arithmetic, because "0 of 2" beside a definition card
// that says "1 task" reads as a contradiction until the shape line spells it
// out: this run is 1 task × 2 models.
// Exported for the run-card measurement harness, the same way benchmarkRunCard is.
export function benchmarkQueueCard(run) {
  const matrix = benchmarkMatrix(run);
  const slots = benchmarkTaskCount(run);
  const scored = run.task_runs?.length || 0;
  const progress = slots > 0 ? Math.min(100, Math.round((scored / slots) * 100)) : 0;
  const samples = Math.max(1, Number(run.metadata?.samples) || 1);
  const executions = samples === 1 ? "single execution per task" : `${samples} executions per task`;
  const timestamp = run.started_at || run.created_at || run.updated_at;
  const isQueued = run.status === "queued";
  // The verb must match the state: a queued run has not started, and
  // "started 9:05 AM · queued" claims it did.
  const started = timestamp ? `${isQueued ? "queued at" : "started"} ${dateTimeText(timestamp)}` : "";
  const statusLabel = isQueued ? "queued" : "running";
  const elapsed = !isQueued && run.started_at
    ? `${humanDuration((Date.now() - new Date(run.started_at).getTime()) / 1000)} elapsed`
    : "";
  const eta = benchmarkEta(run);
  const passedCount = run.passed || 0;
  const failedCount = run.failed || 0;
  const awaitingReview = pendingReviewCount(run);
  const timeoutCount = Number(run.metadata?.failure_summary?.timeout || 0);
  const timeoutHint = timeoutCount ? ` · ${timeoutCount} timed out` : "";
  const reviewHint = awaitingReview ? ` · ${awaitingReview} awaiting your review` : "";
  // When the definition isn't loaded yet, `task_count` may be absent. Printing
  // "of 0" or a literal "?" is misleading ("7 of ? cells" reads oddly aloud and
  // "7/? (0%)" implies no cells exist), so the readout states what IS known
  // until the real total lands.
  const totalKnown = slots > 0;
  const cellLabel = totalKnown ? `${scored} of ${slots} cells` : `${scored} cell${scored === 1 ? "" : "s"}`;
  // The bar claims a FRACTION only when the denominator is known; without one
  // it goes indeterminate rather than drawing an empty bar that reads as "0%"
  // beside "N scored".
  const progressBar = totalKnown
    ? `<div class="progress-bar" role="progressbar" aria-valuenow="${progress}" aria-valuemin="0" aria-valuemax="100" aria-label="${esc(run.label || run.benchmark_id || run.run_id)} progress: ${esc(cellLabel)} scored" style="--progress:${progress}%"></div>`
    : `<div class="progress-bar progress-bar--unknown" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuetext="${scored} cell${scored === 1 ? "" : "s"} scored — total pending" aria-label="${esc(run.label || run.benchmark_id || run.run_id)} progress: ${esc(cellLabel)} scored"></div>`;
  const shape = matrix?.shape || "";
  const metaLine = [shape, executions, started].filter(Boolean).join(" · ");
  // A queued run has nothing to report yet: "0 passed · 0 failed · 0s elapsed"
  // claims measurements that do not exist. Its counters line says only what is
  // true — that nothing has run.
  const counterLine = isQueued
    ? `Nothing has run yet${slots ? ` · ${slots} cell${slots === 1 ? "" : "s"} to run` : ""}`
    : [cellLabel, `${passedCount} passed`, `${failedCount} failed${timeoutHint}${reviewHint}`, elapsed, eta]
        .filter(Boolean)
        .join(" · ");
  // A <div>, not an <article>: inside the role=list runs group the card's
  // announced role IS listitem, and axe forbids role="listitem" on <article>
  // (aria-allowed-role).
  return `<div class="benchmark-run-card live queue-card hover-lift" role="listitem" data-run="${esc(run.run_id)}">
    <div class="benchmark-copy"><div class="run-title"><strong title="${esc(run.label || run.benchmark_id || run.run_id)}">${esc(run.label || run.benchmark_id || run.run_id)}</strong>${pill(statusLabel)}</div><div class="queue-progress">${progressBar}${benchmarkMatrixHtml(matrix, { live: !isQueued })}<small class="bm-run-counters">${esc(counterLine)}</small>${metaLine ? `<small class="bm-run-meta">${esc(metaLine)}</small>` : ""}</div></div>
    <div class="run-actions"><button type="button" data-action="scorecard" data-run="${esc(run.run_id)}">Details</button>${isQueued || run.status === "running" ? `<button type="button" class="danger" data-action="cancel-benchmark" data-run="${esc(run.run_id)}">Cancel</button>` : ""}</div>
  </div>`;
}

// One finished-run card in Recent runs: score orb, title + status pill,
// model/time line, compact task matrix, counts line, and the failure-cause
// story (2-line clamp). Exported for the run-card measurement harness and the
// co-located tests, the same way definitionCardActions is.
export function benchmarkRunCard(run) {
  const score = Math.round((run.score || 0) * 100);
  const scored = (run.passed || 0) + (run.failed || 0);
  const total = scored;
  const pending = pendingReviewCount(run);
  const title = run.label || run.benchmark_id || run.run_id;
  // A <div>, not an <article> (aria-allowed-role — see the queue card above).
  const description = runDescription(run);
  const descriptionLine = description ? `<p>${esc(description)}</p>` : "";
  // The orb is the card's visual anchor but carries only a bare percentage —
  // every other abbreviated element discloses on hover (run-title, task-chips,
  // kebab). The denominator (scored tasks) makes the score self-explanatory
  // Without reading the small line below. The denominator must not
  // be hover-only: role="img" + aria-label carry the same fact to screen
  // Readers and keyboard users.
  // A run whose every cell awaits a human verdict has NO score yet: a 0% orb
  // would claim a failure that no one has recorded. It reads "—" and the card
  // wears the review band until verdicts land.
  const notRated = pending > 0 && scored === 0;
  const orbTitle = notRated
    ? `Not rated — ${pending} awaiting your review`
    : `${score}% — ${total} scored task${total === 1 ? "" : "s"}${pending ? ` · ${pending} awaiting review` : ""}`;
  const orb = notRated
    ? `<div class="score-orb" role="img" aria-label="${esc(orbTitle)}" style="--score:0" title="${esc(orbTitle)}"><strong>—</strong></div>`
    : `<div class="score-orb" role="img" aria-label="${esc(orbTitle)}" style="--score:${score}" title="${esc(orbTitle)}"><strong>${score}%</strong></div>`;
  const awaitingLine = pending ? ` · ${pending} awaiting review` : "";
  // The run's story, one level up: the card already says the SCORE and the
  // counts, so it says the CAUSES too — the same phrases and the same counts
  // the scorecard opens with, so the two can never disagree. Without it,
  // learning a run's failure shape costs a scorecard opening per run.
  const failedCells = (run.task_runs || []).filter((cell) => !cell.passed && !isPendingReview(cell));
  const causeLine = failureCauseLine(failedCells, (cell) => definitionTaskFor(run.benchmark_id, cell.task_id, run));
  const storyLine = causeLine ? `<p class="run-story" title="${esc(causeLine)}">${esc(causeLine)}</p>` : "";
  return `<div class="benchmark-run-card ${notRated ? "review" : scoreBand(run.score)} hover-lift" role="listitem" data-context="benchmark-run" data-run="${esc(run.run_id)}">
    ${orb}
    <div class="benchmark-copy"><div class="run-title"><strong title="${esc(title)}">${esc(title)}</strong>${pill(run.status)}${pending ? `<span class="pill review">ready for review</span>` : ""}${runCardActions(run)}</div>${descriptionLine}${benchmarkMatrixHtml(benchmarkMatrix(run), { compact: true, run })}<small>${run.passed || 0} passed · ${run.failed || 0} failed · ${total || 0} scored${awaitingLine} · ${esc(sampleLabel(run))}</small>${storyLine}</div>
  </div>`;
}

// A one-line descriptor combining the model/provider actually used and the
// run's start time. There's no top-level model field on a run — the per-task
// `model`/`selected_agent` facts are aggregated here — so a list of identical
// "oxmark-14" titles can still be told apart by model + timestamp. Falls back
// to the target agent ids (or "Auto") when no task has reported a model yet.
function runDescription(run) {
  const when = dateTimeText(run.started_at || run.created_at || run.finished_at || run.updated_at);
  const model = runModel(run);
  // "Auto" is the routing default, not a model name — a run with no model
  // Info must not claim it as its model. With neither model nor
  // time the description is empty and the card omits the line.
  const modelSegment = model && model !== "Auto" ? model : "";
  return [modelSegment, when && `Started ${when}`].filter(Boolean).join(" · ");
}

function sampleLabel(run) {
  const samples = Math.max(1, Number(run.metadata?.samples) || 1);
  const executions = samples === 1 ? "single execution/task" : `${samples} executions/task`;
  // The completed card's uncertainty: the bootstrap CI when the run was
  // measured with repetition, the explicit n=1 caveat otherwise — a bare
  // point score never reads as a measurement.
  const ci = run.metadata?.score_ci;
  const ciLabel =
    samples > 1 && typeof ci?.low === "number" && typeof ci?.high === "number"
      ? ` · CI [${Math.round(ci.low * 100)}–${Math.round(ci.high * 100)}%]`
      : samples === 1
        ? " · n=1 no CI"
        : "";
  return executions + ciLabel;
}

// The run's model comes from the shared run fact (`runModel` in
// state/benchmarks.js) — the run card and the comparison's columns read the
// same one, so a run cannot be named one way on the card and another in the
// side-by-side.

// Primary "View Scorecard" + a kebab of secondary actions. Open state is keyed
// by state.cardMenu === "run:<run_id>". The menu renders the ONE shared run
// item list (benchmarkRunMenuItems in _internal.js) minus the scorecard item —
// the primary button covers it — so the kebab and the right-click context menu
// can't drift (the D9 pattern, benchmark domain; thread precedent #451).
export function runCardActions(run) {
  const runId = run.run_id;
  const cardKey = `run:${runId}`;
  const open = state.cardMenu === cardKey;
  const menu = open
    ? `<div class="overflow-menu card-menu" data-menu role="menu" aria-label="Run actions">
        ${benchmarkRunMenuItems(runId)
          .filter((item) => item !== "hr" && item.action !== "scorecard")
          .map((item) => menuItemButton(item)).join("")}
      </div>`
    : "";
  return `<div class="run-actions">
    <button type="button" class="primary" data-action="scorecard" data-run="${esc(runId)}">View Scorecard</button>
    <div class="menu-wrap">
      <button type="button" class="icon" data-action="toggle-card-menu" data-card="${esc(cardKey)}" aria-label="More actions" title="More — rename, re-run, compare, hide, delete">${icon("more-horizontal")}</button>
      ${menu}
    </div>
  </div>`;
}
