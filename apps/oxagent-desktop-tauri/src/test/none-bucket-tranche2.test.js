// The none bucket, tranche 2 (F-DEL-29): the 69 handlers regex
// fix surfaced — zero-arg methods the census never counted. Tranche 1
// (none-bucket-verdict.test.js) judged the original 47; these are the
// handlers that grade `none` after the instrument learned to see them.
//
// Same verdict shape as tranche 1, confirmed body by body via the census's
// `none-bodies` mode: every one delegates to a helper whose effect is the
// thing the operator asked for — the modal opens, the view switches, the
// tree/diff/refresh visibly reloads, the run restarts. Two narrower
// classes: five selection/mode controls that flip on the control itself,
// and one row-local retry whose loading/error state renders in the row
// that asked. No cue is owed by any of them.
//
// Tripwires: every judged handler must still exist under its judged name
// (a rename fails until the verdict is re-made), and the control/inline
// sets are pinned exactly — a class change forces a re-verdict.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const ACTIONS = join(import.meta.dirname, "../actions");
const src = (file) => readFileSync(join(ACTIONS, file), "utf8");

const VERDICTS = [
  ["benchmark-authoring.js", "create-example", "surface"],
  ["benchmark-authoring.js", "wizard-select-all", "control"],
  ["benchmark-authoring.js", "wizard-select-none", "control"],
  ["benchmark-authoring.js", "new-benchmark", "surface"],
  ["benchmark-authoring.js", "add-benchmark-task", "surface"],
  ["benchmark-runs.js", "open-storage", "surface"],
  ["benchmark-runs.js", "compare-runs", "surface"],
  ["benchmark-runs.js", "back-to-lab", "surface"],
  ["benchmark-runs.js", "back-to-chat", "surface"],
  ["canvas.js", "reload-canvas", "surface"],
  ["canvas.js", "return-panel-to-dock", "surface"],
  ["canvas.js", "canvas-screenshot", "surface"],
  ["command-center.js", "command-refresh", "surface"],
  ["float-windows.js", "toggle-progress-window", "surface"],
  ["mcp.js", "show-mcp", "surface"],
  ["mcp.js", "refresh-mcp", "surface"],
  ["project.js", "refresh-project-tree", "surface"],
  ["project.js", "close-side-panel", "surface"],
  ["project.js", "toggle-side-panel", "surface"],
  ["project.js", "refresh-project-diff", "surface"],
  ["project.js", "float-panel", "surface"],
  ["project.js", "return-panel-to-dock", "surface"],
  ["project.js", "retry-load-diff", "inline"],
  ["project.js", "close-artifact-review", "surface"],
  ["providers.js", "wizard-add-provider", "surface"],
  ["providers.js", "reset-system-prompt-selection", "control"],
  ["providers.js", "preview-prompt", "surface"],
  ["providers.js", "new-connection", "surface"],
  ["providers.js", "discover-connection-models", "surface"],
  ["router.js", "retry-router", "surface"],
  ["router.js", "router-history", "surface"],
  ["sessions.js", "create-project", "surface"],
  ["sessions.js", "attach-files", "surface"],
  ["sessions.js", "context-refresh", "surface"],
  ["sessions.js", "prompt-draft-new", "surface"],
  ["sessions.js", "toggle-prompt-draft-grouping", "surface"],
  ["sessions.js", "goal-overlay-toggle", "surface"],
  ["sessions.js", "stop-stream", "surface"],
  ["sessions.js", "cancel-active-run", "surface"],
  ["sessions.js", "retry-stream", "surface"],
  ["sessions.js", "continue-stream", "surface"],
  ["sessions.js", "project-mode-existing", "control"],
  ["sessions.js", "project-mode-new", "control"],
  ["sessions.js", "project-pick-folder", "surface"],
  ["sessions.js", "project-pick-parent", "surface"],
  ["shell.js", "retry-failed", "surface"],
  ["shell.js", "pivot-add-filter", "surface"],
  ["shell.js", "pivot-clear-filters", "surface"],
  ["shell.js", "transcript-expand-all", "surface"],
  ["shell.js", "transcript-collapse-all", "surface"],
  ["shell.js", "recheck-connection", "surface"],
  ["shell.js", "show-shortcuts", "surface"],
  ["shell.js", "new-provider", "surface"],
  ["shell.js", "swarm-settings", "surface"],
  ["shell.js", "check-for-updates", "surface"],
  ["shell.js", "pair-phone", "surface"],
  ["shell.js", "start-broadcast", "surface"],
  ["shell.js", "stop-broadcast", "surface"],
  ["shell.js", "pair-another", "surface"],
  ["shell.js", "rotate-pairing-token", "surface"],
  ["shell.js", "clear-terminal", "surface"],
  ["shell.js", "rebuild-gateway", "surface"],
  ["shell.js", "close-modal", "surface"],
  ["shell.js", "discover-models", "surface"],
  ["skills.js", "show-skills", "surface"],
  ["skills.js", "new-skill", "surface"],
  ["skills.js", "import-skills", "surface"],
  ["swarm.js", "retry-swarm", "surface"],
  ["swarm.js", "toggle-swarm-activity", "surface"],
];

function handlerBody(file, name) {
  const text = src(file);
  const re = new RegExp(`(?:async\\s+)?["']${name}["']\\s*\\(\\s*(?:\\{[^}]*\\})?\\s*\\)\\s*\\{`);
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

describe("the none bucket, tranche 2 (F-DEL-29)", () => {
  it("covers every handler", () => {
    // Census after the zero-arg fix: 111 none. Tranche 1 judged the 42 that
    // still grade none (its table of 47 includes the 5 that moved to render
    // In) — these 69 are the remainder: 42 + 69 = 111.
    expect(VERDICTS).toHaveLength(69);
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
      "project-mode-existing",
      "project-mode-new",
      "reset-system-prompt-selection",
      "wizard-select-all",
      "wizard-select-none",
    ]);
  });

  it("the inline set is exactly the row that renders its own loading/error", () => {
    expect(names("inline")).toEqual(["retry-load-diff"]);
  });

  it("the run-control family restarts visibly — none of them is a bare mutation", () => {
    // stop/cancel/retry/continue all drive a helper whose effect (the stream
    // halting or restarting, the composer swapping back) is the surface the
    // operator was already watching.
    for (const name of ["stop-stream", "cancel-active-run", "retry-stream", "continue-stream", "retry-failed"]) {
      const row = VERDICTS.find(([, n]) => n === name);
      expect(row?.[2], name).toBe("surface");
    }
  });
});
