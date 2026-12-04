// Tests for the gateway health watch (benches_ watch P0): consecutive health
// check misses flip state.gatewayDown (the "Gateway down" banner), a success
// clears it, and the check goes through the shell proxy (whose
// ensure_available respawns a dead gateway — the poll doubles as self-heal).

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { checkGatewayHealth } from "./gateway-health.js";
import { clicks } from "../actions/shell.js";

beforeEach(() => {
  invokeMock.mockReset();
  state.gatewayDown = false;
  state.baseUrl = "http://127.0.0.1:18789";
  state.token = "t";
  state.toasts = [];
});

describe("gateway health watch", () => {
  it("flips gatewayDown after two consecutive misses and renders the banner state", async () => {
    invokeMock.mockRejectedValue("connection refused");
    await checkGatewayHealth();
    expect(state.gatewayDown).toBe(false, "one miss rides out the blip");
    await checkGatewayHealth();
    expect(state.gatewayDown).toBe(true);
  });

  it("a reachable gateway clears the down state and the miss budget", async () => {
    invokeMock.mockRejectedValueOnce("connection refused").mockRejectedValueOnce("connection refused");
    await checkGatewayHealth();
    await checkGatewayHealth();
    expect(state.gatewayDown).toBe(true);
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ status: "ok" }) });
    await checkGatewayHealth();
    expect(state.gatewayDown).toBe(false);
    // A single later miss must not flip it straight back (budget reset).
    invokeMock.mockRejectedValueOnce("blip");
    await checkGatewayHealth();
    expect(state.gatewayDown).toBe(false);
  });

  it("the health probe hits the open liveness route through the shell proxy", async () => {
    invokeMock.mockResolvedValue({ status: 200, body: "{}" });
    await checkGatewayHealth();
    const call = invokeMock.mock.calls[0];
    expect(call[0]).toBe("gateway_request");
    expect(call[1].path).toBe("/api/v1/health");
    expect(call[1].method).toBe("GET");
  });

  it("restart-gateway forces a proxy round trip, clears the banner on success, and reloads core", async () => {
    state.gatewayDown = true;
    invokeMock.mockResolvedValue({ status: 200, body: "{}" });
    await clicks["restart-gateway"]();
    expect(invokeMock.mock.calls.some((c) => c[1]?.path === "/api/v1/health")).toBe(true);
    expect(state.gatewayDown).toBe(false);
    expect(state.toasts.some((t) => t.type === "good")).toBe(true);
  });

  it("restart-gateway keeps the banner and toasts when the gateway stays unreachable", async () => {
    state.gatewayDown = true;
    invokeMock.mockRejectedValue("connection refused");
    await clicks["restart-gateway"]();
    expect(state.gatewayDown).toBe(true);
    expect(state.toasts.some((t) => t.type === "bad")).toBe(true);
  });
});
