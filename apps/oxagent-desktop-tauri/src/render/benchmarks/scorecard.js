import { benchmarkCellExecutions } from "../../state/benchmarks.js";
// The run scorecard (detail view): hero score, run metrics, and the
// task-result list with expandable per-task model output. `scoringDescription`
// lives here because the scorecard's task-definition block needs it; the
// read-only definition view (definition.js) imports it from here rather than
// duplicating the rule-decoding logic.

import {
  state,
  esc,
  scoreBand,
  metric,
  formatTokens,
  formatDecodeRate,
  decodeCoverageClause,
  durationMsText,
  humanDuration,
  failureClass,
  failureLabel,
  isPendingReview,
  definitionTaskFor,
  selectedBenchmarkRun,
  benchmarkTaskComparisonRuns,
  benchmarkLiveSummary,
  benchmarkCellSession,
  runIdentity,
} from "../../state.js";
import { benchmarkSubpage, notAvailableSubpage } from "./_shell.js";
import { benchmarkMatrixHtml } from "./matrix.js";
import { failureSentence, failureBuckets, failureKind } from "./failure-why.js";

import { renderMarkdown } from "../../lib/markdown.js";
import { isGoneError } from "../../state/fetch-failure.js";
import { icon } from "../../lib/icons.js";

// A run's finished statuses — the vocabulary the runner writes at finalize.
// A cell retry needs one of these: a `queued`/`running` run belongs to the
// benchmark worker, and the gateway refuses the retry rather than racing it.
const FINISHED_RUN_STATUSES = new Set(["complete", "partial", "failed", "cancelled"]);

// One bucket of the run story, as the task list's filter. The button says
// exactly how many tasks it opens, and the pressed state says which slice the
// list is showing.
function bucketButton(bucket, activeFilter) {
  const active = activeFilter === bucket.kind;
  return `<button type="button" class="story-bucket${active ? " is-active" : ""}" data-action="filter-benchmark-failures" data-kind="${esc(bucket.kind)}" aria-pressed="${active ? "true" : "false"}" title="Show only the ${bucket.count} task${bucket.count === 1 ? "" : "s"} that failed this way">${esc(bucket.count)} ${esc(bucket.phrase)}</button>`;
}

function tokenPieMetric(summary) {
  const prompt = summary.prompt_tokens || 0;
  const completion = summary.completion_tokens || 0;
  const total = summary.total_tokens || 0;
  if (!total) return "";
  const promptPct = Math.round((prompt / total) * 100);
  return `<div class="metric token-metric">
    <div class="token-pie-wrap">
      <div class="token-pie" style="--prompt-pct:${promptPct}%" data-total="${esc(formatTokens(total))}"></div>
      <div class="token-pie-legend">
        <span class="prompt"><b>${esc(formatTokens(prompt))}</b> prompt</span>
        <span class="completion"><b>${esc(formatTokens(completion))}</b> completion</span>
      </div>
    </div>
    <span>Tokens</span>
  </div>`;
}

// The live block for a queued or running run. A running run has no score, no CI
// and no finalize-time token summary, so the scorecard shell would show 0%,
// "In progress" and no tokens while the harness is actually working. These are
// the same facts the lab card carries — progress, the cell in flight, an ETA
// from the cells already measured, elapsed wall clock, and the tokens the
// finished cells have spent so far — with the card's honesty rules: an unknown
// total is indeterminate (never a fake 0%), and a metric that has not been
// measured yet says so instead of printing a zero. No dollar figure: only a
// list-price estimate exists here, and it cannot know what the provider bills.
function liveRunBlock(live, run) {
  const queued = live.status === "queued";
  const totalKnown = live.total > 0;
  const percent = live.percent ?? 0;
  const counted = [
    `${live.passed} passed`,
    `${live.failed} failed`,
    live.awaitingReview ? `${live.awaitingReview} awaiting your review` : "",
  ]
    .filter(Boolean)
    .join(" · ");
  const progress = totalKnown
    ? `<div class="progress-bar live-progress" role="progressbar" aria-valuenow="${percent}" aria-valuemin="0" aria-valuemax="100" aria-label="${esc(live.done)} of ${esc(live.total)} cells scored" style="--progress:${percent}%"></div>`
    : `<div class="progress-bar progress-bar--unknown live-progress" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuetext="${esc(live.done)} cells scored — total pending"></div>`;
  const headline = queued
    ? "Queued — waiting for a worker slot"
    : totalKnown
      ? `${live.done} of ${live.total} cells scored`
      : `${live.done} cell${live.done === 1 ? "" : "s"} scored`;
  const inFlight = live.matrix?.inFlight || 0;
  const detail = queued
    ? "Nothing has run yet. Cells start when the benchmark worker picks this run up."
    : [
        inFlight ? `${inFlight} cell${inFlight === 1 ? "" : "s"} in flight` : "Between cells",
        live.eta,
        live.elapsedSeconds !== null ? `${humanDuration(live.elapsedSeconds)} elapsed` : "",
      ]
        .filter(Boolean)
        .join(" · ");
  const metrics = [
    metric("Cells", totalKnown ? `${live.done}/${live.total}` : `${live.done}`),
    metric("Elapsed", live.elapsedSeconds !== null ? humanDuration(live.elapsedSeconds) : "—"),
    live.eta ? metric("ETA", live.eta) : "",
    live.meanCellMs ? metric("Mean cell", durationMsText(live.meanCellMs)) : "",
    metric("Passed", live.passed, "good"),
    metric("Failed", live.failed, "bad"),
    live.awaitingReview ? metric("Awaiting review", live.awaitingReview) : "",
    live.tokens?.total
      ? metric(live.tokens.live ? "Tokens so far (live)" : "Tokens so far", formatTokens(live.tokens.total))
      : "",
  ]
    .filter(Boolean)
    .join("");
  return `<div class="run-detail-hero live-run ${queued ? "queued" : ""}">
      <div class="score-orb live" role="img" aria-label="${totalKnown ? `${percent}% of cells scored` : "progress pending"}" style="--score:${percent}">${
        totalKnown ? `<strong>${percent}%</strong>` : `<strong>·</strong>`
      }</div>
      <div>
        <span class="run-status">${esc(live.status)}</span>
        <h3>${headline}</h3>
        <p>${esc(detail)}</p>
        ${counted ? `<p class="live-counts">${esc(counted)}</p>` : ""}
        ${progress}
        ${benchmarkMatrixHtml(live.matrix, { live: !queued, run })}
      </div>
    </div>
    <div class="run-detail-metrics">${metrics}</div>`;
}

export function renderBenchmarkDetail() {
  // The run in view: the recent-window cache first, then the pinned fallback
  // for a run fetched on demand (a run past the ~20-run window, so an
  // off-screen-but-existing run never reads as unavailable). The pin is
  // id-guarded inside the selector: a stale pin from a previous run must
  // never render its data under a different selected run id.
  const run = selectedBenchmarkRun();
  if (!run) {
    // The run vanished (deleted, or data not loaded). Show an inline notice in
    // place rather than silently toasting and swapping back to chat.
    notAvailableSubpage("That run is no longer available. It may have been deleted.", "Scorecard");
    return;
  }
  const total = run.task_runs?.length || 0;
  // The RUN's failure, not a cell's. `recovery_error` is the run-level fault
  // (a run that never produced a valid score). A CELL's failure_reason is not
  // one — reading the first failing cell's reason here made the hero claim
  // the whole run "did not produce a valid score" whenever any task failed,
  // which is false for a run that scored 9 of 12.
  const reason = run.metadata?.recovery_error || null;
  const duration = run.finished_at && run.started_at
    ? durationMsText(new Date(run.finished_at) - new Date(run.started_at))
    : "In progress";
  const score = Math.round((run.score || 0) * 100);
  const tokenSummary = run.metadata?.token_summary || {};
  const tokensMetric = (tokenSummary.total_tokens || 0) ? tokenPieMetric(tokenSummary) : "";
  const toolCounts = (run.task_runs || []).map((task) => task.tool_call_count);
  const toolsMetric = toolCounts.length && toolCounts.every(isCount)
    ? metric("Tool calls", countText(toolCounts.reduce((sum, value) => sum + value, 0)))
    : "";
  // Run-level temperature override, if one was set at launch. Runs created
  // before this feature (or launched without an override) show "—".
  const tempValue = run.metadata?.temperature;
  const tempLabel = typeof tempValue === "number" ? String(Math.round(tempValue * 10) / 10) : "—";
  const tempMetric = metric("Temperature", tempLabel);
  // Run-level max-turns override, if one was set at launch. Only shown when
  // the run explicitly overrode the per-task default; otherwise the metric is
  // omitted (the default is already implied by the task definitions).
  const maxTurnsValue = run.metadata?.max_turns;
  const maxTurnsMetric = typeof maxTurnsValue === "number" ? metric("Max turns", maxTurnsValue) : "";
  // Per-cell sample count from the run's metadata (absent = the default of
  // one execution per cell). The bootstrap CI over cell outcomes only means
  // what it says when the run was measured with repetition — a single
  // execution per cell gets the explicit "no CI" caveat instead of a CI that
  // would overstate the measurement.
  const samples = Math.max(1, Number(run.metadata?.samples) || 1);
  const ci = run.metadata?.score_ci || {};
  const ciLow = typeof ci.low === "number" ? ci.low : null;
  const ciHigh = typeof ci.high === "number" ? ci.high : null;
  const ciMetric = (samples > 1 && ciLow !== null && ciHigh !== null)
    ? metric("CI", `[${Math.round(ciLow * 100)}%–${Math.round(ciHigh * 100)}%]`)
    : "";
  const samplesMetric = samples > 1
    ? metric("Samples", samples)
    : metric("Samples", "1 · no CI");
  // The cell fan-out the run actually used (stamped at launch). Shown only
  // above 1: a sequential run's duration is the comparable baseline, and the
  // width is the one number that explains why it is not comparable elsewhere.
  const cellWidth = Number(run.metadata?.cell_concurrency) || 1;
  const cellsMetric = cellWidth > 1 ? metric("Cells", `${cellWidth} at once`) : "";
  // Live runs render the live block; only a terminal run claims a score, a CI
  // and a token summary (all three are finalize-time facts).
  const live = benchmarkLiveSummary(run);
  // Human-review bookkeeping: a cell with review_state "pending" ran fine but
  // has no verdict, and the run's score already excludes it (the backend
  // computes the rate over decided cells only). A run whose every cell is
  // pending has NO score yet — "0%" would claim a failure nobody recorded, so
  // its hero says "Ready for review" instead.
  const pendingTasks = (run.task_runs || []).filter((task) => isPendingReview(task));
  const pendingCount = pendingTasks.length;
  const scoredTotal = total - pendingCount;
  const allPending = !live?.isLive && total > 0 && scoredTotal === 0;
  const metaScore = allPending ? "not rated" : `${score}%`;
  // One-click path into the verdict flow: expand the first awaiting cell — the
  // same toggle-task-expand action the row uses, which also loads the receipt
  // and artifacts the verdict needs.
  const firstPending = pendingTasks[0];
  const reviewJump = firstPending
    ? `<button type="button" class="btn small primary" data-action="toggle-task-expand" data-task="${esc(firstPending.task_run_id || firstPending.task_id)}" data-receipt="${esc(firstPending.receipt_id || "")}" data-run="${esc(run.run_id)}" data-benchmark="${esc(run.benchmark_id)}">Start reviewing${pendingCount > 1 ? ` (${pendingCount} awaiting)` : ""}</button>`
    : "";
  // The run's story, in the hero's own line: how many cells failed and why,
  // so the operator never opens a row to learn what went wrong. A run-level
  // failure (a run that never produced a valid score) outranks the story.
  // The buckets are BUTTONS: the summary is the task list's navigation, so
  // "which 3 tasks were the checks?" is one click, not a scan.
  const failedCells = (run.task_runs || []).filter((task) => !task.passed && !isPendingReview(task));
  const buckets = failureBuckets(failedCells, (cell) => definitionTaskFor(run.benchmark_id, cell.task_id, run));
  const activeFilter = state.benchmarkFailureFilter;
  const heroLine = reason
    ? esc(reason)
    : buckets.length
      ? `<strong>${failedCells.length} of ${scoredTotal} failed</strong> — ${buckets.map((bucket) => bucketButton(bucket, activeFilter)).join(", ")}.`
      : "Review task results and the audit trail below.";
  const awaitingSuffix = pendingCount ? ` · ${pendingCount} awaiting review` : "";
  const heroBlock = live?.isLive
    ? liveRunBlock(live, run)
    : allPending
      ? `<div class="run-detail-hero review">
        <div class="score-orb" role="img" aria-label="${esc(`Not rated — ${pendingCount} awaiting your review`)}" style="--score:0"><strong>—</strong></div>
        <div>
          <span class="run-status">${esc(run.status)}</span>
          <h3>Ready for review</h3>
          <p>${pendingCount} task${pendingCount === 1 ? "" : "s"} finished — each waits for your verdict and stays out of the pass rate until rated.</p>
          ${reviewJump}
        </div>
      </div>
      <div class="run-detail-metrics">${metric("Awaiting review", pendingCount)}${metric("Scored", scoredTotal)}${metric("Tasks", total)}${metric("Wall time", duration)}${tempMetric}${maxTurnsMetric}${cellsMetric}${samplesMetric}${toolsMetric}${tokensMetric}</div>`
      : `<div class="run-detail-hero ${scoreBand(run.score)}">
        <div class="score-orb" role="img" aria-label="${esc(`${score}% — ${scoredTotal} scored task${scoredTotal === 1 ? "" : "s"}`)}" style="--score:${score}"><strong>${score}%</strong></div>
        <div>
          <span class="run-status">${esc(run.status)}</span>
          <h3>${reason ? "Run did not produce a valid score" : `${run.passed || 0} of ${scoredTotal} scored task${scoredTotal === 1 ? "" : "s"} passed${awaitingSuffix}`}</h3>
          <p>${heroLine}</p>
          ${reviewJump}
        </div>
      </div>
      <div class="run-detail-metrics">${metric("Passed", run.passed || 0, "good")}${metric("Failed", run.failed || 0, "bad")}${pendingCount ? metric("Awaiting review", pendingCount) : ""}${metric("Tasks", total)}${metric("Wall time", duration)}${tempMetric}${maxTurnsMetric}${cellsMetric}${ciMetric}${samplesMetric}${toolsMetric}${tokensMetric}</div>`;

  // The task list, narrowed to the story's active bucket. The note says what
  // is being shown and offers the way back, so a filtered list is never a
  // trap.
  const allCells = run.task_runs || [];
  const shownCells = activeFilter
    ? allCells.filter((cell) => failureKind(cell, definitionTaskFor(run.benchmark_id, cell.task_id, run)) === activeFilter)
    : allCells;
  const activeBucket = activeFilter ? buckets.find((bucket) => bucket.kind === activeFilter) : null;
  const filterNote = activeFilter && shownCells.length !== allCells.length
    ? `<p class="task-filter-note">Showing ${shownCells.length} of ${allCells.length} task${allCells.length === 1 ? "" : "s"}${activeBucket ? ` — ${esc(activeBucket.phrase)}` : ""} — <button type="button" class="ghost" data-action="filter-benchmark-failures" data-kind="">show all</button></p>`
    : "";
  const taskList = shownCells.length
    ? shownCells.map((task) => taskResultRow(task, run.benchmark_id, run)).join("")
    : activeFilter
      ? `<p class="empty">No task in this run failed this way.</p>`
      : `<p class="empty">No task results recorded yet.</p>`;

  // The header names the RUN: the operator's own label, else the suite, with
  // the model it measured and when it started beside it — the two facts that
  // tell two runs of one suite apart. The comparison's columns and the run
  // card read the same identity, so one run can never be named one way here
  // and another way there.
  const identity = runIdentity(run);
  const identityFacts = [identity.model, identity.started ? `Started ${identity.started}` : ""].filter(Boolean).join(" · ");

  // The side-by-side is the scorecard's most valuable move — one task's cells
  // across the models that ran it — and a row's trail is too deep a home for
  // it: the operator landing here reaches it without expanding anything.
  //
  // The default scope is THIS RUN. A definition accumulates runs, so an
  // unscoped comparison is the suite's whole history: a 3-model run opened six
  // columns from two runs, half of them cells from a run the operator was not
  // looking at. A run with one lane has nothing to compare inside itself, so
  // that case opens the across-runs scope explicitly and says so.
  const outputsByTask = new Map();
  for (const cell of allCells) {
    outputsByTask.set(cell.task_id, (outputsByTask.get(cell.task_id) || 0) + benchmarkCellExecutions(cell).length);
  }
  const compareTarget = allCells
    .map((cell) => ({ cell, runs: benchmarkTaskComparisonRuns(run.benchmark_id, cell.task_id, run),
      outputs: outputsByTask.get(cell.task_id) }))
    .reduce((best, entry) => {
      if (entry.outputs > 1) return best?.outputs >= entry.outputs ? best : entry;
      return (best?.outputs ?? 0) < 2 && entry.runs.length > (best?.runs.length ?? 1) ? entry : best;
    }, null);
  const compareTargetName = compareTarget ? compareTarget.cell.task_id.split(":").pop() : "";
  const compareScope = compareTarget?.outputs > 1 ? "run" : "all";
  const compareLabel = compareScope === "run" ? "Compare this run" : "Compare across runs";
  const compareModels = compareTarget ? allCells.filter((cell) => cell.task_id === compareTarget.cell.task_id).length : 0;
  const compareAxis = compareTarget?.outputs === compareModels ? "models" : "sample outputs";
  const compareTitle = compareScope === "run"
    ? `${compareTargetName} — ${compareTarget.outputs} ${compareAxis} in this run, side by side`
    : `${compareTargetName} across ${compareTarget?.runs.length ?? 0} runs, side by side`;
  const compareControl = compareTarget
    ? `<button type="button" class="btn small" data-action="compare-task-artifacts" data-benchmark="${esc(run.benchmark_id)}" data-task-id="${esc(compareTarget.cell.task_id)}" data-run="${esc(run.run_id)}" data-scope="${compareScope}" title="${esc(compareTitle)}">${icon("columns")} ${compareLabel}</button>`
    : "";

  benchmarkSubpage({
    title: esc(run.label || run.benchmark_id || "Benchmark Run"),
    meta: `${esc(run.run_id)} · ${esc(run.status)} · ${metaScore}${identityFacts ? ` · ${esc(identityFacts)}` : ""}`,
    stripTitle: "Scorecard",
    stripBody: "Summary metrics, task outcomes, and the execution audit trail.",
    controls: compareControl,
    body: `
      ${heroBlock}
      ${filterNote}
      <section class="task-result-list">${taskList}</section>`,
  });
}

export function taskResultRow(task, benchmarkId = null, run = null) {
  const duration = task.duration_ms ? durationMsText(task.duration_ms) : "—";
  const cls = task.passed ? "good" : failureClass(task);
  const label = failureLabel(task);
  const tokens = task.total_tokens ? `${esc(formatTokens(task.total_tokens))} tokens` : "—";
  const hasReceipt = Boolean(task.receipt_id);
  // The cell ran in a session of its own, so its transcript — the prompt, every
  // turn, every tool call the agent made — is readable exactly the way a chat
  // thread's is. Only resolvable when the run names its targets and the
  // definition supplies the task ordinal (both are baked into the session id).
  const cellSession = task.scoring_details?.sample_executions?.[0]?.session_id
    || (run ? benchmarkCellSession(run, task.target_agent, task.task_id) : null);
  const cellTitle = `${task.task_id} · ${task.model || task.selected_agent || task.target_agent || "model"}`;
  // The runs that carry this task — the side-by-side's column set. The row's
  // compare affordance and the comparison view read the SAME list, so the
  // button can never promise a column the view will not show, and the view
  // never shows a column the button did not promise. Fewer than two runs
  // means there is nothing to compare: a one-column "comparison" is this row
  // again, so the affordance stays off instead of opening a dead end.
  const comparisonRuns = benchmarkTaskComparisonRuns(benchmarkId, task.task_id, run);
  const compareButton = comparisonRuns.length > 1
    ? `<button type="button" class="ghost task-compare" data-action="compare-task-artifacts" data-benchmark="${esc(benchmarkId)}" data-task-id="${esc(task.task_id)}" title="This task across ${comparisonRuns.length} runs, side by side">${icon("columns")} Compare</button>`
    : "";
  // Retry ONE cell. A cell that died of an infrastructure fault (its provider was
  // not up, the gateway went away mid-cell) is not a measurement of the model, so
  // it is the one thing worth re-running — and it re-runs INSIDE this run, which
  // is what keeps a multi-model comparison whole. Offered only where the backend
  // will accept it: a failed/cancelled cell of a FINISHED run (a live run belongs
  // to the worker; a passed or human-review `completed` cell is a verdict, not a
  // fault), and only when the cell has an id to address.
  const finishedRun = FINISHED_RUN_STATUSES.has(String(run?.status || ""));
  const retryableCell = ["failed", "cancelled"].includes(String(task.status || ""));
  const retryButton = retryableCell && finishedRun && task.task_run_id
    ? `<button type="button" class="ghost task-retry" data-action="retry-benchmark-cell" data-run="${esc(run?.run_id || "")}" data-task-run="${esc(task.task_run_id)}" data-task="${esc(task.task_id)}" data-model="${esc(task.model || task.selected_agent || task.target_agent || "")}" title="Re-run just this cell inside this run — every other cell keeps its result">${icon("refresh")} Retry</button>`
    : "";
  // A task is expandable if it has a receipt (model output) OR a matching
  // definition task (prompt + scoring). The latter lets failed tasks without a
  // receipt still show what they were evaluated against — without it those rows
  // are dead, with no way to reach any detail.
  const definitionTask = definitionTaskFor(benchmarkId, task.task_id, run);
  // Why this cell failed, in prose — and NOTHING when it passed: the verdict
  // badge is the statement, and a filler sentence on every passing row is
  // noise the operator reads past. The backend's raw reason stays in the
  // tooltip, so the detail is never lost.
  const explains = !task.passed && !isPendingReview(task);
  const whyText = explains ? failureSentence(task, definitionTask) || task.failure_reason || "" : "";
  const whyLine = whyText ? `<p class="task-why" title="${esc(task.failure_reason || "")}">${esc(whyText)}</p>` : "";
  const expandable = hasReceipt || definitionTask || task.review_state ? "is-expandable" : "";
  const isExpanded = state.expandedTaskRuns.has(task.task_run_id || task.task_id);
  const key = task.task_run_id || task.task_id;
  // data-action + tabindex="0" stay together on the .task-result-copy so the
  // keyboard activation handler (actions.js: closest("[data-action]") + tabIndex
  // === 0 check) fires on Enter/Space. role="button"/aria-expanded remain on the
  // head line (ARIA 1.2 restricts `button` to phrasing content; the copy block
  // contains <p>/block <div>s). The copy is the focusable action target; the
  // head carries the AT semantics. ARIA 1.2's aria-expanded-on-non-button is
  // valid when the element is also a widget (tabindex makes it one).
  const copyAttrs = expandable
    ? `tabindex="0" data-action="toggle-task-expand" data-task="${esc(key)}" data-receipt="${esc(task.receipt_id || "")}" data-run="${esc(task.run_id || "")}" ${benchmarkId ? `data-benchmark="${esc(benchmarkId)}"` : ""}`
    : "";
  const headAttrs = expandable
    ? `role="button" aria-expanded="${isExpanded ? "true" : "false"}"`
    : "";
  const caret = expandable ? `<span class="task-caret" aria-hidden="true">${isExpanded ? icon("caret-down") : icon("caret-right")}</span>` : "";
  return `<article class="task-result ${cls} ${expandable} ${isExpanded ? "is-expanded" : ""}">
    <span>${label}</span>
    <div class="task-result-copy" ${copyAttrs}>
      <div class="task-result-head" ${headAttrs}>
        <strong title="${esc(task.task_id)}">${esc(task.task_id)}</strong>${caret}
        <span class="task-metrics"><span><small>Duration</small><strong>${esc(duration)}</strong></span><span><small>Tokens</small><strong>${esc(tokens)}</strong></span></span>
      </div>
      ${whyLine}<div class="task-trail"><span>Target <strong>${esc(task.target_agent || "Auto")}</strong></span><span>Selected <strong>${esc(task.selected_agent || task.model || "Unknown")}</strong></span><span>Tools <strong>${esc(task.tool_call_count ?? 0)}</strong></span><span>Disallowed <strong>${esc(task.disallowed_tool_attempt_count ?? 0)}</strong></span>${retryButton}${cellSession ? `<button type="button" class="ghost task-transcript" data-action="open-benchmark-cell" data-session="${esc(cellSession)}" data-samples="${esc(run?.metadata?.samples ?? 3)}" data-title="${esc(cellTitle)}" data-meta="${esc(task.model || task.target_agent || "")}" title="Read this cell's transcript — the agent's full trajectory">${icon("command")} Transcript</button>` : ""}${compareButton}</div>
    </div>
    ${isExpanded ? taskOutputPanel(task, definitionTask, benchmarkId, comparisonRuns, run) : ""}
  </article>`;
}

// The verdict's evidence, shown between the expectations block and the model
// output: each verification command with its pass/fail + exit code (from
// scoring_details.verification_commands), plus the workflow trail (changed
// paths and the tools the run exercised). This block is where a verdict's
// "why" lives — the row headline carries only the pass/fail and the
// failure_reason fragment.
// The operator's verdict panel for a `human_review` cell. Such a cell has no
// machine verdict at all: it runs, keeps its transcript/artifacts/evidence, and
// waits here — out of the run's pass-rate — until a person decides. A decided
// cell shows the verdict and the operator's words instead, with the buttons
// still there because looking again outranks the earlier call.
function reviewPanelHtml(task) {
  const reviewState = task.review_state;
  if (!reviewState) return "";
  const runId = esc(task.run_id || "");
  const taskRunId = esc(task.task_run_id || "");
  if (reviewState === "pending") {
    return `<div class="task-review" data-review-state="pending">
      <div class="task-review-head"><strong>Ready for review · Needs your verdict</strong>
        <small class="muted">Inspect the artifact and score it from 1–10. This result is excluded from the run score until rated.</small>
      </div>
      <label class="task-review-rating">Your score
        <input type="number" min="1" max="10" step="0.1" placeholder="1–10" data-review-score="${taskRunId}">
      </label>
      <input class="task-review-note" type="text" placeholder="Notes (optional)" data-review-note="${taskRunId}" aria-label="Review note for ${taskRunId}">
      <button type="button" class="btn small primary" data-action="review-benchmark-task" data-run="${runId}" data-task-run="${taskRunId}" data-verdict="score">Save score</button>
      <button type="button" class="btn small" data-action="review-benchmark-task" data-run="${runId}" data-task-run="${taskRunId}" data-verdict="pass" hidden>Pass</button>
      <button type="button" class="btn small" data-action="review-benchmark-task" data-run="${runId}" data-task-run="${taskRunId}" data-verdict="fail" hidden>Fail</button>
    </div>`;
  }
  const rated = task.review_note?.match(/Rating: (\d+)\/10/);
  const note = task.review_note?.replace(/^Rating: \d+\/10(?: · )?/, "");
  const reviewLabel = rated ? `${esc(rated[1])}/10` : reviewState === "pass" ? "Passed" : reviewState === "fail" ? "Failed" : reviewState;
  return `<div class="task-review" data-review-state="${esc(reviewState)}">
    <div class="task-review-head"><strong>${rated ? `Human score: ${reviewLabel}` : `Human review: ${reviewLabel}`}</strong>
      ${note ? `<small class="task-review-note-text">“${esc(note)}”</small>` : ""}
      <small class="muted">Saved ${esc(task.reviewed_at || "")}</small>
    </div>
  </div>`;
}

// The artifact panel for a cell: what the model actually built, rendered.
//
// This is the half a `human_review` verdict needs — judging a pagoda from a
// filename is not judging a pagoda. The fetch + render happen in an action
// (state.taskArtifacts), so this stays a pure string render: loading, captured,
// not-captured, and fetch-failed each say what they are. The "compare across
// runs" button opens the side-by-side for the same task.
function artifactPanelHtml(task, benchmarkId, comparisonRuns = []) {
  return benchmarkCellExecutions(task).map(({ index, artifactId }) =>
    capturedArtifactPanel(task, benchmarkId, comparisonRuns, artifactId, index),
  ).join("");
}

function capturedArtifactPanel(task, benchmarkId, comparisonRuns, taskRunId, index) {
  if (!taskRunId && index === null) return "";
  const runId = task.run_id || "";
  const error = state.taskArtifactErrors[taskRunId];
  const loading = state.loadingTaskArtifacts.has(taskRunId);
  const payload = state.taskArtifacts[taskRunId];
  const compareButton = benchmarkId && comparisonRuns.length > 1
    ? `<button type="button" class="btn small" data-action="compare-task-artifacts" data-benchmark="${esc(benchmarkId)}" data-task-id="${esc(task.task_id)}" data-run="${esc(state.selectedBenchmarkRunId || "")}" data-scope="all">Compare across runs →</button>`
    : "";
  const label = index === null ? "Artifact" : `Sample ${index + 1} artifact`;
  const title = index === null ? "" : `${task.model || task.target_agent || task.task_id} · Sample ${index + 1}`;
  const head = `<div class="task-output-head"><strong>${label}</strong>${compareButton}</div>`;
  if (!taskRunId) return `<div class="task-artifact">${head}<div class="artifact-placeholder">No artifact captured for this sample.</div></div>`;
  if (error) {
    return `<div class="task-artifact">${head}
      <div class="task-artifact-error">Artifacts could not be loaded: ${esc(error)}
        <button type="button" class="btn small" data-action="retry-task-artifacts" data-run="${esc(runId)}" data-task-run="${esc(taskRunId)}">Retry</button>
      </div></div>`;
  }
  if (loading || !payload) {
    return `<div class="task-artifact">${head}
      <div class="artifact-placeholder">Loading artifacts…</div></div>`;
  }
  if (payload.captured === false) {
    return `<div class="task-artifact">${head}
      <div class="artifact-placeholder">No artifacts were captured for this cell. The cell workspace may have produced no supported files.
      </div></div>`;
  }
  const rendered = payload.artifacts.filter((artifact) => artifact.preview);
  const primary = rendered[0];
  const skipped = payload.skipped || [];
  const preview = primary
    ? `<button type="button" class="artifact-open" data-action="open-artifact-canvas" data-run="${esc(runId)}" data-task-run="${esc(taskRunId)}" data-artifact-title="${esc(title)}" data-path="${esc(primary.path)}" title="Open in Canvas"><img class="artifact-preview" src="${esc(primary.preview.src)}" alt="Artifact preview for ${esc(task.task_id)}"></button>`
    : `<div class="artifact-placeholder">${payload.artifacts.some((artifact) => artifact.mime === "text/html") ? "HTML page captured — open it in Canvas below." : payload.artifacts.length ? "No thumbnail available (see the files below)." : "This cell produced no files."}</div>`;
  const files = payload.artifacts.length
    ? `<div class="task-artifact-files"><strong>${payload.artifacts.length} file${payload.artifacts.length === 1 ? "" : "s"}</strong><ul>${payload.artifacts
        .map(
          (artifact) =>
            `<li><code>${esc(artifact.path)}</code> <small class="muted">${esc(artifact.mime)} · ${esc(String(artifact.size))} B</small>${artifact.mime === "text/html" || artifact.preview ? ` <button type="button" class="btn small" data-action="open-artifact-canvas" data-run="${esc(runId)}" data-task-run="${esc(taskRunId)}" data-artifact-title="${esc(title)}" data-path="${esc(artifact.path)}">Open in Canvas</button>` : ""}</li>`,
        )
        .join("")}</ul></div>`
    : "";
  const skippedNote = skipped.length
    ? `<small class="muted">${skipped.length} changed file(s) not previewable: ${esc(
        skipped.map((entry) => `${entry.path} (${entry.reason})`).join("; "),
      )}</small>`
    : "";
  return `<div class="task-artifact">${head}${preview}${files}${skippedNote}</div>`;
}

function verifierEvidenceHtml(task) {  const details = task.scoring_details && typeof task.scoring_details === "object" ? task.scoring_details : {};
  const commands = Array.isArray(details.verification_commands) ? details.verification_commands : [];
  const workflow = details.workflow && typeof details.workflow === "object" ? details.workflow : {};
  const changedPaths = Array.isArray(workflow.changed_paths) ? workflow.changed_paths : [];
  const usedTools = Array.isArray(details.used_tools) ? details.used_tools : [];
  const renderCheck = renderCheckEvidence(details);
  if (!commands.length && !changedPaths.length && !usedTools.length && !renderCheck) return "";
  const commandRows = commands.map((entry) => {
    const ok = entry?.success === true;
    const exit = typeof entry?.exit_code === "number" ? ` · exit ${entry.exit_code}` : "";
    return `<li class="verifier-command ${ok ? "good" : "bad"}"><span aria-hidden="true">${ok ? "✓" : "✗"}</span><code>${esc(entry?.command || "")}</code><small>${ok ? "passed" : "failed"}${esc(exit)}</small></li>`;
  }).join("");
  // A cell can call the same tool hundreds of times; the evidence that matters
  // is WHICH tools it reached for, so the chip names each once and counts the
  // rest instead of printing a scroll-length list of repeats. The full call log
  // stays on the chip's tooltip.
  const usedToolNames = [...new Set(usedTools.filter((tool) => typeof tool === "string" && tool))];
  const shownToolNames = usedToolNames.slice(0, 8);
  const remainingTools = usedToolNames.length - shownToolNames.length;
  const toolsSummary = `${esc(shownToolNames.join(", "))}${remainingTools > 0 ? ` +${remainingTools} more` : ""}`;
  return `<div class="task-output-head"><strong>Verifier results</strong></div>
    ${commandRows ? `<ul class="verifier-commands">${commandRows}</ul>` : ""}
    ${renderCheck}
    <div class="task-trail">
      ${changedPaths.length ? `<span>Changed <strong>${esc(changedPaths.join(", "))}</strong></span>` : ""}
      ${usedToolNames.length ? `<span title="${esc(usedToolNames.join(", "))}">Used tools <strong>${toolsSummary}</strong></span>` : ""}
    </div>`;
}

// The render check's verdict (`scoring_details.render_check`), for a task that
// opted into one. This is the difference between "the artifacts panel shows a
// blank blue rectangle" and "the page threw before its first paint": a page
// that dies on load looks finished from the outside, so the check's own words
// belong beside the verdict it informed. The LAST round is the one that stands —
// earlier rounds are the nudges the agent was given to fix it.
function renderCheckEvidence(details) {
  const rounds = Array.isArray(details?.render_check?.rounds) ? details.render_check.rounds : [];
  if (!rounds.length) return "";
  const outcomes = (rounds[rounds.length - 1].outcomes || []).filter(
    (outcome) => outcome && typeof outcome.file === "string",
  );
  if (!outcomes.length) return "";
  const line = (outcome) => {
    if (outcome.syntax_error) return `${outcome.file}: does NOT render (syntax error) — ${outcome.syntax_error}`;
    if (outcome.browser_available === false) return `${outcome.file}: not checked — no render-check browser on this machine`;
    if (outcome.inconclusive) return `${outcome.file}: unverified — the check produced no screenshot in its budget`;
    if (outcome.rendered) return `${outcome.file}: renders`;
    const first = (outcome.console_errors || [])[0] || "";
    return `${outcome.file}: does NOT render${outcome.blank ? " (blank page)" : ""}${first ? ` — ${first}` : ""}`;
  };
  const nudges = rounds.filter((round) => round?.nudged === true).length;
  // Three verdicts, not two: a page that failed, a page that rendered, and a
  // check that could not judge (no browser, no screenshot) — the last must not
  // wear a failure badge over the operator's own judgement.
  const failed = outcomes.some(
    (outcome) => outcome.browser_available !== false && !outcome.inconclusive && outcome.rendered !== true,
  );
  const rendered = outcomes.every((outcome) => outcome.rendered === true);
  const verdictClass = failed ? "bad" : rendered ? "good" : "muted";
  return `<div class="task-render-check ${verdictClass}">
      <small>Render check${nudges ? ` · ${nudges} fix-it nudge${nudges === 1 ? "" : "s"}` : ""}</small>
      ${outcomes.map((outcome) => `<p>${esc(line(outcome))}</p>`).join("")}
    </div>`;
}

// The collapsed trace row's preview line — the same shape chat's think rows
// show: the whitespace-collapsed TAIL of the trace (the closing words read
// better than the opening boilerplate), ellipsed at the cap. Static render,
// so no tail-window optimization is needed; the CSS gradient mask fades the
// left edge.
function reasoningPreviewLine(text, max = 140) {
  const flat = String(text || "").replace(/\s+/g, " ").trim();
  if (!flat) return "";
  return flat.length > max ? `…${flat.slice(-max)}` : flat;
}

const isCount = (value) => Number.isFinite(value) && value >= 0;
const countText = (value) => value.toLocaleString();
const countMetric = (label, value) => isCount(value) ? metric(label, countText(value)) : "";

function taskExecutionHtml(task, run) {
  const receipt = state.receiptCache[task.receipt_id];
  const detail = state.benchmarkCellUsage[task.receipt_id];
  const usage = detail?.usage;
  const workflow = task.scoring_details?.workflow;
  const delay = Date.parse(detail?.started_at || receipt?.started_at) - Date.parse(run?.started_at);
  const hasTokens = task.total_tokens > 0 || task.prompt_tokens > 0 || task.completion_tokens > 0;
  const hasCache = task.cache_breakdown_calls > 0;
  const cachePct = hasCache && task.prompt_tokens > 0 && isCount(task.cached_input_tokens)
    ? ` (${(100 * task.cached_input_tokens / task.prompt_tokens).toLocaleString(undefined, { maximumFractionDigits: 1 })}%)`
    : "";
  // Use only tokens and time from the same measured calls; task execution
  // includes tool time, and a multi-sample cell's receipt covers one sample.
  const rate = usage?.decodeCalls > 0 && usage.decodeMs > 0
    ? formatDecodeRate(1000 * usage.decodeTokens / usage.decodeMs)
    : "";
  const metrics = [
    isCount(task.duration_ms) ? metric("Task execution", durationMsText(task.duration_ms)) : "",
    isCount(delay) ? metric("Start delay", durationMsText(delay)) : "",
    countMetric("Iterations", workflow?.iteration_count),
    countMetric("Tool calls", task.tool_call_count),
    countMetric("Failed tool calls", workflow?.failed_tool_call_count),
    hasTokens ? countMetric("Input tokens", task.prompt_tokens) : "",
    hasTokens ? countMetric("Output tokens", task.completion_tokens) : "",
    hasTokens ? countMetric("Total tokens", task.total_tokens) : "",
    hasCache && isCount(task.cached_input_tokens) ? metric("Cached input", `${countText(task.cached_input_tokens)}${cachePct}`) : "",
    hasCache ? countMetric("Cache-miss tokens", task.cache_miss_tokens) : "",
    hasCache ? countMetric("Cache-write tokens", task.cache_write_tokens) : "",
    hasCache ? countMetric("Calls reporting cache", task.cache_breakdown_calls) : "",
    rate ? metric("Decode speed", `${rate}${decodeCoverageClause(usage.decodeCalls, usage.calls, "calls")}`) : "",
  ].join("");
  const timingStatus = state.loadingBenchmarkCellUsage.has(task.receipt_id)
    ? "Loading decode timing…"
    : detail?.error ? "Decode timing unavailable. Reopen the task to retry." : "";
  const sampleNote = Number(run?.metadata?.samples) > 1 && (rate || isCount(delay))
    ? "Start delay and decode speed describe the linked execution sample, not the whole cell." : "";
  return metrics || timingStatus ? `<section class="task-execution-metrics" aria-label="Execution statistics">
    <div class="task-output-head"><strong>Execution statistics</strong></div>
    <div class="run-detail-metrics">${metrics}</div>
    ${timingStatus || sampleNote ? `<p class="muted">${timingStatus || sampleNote}</p>` : ""}
  </section>` : "";
}

// Lazy-loaded model output for an expanded task row. Fetches once per receipt
// and caches in state.receiptCache; shows a loading state while in flight. The
// definition block (prompt + scoring the task was evaluated against) is shown
// first so a failure can be read against expectations, whether or not a model
// response was recorded.
function taskOutputPanel(task, definitionTask = null, benchmarkId = null, comparisonRuns = [], run = null) {
  const receiptId = task.receipt_id;
  const definitionBlock = definitionTask ? definitionBlockHtml(definitionTask) : "";
  const taskKey = task.task_run_id || task.task_id;
  let outputBlock;
  if (!receiptId) {
    outputBlock = `<p class="empty">No execution receipt was linked to this task.</p>`;
  } else if (state.loadingReceipts.has(receiptId)) {
    outputBlock = `<p class="empty"><span class="spinner"></span> Loading model output…</p>`;
  } else if (state.receiptErrors[receiptId]) {
    // A receipt is an immutable persisted artifact, and the gateway answers
    // 404 when it holds no row for this id — a re-run mints a NEW one, so
    // re-fetching this one can never succeed. A Retry there is a button that
    // fails identically forever; state the absence and point at the run
    // instead. Transient failures keep their Retry.
    if (isGoneError(state.receiptErrors[receiptId])) {
      outputBlock = `<div class="empty task-output-error">
        <p>This task's output is no longer available.</p>
        <p class="muted">${esc(state.receiptErrors[receiptId])}</p>
      </div>`;
    } else {
      // Inline error with Retry — the row stays expanded and the failure is
      // explained where it happened, instead of rolling back into the global
      // banner. The Retry button re-fetches via the retry-receipt action.
      outputBlock = `<div class="empty task-output-error">
        <p>Couldn't load the model output.</p>
        <p class="muted">${esc(state.receiptErrors[receiptId])}</p>
        <button type="button" data-action="retry-receipt" data-receipt="${esc(receiptId)}" data-task="${esc(taskKey)}">Retry</button>
      </div>`;
    }
  } else {
    const receipt = state.receiptCache[receiptId];
    if (!receipt) {
      // Defensive: the lazy-load on expand should always populate the cache, but
      // if this state is ever reached (cache cleared, expand via an alternate
      // path) the recovery is one click, not "collapse and re-expand."
      outputBlock = `<div class="empty task-output-error">
        <p>Output not loaded.</p>
        <button type="button" data-action="retry-receipt" data-receipt="${esc(receiptId)}" data-task="${esc(taskKey)}">Load output</button>
      </div>`;
    } else {
      const body = (receipt.final_response || "").trim();
      const tokenLine = receipt.total_tokens
        ? `<small class="task-output-meta">${esc(formatTokens(receipt.total_tokens))} tokens · ${esc(receipt.model || receipt.selected_agent || "")}</small>`
        : "";
      // The run's final thinking trace (receipt.final_reasoning), rendered as
      // the same collapsed disclosure the chat transcript uses — one row with
      // glyph, label, and a tail-shaped preview line, never auto-expanded,
      // markdown body once opened. A receipt carries only the final trace, so
      // this is the summary view; the row's Transcript button opens the full
      // 1:1 turn-by-turn transcript. Static content, so a plain <details> is
      // enough; no live-trace state or details-key needed.
      const traceText = (receipt.final_reasoning || "").trim();
      const trace = traceText
        ? `<details class="reasoning-trace"><summary><span class="rt-glyph" aria-hidden="true">${icon("brain")}</span><span class="rt-label">Thinking trace</span><span class="reasoning-preview" aria-hidden="true">${esc(reasoningPreviewLine(traceText))}</span></summary><div class="markdown-body reasoning-body">${renderMarkdown(traceText)}</div></details>`
        : "";
      outputBlock = `<div class="task-output-head"><strong>Model output</strong>${tokenLine}</div>${trace}${
        // Render the model output as markdown (matching the swarm-child receipt
        // and the chat transcript) so fenced code blocks, lists, and headings
        // survive — the old esc() flattened them to a text blob with literal
        // ``` fences and no per-code-block Copy button. final_response is
        // trusted model output from the flight receipt, not user input.
        body ? `<div class="task-output-body markdown-body">${renderMarkdown(body)}</div>` : `<p class="empty">No model response was recorded for this task.</p>`
      }`;
    }
  }
  return `<div class="task-output">${taskExecutionHtml(task, run)}${definitionBlock}${failureDetailHtml(task)}${verifierEvidenceHtml(task)}${artifactPanelHtml(task, benchmarkId, comparisonRuns)}${reviewPanelHtml(task)}${outputBlock}</div>`;
}

// The backend's raw reason, in the expanded panel. The row's prose says what
// was EXPECTED; this says what the harness actually SAW — for an
// execution-graded task that is the command's own stderr, the part no prose
// built from the scoring rules can carry.
function failureDetailHtml(task) {
  if (!task?.failure_reason || task.passed || isPendingReview(task)) return "";
  return `<div class="task-output-head"><strong>Why it failed</strong></div>
    <p class="task-failure-detail">${esc(task.failure_reason)}</p>`;
}

// The task's prompt as a collapsed disclosure: a label, a one-line preview,
// and the line count in the summary, the full brief inside. BOTH read
// surfaces render THIS — the scorecard's expanded task panel and the
// definition drill-in's task row — so the same task can never show its
// prompt as a one-row disclosure in one view and as a raw wall in the other.
// `label` names the block in context: "Task definition" beside a model
// output, "Prompt" in the definition's own task list.
//
// The body renders MARKDOWN: a brief is a document (headings, bullet
// constraints, fenced import snippets), so its source punctuation — `##`,
// `**must**` — belongs to a renderer, not to a monospace wall of raw text. The
// summary's caret is explicit because a `summary` laid out as a flex row has no
// marker of its own, and a disclosure with no marker reads as static prose.
export function taskPromptDisclosure(task, label = "Task definition") {
  const prompt = String(task.prompt || "").trim() || "(no prompt)";
  const lines = prompt.split("\n").length;
  // The preview is the discussion title, not the tail chat's think row shows:
  // a brief opens with what it asks for, and markdown's leading #'s are
  // structure, not words.
  const preview = esc(prompt.replace(/^#{1,6}\s+/gm, "").replace(/\s+/g, " ").trim().slice(0, 200));
  return `<details class="task-prompt">
      <summary><span class="task-prompt-caret" aria-hidden="true">${icon("caret-right")}</span><span class="task-prompt-label">${esc(label)}</span><span class="task-prompt-preview" aria-hidden="true">${preview}</span><small class="task-prompt-size">${lines} line${lines === 1 ? "" : "s"}</small></summary>
      <div class="task-prompt-body markdown-body">${renderMarkdown(prompt)}</div>
    </details>`;
}

// The prompt + scoring the task was evaluated against, shown above the model
// output so a pass/fail can be read against expectations.
function definitionBlockHtml(task) {
  // The brief is reference material, not the verdict: a benchmark prompt runs
  // to hundreds of lines, and rendering it open pushed the model output — the
  // part that answers "what did the model do?" — off the row. It opens as a
  // collapsed disclosure with a one-line preview and its own line count, so
  // the facts a result needs (scoring, tools, limits, fixture) stay visible
  // beside it and the prose costs one row until asked for.
  return `${taskPromptDisclosure(task)}
    <div class="task-trail">${taskFactsTrail(task)}</div>`;
}

// Where a task runs: the workspace directory it was seeded from, or the
// inline prompt-only shape. The author picks it (the editor's picker
// materializes what it names) and the runner uses it — so every READ
// surface names it: an operator reading a failure must be able to see WHICH
// workspace the agent was in.
export function fixtureDescription(task) {
  const kind = String(task?.fixture_kind || "inline");
  const ref = String(task?.fixture_ref || "").trim();
  if (kind === "workspace") return ref || "workspace";
  return kind === "inline" ? "inline (prompt only)" : kind;
}

// The facts a task was evaluated under, in one line: the scoring it was
// graded by, the tools and skills it could use, its limits, and the fixture
// it ran in. BOTH read surfaces render THIS — the definition drill-in's
// task row and the scorecard's expanded task panel — so the two can never
// show different facts about the same task.
export function taskFactsTrail(task) {
  const rules = scoringDescription(task.scoring_rules);
  const tools = (task.allowed_tools || []).join(", ");
  const skills = (task.allowed_skills || []).join(", ");
  const limits = [
    task.max_iterations ? `${task.max_iterations} iterations` : "",
    task.timeout_seconds ? `${task.timeout_seconds}s timeout` : "",
  ].filter(Boolean).join(" · ");
  const fixture = fixtureDescription(task);
  return [
    rules ? `<span>Scoring <strong>${esc(rules)}</strong></span>` : "",
    tools ? `<span>Tools <strong>${esc(tools)}</strong></span>` : "",
    skills ? `<span>Skills <strong>${esc(skills)}</strong></span>` : "",
    limits ? `<span>Limits <strong>${esc(limits)}</strong></span>` : "",
    fixture ? `<span>Fixture <strong>${esc(fixture)}</strong></span>` : "",
  ].filter(Boolean).join("");
}

// Turns a task's free-form scoring_rules JSON into a one-line human label.
// The editor (editor.js scoringPayload) and the backend (benchmark_from_scaffold)
// both write the *flat* shape — {expected_contains:"X"}, {expected_output:"X"},
// {requires_verification:true}, {requires_changed_file:true} — so this reads
// that shape first. The legacy {scoring_rule, expected_text} shape is kept as a
// fallback for definitions authored before the editor round-trip existed.
// Exported so the read/write contract can be tested directly, and shared with
// definition.js's read-only task rows.
export function scoringDescription(rules) {
  if (!rules || typeof rules !== "object") return "";
  if (typeof rules.expected_contains === "string") return `Expected: "${rules.expected_contains}"`;
  if (Array.isArray(rules.expected_contains_all) && rules.expected_contains_all.length) {
    return `Expected all of: ${rules.expected_contains_all.map((s) => `"${s}"`).join(", ")}`;
  }
  if (Array.isArray(rules.expected_contains_any) && rules.expected_contains_any.length) {
    return `Expected any of: ${rules.expected_contains_any.map((s) => `"${s}"`).join(", ")}`;
  }
  if (typeof rules.expected_output === "string") return `Output contains: "${rules.expected_output}"`;
  if (rules.requires_verification === true) return "Requires verification";
  if (rules.requires_changed_file === true) return "Requires changed file";
  // Legacy {scoring_rule, expected_text} shape (pre-round-trip definitions).
  const rule = rules.scoring_rule || rules.rule;
  if (rule) {
    if (rule === "expected_contains") return `Expected: "${rules.expected_text ?? rules.expected ?? ""}"`;
    if (rule === "expected_output") return `Output contains: "${rules.expected_text ?? rules.expected ?? ""}"`;
    if (rule === "requires_verification") return "Requires verification";
    if (rule === "requires_changed_file") return "Requires changed file";
    return rule;
  }
  // No named rule: summarize any concrete keys that are set.
  const keys = Object.keys(rules).filter((k) => rules[k]);
  return keys.length ? keys.join(", ") : "";
}
