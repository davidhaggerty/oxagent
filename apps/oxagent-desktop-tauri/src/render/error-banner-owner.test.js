// The global error banner needs an owner rule.
//
// `state.error` is the app-wide "Something went wrong" alert. Two families
// write to it for failures that ALREADY have their own surface: a failed
// swarm run and a failed Auto (router) run. Both set `state.error` in their
// terminal finalizer, and both render a summary card carrying the same text
// plus a one-click Retry (`swarmBanner()` / `routerBanner()` → `summaryCard`).
//
// So one failed swarm painted two surfaces — the same shape as the client-side
// Error card vs the run banner that collapsed. The global banner is the
// junior owner here: it says less and offers less.
//
// The one thing it must NOT lose: the swarm/router banner only renders in the
// CHAT tab, so on the Bench tab the global alert is the only thing carrying
// the failure. The rule is therefore about ownership ON SCREEN, not about
// deleting an error path — see the two tab cases below.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderErrorBanner } from "./_internal.js";

const SWARM_ERROR = "child wave 1 failed: provider refused";
const ROUTER_ERROR = "Auto run failed: router unavailable";

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.centerTab = "chat";
  state.error = null;
  state.lastFailedOp = null;
  state.swarm = null;
  state.router = null;
});

describe("global error banner ownership", () => {
  it("yields to the swarm summary card, which owns the failure in the chat tab", () => {
    state.swarm = { sessionId: "s1", status: "failed", error: SWARM_ERROR };
    state.error = SWARM_ERROR;
    expect(renderErrorBanner()).toBe("");
  });

  it("yields to the Auto summary card the same way", () => {
    state.router = { sessionId: "s1", status: "failed", error: ROUTER_ERROR };
    state.error = ROUTER_ERROR;
    expect(renderErrorBanner()).toBe("");
  });

  it("STILL reports it on a tab where the owning card is not on screen", () => {
    // The swarm/router banner is chat-tab chrome. Elsewhere the global alert is
    // the only surface carrying the failure, so it must keep speaking.
    state.swarm = { sessionId: "s1", status: "failed", error: SWARM_ERROR };
    state.error = SWARM_ERROR;
    state.centerTab = "benchmarks";
    const html = renderErrorBanner();
    expect(html).toContain("Something went wrong");
    expect(html).toContain(SWARM_ERROR);
  });

  it("does not silence the banner while the run is still live", () => {
    // A running swarm has no summary card yet — the banner would be the only
    // thing saying anything went wrong.
    state.swarm = { sessionId: "s1", status: "running", error: null };
    state.error = "something broke";
    expect(renderErrorBanner()).not.toBe("");
  });

  it("leaves an unrelated error alone", () => {
    state.error = "Couldn't save settings.";
    expect(renderErrorBanner()).toContain("Couldn't save settings.");
  });

  it("does not silence another thread's summary card", () => {
    // A swarm that failed on a BACKGROUND thread must not mute this thread's
    // unrelated error.
    state.swarm = { sessionId: "other-thread", status: "failed", error: SWARM_ERROR };
    state.error = "Couldn't load feedback.";
    expect(renderErrorBanner()).toContain("Couldn't load feedback.");
  });
});