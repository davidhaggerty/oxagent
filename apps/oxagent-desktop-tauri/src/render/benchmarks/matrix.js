// The run's cell matrix, drawn: one lane per model, one slice per task.
//
// A benchmark run is a matrix, so a single aggregate bar could never say the
// thing an operator opens this surface to find out — WHICH model is behind on
// WHICH task. Lanes put the models side by side over the same task order, and
// the slice ink is the run's own failure vocabulary (pass / review / timeout /
// fail) plus the two states only a live run has: `running` (a cell in flight
// right now) and `pending` (not started). The queue card and the run detail
// both draw this, so the two can never describe the same run differently.
//
// Slices are capped: an 89-task suite would otherwise draw 89 one-pixel
// slivers. Past the cap the tail folds into one slice whose tooltip names how
// many tasks it stands for — the counts beside every lane stay exact.
import { esc, cellRunLabel } from "../../state.js";
import { icon } from "../../lib/icons.js";

const MAX_SLICES = 40;

const SLICE_LABEL = {
  passed: "passed",
  failed: "failed",
  timeout: "timed out",
  review: "awaiting your review",
  running: "running",
  pending: "not started",
};

/// `matrix` is `benchmarkMatrix(run)` — passed in rather than recomputed so a
/// paint that already holds it does not re-derive the lanes per call.
/// `live` marks a run still going: pending slices then read as "waiting" and a
/// lane with a cell in flight carries a live chip, so a stalled run is
/// distinguishable from one that has not been reached yet.
export function benchmarkMatrixHtml(matrix, { live = false, compact = false, run = null } = {}) {
  if (!matrix || !matrix.models.length || !matrix.tasks.length) return "";
  const lanes = matrix.models.map((lane) => laneHtml(lane, matrix, live, compact, run)).join("");
  return `<div class="bm-matrix${compact ? " bm-matrix--compact" : ""}" role="group" aria-label="${esc(matrixAriaLabel(matrix, live))}">${lanes}</div>`;
}

function matrixAriaLabel(matrix, live) {
  const models = matrix.models
    .map((lane) => `${lane.label} ${lane.passed} of ${lane.slots.length} passed`)
    .join("; ");
  return `${matrix.shape || `${matrix.tasks.length} tasks`}${live ? ", in progress" : ""} — ${models}`;
}

function laneHtml(lane, matrix, live, compact, run) {
  const total = lane.slots.length;
  const counts = [
    `${lane.passed} of ${total} passed`,
    lane.failed ? `${lane.failed} failed` : "",
    lane.review ? `${lane.review} awaiting review` : "",
    live && lane.running ? `${lane.running} running` : "",
  ]
    .filter(Boolean)
    .join(" · ");
  // The lane's face is the model, not the target profile id: `deepseek_flash`
  // is a roster id, `deepseek-flash` is what the cells actually ran. The target
  // stays on the tooltip for the operator who launched it by profile.
  const face = esc(lane.label || "unattributed");
  const title = lane.model && lane.model !== lane.label ? `${lane.label} (target ${lane.model})` : lane.label;
  // A lane with a cell in flight can be WATCHED: that cell is a live supervised
  // session writing its trajectory right now, and the bench pane reads it with
  // the chat transcript's own renderer. The link carries the cell's task name
  // and model so the opened pane needs no lookup of its own, and the pane's
  // second line names the RUN — the operator's own name for it, else its
  // suite — so a watched cell says which run it belongs to.
  const watching = live ? lane.slots.find((slot) => slot.state === "running") : null;
  const watchMeta = run ? `${cellRunLabel(run, lane.label)} · running` : `${lane.label} · running`;
  const watch = watching?.sessionId
    ? `<button type="button" class="bm-lane-watch" data-action="open-benchmark-cell" data-session="${esc(watching.sessionId)}" data-samples="${esc(run?.metadata?.samples ?? 3)}" data-title="${esc(`${matrix.tasks.find((task) => task.id === watching.taskId)?.name || watching.taskId} · ${lane.label}`)}" data-meta="${esc(watchMeta)}" data-live="1" title="Watch this cell's transcript — the agent's trajectory as it runs">${icon("command")}</button>`
    : "";
  return `<div class="bm-lane" data-model="${esc(lane.model)}">
    <span class="bm-lane-model" title="${esc(title || "unattributed")}">${face}</span>
    <div class="bm-lane-track" role="img" aria-label="${esc(counts)}" title="${esc(counts)}">${slicesHtml(lane, matrix)}</div>
    <span class="bm-lane-count${compact ? " bm-lane-count--compact" : ""}"><strong>${lane.passed}</strong><span>/${total}</span></span>
    ${live && lane.running ? `<span class="bm-lane-live" title="${lane.running} cell${lane.running === 1 ? "" : "s"} running">${esc(String(lane.running))}</span>` : ""}
    ${watch}
  </div>`;
}

function slicesHtml(lane, matrix) {
  const slots = lane.slots;
  if (slots.length <= MAX_SLICES) return slots.map((slot, index) => sliceHtml(slot, matrix, index)).join("");
  const head = slots.slice(0, MAX_SLICES - 1).map((slot, index) => sliceHtml(slot, matrix, index));
  // The folded tail keeps ONE state per slice it swallows: the worst one, so a
  // hidden failure is never summarized as a pass. Counts per state are on the
  // lane's own line regardless.
  const tail = slots.slice(MAX_SLICES - 1);
  const worst = worstState(tail.map((slot) => slot.state));
  const label = `${tail.length} more tasks — ${SLICE_LABEL[worst] || worst}`;
  return `${head.join("")}<span class="bm-slice is-${esc(worst)}" title="${esc(label)}"></span>`;
}

function sliceHtml(slot, matrix, index) {
  const task = matrix.tasks[index];
  const name = task?.name || slot.taskId;
  return `<span class="bm-slice is-${esc(slot.state)}" data-task="${esc(slot.taskId)}" title="${esc(`${name} — ${SLICE_LABEL[slot.state] || slot.state}`)}"></span>`;
}

const STATE_RANK = { failed: 0, timeout: 1, review: 2, running: 3, passed: 4, pending: 5 };

function worstState(states) {
  return states.reduce((worst, state) => ((STATE_RANK[state] ?? 9) < (STATE_RANK[worst] ?? 9) ? state : worst), "pending");
}
