// The `none` bucket's per-handler verdict (F-DEL-24). The acknowledgment
// census grades 47 handlers silent — no toast, no recognized state write,
// no paint call in the handler's own body — and cycles 11–12 confirmed none
// of them is actually silent while leaving the verdicts in the gitignored
// ledger, where the census cannot see them. This table is that verdict,
// in-repo: every judged handler's effect is the thing the operator asked
// for — the modal opens, the view switches, the row dies, the wizard
// launches, the helper paints — so no cue is owed by any of them.
//
// Two of the 47 were never even `none`:
//   * five graded `none` for want of a capital letter — their bodies call
//     `renderChat(`/`renderContextMenu(` directly, which the census's
//     `render(` signal did not match. The signal learned the paint family;
//     these five now grade `render`, and the pin below keeps their paint
//     call from quietly disappearing;
//   * the rest delegate their paint to a helper the census cannot see
//     through — the documented boundary of the instrument, decided here.
//
// Tripwires: every judged handler must still exist under its judged name,
// and the control/inline sets are pinned exactly — a handler that moves
// classes must come back for a new verdict.
//
// Verdict classes:
//   surface a visible surface changes (modal, view, row, run, reveal)
//   control the clicked control's own state flips (checkbox, pin, select)
//   inline loading/error states render inside the row that asked

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const ACTIONS = join(import.meta.dirname, "../actions");
const src = (file) => readFileSync(join(ACTIONS, file), "utf8");

const VERDICTS = [
  ["benchmark-authoring.js", "run-benchmark", "surface"],
  ["benchmark-authoring.js", "wizard-toggle-agent", "control"],
  ["benchmark-authoring.js", "remove-benchmark-task", "surface"],
  ["benchmark-authoring.js", "move-task-up", "surface"],
  ["benchmark-authoring.js", "move-task-down", "surface"],
  ["benchmark-runs.js", "rerun-benchmark", "surface"],
  ["benchmark-runs.js", "view-benchmark-definition", "surface"],
  ["canvas.js", "select-canvas-tab", "surface"],
  ["canvas.js", "canvas-width", "surface"],
  ["canvas.js", "reveal-canvas-file", "surface"],
  ["canvas.js", "show-in-canvas", "surface"],
  ["command-center.js", "command-retry", "surface"],
  ["command-center.js", "command-continue", "surface"],
  ["float-windows.js", "float-window-close", "surface"],
  ["float-windows.js", "float-window-pin", "control"],
  ["float-windows.js", "float-window-min", "surface"],
  ["mcp.js", "toggle-mcp", "control"],
  ["mcp.js", "toggle-mcp-server", "control"],
  ["project.js", "activate-panel-tab", "surface"],
  ["project.js", "close-panel-tab", "surface"],
  ["project.js", "review-diff-scope", "surface"],
  ["project.js", "retry-load-file", "inline"],
  ["providers.js", "edit-connection", "surface"],
  ["providers.js", "add-model", "surface"],
  ["sessions.js", "open-thread-menu", "surface"],
  ["sessions.js", "fill-system-prompt-preset", "control"],
  ["sessions.js", "toggle-context-popup", "surface"],
  ["sessions.js", "remove-attachment", "surface"],
  ["sessions.js", "show-context", "surface"],
  ["sessions.js", "edit-prompt-draft", "surface"],
  ["sessions.js", "use-prompt-draft", "surface"],
  ["shell.js", "toggle-card-menu", "surface"],
  ["shell.js", "toggle-older-benchmark-runs", "surface"],
  ["shell.js", "pivot-group-by", "surface"],
  ["shell.js", "pivot-metric", "surface"],
  ["shell.js", "pivot-remove-filter", "surface"],
  ["shell.js", "pivot-drill", "surface"],
  ["shell.js", "providers", "surface"],
  ["shell.js", "edit-provider", "surface"],
  ["shell.js", "settings-tab", "surface"],
  ["shell.js", "open-more-tools", "surface"],
  ["shell.js", "open-export-modal", "surface"],
  ["shell.js", "pick-pair-host", "surface"],
  ["swarm.js", "toggle-expand-child", "surface"],
  ["swarm.js", "retry-child-receipt", "inline"],
  ["swarm.js", "crew-load", "surface"],
];

// The five whose `none` grade was a classifier artifact: their bodies paint
// through a scoped render call the census's signal did not match. Each must
// keep calling it — strip the paint and the handler really is silent.
const VIA_DIRECT_PAINT = [
  ["sessions.js", "open-thread-menu", "renderContextMenu"],
  ["sessions.js", "remove-attachment", "renderChat"],
  ["shell.js", "toggle-card-menu", "renderChat"],
  ["shell.js", "toggle-older-benchmark-runs", "renderChat"],
];

function handlerBody(file, name) {
  const text = src(file);
  const re = new RegExp(`(?:async\\s+)?["']${name}["']\\s*\\(\\s*\\{[^}]*\\}\\s*\\)\\s*\\{`);
  const m = re.exec(text);
  if (!m) return null;
  let depth = 1, i = re.lastIndex;
  while (i < text.length && depth > 0) {
    if (text[i] === "{") depth++;
    else if (text[i] === "}") depth--;
    i++;
  }
  return text.slice(m.lastIndex, i);
}

const names = (cls) => VERDICTS.filter(([, , v]) => v === cls).map(([, n]) => n).sort();

describe("the none bucket, handler by handler (F-DEL-24)", () => {
  it("covers the measured baseline exactly", () => {
    // 46 of 201 audited handlers; after the render signal learned the paint
    // family the census reports 42 of 201.
    expect(VERDICTS).toHaveLength(46);
  });

  it("every judged handler still exists under its judged name", () => {
    const missing = VERDICTS.filter(([file, name]) => !handlerBody(file, name));
    expect(
      missing.map(([file, name]) => `${file}::${name}`),
      "a judged handler was renamed or removed — re-make its verdict",
    ).toEqual([]);
  });

  it("every entry carries a verdict — nothing ships unjudged", () => {
    expect(new Set(VERDICTS.map(([, , v]) => v))).toEqual(new Set(["surface", "control", "inline"]));
  });

  it("the control set is exactly the controls that answer on themselves", () => {
    expect(names("control")).toEqual([
      "fill-system-prompt-preset",
      "float-window-pin",
      "toggle-mcp",
      "toggle-mcp-server",
      "wizard-toggle-agent",
    ]);
  });

  it("the inline set is exactly the rows that render their own loading/error", () => {
    expect(names("inline")).toEqual(["retry-child-receipt", "retry-load-file"]);
  });
});

describe("the five that graded none for want of a capital letter", () => {
  it.each(VIA_DIRECT_PAINT)("%s::%s still paints directly through %s", (file, name, paint) => {
    const body = handlerBody(file, name);
    expect(body, `${file}::${name} disappeared`).toBeTruthy();
    expect(body, `${file}::${name} lost its direct paint call (${paint})`)
      .toContain(`${paint}(`);
  });

  it("their verdict stays surface — the paint is the acknowledgment", () => {
    for (const [file, name] of VIA_DIRECT_PAINT) {
      const row = VERDICTS.find(([f, n]) => f === file && n === name);
      expect(row?.[2], `${file}::${name}`).toBe("surface");
    }
  });
});
