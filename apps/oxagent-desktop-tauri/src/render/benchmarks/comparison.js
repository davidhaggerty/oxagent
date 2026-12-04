// The task-by-task run-comparison table. Each column is a selected run; rows
// are the union of task ids across those runs. `truncate` lives here
// (private) because only this view calls it.

import { state, esc, chatTimeText, failureClass, truncateText as truncate, definitionTaskFor, runIdentity } from "../../state.js";
import { benchmarkSubpage, notAvailableSubpage } from "./_shell.js";
import { failureSentence, failureCauseLine } from "./failure-why.js";
import { icon } from "../../lib/icons.js";

export function renderComparisonView() {
  const selectedIds = state.comparisonRunIds;
  const allRuns = state.benchmarkResults?.runs || [];
  const runs = allRuns.filter((run) => selectedIds.includes(run.run_id));
  if (!runs.length) {
    // Distinguish "nothing was selected" from "what I picked is gone": the
    // Compare button is hidden with 0 picked, but a stale URL/state could still
    // land here, and saying "may have been deleted" for an empty pick is wrong.
    if (!selectedIds.length) {
      notAvailableSubpage("Select two or more runs to compare using the Compare button on the lab panel.", "Comparison");
      return;
    }
    // The selected runs vanished (deleted). Show an inline notice rather than
    // silently toasting and swapping back to chat.
    state.comparisonRunIds = [];
    notAvailableSubpage("The selected runs are no longer available for comparison. They may have been deleted.", "Comparison");
    return;
  }

  // Collect all unique task_ids across selected runs (preserving first-seen order).
  const taskIdSet = new Map();
  for (const run of runs) {
    for (const tr of run.task_runs || []) {
      if (!taskIdSet.has(tr.task_id)) {
        const shortName = tr.task_id.split(":").pop() || tr.task_id;
        taskIdSet.set(tr.task_id, shortName);
      }
    }
  }
  const taskIds = [...taskIdSet.entries()];

  // Differences-only: two runs of one suite usually agree
  // on most tasks; hunting the flips by eye is the compare complaint. A task
  // differs when its verdicts across the selected runs are not all identical
  // — a task missing from one run IS a difference (its cell reads "not run").
  const verdictOf = (tr) =>
    !tr ? "missing" : tr.review_state === "pending" ? "pending" : tr.passed ? "pass" : "fail";
  const verdictsByTask = new Map(
    taskIds.map(([taskId]) => [
      taskId,
      runs.map((run) => verdictOf((run.task_runs || []).find((t) => t.task_id === taskId))),
    ]),
  );
  const isDifference = (verdicts) => new Set(verdicts).size > 1;
  const diffCount = [...verdictsByTask.values()].filter(isDifference).length;
  const diffOnly = state.comparisonDiffOnly === true;
  const visibleTaskIds = diffOnly ? taskIds.filter(([taskId]) => isDifference(verdictsByTask.get(taskId))) : taskIds;

  const header = `<thead><tr>
    <th scope="col" class="comparison-task-col">Task</th>
    ${runs.map((r) => {
      // The column names the RUN, not the suite: the comparison IS the
      // operator's "which model won?" screen, and two runs of ONE suite —
      // the operator's own comparison — carried interchangeable headers
      // (the same suite id, a timestamp apart).
      const identity = runIdentity(r);
      // Each run column carries its sample count so a comparison of point
      // scores is never read as a comparison of measurements: n=1 columns are
      // flagged, multi-sample columns show the CI.
      const samples = Math.max(1, Number(r.metadata?.samples) || 1);
      const ci = r.metadata?.score_ci;
      const uncertainty = samples > 1 && typeof ci?.low === "number" && typeof ci?.high === "number"
        ? ` [${Math.round(ci.low * 100)}–${Math.round(ci.high * 100)}%] · n=${samples}`
        : samples === 1 ? " · n=1 no CI" : "";
      // Chat-appropriate recency: a fresh run must read as fresh
      // Next to an old one in the side-by-side.
      // A run whose every cell awaits a human verdict has no rate yet — "0%"
      // would read as a recorded failure; "not rated" says what is true.
      const scored = (r.passed || 0) + (r.failed || 0);
      const rate = scored > 0 ? `${Math.round((r.score || 0) * 100)}%` : "not rated";
      // A labeled run shows its model beside the label (the label is the
      // operator's own name for it; the model is what it measured).
      const modelSegment = r.label && identity.model ? `${identity.model} · ` : "";
      return `<th scope="col" title="${esc(identity.tooltip)}">${esc(identity.label)}<br><small>${esc(modelSegment)}${esc(chatTimeText(r.updated_at))} · ${rate}${esc(uncertainty)}</small></th>`;
    }).join("")}
  </tr></thead>`;

  const rows = visibleTaskIds.map(([taskId, shortName]) => {
    const cells = runs.map((run) => {
      const tr = (run.task_runs || []).find((t) => t.task_id === taskId);
      if (!tr) return `<td class="muted" aria-label="not run">—</td>`;
      // A human-review cell awaiting an operator is neither pass nor fail, and
      // it is not in the run's denominator — say so rather than drawing a cross.
      if (tr.review_state === "pending") {
        return `<td class="review" aria-label="awaiting your review"><span aria-hidden="true">⏳</span><br><small class="muted">your call</small></td>`;
      }
      const cls = tr.passed ? "pass" : failureClass(tr);
      const mark = tr.passed ? icon("check") : icon("close");
      // An accessible name on each cell so a screen reader announces
      // "passed"/"failed"/"timeout" instead of a bare check/cross glyph.
      const status = tr.passed ? "passed" : (tr.failure_category || "failed");
      // The cell speaks the SCORECARD's language: the expectation in prose
      // (the task's own scoring rules), not the backend's log line. The raw
      // reason stays in the title, so nothing is lost — the scorecard keeps
      // it the same way, and the operator reads the same words everywhere.
      // A PASSED cell says nothing at all: its verdict is the statement, and a
      // stale reason left on a passing cell must not print.
      const definitionTask = definitionTaskFor(run.benchmark_id, tr.task_id, run);
      const prose = tr.passed ? "" : failureSentence(tr, definitionTask);
      const raw = tr.passed ? "" : (tr.failure_reason || "");
      const detail = prose
        ? `<br><small class="muted" title="${esc(raw)}">${esc(prose)}</small>`
        : raw
          ? `<br><small class="muted" title="${esc(raw)}">${esc(truncate(raw, 40))}</small>`
          : "";
      // The cell's WAY ONWARD: it opens that run's scorecard at this task,
      // expanded, so a fact in the matrix can be followed into the evidence
      // behind it. Before this the cell was a verdict with no door — the
      // operator read "the answer didn't include …" and could not reach the
      // row it came from.
      const runLabel = runIdentity(run).label;
      const cellButton = `<button type="button" class="comparison-cell" data-action="open-run-task" data-run="${esc(run.run_id)}" data-task="${esc(tr.task_run_id || tr.task_id)}" data-receipt="${esc(tr.receipt_id || "")}" aria-label="${esc(status)} — open ${esc(shortName)} in ${esc(runLabel)}'s scorecard">${mark}${detail}</button>`;
      return `<td class="${cls}" aria-label="${esc(status)}">${cellButton}</td>`;
    }).join("");
    return `<tr><td class="comparison-task-col"><strong title="${esc(shortName)}">${esc(shortName)}</strong></td>${cells}</tr>`;
  }).join("");

  const summaryRow = `<tr class="summary-row">
    <td class="comparison-task-col"><strong>Overall</strong></td>
    ${runs.map((r, i) => {
      const scored = (r.passed || 0) + (r.failed || 0);
      const pending = (r.task_runs || []).filter((t) => t.review_state === "pending").length;
      // A run with no scored task_runs (still running, just launched, or all
      // cells awaiting a human verdict) must not render a misleading "0/0 ·
      // 0%" — the ratio is an em dash and the rate says "not rated".
      const ratio = scored > 0 ? `${r.passed || 0}/${scored}` : "—";
      const rate = scored > 0 ? `${Math.round((r.score || 0) * 100)}%` : "not rated";
      const pendingNote = pending ? ` · ${pending} to review` : "";
      // The column's SHAPE, in the same words the scorecard and the run card
      // use: two runs' scores say whether they differ, their shapes say HOW.
      const failedCells = (r.task_runs || []).filter((t) => !t.passed && t.review_state !== "pending");
      const causes = failureCauseLine(failedCells, (cell) => definitionTaskFor(r.benchmark_id, cell.task_id, r));
      const causeLine = causes ? `<br><small class="muted">${esc(causes)}</small>` : "";
      // Delta framing: every column after the first reads
      // its passed count against the first run's — the direction of the gap
      // is the compare answer, not a number to derive by hand. Gated to
      // Multi-run comparisons: the single-run table must keep the
      // contract (a passing cell says nothing, and td smalls stay at zero).
      const first = runs[0];
      let deltaLine = "";
      if (runs.length >= 2 && i === 0) {
        deltaLine = `<br><small class="muted">baseline for Δ</small>`;
      } else if (runs.length >= 2) {
        const delta = (r.passed || 0) - (first.passed || 0);
        const cls = delta > 0 ? "good" : delta < 0 ? "bad" : "muted";
        const sign = delta > 0 ? "+" : delta < 0 ? "−" : "±";
        deltaLine = `<br><small class="${cls}" title="passed count vs ${esc(runIdentity(first).label)}">Δ ${sign}${Math.abs(delta)} vs ${esc(runIdentity(first).label)}</small>`;
      }
      return `<td><strong>${ratio}</strong> · ${rate}${pendingNote}${deltaLine}${causeLine}</td>`;
    }).join("")}
  </tr>`;

  // Agreement: with the filter on and zero differing
  // tasks, an empty table would read as breakage — say what is true instead.
  const agreeNote = diffOnly && diffCount === 0
    ? `<div class="empty" role="status">These runs agree on every scored task — no task differences to show.</div>`
    : "";
  // Wrap in a horizontally-scrollable container so a wide multi-run table
  // scrolls on its own axis instead of scrolling the whole transcript (the
  // first column is sticky via CSS).
  const table = agreeNote
    ? agreeNote
    : `<div class="comparison-scroll"><table class="comparison-table" aria-label="Run comparison, task by task">${header}<tbody>${rows}${summaryRow}</tbody></table></div>`;

  // The toggle rides the subpage header controls (same rail as the
  // definition drill-in's Edit button). aria-pressed carries the state;
  // the differing-task count sits in the label so the operator knows what
  // the filter WILL show before committing to it.
  const controls = runs.length >= 2
    ? `<button type="button" data-action="toggle-comparison-diff" aria-pressed="${diffOnly}" title="${diffCount} of ${taskIds.length} tasks differ across the selected runs">Diff-only view · ${diffCount} differing</button>`
    : "";

  benchmarkSubpage({
    title: "Run Comparison",
    meta: `${runs.length} run${runs.length === 1 ? "" : "s"} selected · ${diffCount} of ${taskIds.length} tasks differ`,
    stripTitle: "Task-by-task comparison",
    stripBody: "Each column is a selected run. A check marks a task passed, a cross failed (amber = timeout). Turn on the diff-only view to see just the flips.",
    controls,
    body: table,
  });
}
