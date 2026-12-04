// The render-only bucket's per-handler verdict (F-DEL-22). The
// acknowledgment census grades 39 handlers `render` — a re-render is their
// only acknowledgment — and this table is the hand-review that decides
// whether that is good enough: for every one of them, the effect that
// re-renders IS the thing the operator asked for (the control flips, the
// panel opens, the banner leaves, the view switches), so the re-render is
// the acknowledgment, not a missing one.
//
// Two tripwires make the verdict detect its own obsolescence:
//   1. every reviewed handler must still exist under its reviewed name —
//      a rename or removal fails here until the verdict is re-made;
//   2. the four handlers whose EFFECT can fail asynchronously must keep
//      their failure acknowledgment (inline error state, a callee toast, or
//      a not-available notice) — dropping it silently moves a graded
//      `render` handler into real silence.
//
// Classification:
//   control the clicked control's own state flips (chevron, star, segment)
//   surface a visible surface changes (panel opens, view switches, row dies)
//   inline loading/error states render inside the row that asked
//   callee the failure acknowledgment lives in the callee it calls

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const ACTIONS = join(import.meta.dirname, "../actions");
const src = (file) => readFileSync(join(ACTIONS, file), "utf8");

const VERDICTS = [
  // benchmark-runs.js
  ["benchmark-runs.js", "scorecard", "surface"],
  ["benchmark-runs.js", "toggle-task-expand", "inline"],
  ["benchmark-runs.js", "retry-receipt", "inline"],
  ["benchmark-runs.js", "add-to-comparison", "control"],
  ["benchmark-runs.js", "remove-from-comparison", "control"],
  // canvas.js
  ["canvas.js", "refresh-canvas-tab", "surface"],
  ["canvas.js", "canvas-navigate", "callee"],
  // composer.js
  ["composer.js", "composer-toggle-favorite", "control"],
  // project.js
  ["project.js", "select-explorer-file", "surface"],
  ["project.js", "toggle-explorer-dir", "control"],
  ["project.js", "open-panel-tab", "surface"],
  ["project.js", "open-workspace-path", "surface"],
  ["project.js", "toggle-diff-view", "control"],
  ["project.js", "toggle-file-view", "control"],
  ["project.js", "review-artifact", "surface"],
  // sessions.js
  ["sessions.js", "load-spool-output", "inline"],
  ["sessions.js", "dismiss-run-banner", "surface"],
  ["sessions.js", "edit-message", "surface"],
     ["sessions.js", "send-message", "surface"],
  // shell.js
  ["shell.js", "set-theme", "surface"],
  ["shell.js", "set-accent", "surface"],
  ["shell.js", "set-density", "surface"],
  ["shell.js", "set-canvas-enabled", "surface"],
  ["shell.js", "set-progress-hud", "surface"],
  ["shell.js", "set-animations", "surface"],
  ["shell.js", "set-mute", "surface"],
  ["shell.js", "set-verbose-tool-rows", "surface"],
  ["shell.js", "toggle-provider-group", "control"],
  ["shell.js", "toggle-sidebar-thread-cap", "control"],
  ["shell.js", "toggle-pinned-project", "control"],
  ["shell.js", "toggle-menu", "surface"],
  ["shell.js", "analytics-tab", "surface"],
  ["shell.js", "usage-trend-window", "control"],
  ["shell.js", "analytics-view", "surface"],
  ["shell.js", "pivot-chart-type", "control"],
  ["shell.js", "usage-heat-variant", "control"],
  // swarm.js
  ["swarm.js", "set-run-view-tab", "surface"],
];

function handlerExists(file, name) {
  const re = new RegExp(`(?:async\\s+)?["']${name}["']\\s*\\(\\s*\\{[^}]*\\}\\s*\\)\\s*\\{`);
  return re.test(src(file));
}

describe("the render-only bucket, handler by handler (F-DEL-22)", () => {
  it("every reviewed handler still exists under its reviewed name", () => {
    const missing = VERDICTS.filter(([file, name]) => !handlerExists(file, name));
    expect(
      missing.map(([file, name]) => `${file}::${name}`),
      "a reviewed handler was renamed or removed — re-make its verdict",
    ).toEqual([]);
  });

  it("the verdict covers the census's render-only count exactly", () => {
    // 37 of 202 audited handlers (the measured baseline, re-made when the
    // explorer left the sidebar nav — its toggle stopped being a handler, and
    // again when the queued-rows list left the composer with its row's
    // dismiss handler).
    // The census's render signal later learned the render* paint family and
    // five `none` handlers moved into this bucket — they are judged in
    // none-bucket-verdict.test.js, which reconciles the two tables.
    expect(VERDICTS).toHaveLength(37);
  });

  it("only the four effect-fallible handlers are pinned to a failure path", () => {
    const callee = VERDICTS.filter(([, , cls]) => cls === "callee");
    expect(callee.map(([, name]) => name)).toEqual(["canvas-navigate"]);
    const inline = VERDICTS.filter(([, , cls]) => cls === "inline").map(([, n]) => n).sort();
    expect(inline).toEqual(["load-spool-output", "retry-receipt", "toggle-task-expand"]);
  });
});

describe("the render-only handlers whose effect can fail keep their answer", () => {
  it("canvas-navigate's callee still toasts a failed navigation", () => {
    const canvas = readFileSync(join(import.meta.dirname, "../state/canvas.js"), "utf8");
    const body = /export async function navigateCanvasTab[\s\S]*?\n}/.exec(canvas)?.[0] || "";
    expect(body).toMatch(/catch\s*\(/);
    expect(body).toMatch(/showToast\(/);
    expect(body).toMatch(/return null/);
  });

  it("the receipt loaders still render an inline error the row can retry", () => {
    const runs = src("benchmark-runs.js");
    // The row's expansion and the comparison cell's way onward share ONE
    // loader, so the inline error state (and the retry beside it) lives
    // there.
    const loader = /function expandTaskRow\([\s\S]{0,2600}?\n\}/.exec(runs)?.[0] || "";
    expect(loader, "the shared row loader lost its inline error state").toMatch(/receiptErrors\[receiptId\]/);
    const retry = /"retry-receipt"\([\s\S]{0,2600}?\n  \}/.exec(runs)?.[0] || "";
    expect(retry, "retry-receipt lost its inline error state").toMatch(/receiptErrors\[receiptId\]/);
  });

  it("load-spool-output still lands failures on the row as a failed status", () => {
    const body = /"load-spool-output"\([\s\S]{0,1200}?\n  \}/.exec(src("sessions.js"))?.[0] || "";
    expect(body).toMatch(/status: "failed"/);
  });

  it("scorecard's off-window fetch still resolves to a visible notice, not silence", () => {
    const api = readFileSync(join(import.meta.dirname, "../api.js"), "utf8");
    const body = /export async function fetchBenchmarkRun[\s\S]*?\n}/.exec(api)?.[0] || "";
    expect(body, "a rejected fetch must not throw into the void").toMatch(/catch\s*\{[\s\S]*return null/);
    const runs = src("benchmark-runs.js");
    expect(/"scorecard"\([\s\S]{0,3000}?\n  \}/.exec(runs)?.[0] || "").toMatch(/fetchBenchmarkRun\(runId\)\.then/);
  });
});

describe("the control-class verdicts answer on the control itself", () => {
  it("the comparison pair flips the button that was clicked", () => {
    // add/remove-from-comparison re-render, and the button's own inComparison
    // state is what changes under the cursor.
    const internal = readFileSync(join(import.meta.dirname, "../render/_internal.js"), "utf8");
    expect(internal).toMatch(/const inComparison = state\.comparisonRunIds\.includes\(runId\)/);
    expect(internal).toMatch(/"remove-from-comparison"|"add-to-comparison"/);
  });
});
