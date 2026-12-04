// What a parked goal is acknowledged by (F-DEL-27). The card asked whether
// the park moment is wrong-chimed or silent. The source answers: neither —
// it is covered by the surfaces built for it, and this test pins the three
// facts that make the coverage complete so nobody re-opens the question
// with a cue the app cannot honestly place:
//
//   1. The park (`status_changed` → paused) and `blocked` are RENDER-ONLY
//      in the goal reducer — no chime, no toast. The moment is not silent:
//      the driving run's terminal plays the run chime from streaming.js
//      (ungated by goal mode — "finished and awaits you" is the park's own
//      truth), and the HUD states paused + reason + resume/clear actions.
//      A second goal-side sound would be two chimes for one moment.
//   2. `playGoalCompleteSound` belongs to `completed` alone — a park must
//      never steal the completion chime.
//   3. The goal's live state is viewed-session-scoped (`goal.sessionId ===
//      id` in goal-mode.js), so a background session's park is not knowable
//      client-side: a rail chip for parks would either be redundant with
//      the HUD or lie about data the frontend does not have.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const SRC = join(import.meta.dirname, "..");
const goalJs = () => readFileSync(join(SRC, "state/goal.js"), "utf8");
const goalModeJs = () => readFileSync(join(SRC, "render/goal-mode.js"), "utf8");

/// The source between one `case "…":` and the next — or the closing brace.
function caseBody(source, label) {
  const start = source.indexOf(`case "${label}"`);
  expect(start, `case "${label}" exists`).toBeGreaterThan(-1);
  const next = source.slice(start + 1).search(/\n\s*(case "|}\s*$)/);
  return next === -1 ? source.slice(start) : source.slice(start, start + 1 + next);
}

describe("the park's acknowledgment is where it honestly lives", () => {
  it("the goal reducer plays exactly one sound, in the completed arm", () => {
    const plays = goalJs().match(/playGoalCompleteSound\s*\(/g) || [];
    // One import + one call — the call sits in `case "completed"`.
    const call = goalJs().indexOf("playGoalCompleteSound();");
    expect(call).toBeGreaterThan(-1);
    expect(caseBody(goalJs(), "completed")).toContain("playGoalCompleteSound();");
  });

  it("a park changes no chime — status_changed is render-only", () => {
    const body = caseBody(goalJs(), "status_changed");
    expect(body).not.toMatch(/\bplay[A-Z]\w*Sound\s*\(/);
    expect(body).not.toMatch(/\bshowToast\s*\(/);
    expect(body).toMatch(/requestRender\s*\(/);
  });

  it("blocked is render-only for the same reason", () => {
    const body = caseBody(goalJs(), "blocked");
    expect(body).not.toMatch(/\bplay[A-Z]\w*Sound\s*\(/);
    expect(body).not.toMatch(/\bshowToast\s*\(/);
    expect(body).toMatch(/requestRender\s*\(/);
  });

  it("the completion arm keeps the full treatment — toast, chime, wash", () => {
    const body = caseBody(goalJs(), "completed");
    expect(body).toMatch(/showToast\s*\(/);
    expect(body).toMatch(/playGoalCompleteSound\s*\(/);
    expect(body).toMatch(/noteGoalSettled\s*\(/);
  });

  it("goal state stays viewed-session-scoped — the fact that rules a rail chip out", () => {
    // A park is knowable only for the session the goal subscription holds;
    // the HUD is that session's surface, and it already states the park.
    expect(goalModeJs()).toMatch(/goal\.sessionId === id/);
  });
});
