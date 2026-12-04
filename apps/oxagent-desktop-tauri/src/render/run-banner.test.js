// Tests for the run-status banner (render/chat.js): the cold-load recovery
// affordance that surfaces an interrupted / max_iterations / failed run above
// the transcript, with a one-click Resume. Pure render over state.lastRun.
//
// What we verify:
//   - hides when there's no last run
//   - hides when the last run completed/cancelled normally
//   - hides for a run still in flight (queued/running/paused)
//   - hides while a run is live (state.streaming carries its own status)
//   - shows + Resume button when the run was interrupted
//   - shows + Resume button when the run hit max_iterations
//   - shows + Retry button on an llm_error, carrying the provider error
//   - dates an interruption and explains the mechanism behind it
//   - carries Dismiss, and stays dismissed on later loads of the same run
//   - errorMessageForCategory covers the new long-horizon status cases

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { runStatusBanner, runStalledBanner } from "./chat.js";
import { gatewayDownBanner } from "./_internal.js";
import { dismissRun } from "../state/run-dismissals.js";

beforeEach(() => {
  state.lastRun = null;
  state.streaming = null;
  state.selectedSessionId = "s1";
  state.objective = null;
  state.todos = [];
  state.swarm = null;
  state.router = null;
  // Dismissals persist on purpose — that's the store's job. Clear them so one
  // test's acknowledgment can't silence the next test's banner.
  localStorage.removeItem("oxagent.dismissedRuns");
});

describe("runStatusBanner hiding", () => {
  it("renders nothing when there is no last run", () => {
    expect(runStatusBanner()).toBe("");
  });

  it("hides when the last run completed normally", () => {
    state.lastRun = { status: "completed" };
    expect(runStatusBanner()).toBe("");
  });

  it("hides when the last run was cancelled", () => {
    state.lastRun = { status: "cancelled" };
    expect(runStatusBanner()).toBe("");
  });

  it("hides for a run the gateway still reports as running (a live swarm child)", () => {
    // A swarm child's run row is `running`, and `RunKind::SwarmChild` is
    // deliberately outside the supervisor's per-session top-level snapshot —
    // so a LIVE child's cold load arrives with `active_run: null` and the
    // running row in `runs[0]`, and the transcript attaches no stream. Without
    // this guard the banner read that live status as a failure and painted
    // "Something went wrong." with a Retry over a child that was working.
    state.lastRun = { status: "running", run_id: "run-child" };
    expect(runStatusBanner()).toBe("");
  });

  it("hides for queued and paused runs too — none of them failed", () => {
    state.lastRun = { status: "queued", run_id: "run-queued" };
    expect(runStatusBanner()).toBe("");
    state.lastRun = { status: "paused", run_id: "run-paused" };
    expect(runStatusBanner()).toBe("");
  });

  it("hides while a run is live (state.streaming present)", () => {
    state.lastRun = { status: "interrupted" };
    state.streaming = { status: "streaming", sessionId: "s1" };
    // isStreaming() keys off selectedSessionId matching the stream's session.
    state.selectedSessionId = "s1";
    expect(runStatusBanner()).toBe("");
  });

  it("hides while a swarm is running on the session (its own banner wins)", () => {
    state.lastRun = { status: "interrupted" };
    state.swarm = { sessionId: "s1", status: "running" };
    expect(runStatusBanner()).toBe("");
  });

  it("hides while a router run is active on the session", () => {
    state.lastRun = { status: "failed" };
    state.router = { sessionId: "s1", status: "running" };
    expect(runStatusBanner()).toBe("");
  });

  it("shows again once the swarm/router run ends", () => {
    state.lastRun = { status: "interrupted" };
    state.swarm = { sessionId: "s1", status: "completed" };
    expect(runStatusBanner()).toContain("run-banner");
  });

  it("hides while a failed swarm summary card (its own Retry) is showing", () => {
    state.lastRun = { status: "failed" };
    state.swarm = { sessionId: "s1", status: "failed", goal: "g", waves: {} };
    expect(runStatusBanner()).toBe("");
  });

  it("hides while a failed router summary card is showing", () => {
    state.lastRun = { status: "failed" };
    state.router = { sessionId: "s1", status: "failed" };
    expect(runStatusBanner()).toBe("");
  });

  it("shows for a plain failed chat run once no swarm/router record is present", () => {
    state.lastRun = { status: "failed", error: "boom" };
    expect(runStatusBanner()).toContain("run-banner");
  });
});

describe("runStatusBanner surfacing", () => {
  it("shows an interrupted banner for a genuine interruption, with a Resume button", () => {
    // No restart diagnostic, so the banner cannot claim it knows the cause and
    // must still ask. A restart-caused stop is a quiet notice instead — see
    // restart-interrupt-notice.test.js.
    state.lastRun = { status: "interrupted", error: "Run interrupted: the driving task died" };
    const html = runStatusBanner();
    expect(html).toContain("run-banner");
    expect(html).toContain("interrupted");
    expect(html).toContain("data-action=\"retry-stream\"");
    expect(html).toContain("Resume");
  });

  it("dates the restart when the run carries its end timestamp", () => {
    // Without the date the copy read as if it had just happened, on a run the
    // operator may be meeting days later (visual-audit: banner-on-every-open).
    state.lastRun = {
      run_id: "run-1",
      status: "interrupted",
      error: "Run interrupted by shutdown",
      started_at: "2026-09-10T01:56:08Z",
      finished_at: "2026-09-10T01:59:36Z",
    };
    const html = runStatusBanner();
    expect(html).toContain("stopped mid-task");
    expect(html).toContain("gateway restarted at ");
  });

  it("omits the date (keeping the rest of the copy) when no timestamp is present", () => {
    state.lastRun = { status: "interrupted", error: "Run interrupted by shutdown" };
    const html = runStatusBanner();
    expect(html).toContain("the gateway restarted.");
    expect(html).not.toContain("restarted at");
  });

  it("explains the mechanism in the hover title", () => {
    state.lastRun = {
      run_id: "run-1",
      status: "interrupted",
      error: "Run interrupted by shutdown",
      finished_at: "2026-09-10T01:59:36Z",
    };
    expect(runStatusBanner()).toContain("replaces a gateway it did not start");
  });

  it("never blames a restart for the reaper's interruption", () => {
    // The zombie sweep finalizes a run whose driving task died while the
    // gateway stayed up — dating THAT to a restart would name an event that
    // never happened.
    state.lastRun = {
      run_id: "run-z",
      status: "interrupted",
      error: "Run interrupted: the driving task died without finalizing (zombie sweep)",
      finished_at: "2026-09-10T04:05:00Z",
    };
    const html = runStatusBanner();
    expect(html).toContain("finalized at ");
    expect(html).not.toContain("gateway restarted");
  });

  it("carries the run id and a Dismiss that stays dismissed across loads", () => {
    state.lastRun = { run_id: "run-abc", status: "interrupted" };
    const html = runStatusBanner();
    expect(html).toContain('data-run-id="run-abc"');
    expect(html).toContain('data-action="dismiss-run-banner"');
    // The acknowledgment is keyed on the run, so re-deriving the banner (a cold
    // load of this thread) stays quiet — while a NEWER run's non-nominal end
    // still surfaces.
    dismissRun("run-abc");
    expect(runStatusBanner()).toBe("");
    state.lastRun = { run_id: "run-def", status: "interrupted" };
    expect(runStatusBanner()).toContain("run-banner");
  });

  it("offers Dismiss on failed and turn-limit runs too", () => {
    state.lastRun = { run_id: "run-x", status: "max_iterations" };
    expect(runStatusBanner()).toContain('data-action="dismiss-run-banner"');
    state.lastRun = { run_id: "run-y", status: "llm_error", error: "boom" };
    expect(runStatusBanner()).toContain('data-action="dismiss-run-banner"');
  });

  it("keeps a client-side failure (no run id) dismissible in-session", () => {
    // streamError→lastRun carries no run id; Dismiss then has nothing durable
    // to remember, and the markup must not pretend otherwise.
    state.lastRun = { status: "unknown", error: "BodyStreamBuffer was aborted" };
    const html = runStatusBanner();
    expect(html).toContain('data-action="dismiss-run-banner"');
    expect(html).not.toContain('data-run-id="undefined"');
  });

  it("shows a max_iterations banner with a Continue button (not a verbatim retry)", () => {
    // A max_iterations run stopped HALF-DONE with its state
    // persisted — the one-click fix is a continuation prompt, not re-sending
    // the original request (which redoes the work and hits the same budget).
    state.lastRun = { status: "max_iterations" };
    const html = runStatusBanner();
    expect(html).toContain("max_iterations");
    expect(html).toContain("turn limit");
    expect(html).toContain("Continue");
    expect(html).toContain(`data-action="continue-stream"`);
    expect(html).not.toContain(`data-action="retry-stream"`);
  });

  it("shows an llm_error banner with a Retry button and the provider error", () => {
    state.lastRun = { status: "llm_error", error: "rate limited by provider" };
    const html = runStatusBanner();
    expect(html).toContain("run-banner--llm_error");
    expect(html).toContain("rate limited by provider");
    expect(html).toContain("Retry");
  });

  it("offers one-click Providers… on the durable banner for provider-fixable statuses", () => {
    // The inline error card is transient (cleared by the history reload), so
    // the durable banner is where a failed provider run leaves the operator —
    // it carries the same one-click fix path as the card.
    state.lastRun = { status: "llm_error", error: "LLM error: Request failed" };
    const html = runStatusBanner();
    expect(html).toContain('data-action="providers"');
    expect(html).toContain("Providers");
  });

  it("does NOT offer Providers… on the banner for run-level statuses", () => {
    state.lastRun = { status: "interrupted", error: "Run interrupted by shutdown" };
    const html = runStatusBanner();
    expect(html).not.toContain('data-action="providers"');
    state.lastRun = { status: "max_iterations" };
    expect(runStatusBanner()).not.toContain('data-action="providers"');
  });

  it("escapes the run error so it can't inject markup", () => {
    state.lastRun = { status: "failed", error: "<script>alert(1)</script>" };
    const html = runStatusBanner();
    expect(html).not.toContain("<script>");
    expect(html).toContain("&lt;script&gt;");
  });
});

// ─── runStalledBanner + gatewayDownBanner (benches_ watch P0/P1) ──────────

describe("runStalledBanner", () => {
  it("renders nothing when no run is active", () => {
    expect(runStalledBanner()).toBe("");
  });
});

describe("gatewayDownBanner", () => {
  it("renders nothing while the gateway is healthy", () => {
    state.gatewayDown = false;
    expect(gatewayDownBanner()).toBe("");
  });

  it("names the outage and offers the one-click restart when the gateway is down", () => {
    state.gatewayDown = true;
    const html = gatewayDownBanner();
    expect(html).toContain("Gateway is down");
    expect(html).toContain('data-action="restart-gateway"');
    expect(html).toContain("127.0.0.1:18789");
  });
});
