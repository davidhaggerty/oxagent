// Tests for the hanging goal pill (render/goal-overlay.js): pure render
// against fixture state. The pill is the launcher for the Progress HUD — the
// goal's own panel (objective, status line, budget, verification, the operator
// actions) and the checklist live there (render/progress-window.js, covered by
// progress-window.test.js), so this suite pins the pill only.
//
// What we verify:
//   - a goal renders the hanging pill (target glyph + short title + status
//     dot + done/total)
//   - the pill is a launcher: it carries the shared `goal-overlay-toggle`
//     action and points at the HUD window (aria-controls)
//   - `aria-expanded` tracks the HUD window's own open state — the one open
//     state the header chip and the composer pill read too
//   - the pill title falls back to the first ~28 chars of the objective
//   - each status renders its dot variant
//   - the pill renders no card and no checklist (the dedup this change is)
//   - a null goal renders nothing (session scoping lives with the caller)
//   - the parked-goal composer offer

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { goalOverlay, parkedGoalHint } from "./goal-overlay.js";

function setWindowOpen(open) {
  state.floatWindows.progress = { open, pinned: false, minimized: false, x: null, y: null, w: 320, h: 380, z: 0 };
}

beforeEach(() => {
  setWindowOpen(false);
});

function goal(overrides = {}) {
  return {
    sessionId: "s1",
    objective: "impl docs/runtime-contracts.md § Goal mode",
    title: null,
    status: "active",
    token_budget: 50_000,
    tokens_used: 12_400,
    iteration: 3,
    latest_verification: null,
    ...overrides,
  };
}

const todos = [
  { title: "config.js: unit + building defs", status: "done" },
  { title: "entities.js: unit meshes", status: "in_progress" },
  { title: "combat.js: splash damage", status: "pending" },
];

describe("goal pill", () => {
  it("renders the pill with the short title, status dot, and progress", () => {
    const html = goalOverlay("s1", goal(), todos);
    expect(html).toContain("goal-overlay__pill");
    expect(html).toContain("goal-status-dot--active");
    expect(html).toContain("1/3");
    // The pill title truncates past ~28 chars — the full objective renders in
    // the Progress HUD's goal panel.
    expect(html).toContain("goal-overlay__title");
    expect(html).not.toContain("impl docs/runtime-contracts.md § Goal mode");
  });

  it("is a launcher for the Progress HUD, not a disclosure", () => {
    const html = goalOverlay("s1", goal(), todos);
    expect(html).toContain('data-action="goal-overlay-toggle"');
    expect(html).toContain('aria-controls="floatWindow-progress"');
    // No card, no checklist duplicate — the HUD is the only one.
    expect(html).not.toContain("goal-overlay__card");
    expect(html).not.toContain("plan-list__item");
    expect(html).not.toContain("goal-overlay__actions");
    expect(html).not.toContain("goal-overlay__chevron");
  });

  it("aria-expanded tracks the HUD window's open state", () => {
    expect(goalOverlay("s1", goal(), todos)).toContain('aria-expanded="false"');
    setWindowOpen(true);
    expect(goalOverlay("s1", goal(), todos)).toContain('aria-expanded="true"');
  });

  it("names the window in its tooltip", () => {
    const html = goalOverlay("s1", goal(), todos);
    expect(html).toContain("Open the progress window");
    expect(html).toContain("window 3");
  });

  it("truncates the pill title from the objective at ~28 chars", () => {
    const html = goalOverlay("s1", goal({ objective: "a very long objective that keeps going far past the cap" }), []);
    expect(html).toContain("a very long objective that…");
  });

  it("prefers the operator-set title", () => {
    const html = goalOverlay("s1", goal({ title: "goal mode" }), []);
    expect(html).toContain("goal mode");
  });

  it.each([
    ["active"],
    ["paused"],
    ["budget_limited"],
    ["complete"],
  ])("renders the %s dot", (status) => {
    const html = goalOverlay("s1", goal({ status }), []);
    expect(html).toContain(`goal-status-dot--${status}`);
  });

  it("renders nothing without a goal", () => {
    expect(goalOverlay("s1", null, todos)).toBe("");
  });
});

describe("parked-goal composer offer", () => {
  it("offers Resume for a paused goal, with the park detail", () => {
    const html = parkedGoalHint("s1", {
      status: "paused",
      paused_reason: "operator_stop",
      paused_detail: "operator pressed Stop",
    });
    expect(html).toContain("This goal is paused");
    expect(html).toContain("operator pressed Stop");
    expect(html).toContain('data-action="goal-resume"');
  });

  it("offers the verb that can work, not a Resume that cannot", () => {
    const spent = parkedGoalHint("s1", {
      status: "budget_limited",
      token_budget: 50_000,
      tokens_used: 60_000,
    });
    expect(spent).toContain('data-action="goal-budget"');
    expect(spent).not.toContain('data-action="goal-resume"');

    const outage = parkedGoalHint("s1", {
      status: "paused",
      paused_reason: "verifier_unavailable",
    });
    expect(outage).toContain('data-action="goal-verify"');
  });

  it("stays silent for an active, complete, or absent goal", () => {
    expect(parkedGoalHint("s1", { status: "active" })).toBe("");
    expect(parkedGoalHint("s1", { status: "complete" })).toBe("");
    expect(parkedGoalHint("s1", null)).toBe("");
  });
});
