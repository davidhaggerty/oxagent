// The HUD's completion settle (F-DEL-6). The goal's `complete` state has
// always been *stated* — green status dot, verification mark, the `Replace…`
// line — but nothing ever performed the moment: zero animations target any
// goal class, while `playGoalCompleteSound()` (the loudest sound in the app)
// lands on a window whose pixels do not move.
//
// The window is owned here rather than borrowed from `run-settled`: that one
// expires by repainting the rail and the transcript, neither of which is this
// panel, so sharing it would leave the class stuck past its window — the
// Expiry lesson applied to a third surface.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { state } from "./_harness.js";
import { progressWindowBody, progressFloatWindow } from "../render/progress-window.js";
import {
  noteGoalSettled,
  goalJustSettled,
  clearGoalSettledForTest,
} from "../state/goal.js";
import { setRenderCallback } from "../state/render-scheduling.js";

const SRC = join(import.meta.dirname, "..");

beforeEach(() => {
  vi.useFakeTimers();
  clearGoalSettledForTest();
  state.selectedSessionId = "s1";
  state.goal = { sessionId: "s1", status: "complete" };
  state.streaming = { sessionId: "s1", todos: [{ title: "Ship", status: "done" }] };
  state.todos = [];
  state.swarm = null;
  state.progressHud = "auto";
  state.floatWindows.progress = { open: true, pinned: false, minimized: false, x: null, y: null, w: 320, h: 380, z: 0 };
});

afterEach(() => {
  clearGoalSettledForTest();
  setRenderCallback(null);
  vi.useRealTimers();
});

describe("the goal panel's completion settle", () => {
  it("rests with no settle at all", () => {
    expect(progressWindowBody("s1")).not.toContain("is-settled");
    expect(goalJustSettled("s1")).toBe(false);
  });

  it("washes the panel whose goal just completed", () => {
    noteGoalSettled("s1");
    const html = progressWindowBody("s1");
    expect(html).toContain('class="progress-goal-panel is-settled"');
    expect(goalJustSettled("s1")).toBe(true);
  });

  it("never marks another thread's panel", () => {
    noteGoalSettled("s1");
    expect(goalJustSettled("s2")).toBe(false);
    expect(progressWindowBody("s2")).not.toContain("is-settled");
  });

  it("expires on its own and repaints exactly once", () => {
    let renders = 0;
    setRenderCallback(() => { renders += 1; });
    noteGoalSettled("s1");
    expect(renders).toBe(0);
    vi.advanceTimersByTime(2000);
    expect(goalJustSettled("s1")).toBe(false);
    expect(progressWindowBody("s1")).not.toContain("is-settled");
    expect(renders).toBe(1);
  });

  it("re-arms rather than stacking timers", () => {
    noteGoalSettled("s1");
    vi.advanceTimersByTime(600);
    expect(goalJustSettled("s1")).toBe(true);
    vi.advanceTimersByTime(600);
    expect(goalJustSettled("s1")).toBe(false);
  });

  it("ignores a settle with no session", () => {
    let renders = 0;
    setRenderCallback(() => { renders += 1; });
    noteGoalSettled(null);
    vi.advanceTimersByTime(2000);
    expect(renders).toBe(0);
  });

  // Method note: the SSE wiring (`case "completed"` → noteGoalSettled) is
  // source-pinned rather than driven through the subscription harness — the
  // pin guards the ordering too, which matters: marked BEFORE requestRender,
  // so the frame that shows the completion already wears the wash.
  it("is marked by the completed event, before the render", () => {
    const src = readFileSync(join(SRC, "state/goal.js"), "utf8");
    const note = src.indexOf("noteGoalSettled(sessionId)");
    const render = src.indexOf("requestRender();", src.indexOf('case "completed"'));
    expect(note).toBeGreaterThan(-1);
    expect(render).toBeGreaterThan(note);
  });

  it("shares the one wash rather than minting a second", () => {
    const css = readFileSync(join(SRC, "styles.css"), "utf8");
    expect(css).toMatch(/\.progress-goal-panel\.is-settled \{ animation: thread-settle/);
    expect(css).toContain("@keyframes thread-settle");
    // Both ambient gates are app-wide, so neither surface needs its own.
    expect(css).toContain('[data-animations="off"] *');
    expect(css).toContain("prefers-reduced-motion");
  });
});

// The minimized capsule — card, whose baseline was verified before
// any code: floatWindowChrome skips `body()` entirely when minimized
// (`minimized ? "" : body()`), so a HUD folded to a capsule has NO
// `.progress-goal-panel` at the instant the arpeggio plays. The panel's settle
// had no surface for that state. The capsule is the only thing on screen.
describe("the settle when the HUD is folded to a capsule", () => {
  const minimize = () => {
    state.floatWindows.progress = {
      open: true, pinned: false, minimized: true, x: null, y: null, w: 320, h: 380, z: 0,
    };
  };

  it("the body really is skipped when minimized — the baseline fact", () => {
    minimize();
    const html = progressFloatWindow();
    expect(html).toContain("float-window--minimized");
    // The panel's own marker must be absent: if it were here, the shipped
    // settle would already cover this state and the card would be wrong.
    expect(html).not.toContain("progress-goal-panel");
    expect(html).not.toContain("float-window-body");
  });

  it("the capsule carries the settle while folded", () => {
    minimize();
    expect(progressFloatWindow()).not.toContain("float-window-capsule is-settled");
    noteGoalSettled("s1");
    expect(progressFloatWindow()).toContain('class="float-window-capsule is-settled"');
  });

  it("unfolding returns it to resting — the class is tied to the window, not stuck", () => {
    minimize();
    noteGoalSettled("s1");
    state.floatWindows.progress.minimized = false;
    expect(progressFloatWindow()).not.toContain("float-window-capsule is-settled");
  });

  it("the capsule gets a ring, not a fill — a solid pill must not blank mid-wash", () => {
    const css = readFileSync(join(import.meta.dirname, "../styles.css"), "utf8");
    expect(css).toMatch(/\.float-window-capsule\.is-settled \{ animation: capsule-settle/);
    // `thread-settle` ends at background: transparent, which on the colored
    // capsule would wipe its fill before snapping the real color back.
    const keyframe = /@keyframes capsule-settle \{[^}]*\}/s.exec(css);
    expect(keyframe, "capsule-settle must exist").not.toBeNull();
    expect(keyframe[0]).toContain("box-shadow");
    expect(keyframe[0]).not.toContain("background");
  });
});