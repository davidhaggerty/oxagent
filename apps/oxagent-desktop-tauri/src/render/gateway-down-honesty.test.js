// The "Gateway down" banner has to be honest with itself.
//
// It reads "Streaming and actions are paused; reconnecting automatically" while
// sitting next to a **Restart gateway** button — two claims that contradict
// each other. Either the app has it handled (and the button is noise, pressing
// it asks the shell to replace a gateway it is already replacing) or it does
// not (and "reconnecting automatically" is a promise the app stops keeping the
// moment automatic recovery fails, which by this point it has: the banner only
// appears after the miss budget is spent, and every miss already ran the
// shell's ensure_available respawn).
//
// It also had no exit: no way to say "I know, stop telling me" for a condition
// that resolves itself a moment later. Every other durable surface in the app
// (runs, the error card) is dismissible; this one was not.
//
// Metric: dismissible gateway-down surfaces per outage, and whether the copy
// and the affordance agree.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { gatewayDownBanner } from "./_internal.js";
import { checkGatewayHealth, isGatewayDownDismissed } from "../state/gateway-health.js";

beforeEach(() => {
  state.gatewayDown = false;
  state.baseUrl = "http://127.0.0.1:18789";
  state.token = "t";
});

describe("gateway-down banner honesty", () => {
  it("does not claim automatic reconnection while demanding a restart", () => {
    state.gatewayDown = true;
    const html = gatewayDownBanner();
    expect(html).toContain("Restart gateway");
    // The contradiction: a promise the app keeps AND an ask for the operator
    // to do the same thing manually.
    expect(html).not.toMatch(/reconnect(ing)? automatically/i);
    // It must still say what is happening and that it is still trying.
    expect(html).toMatch(/paused/i);
    expect(html).toMatch(/retry|try again|keeps retrying|still trying/i);
  });

  it("can be retired for the rest of the outage", () => {
    state.gatewayDown = true;
    expect(gatewayDownBanner()).toContain("gateway-down-banner");
    expect(gatewayDownBanner()).toContain('data-action="dismiss-gateway-down"');
  });

  it("stays dismissed across re-renders, and re-arms for the NEXT outage", async () => {
    const { invokeMock } = await import("../test/_harness.js");
    invokeMock.mockReset();
    invokeMock.mockRejectedValue("connection refused");
    await checkGatewayHealth();
    await checkGatewayHealth();
    expect(state.gatewayDown).toBe(true);
    expect(gatewayDownBanner()).not.toBe("");

    const { dismissGatewayDown } = await import("../state/gateway-health.js");
    dismissGatewayDown();
    expect(isGatewayDownDismissed()).toBe(true);
    // Re-renders stay quiet — a dismissal is a promise, not a frame.
    expect(gatewayDownBanner()).toBe("");

    // The gateway comes back, then goes away again: a new outage is new
    // information and must speak up.
    invokeMock.mockResolvedValue({ status: 200, body: "{}" });
    await checkGatewayHealth();
    expect(state.gatewayDown).toBe(false);
    invokeMock.mockRejectedValue("connection refused");
    await checkGatewayHealth();
    await checkGatewayHealth();
    expect(state.gatewayDown).toBe(true);
    expect(gatewayDownBanner()).not.toBe("");
  });

  it("a healthy gateway never renders it, dismissed or not", () => {
    state.gatewayDown = false;
    expect(gatewayDownBanner()).toBe("");
  });
});