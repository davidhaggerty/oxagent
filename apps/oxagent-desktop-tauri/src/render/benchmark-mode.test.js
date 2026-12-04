// Tests for the benchmark-mode surface: the hint bar above the composer and
// the API contract behind the toggle.
//   - `benchmarkModeHint` renders only while the mode is active. The composer
//     Bench pill is gone (`benchmarkModeToggle` deleted) — the thread ⋯ menu's
//     "Bench Mode" item is the toggle's home, reachable for every row.
//   - `enableBenchmarkMode` PATCHes the seeded preset body verbatim (drift
//     guard: the toggle must pin exactly what `/benchmark-mode` pins) and
//     `disableBenchmarkMode` clears only on string-equality with the preset
//     body — a foreign override is left untouched.
// These lock the benchmark-mode UI + API contract so a refactor can't
// silently drop the toggle's reachability, clobber a custom prompt, or desync
// from the slash command's semantics.

import { describe, it, expect, beforeEach } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { benchmarkModeHint } from "./benchmark-mode.js";
import { planModeToggle, agentsPill } from "./swarm.js";
import { threadMenuItems, flattenMenuItems } from "./_internal.js";
import { setBenchmarkModeMirror, getBenchmarkMode, setPlanModeMirror } from "../state.js";
import { enableBenchmarkMode, disableBenchmarkMode, hydrateBenchmarkMode } from "../api.js";

const PRESET_BODY = "# Benchmark Engineer\n\nYou author, run, and analyze benchmarks.";

function mockGateway(handler) {
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "gateway_request" && typeof opts?.path === "string") {
      const handled = handler(opts.path, opts);
      if (handled !== undefined) return Promise.resolve(handled);
    }
    return Promise.resolve({ status: 200, body: "{}" });
  });
}

function respond(json) {
  return { status: 200, body: JSON.stringify(json) };
}

beforeEach(() => {
  invokeMock.mockReset();
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.benchmarkMode = {};
  state.streaming = null;
});

describe("Bench Mode toggle placement", () => {
  it("no longer exports the composer Bench pill (the toggle lives in the thread menu)", async () => {
    const module = await import("./benchmark-mode.js");
    expect(module.benchmarkModeToggle).toBeUndefined();
    expect(typeof module.benchmarkModeHint).toBe("function");
  });

  it("is a thread-menu item for every row — not a composer pill", () => {
    const items = flattenMenuItems(threadMenuItems("s1"));
    expect(items.some((i) => i.action === "toggle-benchmark-mode" && i.label === "Bench Mode")).toBe(true);
    // Reachable from a non-active row too (the kebab on any thread).
    expect(flattenMenuItems(threadMenuItems("s2")).some((i) => i.action === "toggle-benchmark-mode")).toBe(true);
  });

  it("no longer renders a composer pill — the Plan pill and Agents pill are distinct", () => {
    setBenchmarkModeMirror(true, "s1");
    // Plan is armed-only: render it by arming plan mode (/plan is the idle entry).
    setPlanModeMirror(true, "s1");
    const plan = planModeToggle("s1");
    expect(plan).toContain("toggle-plan-mode");
    expect(plan).not.toContain("toggle-benchmark-mode");
    setPlanModeMirror(false, "s1");
    // The Agents pill owns the delegation control; it never emits the bench
    // action, and the bench hint never emits a composer mode switch.
    state.providerConfig = { providers: [{ agent_id: "planner", role: "big", max_iterations: 15 }] };
    const pill = agentsPill("s1");
    expect(pill).toContain("set-agents-mode");
    expect(pill).not.toContain("toggle-benchmark-mode");
    expect(benchmarkModeHint("s1")).not.toContain("toggle-plan-mode");
  });
});

describe("benchmarkModeHint", () => {
  it("renders a one-line hint while the mode is active", () => {
    setBenchmarkModeMirror(true, "s1");
    const html = benchmarkModeHint("s1");
    expect(html).toContain("benchmark-mode-hint");
    expect(html).toContain("Benchmark mode");
  });

  it("renders nothing when the mode is off", () => {
    expect(benchmarkModeHint("s1")).toBe("");
  });
});

describe("enableBenchmarkMode / disableBenchmarkMode — slash-command parity", () => {
  beforeEach(() => {
    state.promptPresets = [{ id: "benchmark-engineer", body: PRESET_BODY }];
  });

  it("PATCHes the seeded preset body verbatim (drift guard)", async () => {
    const calls = [];
    mockGateway((path, opts) => {
      calls.push({ path, opts });
      if (path.endsWith("/system-prompt")) {
        return respond({ session_id: "s1", system_prompt: null });
      }
      return undefined;
    });
    const body = await enableBenchmarkMode("s1");
    expect(body).toBe(PRESET_BODY);
    const patch = calls.find((c) => c.opts.method === "PATCH");
    expect(patch).toBeTruthy();
    expect(JSON.parse(patch.opts.body)).toEqual({ system_prompt: PRESET_BODY });
  });

  it("errors clearly when the preset is missing from the catalog", async () => {
    state.promptPresets = [];
    await expect(enableBenchmarkMode("s1")).rejects.toThrow(/benchmark-engineer/);
  });

  it("cache-busts a poisoned (empty) catalog before declaring the preset missing", async () => {
    // The stale-gateway shape from the fix brief: a cached EMPTY list is
    // truthy and used to short-circuit the lookup, poisoning every later
    // toggle. The miss path now force-refetches the live catalog and
    // recovers without an app restart.
    state.promptPresets = [];
    let catalogFetches = 0;
    mockGateway((path) => {
      if (path.endsWith("/system-prompts")) {
        catalogFetches += 1;
        return respond({ prompts: [{ id: "benchmark-engineer", body: PRESET_BODY }] });
      }
      if (path.endsWith("/system-prompt")) {
        return respond({ session_id: "s1", system_prompt: null });
      }
      return undefined;
    });
    await expect(enableBenchmarkMode("s1")).resolves.toBe(PRESET_BODY);
    expect(catalogFetches).toBe(1);
  });

  it("names the remediation when the live catalog still lacks the preset", async () => {
    state.promptPresets = [];
    mockGateway((path) => {
      if (path.endsWith("/system-prompts")) {
        return respond({ prompts: [{ id: "other-preset", body: "nope" }] });
      }
      return undefined;
    });
    await expect(enableBenchmarkMode("s1")).rejects.toThrow(/stale/);
  });

  it("clears the override only when it is still the preset body", async () => {
    const calls = [];
    mockGateway((path, opts) => {
      calls.push({ path, opts });
      if (path.endsWith("/system-prompt") && opts.method !== "PATCH") {
        return respond({ session_id: "s1", system_prompt: PRESET_BODY });
      }
      return undefined;
    });
    await expect(disableBenchmarkMode("s1")).resolves.toBe(true);
    const patch = calls.find((c) => c.opts.method === "PATCH");
    expect(JSON.parse(patch.opts.body)).toEqual({ system_prompt: null });
  });

  it("leaves a foreign (custom) override untouched on off", async () => {
    const calls = [];
    mockGateway((path, opts) => {
      calls.push({ path, opts });
      if (path.endsWith("/system-prompt")) {
        return respond({ session_id: "s1", system_prompt: "my custom prompt" });
      }
      return undefined;
    });
    await expect(disableBenchmarkMode("s1")).resolves.toBe(false);
    expect(calls.find((c) => c.opts.method === "PATCH")).toBeUndefined();
  });
});

describe("hydrateBenchmarkMode — equality with the seeded preset", () => {
  it("marks the mode on only when the override equals the preset body", async () => {
    state.promptPresets = [{ id: "benchmark-engineer", body: PRESET_BODY }];
    mockGateway((path) => {
      if (path.endsWith("/system-prompt")) {
        return respond({ session_id: "s1", system_prompt: PRESET_BODY });
      }
      return undefined;
    });
    await hydrateBenchmarkMode("s1");
    expect(getBenchmarkMode("s1")).toBe(true);
  });

  it("marks the mode off for a custom override or none", async () => {
    state.promptPresets = [{ id: "benchmark-engineer", body: PRESET_BODY }];
    for (const override of ["some custom prompt", null]) {
      mockGateway((path) => {
        if (path.endsWith("/system-prompt")) {
          return respond({ session_id: "s1", system_prompt: override });
        }
        return undefined;
      });
      await hydrateBenchmarkMode("s1");
      expect(getBenchmarkMode("s1")).toBe(false);
    }
  });

  it("never throws on a fetch failure (best-effort hydration)", async () => {
    state.promptPresets = null;
    invokeMock.mockImplementation(() => Promise.reject(new Error("gateway down")));
    await expect(hydrateBenchmarkMode("s1")).resolves.toBeUndefined();
  });
});
