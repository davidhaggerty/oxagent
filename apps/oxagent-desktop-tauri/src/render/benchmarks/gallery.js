// The side-by-side: one task, one column per model cell — the "compare what
// the models did" view.
//
// Columns come from `state.artifactGallery`, which the opening action seeds and
// fills (fetch → render preview → re-render). This module stays a pure string
// render: a preview arrives as a PNG data URL in state, so no canvas is mounted
// inside the patch cycle and nothing redraws on an unrelated paint. A cell with
// no capture says so per column, and the header states how many columns carry an
// artifact and how many carry an answer — a comparison that silently shows
// blanks would read as "every model failed".
//
// A column answers the question the view exists for — "how did this model do
// on THIS task?" — with three things: the verdict, the reason it failed, and
// what the cell actually produced. The produced thing is the captured artifact
// when the cell built one and the model's own answer when it did not, because
// the text-reasoning majority of a suite produces no file at all: without the
// answer a side-by-side of those cells is a grid of empty placeholders.

import { state, esc } from "../../state.js";
import { benchmarkSubpage, notAvailableSubpage } from "./_shell.js";

function verdictLabel(column) {
  if (column.error) return "fetch failed";
  if (column.loading) return "loading…";
  const cell = column.cell || {};
  // The CELL's verdict is the truth. The artifact payload describes what the
  // cell produced, not how it scored — a text-only cell captures nothing and
  // would otherwise always read as "not captured", hiding which model
  // actually passed. The artifact flags are the fallback for a column with
  // no cell at all.
  if (cell.review_state === "pending" || column.artifacts?.reviewState === "pending") return "awaiting review";
  if (cell.passed === true) return "passed";
  if (cell.passed === false) return "failed";
  if (!column.artifacts || column.artifacts.captured === false) return "not captured";
  if (column.artifacts.passed === true) return "passed";
  if (column.artifacts.passed === false) return "failed";
  return "";
}

function capturedHtml(column) {
  if (column.loading || column.error || column.artifacts?.captured === false) return null;
  return column.artifacts?.artifacts?.find((artifact) => artifact.mime === "text/html") ?? null;
}

function columnHtml(column) {
  const cell = column.cell || {};
  const reviewPending = cell.review_state === "pending" || column.artifacts?.reviewState === "pending";
  const passed = cell.passed === true || column.artifacts?.passed === true;
  const failed = cell.passed === false || column.artifacts?.passed === false;
  const verdict = verdictLabel(column);
  const verdictClass = passed ? "pass" : reviewPending ? "review" : failed ? "bad" : "muted";
  const htmlArtifact = capturedHtml(column);
  const preview = column.previewSrc
    ? `<button type="button" class="artifact-open" data-action="open-artifact-canvas" data-run="${esc(column.runId)}" data-task-run="${esc((column.artifactId ?? column.taskRunId))}" data-artifact-title="${esc(column.label)}" data-path="${esc(column.previewPath || "")}" title="Open in Canvas"><img class="artifact-preview" src="${esc(column.previewSrc)}" alt="Artifact preview for ${esc(column.label)}"></button>`
    : htmlArtifact
      ? `<button type="button" class="btn artifact-open" data-action="open-artifact-canvas" data-run="${esc(column.runId)}" data-task-run="${esc((column.artifactId ?? column.taskRunId))}" data-artifact-title="${esc(column.label)}" data-path="${esc(htmlArtifact.path)}">Open ${esc(htmlArtifact.path)} in Canvas</button>`
    : column.loading
      ? `<div class="artifact-placeholder">Rendering…</div>`
      : column.error
        ? `<div class="artifact-placeholder">Could not load artifacts</div>`
        : column.output
          ? ""
          : `<div class="artifact-placeholder">${esc(
              column.artifacts?.captured === false
                ? (column.sessionId ? "No artifact captured for this sample" : "No artifact captured for this cell")
                : "No renderable artifact",
            )}</div>`;
  // Why this cell failed, in the cell's own words. A failed column without
  // its reason says only "failed" — the comparison then has nothing to
  // compare. A passing cell has no reason to show.
  const reason = cell.passed || !cell.failure_reason
    ? ""
    : `<p class="artifact-reason">${esc(cell.failure_reason)}</p>`;
  // What the model answered. The cell's flight receipt — the same row the
  // scorecard's expanded task shows. A cell that wrote no file still has an
  // answer, and for a text-only task that answer IS the result.
  const answer = column.output
    ? `<div class="artifact-answer"><small>Answer</small><p>${esc(column.output)}</p></div>`
    : column.outputError
      ? `<div class="artifact-placeholder">The answer could not be loaded: ${esc(column.outputError)}</div>`
      : column.loading
        ? ""
        : `<div class="artifact-placeholder">No answer was recorded for this cell.</div>`;
  const transcript = column.sessionId
    ? `<button type="button" class="btn small" data-action="open-benchmark-cell" data-session="${esc(column.sessionId)}" data-samples="${esc(column.samples)}" data-title="${esc(column.transcriptTitle || column.label)}">Transcript</button>`
    : "";
  const fileCount = column.artifacts?.artifacts?.length || 0;
  const meta = column.artifacts?.captured === false
    ? ""
    : `<small class="muted">${fileCount} file${fileCount === 1 ? "" : "s"}</small>`;
  const verdictCell =
    reviewPending
      ? `<div class="artifact-verdict-actions">
          <button type="button" class="btn small primary" data-action="review-benchmark-task" data-run="${esc(column.runId)}" data-task-run="${esc(column.taskRunId)}" data-verdict="pass">Pass</button>
          <button type="button" class="btn small" data-action="review-benchmark-task" data-run="${esc(column.runId)}" data-task-run="${esc(column.taskRunId)}" data-verdict="fail">Fail</button>
        </div>`
      : "";
  // The column's head: the RUN's name (the operator's label, else the model,
  // else the suite) with the model beside it when the name is not the model
  // already — the gallery's axis is the model, so it stays visible, and the
  // hover names the whole identity.
  const model = column.model && column.model !== column.label ? column.model : "";
  const name = `<div class="artifact-column-name">
        <strong title="${esc(column.tooltip || column.label)}">${esc(column.label)}</strong>
        ${model ? `<small class="muted">${esc(model)}</small>` : ""}
      </div>`;
  return `<figure class="artifact-column" data-run="${esc(column.runId)}">
    <figcaption>
      ${name}
      <span class="artifact-verdict ${verdictClass}">${esc(verdict)}</span>
    </figcaption>
    ${reason}
    ${preview}${transcript}
    ${answer}
    <div class="artifact-column-meta">${meta}${column.artifacts?.note ? `<small class="muted">${esc(column.artifacts.note)}</small>` : ""}</div>
    ${verdictCell}
  </figure>`;
}

export function renderArtifactGallery() {
  const gallery = state.artifactGallery;
  if (!gallery || !gallery.taskId) {
    notAvailableSubpage(
      "Open this view from a task row's Compare button — it shows one task across the runs of its benchmark.",
      "Task comparison",
    );
    return;
  }
  const columns = gallery.columns || [];
  const runScope = gallery.scope === "run";
  // Count sample/cell columns separately from their enclosing runs.
  const runCount = new Set(columns.map((column) => column.runId)).size;
  const totalColumns = gallery.totalColumns || columns.length;
  const withArtifact = columns.filter((column) => column.previewSrc || capturedHtml(column)).length;
  const withAnswer = columns.filter((column) => column.output).length;
  const scopeText = runScope
    ? `this run${gallery.runLabel ? ` · ${esc(gallery.runLabel)}` : ""}`
    : `${runCount} run${runCount === 1 ? "" : "s"}`;
  const meta = `${esc(gallery.benchmarkId)} · ${esc(gallery.taskId)} · ${columns.length} column${
    columns.length === 1 ? "" : "s"
  } · ${scopeText} · ${withArtifact} with an artifact · ${withAnswer} with an answer`;
  const body = columns.length
    ? `<div class="artifact-gallery-grid">${columns.map(columnHtml).join("")}</div>`
    : `<div class="empty"><p>No run of this benchmark has run this task yet.</p></div>`;
  benchmarkSubpage({
    title: runScope ? `This run — ${esc(gallery.runLabel || "side by side")}` : "This task across runs",
    meta,
    controls: scopeControls(gallery),
    stripTitle: "Same task, every model",
    stripBody: `${columns.some((column) => column.sessionId) ? "One column per sample (one per cell for older runs)." : "One column per model cell."} Open captured artifacts in Canvas or read the model's answer.${
      totalColumns > columns.length ? ` Showing the newest ${columns.length} of ${totalColumns}.` : ""
    }`,
    bodyClass: "artifact-gallery",
    body,
  });
}

// Which cells the grid compares. "This run" is what a run's own Compare button
// asks for — only outputs from that run — and "All runs" is the
// suite history. Each chip carries its own column count, so the scope is
// legible before it is pressed and never reads as a silent filter.
function scopeControls(gallery) {
  const runScope = gallery.scope === "run";
  const runColumns = gallery.runTotalColumns || 0;
  const allColumns = gallery.allTotalColumns || 0;
  const chip = (scope, label, count, pressed, enabled) =>
    `<button type="button" data-action="compare-task-artifacts" data-benchmark="${esc(gallery.benchmarkId)}" data-task-id="${esc(gallery.taskId)}" data-run="${esc(gallery.runId || "")}" data-scope="${scope}" aria-pressed="${pressed}"${enabled ? "" : " disabled"}>${label}${count ? ` · ${count}` : ""}</button>`;
  return `<div class="gallery-scope" role="group" aria-label="Comparison scope">${chip(
    "run",
    "This run",
    runColumns,
    runScope,
    Boolean(gallery.runId) && runColumns > 1,
  )}${chip("all", "All runs", allColumns, !runScope, allColumns > 0)}</div>`;
}
