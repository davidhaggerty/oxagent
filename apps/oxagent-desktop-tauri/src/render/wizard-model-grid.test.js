// The wizard model grid groups cards by the endpoint each profile runs
// on, so a provider's models sit under one heading instead of a flat
// wall of cards that each repeat the endpoint. The grouping is the
// surface the operator reads "which provider does this model run on"
// from, so a model that landed on the wrong endpoint is the odd card
// under a heading it does not belong to.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse, invokeMock, modal } from "../test/_harness.js";
import "../actions.js";
import { runWizardModal, closeModal } from "../render.js";

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) closeModal();
  state.runWizardBenchmarkId = null;
  state.runWizardAgents = [];
});

function wizardNode() {
  return parse(document.querySelector("#modalContent").innerHTML);
}

describe("wizard model grid groups by endpoint", () => {
  it("renders one heading per endpoint with its models beneath it", () => {
    state.providerConfig = {
      connections: [
        { id: "or", display_name: "OpenRouter", base_url: "https://openrouter.ai/api/v1" },
        { id: "omlx", display_name: "oMLX", base_url: "http://127.0.0.1:8091/v1" },
      ],
      providers: [
        { agent_id: "ds", display_name: "DeepSeek Flash", connection: "or", base_url: "https://openrouter.ai/api/v1", model: "deepseek/deepseek-v4.1-flash", role: "big" },
        { agent_id: "glm", display_name: "GLM 5.3 Flash", connection: "or", base_url: "https://openrouter.ai/api/v1", model: "z-ai/glm-5.3-flash", role: "big" },
        { agent_id: "qwen", display_name: "Qwen 3.6", connection: "omlx", base_url: "http://127.0.0.1:8091/v1", model: "qwen3.6-35b-a3b-mlx-mtp", role: "big" },
      ],
    };
    runWizardModal("bench-1");
    const node = wizardNode();
    expect([...node.querySelectorAll(".wizard-model-group-label")].map((l) => l.textContent)).toEqual(["OpenRouter", "oMLX"]);
    // Each group's cards carry that group's models, in roster order.
    const groups = [...node.querySelectorAll(".wizard-model-group")];
    const orModels = [...groups[0].querySelectorAll(".wizard-model-id")].map((m) => m.getAttribute("title"));
    expect(orModels).toEqual(["deepseek/deepseek-v4.1-flash", "z-ai/glm-5.3-flash"]);
    const omlxModels = [...groups[1].querySelectorAll(".wizard-model-id")].map((m) => m.getAttribute("title"));
    expect(omlxModels).toEqual(["qwen3.6-35b-a3b-mlx-mtp"]);
    // The endpoint is named once per group, not repeated on every card.
    expect(node.querySelectorAll(".wizard-model-type")).toHaveLength(0);
  });

  it("a model bound to a connection missing from the list groups under its resolved host, not the slug", () => {
    // The connection id "omlx" is absent from the (possibly stale) connections
    // list, so the label must fall back to the endpoint the model resolves to —
    // the base_url host — never the internal slug, which every surface
    // upper-cases into a confident-looking provider name.
    state.providerConfig = {
      connections: [],
      providers: [
        { agent_id: "ds", display_name: "DeepSeek Flash", connection: "omlx", base_url: "https://openrouter.ai/api/v1", model: "deepseek/deepseek-v4.1-flash", role: "big" },
      ],
    };
    runWizardModal("bench-1");
    const node = wizardNode();
    const labels = [...node.querySelectorAll(".wizard-model-group-label")].map((l) => l.textContent);
    expect(labels).toEqual(["openrouter.ai"]);
    expect(labels[0]).not.toContain("omlx");
  });

  it("a one-off model with no connection groups under its own host", () => {
    state.providerConfig = {
      connections: [{ id: "omlx", display_name: "oMLX", base_url: "http://127.0.0.1:8091/v1" }],
      providers: [
        { agent_id: "lm", display_name: "LM Studio", base_url: "http://localhost:1234/v1", model: "qwen3-27b", role: "big" },
      ],
    };
    runWizardModal("bench-1");
    const node = wizardNode();
    expect([...node.querySelectorAll(".wizard-model-group-label")].map((l) => l.textContent)).toEqual(["localhost:1234"]);
  });
});
