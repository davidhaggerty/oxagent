// Chat-first benchmark authoring: New Benchmark opens a fresh thread already
// in benchmark-engineer mode (system prompt preset + domain tools armed)
// with the create prefill; Build by hand opens the editor modal; Refine in
// chat names the stored suite in a benchmark-mode thread.

import { beforeEach, describe, expect, it, vi } from "vitest";
import { invokeMock, modal, state } from "../test/_harness.js";
import { closeModal } from "../render.js";
import { resetBenchmarkEditorDirty } from "../actions.js";
import { clicks } from "./benchmark-authoring.js";

const BENCHMARK_PROMPT = "Act as a benchmark engineer for this OxMark eval instance.";
const AVAILABLE_TOOLS = ["benchmark_control", "benchmark_inspect", "benchmark_query"];

function stubBenchmarkGateway() {
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, options) => {
    if (cmd !== "gateway_request") return Promise.resolve(null);
    const path = options?.path || "";
    const method = options?.method || "GET";
    if (path === "/api/v1/sessions" && method === "POST") {
      return Promise.resolve({ status: 200, body: JSON.stringify({ session_id: "s-bench" }) });
    }
    if (path === "/api/v1/sessions" && method === "GET") {
      return Promise.resolve({
        status: 200,
        body: JSON.stringify({ sessions: [{ session_id: "s-bench", title: "Bench" }] }),
      });
    }
    if (path === "/api/v1/system-prompts") {
      return Promise.resolve({
        status: 200,
        body: JSON.stringify({
          prompts: [{ id: "benchmark-engineer", name: "Benchmark Engineer", body: BENCHMARK_PROMPT }],
        }),
      });
    }
    if (path === "/api/v1/sessions/s-bench/domain-tools" && method === "GET") {
      return Promise.resolve({
        status: 200,
        body: JSON.stringify({ domain_tools: [], available: AVAILABLE_TOOLS }),
      });
    }
    return Promise.resolve({ status: 200, body: "{}" });
  });
}

const gatewayCalls = () =>
  invokeMock.mock.calls
    .filter(([cmd]) => cmd === "gateway_request")
    .map(([, options]) => options || {});

beforeEach(() => {
  invokeMock.mockReset();
  state.info = { workspace: "/ws", projects_root: "/projects" };
  state.drafts = {};
  state.selectedSessionId = null;
  state.benchmarkResults = { benchmarks: [], runs: [] };
  state.promptPresets = [];
  state.skills = [];
  state.benchmarkAuthoring = { tool_catalog: [], scoring_rule_presets: [] };
  localStorage.removeItem("oxagent.drafts");
  localStorage.removeItem("oxagent.selectedSession");
  if (modal.open) closeModal();
  resetBenchmarkEditorDirty();
});

describe("new-benchmark — chat-first authoring CTA", () => {
  it("opens a thread in benchmark mode with the create prefill", async () => {
    stubBenchmarkGateway();
    clicks["new-benchmark"]();
    await vi.waitFor(() => expect(state.selectedSessionId).toBe("s-bench"));
    await vi.waitFor(() =>
      expect(
        gatewayCalls().some(
          (call) => call.path === "/api/v1/sessions/s-bench/system-prompt" && call.method === "PATCH",
        ),
      ).toBe(true),
    );

    expect(modal.open).toBe(false);
    expect(state.drafts["s-bench"]).toBe("Create a benchmark suite: ");
    expect(JSON.parse(localStorage.getItem("oxagent.drafts"))["s-bench"]).toBe("Create a benchmark suite: ");

    const calls = gatewayCalls();
    const systemPrompt = calls.find(
      (call) => call.path === "/api/v1/sessions/s-bench/system-prompt" && call.method === "PATCH",
    );
    expect(JSON.parse(systemPrompt.body)).toEqual({ system_prompt: BENCHMARK_PROMPT });
    const domainTools = calls.find(
      (call) => call.path === "/api/v1/sessions/s-bench/domain-tools" && call.method === "PATCH",
    );
    expect(JSON.parse(domainTools.body)).toEqual({ domain_tools: AVAILABLE_TOOLS });
  });

  it("names what didn't arm when the preset is missing instead of stranding the thread", async () => {
    stubBenchmarkGateway();
    invokeMock.mockImplementation((cmd, options) => {
      if (cmd !== "gateway_request") return Promise.resolve(null);
      const path = options?.path || "";
      const method = options?.method || "GET";
      if (path === "/api/v1/sessions" && method === "POST") {
        return Promise.resolve({ status: 200, body: JSON.stringify({ session_id: "s-bench" }) });
      }
      if (path === "/api/v1/sessions" && method === "GET") {
        return Promise.resolve({
          status: 200,
          body: JSON.stringify({ sessions: [{ session_id: "s-bench", title: "Bench" }] }),
        });
      }
      if (path === "/api/v1/system-prompts") {
        return Promise.resolve({ status: 200, body: JSON.stringify({ prompts: [] }) });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    clicks["new-benchmark"]();
    await vi.waitFor(() => expect(state.selectedSessionId).toBe("s-bench"));
    // The thread still opened; only the prompt/domain PATCHes were skipped.
    const calls = gatewayCalls();
    expect(calls.some((call) => call.path === "/api/v1/sessions/s-bench/system-prompt")).toBe(false);
    expect(calls.some((call) => call.path === "/api/v1/sessions/s-bench/domain-tools" && call.method === "PATCH")).toBe(false);
  });
});

describe("new-benchmark-form — the editor stays one click away", () => {
  it("opens the authoring modal and creates no thread", () => {
    stubBenchmarkGateway();
    clicks["new-benchmark-form"]();
    expect(modal.open).toBe(true);
    expect(document.querySelector('[data-form="benchmark"]')).not.toBeNull();
    expect(gatewayCalls().some((call) => call.path === "/api/v1/sessions" && call.method === "POST")).toBe(false);
  });
});

describe("refine-benchmark-in-chat", () => {
  const buttonFor = (benchmarkId) => {
    const button = document.createElement("button");
    button.dataset.benchmark = benchmarkId;
    return button;
  };

  it("names an unlocked suite by name and id, ending where the change goes", async () => {
    stubBenchmarkGateway();
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "b-live", name: "Live Suite", tasks: [{ task_id: "t1" }] }],
      runs: [],
    };
    clicks["refine-benchmark-in-chat"]({ target: buttonFor("b-live") });
    await vi.waitFor(() => expect(state.selectedSessionId).toBe("s-bench"));
    expect(state.drafts["s-bench"]).toContain("Live Suite");
    expect(state.drafts["s-bench"]).toContain("b-live");
    expect(state.drafts["s-bench"]).toMatch(/:\s$/);
    expect(gatewayCalls().some((call) => call.path === "/api/v1/sessions/s-bench/system-prompt")).toBe(true);
  });

  it("tells the agent a locked suite saves under a new id", async () => {
    stubBenchmarkGateway();
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "b-locked", name: "Locked Suite", tasks: [{ task_id: "t1" }] }],
      runs: [{ run_id: "r1", benchmark_id: "b-locked" }],
    };
    clicks["refine-benchmark-in-chat"]({ target: buttonFor("b-locked") });
    await vi.waitFor(() => expect(state.selectedSessionId).toBe("s-bench"));
    expect(state.drafts["s-bench"]).toContain("Locked Suite");
    expect(state.drafts["s-bench"]).toContain("b-locked");
    expect(state.drafts["s-bench"]).toMatch(/new id/i);
  });

  it("does nothing for an unknown definition", async () => {
    stubBenchmarkGateway();
    state.benchmarkResults = { benchmarks: [], runs: [] };
    clicks["refine-benchmark-in-chat"]({ target: buttonFor("gone") });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(state.selectedSessionId).toBeNull();
    expect(gatewayCalls().some((call) => call.path === "/api/v1/sessions" && call.method === "POST")).toBe(false);
  });
});

it("restores the prompt when tool admission fails", async () => {
  stubBenchmarkGateway();
  const gateway = invokeMock.getMockImplementation();
  invokeMock.mockImplementation((cmd, options) => {
    if (options?.path?.endsWith("/domain-tools") && options.method === "PATCH") {
      return Promise.resolve({ status: 500, body: "tools failed" });
    }
    return gateway(cmd, options);
  });
  const { armBenchmarkMode } = await import("../api.js");
  await expect(armBenchmarkMode("s-bench")).rejects.toThrow();
  const patches = gatewayCalls().filter(call => call.method === "PATCH" && call.path.endsWith("/system-prompt"));
  expect(patches).toHaveLength(2);
  expect(JSON.parse(patches[1].body)).toEqual({ system_prompt: null });
});
