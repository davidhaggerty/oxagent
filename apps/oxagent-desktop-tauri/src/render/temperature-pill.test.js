// Tests for the composer temperature pill (render/session-settings.js):
//   - hidden without a session (the planModeToggle contract),
//   - reflects default vs overridden from the hydrated mirror,
//   - the slider's change PATCHes the value, and Reset PATCHes null,
//   - the Session Settings modal's temperature row keeps the pill's mirror
//     in sync.
// The pill is the quick surface over `oxagent.temperature`; the modal row is
// the deep one — both must write the same key and agree on the mirror.

import { describe, it, expect, beforeEach } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { temperaturePill } from "./session-settings.js";
import { clicks } from "../actions/shell.js";

beforeEach(() => {
  invokeMock.mockReset();
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.temperatureOverrides = {};
  state.sessionSettings = {};
  state.toasts = [];
});

function mockPatchResponse(temperature) {
  invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", temperature, previous: null }));
}

describe("temperaturePill render", () => {
  it("returns empty when no session is selected", () => {
    state.selectedSessionId = null;
    expect(temperaturePill(null)).toBe("");
    expect(temperaturePill(undefined)).toBe("");
  });

  it("renders the effective value and default source when no override is set", () => {
    state.temperatureOverrides["s1"] = { value: null, default: 0 };
    const html = temperaturePill("s1");
    expect(html).toContain(">Temp 0<");
    expect(html).toContain("ctx-source is-default");
    expect(html).toContain("default: 0");
    // Nothing to reset when not overridden.
    expect(html).not.toContain("reset-temperature-pill");
  });

  it("marks an overridden session and offers Reset", () => {
    state.temperatureOverrides["s1"] = { value: 0.7, default: 0 };
    const html = temperaturePill("s1");
    expect(html).toContain("Temp 0.7");
    expect(html).toContain("ctx-source is-override");
    expect(html).toContain("overridden");
    expect(html).toContain('data-action="reset-temperature-pill"');
    expect(html).toContain('value="0.7"');
  });

  it("falls back to 0 when the mirror has no entry yet", () => {
    const html = temperaturePill("s1");
    expect(html).toContain(">Temp 0<");
  });

  it("carries the details-open key so morphdom preserves the popover across re-renders", () => {
    const html = temperaturePill("s1");
    expect(html).toContain('data-details-key="temp-pill"');
  });
});

describe("temperaturePill actions", () => {
  it("set-temperature-pill PATCHes the slider value optimistically and mirrors the response", async () => {
    state.temperatureOverrides["s1"] = { value: null, default: 0 };
    mockPatchResponse(0.7);
    await clicks["set-temperature-pill"]({ target: { value: "0.7" } });
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(call[1].method).toBe("PATCH");
    expect(call[1].path).toContain("/api/v1/sessions/s1/temperature");
    expect(JSON.parse(call[1].body)).toEqual({ temperature: 0.7 });
    expect(state.temperatureOverrides["s1"]).toEqual({ value: 0.7, default: 0 });
  });

  it("reverts the optimistic mirror and toasts when the PATCH fails", async () => {
    state.temperatureOverrides["s1"] = { value: null, default: 0 };
    invokeMock.mockRejectedValue(new Error("gateway down"));
    await clicks["set-temperature-pill"]({ target: { value: "1.5" } });
    expect(state.temperatureOverrides["s1"].value).toBeNull();
    expect(state.toasts.some((t) => t.message.includes("Couldn't save temperature"))).toBe(true);
  });

  it("ignores out-of-range slider values without a request", async () => {
    await clicks["set-temperature-pill"]({ target: { value: "9" } });
    expect(invokeMock.mock.calls.length).toBe(0);
  });

  it("reset-temperature-pill PATCHes null (clear the override)", async () => {
    state.temperatureOverrides["s1"] = { value: 1.2, default: 0 };
    mockPatchResponse(null);
    await clicks["reset-temperature-pill"]({ target: {} });
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(JSON.parse(call[1].body)).toEqual({ temperature: null });
    expect(state.temperatureOverrides["s1"].value).toBeNull();
  });
});

describe("pill ↔ Session Settings modal sync", () => {
  it("a modal temperature write updates the pill's mirror", async () => {
    state.temperatureOverrides["s1"] = { value: null, default: 0 };
    state.sessionSettings = { temperature: { value: null, default: 0 } };
    mockPatchResponse(0.3);
    await clicks["set-session-setting"]({ target: { dataset: { field: "temperature", input: "number" }, value: "0.3" } });
    expect(state.temperatureOverrides["s1"]).toEqual({ value: 0.3, default: 0 });
  });
});
