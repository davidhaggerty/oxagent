// A restart-interrupted run is a stop the app caused itself.
//
// The desktop shell replaces any gateway it did not start, so relaunching,
// updating, or rebuilding the app stops whatever run that gateway was driving.
// At startup `recover_interrupted_agent_runs` marks those runs `interrupted`
// with the diagnostic "Run interrupted by shutdown" — which is precisely the
// string `interruptedByRestart` keys on. The code already KNOWS the cause (it
// dates the restart in the hover detail), yet the banner still painted a
// warn-toned surface demanding a "Resume" decision for a stop the operator
// never caused and cannot act on.
//
// A zombie-reap interruption is the opposite case: the gateway stayed up, the
// driving task died, work was genuinely lost mid-flight — Resume stays.
//
// The metric is "decision-demanding surfaces per relaunch-with-live-runs
// journey": the restart case must contribute a quiet notice, not a demand.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { runStatusBanner } from "./chat.js";

beforeEach(() => {
  state.lastRun = null;
  state.streaming = null;
  state.selectedSessionId = "s1";
  state.swarm = null;
  state.router = null;
  localStorage.removeItem("oxagent.dismissedRuns");
});

const RESTART_ERROR = "Run interrupted by shutdown";
const ZOMBIE_ERROR = "Run interrupted: the driving task died without finalizing (zombie sweep)";

// The decision the banner asks the operator to make: re-sending the run.
function demandsDecision(html) {
  return /data-action="retry-stream"|data-action="continue-stream"/.test(html);
}

describe("restart-interrupted runs do not demand a decision", () => {
  it("offers no Resume/Retry for a stop the app caused itself", () => {
    state.lastRun = {
      run_id: "run-restart",
      status: "interrupted",
      error: RESTART_ERROR,
      finished_at: "2026-10-03T14:00:00Z",
    };
    const html = runStatusBanner();
    expect(html).not.toBe("");
    expect(demandsDecision(html)).toBe(false);
    expect(html).not.toContain("Resume to pick up where it left off");
  });

  it("says what happened and who caused it, in the visible copy", () => {
    state.lastRun = {
      run_id: "run-restart",
      status: "interrupted",
      error: RESTART_ERROR,
      finished_at: "2026-10-03T14:00:00Z",
    };
    const html = runStatusBanner();
    // The cause is not a hover-only detail any more: a stop the app caused
    // must read as a note, not as an error the operator has to investigate.
    expect(html).toContain("gateway restarted");
    expect(html).toContain("run-banner--notice");
    // Neutral, not the warn tone an error earns.
    expect(html).not.toContain("run-banner--interrupted");
  });

  it("still lets the operator retire the notice", () => {
    state.lastRun = { run_id: "run-restart", status: "interrupted", error: RESTART_ERROR };
    const html = runStatusBanner();
    expect(html).toContain('data-action="dismiss-run-banner"');
    expect(html).toContain('data-run-id="run-restart"');
  });

  it("keeps Resume for a genuine zombie-reap interruption", () => {
    // The gateway stayed up and the driving task died — work was really lost
    // mid-flight, so the operator still owns a decision here.
    state.lastRun = {
      run_id: "run-zombie",
      status: "interrupted",
      error: ZOMBIE_ERROR,
      finished_at: "2026-10-03T14:00:00Z",
    };
    const html = runStatusBanner();
    expect(demandsDecision(html)).toBe(true);
    expect(html).toContain("Resume");
    expect(html).toContain("run-banner--interrupted");
    expect(html).not.toContain("run-banner--notice");
  });

  it("leaves every other interrupted shape alone", () => {
    // No diagnostic at all: the banner cannot claim it knows the cause, so it
    // must keep asking.
    state.lastRun = { run_id: "run-x", status: "interrupted", error: null };
    const html = runStatusBanner();
    expect(demandsDecision(html)).toBe(true);
    expect(html).not.toContain("run-banner--notice");
  });
});