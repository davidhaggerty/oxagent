// Delegated-action / form-handler allowlist test.
//
// Every `data-action` click handler and `data-form` submit handler registered
// in actions/*.js must have at least one production emission source (a matching
// data-action / data-form attribute emitted by some render module), OR appear
// in the explicit allowlist below with a justification. This guards against the
// silent dead-handler accumulation that motivated the dead-code pass: a handler
// whose trigger markup was removed is still registered and dispatchable, but
// never fires — pure surface area with no test catching it.
//
// Dynamic construction is accounted for: the project explorer builds action
// names from variables, and the context-menu builder in actions.js emits action
// names from card datasets. Those are listed in DYNAMIC_ACTIONS.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const srcRoot = join(here, "..");

// All sources that emit data-action / data-form markup: render + lib + main,
// plus the action modules that build modal markup via simpleModal template
// strings and the context-menu builder in actions.js.
const EMITTING_FILES = [
  "render/_internal.js",
  "render/analytics.js",
  "render/usage.js",
  "render/approved-prefixes.js",
  "render/benchmarks/_shell.js",
  "render/benchmarks/comparison.js",
  "render/benchmarks/definition.js",
  "render/benchmarks/lab-panel.js",
  "render/benchmarks/leaderboard.js",
  "render/benchmarks/scorecard.js",
  "render/benchmarks/storage.js",
  "render/chat.js",
  "render/benchmark-mode.js",
  "render/editor.js",
  "render/feedback.js",
  "render/guidance.js",
  "render/footer.js",
  "render/modals-skills.js",
  "render/messaging.js",
  "render/nav.js",
  "render/canvas.js",
  "render/project.js",
  "render/side-panel.js",
  "render/progress-window.js",
  "render/swarm-window.js",
  "render/goal-overlay.js",
  "render/providers.js",
  "render/router.js",
  "render/skills.js",
  "render/system-prompt.js",
  "render/swarm.js",
  "render/terminal.js",
  "render/wizard.js",
  // The external-target editor (`[benchmark.pier.targets]` as a form): the
  // wizard's "New / edit targets…" surface.
  "render/pier-target.js",
  "render/context.js",
  "render/context-window.js",
  "render/float-window.js",
  "render/session-settings.js",
  "render/composer.js",
  "render/checkpoints.js",
  "render/project-memory.js",
  "render/prompt-drafts.js",
  "render/schedules.js",
  "render/inbox.js",
  "render/command-center.js",
  "render/pair-phone.js",
  // The voice service owns the composer mic's markup (the phase-aware button).
  "voice.js",
  // The shared tool-call row (the live chat row and the swarm child cards)
  // emits the file-target chips that open a path in the Review/Files tab.
  "render/tool-row.js",
  "lib/markdown.js",
  "main.js",
  // Top-level canvas module (the dock-side Canvas panel renderer).
  "canvas.js",
  // Action modules emit modal markup via simpleModal/confirmModal template
  // strings (rename-session, workspace, create-project, rename-benchmark-run).
  "actions/sessions.js",
  "actions/benchmark-runs.js",
  "actions/_internal.js",
  // actions.js owns the context-menu builder (contextMenuItems), which emits
  // action names as { action: "…" } object literals the menu renderer turns
  // into data-action attributes.
  "actions.js",
];

// Collect every static data-action="..." and data-form="..." literal emitted
// across the rendering surface, plus the context-menu { action: "…" } literals
// the builder in actions.js produces. Dynamic constructions (template-interpolated
// action names) are handled by DYNAMIC_ACTIONS.
function emittedLiterals() {
  const actions = new Set();
  const forms = new Set();
  for (const rel of EMITTING_FILES) {
    const src = readFileSync(join(srcRoot, rel), "utf8");
    for (const m of src.matchAll(/data-action="([a-z][a-z0-9-]+)"/g)) actions.add(m[1]);
    for (const m of src.matchAll(/data-form="([a-z][a-z0-9-]+)"/g)) forms.add(m[1]);
    // Context-menu builder: { action: "name", label: … } → data-action="name".
    for (const m of src.matchAll(/action:\s*"([a-z][a-z0-9-]+)"/g)) actions.add(m[1]);
  }
  return { actions, forms };
}

// Action names emitted dynamically (interpolated, not a static literal). Each is
// proven live by tracing its construction site.
const DYNAMIC_ACTIONS = new Set([
  // render/project.js builds explorer entry actions from the `action` variable,
  // which is always "toggle-explorer-dir" (dir) or "select-explorer-file" (file).
  "toggle-explorer-dir",
  "select-explorer-file",
  // render/analytics.js emits the pivot explorer's <select> data-action via the
  // select() helper, which interpolates the action name from the option arrays
  // (PIVOT_DIMENSIONS → "pivot-group-by", PIVOT_METRICS → "pivot-metric",
  // PIVOT_CHART_TYPES → "pivot-chart-type"). The values are static constants in
  // state/analytics.js, so these three names are always emitted exactly.
  "pivot-group-by",
  "pivot-metric",
  "pivot-chart-type",
  // The run-control cancel (POST /oxloop/cancel) is reachable via the composer's
  // Stop button path during an approval pause, not via a dedicated markup
  // emitter. Kept registered so the endpoint stays callable; the approval
  // floater intentionally drops the old "Cancel run" button (Stop covers it).
  "cancel-oxloop",
  // Mid-run steering is keyboard-only now: the composer's old Steer button was
  // dropped for the one action pill (Stop when the box is empty, Send — the
  // interrupt — when it is not), and ⌘Enter is the remaining steer path
  // (actions.js keydown → the same clicks aggregate), plus the queued-row
  // "Steer now" control for an already-queued message. Both names stay
  // registered so the keyboard path resolves.
  "steer-message",
  "steer-active-run",
  // render/chat.js optionButton() interpolates the action name: multi-select
  // question options emit "toggle-question-option", single-select emits
  // "resolve-oxloop" (covered by its own literal). The value is static per
  // branch, so the name is always emitted exactly.
  "toggle-question-option",
  // render/goal-overlay.js actionButton() interpolates the name into
  // data-action=; every call site passes a static literal from the goal
  // card's action set (goal-pause / goal-resume / goal-complete / goal-verify
  // / goal-budget / goal-replace / goal-clear), chosen by status and park
  // reason — so each name is always emitted exactly, and the action-set test
  // in goal-overlay.test.js pins which ones per state.
  "goal-pause",
  "goal-resume",
  "goal-complete",
  "goal-verify",
  "goal-budget",
  "goal-replace",
  "goal-clear",
]);

describe("delegated actions — every handler has a production emission source", () => {
  it("covers every registered click handler", async () => {
    const domainModules = [
      "../actions/shell.js",
      "../actions/sessions.js",
      "../actions/benchmark-runs.js",
      "../actions/benchmark-authoring.js",
      "../actions/providers.js",
      "../actions/skills.js",
      "../actions/swarm.js",
      "../actions/project.js",
      "../actions/command-center.js",
      "../actions/float-windows.js",
      // canvas + router joined the domain-module split after this pin was
      // written but were never added to the import list — their handlers were
      // Unpinned.
      "../actions/canvas.js",
      "../actions/router.js",
      "../actions/composer.js",
    ];
    const registered = new Set();
    for (const mod of domainModules) {
      const { clicks } = await import(mod);
      for (const name of Object.keys(clicks || {})) registered.add(name);
    }
    const { actions } = emittedLiterals();
    const orphans = [...registered].filter((n) => !actions.has(n) && !DYNAMIC_ACTIONS.has(n));
    expect(orphans, `click handlers with no production emission source: ${orphans.join(", ")}`).toEqual([]);
  });

  it("covers every registered form submit handler", async () => {
    const domainModules = [
      "../actions/shell.js",
      "../actions/sessions.js",
      "../actions/benchmark-runs.js",
      "../actions/benchmark-authoring.js",
      "../actions/providers.js",
      "../actions/skills.js",
      "../actions/swarm.js",
      "../actions/project.js",
      "../actions/command-center.js",
      "../actions/float-windows.js",
      "../actions/canvas.js",
      "../actions/router.js",
    ];
    const registered = new Set();
    for (const mod of domainModules) {
      const { submits } = await import(mod);
      for (const name of Object.keys(submits || {})) registered.add(name);
    }
    const { forms } = emittedLiterals();
    const orphans = [...registered].filter((n) => !forms.has(n));
    expect(orphans, `submit handlers with no production emission source: ${orphans.join(", ")}`).toEqual([]);
  });
});
