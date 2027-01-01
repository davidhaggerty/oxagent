// The benchmark compare stage: one run, one live HTML panel per captured output
// side by side in a full-screen surface — the operator's "click compare, see
// the three models next to each other" ask, instead of opening each artifact
// tab in turn.
//
// Panels are live iframes, so this surface mounts OUTSIDE the patch cycle (the
// canvas-viewport pattern): the stage DOM is built once per open, panels append
// as their artifacts resolve, and close tears the whole host down. Each panel's
// document rides the same ticket-gated canvas artifact route a pushed canvas
// tab uses, so the iframes never need an Authorization header.

import {
  state,
  esc,
  openCanvas,
  openBenchmarkCell,
} from "../state.js";
import { artifactDocumentUrl, benchmarkRun, benchmarkTaskArtifacts } from "../api.js";
import { pushBenchmarkArtifactTab } from "../state/canvas.js";
import { benchmarkCellExecutions, benchmarkSampleCount } from "../state/benchmarks.js";
import { showToast } from "../render/_internal.js";

const TERMINAL_CELL_STATUSES = new Set([
  "passed", "completed", "failed", "cancelled", "timeout", "max_iterations",
]);

const escListenerByStage = new WeakMap();

/// Open the stage for one benchmark run: fetch the run, keep its terminal
/// cells, push one artifact tab per sample that captured an HTML page, and tile
/// the ticketed documents side by side. Fewer than two rendered panels is a
/// toast, never an empty stage.
export async function openRunCompareStage(runId) {
  if (!runId) return;
  const detail = await benchmarkRun(runId).catch((error) => {
    showToast(`Couldn't load the run: ${String(error?.message ?? error)}`, "error");
    return null;
  });
  if (!detail) return;
  const run = detail.run || detail;
  const cells = (run.task_runs || []).filter(
    (cell) => TERMINAL_CELL_STATUSES.has(String(cell.status || "")),
  );
  const executions = cells.flatMap(benchmarkCellExecutions).filter((sample) => sample.artifactId);
  if (executions.length < 2) {
    showToast("Compare needs at least two captured outputs.", "info");
    return;
  }
  const title = String(run.label || run.benchmark_id || "Benchmark run");
  mountStage(
    { title, benchmarkId: run.benchmark_id, startedAt: run.started_at },
    executions.length,
  );
  const host = stage;
  const sessionId = state.selectedSessionId;
  const panels = [];
  for (const { cell, index, artifactId, sessionId: transcriptSession } of executions) {
    const artifacts = await benchmarkTaskArtifacts(runId, artifactId).catch(() => null);
    if (stage !== host) return;
    if (state.selectedSessionId !== sessionId) { closeCompareStage(); return; }
    const page = (artifacts?.artifacts || []).find(
      (entry) => String(entry.mime || "").includes("html")
        || /\.html?$/i.test(String(entry.path || "")),
    );
    if (!page) continue;
    const model = cell.model || cell.target_agent || cell.task_run_id;
    const label = index === null ? model : `${model} · Sample ${index + 1}`;
    const pushed = await pushBenchmarkArtifactTab({
      runId,
      taskRunId: artifactId,
      path: page.path,
      title: label,
    });
    if (stage !== host) return;
    if (state.selectedSessionId !== sessionId) { closeCompareStage(); return; }
    if (!pushed?.tabId || !pushed.artifactToken) continue;
    panels.push({
      tabId: pushed.tabId,
      artifactToken: pushed.artifactToken,
      taskRunId: cell.task_run_id,
      model: label,
      sessionId: transcriptSession,
      samples: benchmarkSampleCount(run),
      transcriptTitle: model,
      score: cell.score,
      reviewState: index !== null && typeof cell.passed === "boolean"
        ? (cell.passed ? "pass" : "fail") : cell.review_state,
      durationMs: cell.duration_ms,
    });
  }
  // Panels mount directly from the push's own ticket — no snapshot re-sync in
  // between, so nothing re-renders or reorders while the stage is filling.
  for (const panel of panels) {
    mountPanel(stage, panel);
  }
  if (panels.length < 2) {
    closeCompareStage();
    showToast("No HTML artifacts to compare in this run.", "info");
    return;
  }
  state.compareStage = { runId, title, panels, focus: null };
  stageHeadCount(panels.length);
}

let stage = null;

function mountStage({ title, benchmarkId, startedAt }, cellCount) {
  closeCompareStage();
  stage = document.createElement("div");
  stage.id = "compareStage";
  stage.className = "compare-stage";
  const chips = [
    benchmarkId ? `<span class="compare-stage-chip">${esc(benchmarkId)}</span>` : "",
    `<span class="compare-stage-chip" data-role="count">${esc(String(cellCount))} outputs</span>`,
    startedAt ? `<span class="compare-stage-chip">${esc(stageDate(startedAt))}</span>` : "",
  ].join("");
  stage.innerHTML = `
    <div class="compare-stage-head">
      <div class="compare-stage-heading">
        <h2 class="compare-stage-title">${esc(title)}</h2>
        <div class="compare-stage-meta">${chips}</div>
      </div>
      <div class="compare-stage-hint">drag a panel to orbit · ⤢ larger · Esc closes</div>
      <button type="button" class="compare-stage-close" data-action="close-compare-stage">✕ Close</button>
    </div>
    <div class="compare-stage-grid" data-role="grid">
      <div class="compare-stage-loading">loading panels…</div>
    </div>`;
  document.body.append(stage);
  const listener = (event) => {
    if (event.key === "Escape") closeCompareStage();
  };
  escListenerByStage.set(stage, listener);
  document.addEventListener("keydown", listener);
}

/// The run's day for the head chips: a bare date, or nothing when the value is
/// not one (an old row without a stamp still opens a readable stage).
function stageDate(value) {
  const when = new Date(String(value));
  if (Number.isNaN(when.getTime())) return "";
  return when.toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

function stageHeadCount(count) {
  const node = stage?.querySelector('[data-role="count"]');
  if (node) node.textContent = `${count} panels`;
}

/// How a panel's verdict reads at a glance: the pill's colour, not more text.
function verdictTone(panel) {
  const verdict = String(panel.reviewState || "").toLowerCase();
  if (verdict === "pass" || verdict === "passed") return "pass";
  if (verdict === "fail" || verdict === "failed") return "fail";
  if (!verdict && Number(panel.score) >= 0.5) return "pass";
  return "pending";
}

function mountPanel(host, panel) {
  if (!stage) return;
  const ticketUrl = canvasTicketUrl(panel);
  if (!ticketUrl) return; // no ticket on the tab row: nothing loadable to frame
  const grid = stage.querySelector('[data-role="grid"]');
  grid?.querySelector(".compare-stage-loading")?.remove();
  const card = document.createElement("article");
  card.className = "compare-panel";
  card.dataset.verdict = verdictTone(panel);
  card.innerHTML = `
    <div class="compare-panel-head">
      <span class="compare-panel-name" title="${esc(panel.model)}">${esc(panel.model)}</span>
      <span class="compare-panel-score">${esc(reviewLabel(panel))}</span>
      <span class="compare-panel-clock">${esc(clockLabel(panel.durationMs))}</span>
      <span class="compare-panel-actions">
        ${panel.sessionId ? `<button type="button" class="compare-panel-btn" data-action="compare-sample-transcript" data-tab-id="${esc(panel.tabId)}">Transcript</button>` : ""}
        <button type="button" class="compare-panel-btn" title="Open this panel in the Canvas panel"
          data-action="open-compare-in-canvas" data-tab-id="${esc(panel.tabId)}">↗ Canvas</button>
        <button type="button" class="compare-panel-btn" title="Open this panel larger"
          data-action="focus-compare-panel" data-tab-id="${esc(panel.tabId)}">⤢ Larger</button>
      </span>
    </div>
    <div class="compare-panel-body"></div>`;
  const frame = document.createElement("iframe");
  frame.className = "compare-panel-frame";
  frame.setAttribute("title", `${panel.model} — benchmark artifact`);
  frame.setAttribute("sandbox", "allow-scripts allow-pointer-lock");
  frame.src = ticketUrl;
  card.querySelector(".compare-panel-body")?.append(frame);
  host?.querySelector('[data-role="grid"]')?.append(card);
}

function reviewLabel(panel) {
  const state = String(panel.reviewState || "pending");
  const score = panel.score == null ? "" : ` ${Number(panel.score).toFixed(2)}`;
  return `${state}${score}`;
}

function clockLabel(durationMs) {
  const ms = Number(durationMs || 0);
  if (!ms) return "—";
  return ms >= 60000 ? `${(ms / 60000).toFixed(1)} min` : `${Math.round(ms / 1000)} s`;
}

function canvasTicketUrl(panel) {
  const token = panel.artifactToken
    || state.canvas.tabs.find((tab) => tab.id === panel.tabId)?.artifact_token
    || "";
  // The ticket's scope may be a cell directory, and the page is addressed by
  // its own path inside it so the page's relative imports resolve.
  return artifactDocumentUrl(
    state.baseUrl,
    state.selectedSessionId,
    panel.tabId,
    token,
    state.canvasArtifactPaths?.[panel.tabId],
  );
}

export function closeCompareStage() {
  const node = document.getElementById("compareStage");
  const listener = node && escListenerByStage.get(node);
  if (listener) document.removeEventListener("keydown", listener);
  node?.remove();
  if (stage) {
    escListenerByStage.delete(stage);
    stage = null;
  }
  if (state.compareStage) state.compareStage = null;
}

export const clicks = {
  "compare-sample-transcript"({ target }) {
    const panel = state.compareStage?.panels.find((item) => item.tabId === target.dataset.tabId);
    if (!panel?.sessionId) return;
    closeCompareStage();
    openBenchmarkCell({ sessionId: panel.sessionId, samples: panel.samples, title: panel.transcriptTitle });
  },
  "open-run-compare"({ target }) {
    openRunCompareStage(target.dataset.run);
  },

  "close-compare-stage"() {
    closeCompareStage();
  },

  "focus-compare-panel"({ target }) {
    if (!stage) return;
    const tabId = target.dataset.tabId;
    const already = stage.dataset.focus === tabId;
    stage.querySelectorAll(".compare-panel--focus").forEach((node) => {
      node.classList.remove("compare-panel--focus");
    });
    if (already) {
      delete stage.dataset.focus;
      return;
    }
    stage.dataset.focus = tabId;
    const panel = [...stage.querySelectorAll(".compare-panel")].find((node) => (
      node.querySelector(`[data-tab-id="${CSS.escape(tabId)}"]`)));
    panel?.classList.add("compare-panel--focus");
  },

  "open-compare-in-canvas"({ target }) {
    const tabId = target.dataset.tabId;
    if (!tabId) return;
    openCanvas(tabId);
    closeCompareStage();
  },
};
