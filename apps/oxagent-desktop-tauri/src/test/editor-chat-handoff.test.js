// The authoring editor's chat handoff replaced the in-modal AI draft: the
// description typed beside the form opens a benchmark-mode thread carrying
// that text, and nothing on the form saves. The handoff renders in create
// mode only — an existing suite refines in chat from the definition surface.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { modal, invokeMock, state } from "../test/_harness.js";
import "../actions.js"; // delegated click/submit listeners
import { resetBenchmarkEditorDirty } from "../actions.js";
import { benchmarkModal, closeModal } from "../render.js";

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

const form = () => document.querySelector('[data-form="benchmark"]');
const gatewayCalls = () =>
  invokeMock.mock.calls
    .filter(([cmd]) => cmd === "gateway_request")
    .map(([, options]) => options || {});

beforeEach(() => {
  invokeMock.mockReset();
  state.drafts = {};
  state.selectedSessionId = null;
  state.benchmarkAuthoring = { tool_catalog: [], scoring_rule_presets: [] };
  localStorage.removeItem("oxagent.drafts");
  if (modal.open) closeModal();
  resetBenchmarkEditorDirty();
});

describe("the editor's chat handoff markup", () => {
  it("renders the description box and button in create mode", () => {
    benchmarkModal();
    expect(form().querySelector('[name="draft-description"]')).not.toBeNull();
    expect(form().querySelector('[data-action="describe-benchmark-in-chat"]')).not.toBeNull();
  });

  it("omits the handoff in edit mode (a stored suite refines from its definition)", () => {
    benchmarkModal({
      mode: "edit",
      definition: { benchmark_id: "b1", name: "Stored", tasks: [] },
    });
    expect(form().querySelector('[name="draft-description"]')).toBeNull();
    expect(form().querySelector('[data-action="describe-benchmark-in-chat"]')).toBeNull();
  });
});

describe("describe-benchmark-in-chat", () => {
  it("warns and opens no thread when the description is empty", async () => {
    stubBenchmarkGateway();
    benchmarkModal();
    form().querySelector('[data-action="describe-benchmark-in-chat"]').click();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(modal.open).toBe(true);
    expect(gatewayCalls().some((call) => call.path === "/api/v1/sessions" && call.method === "POST")).toBe(false);
  });

  it("closes the modal and opens a benchmark-mode thread carrying the description", async () => {
    stubBenchmarkGateway();
    benchmarkModal();
    form().querySelector('[name="draft-description"]').value = "A Python coding suite.";
    form().querySelector('[data-action="describe-benchmark-in-chat"]').click();

    await vi.waitFor(() => expect(state.selectedSessionId).toBe("s-bench"));
    expect(modal.open).toBe(false);
    expect(state.drafts["s-bench"]).toBe("A Python coding suite.");
    expect(JSON.parse(localStorage.getItem("oxagent.drafts"))["s-bench"]).toBe("A Python coding suite.");

    const calls = gatewayCalls();
    const systemPrompt = calls.find((call) => call.path === "/api/v1/sessions/s-bench/system-prompt" && call.method === "PATCH");
    expect(systemPrompt).toBeTruthy();
    expect(JSON.parse(systemPrompt.body)).toEqual({ system_prompt: BENCHMARK_PROMPT });
    const domainTools = calls.find((call) => call.path === "/api/v1/sessions/s-bench/domain-tools" && call.method === "PATCH");
    expect(domainTools).toBeTruthy();
    expect(JSON.parse(domainTools.body)).toEqual({ domain_tools: AVAILABLE_TOOLS });
  });

  it("keeps the form and opens no thread when the discard prompt is declined", async () => {
    stubBenchmarkGateway();
    benchmarkModal();
    form().querySelector('[name="draft-description"]').value = "A Python coding suite.";
    form().querySelector('[name="name"]').value = "Typed work";
    form().querySelector('[name="name"]').dispatchEvent(new Event("input", { bubbles: true }));
    const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(false);
    form().querySelector('[data-action="describe-benchmark-in-chat"]').click();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(confirmSpy).toHaveBeenCalled();
    expect(modal.open).toBe(true);
    expect(gatewayCalls().some((call) => call.path === "/api/v1/sessions" && call.method === "POST")).toBe(false);
    confirmSpy.mockRestore();
  });
});
