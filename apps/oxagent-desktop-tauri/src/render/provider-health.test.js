// Providers modal — per-provider fleet health: the
// footer fleet chip summarizes "2/3 healthy" and opens this modal, so each row
// must say which side of the ratio it is on. Same compose + light vocabulary as
// the wizard grid (shared providerHealthy, shared statusLight).
//
// Own file on purpose: providers.test.js's system-prompt describe wipes
// document.body, which detaches the module-level #modal/#modalContent
// singletons for every later describe in that file — a fresh file gets an
// intact harness skeleton.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal } from "../test/_harness.js";
import { closeModal } from "../render.js";

describe("provider modal — per-provider fleet health", () => {
  beforeEach(() => {
    state.providerConfig = { providers: [
      { agent_id: "deepseek", display_name: "DeepSeek", provider_type: "cloud", base_url: "https://api.deepseek.com/v1" },
      { agent_id: "glm", display_name: "GLM", provider_type: "cloud", base_url: "https://open.bigmodel.cn/api/paas/v4" },
      { agent_id: "local", display_name: "LM Studio", provider_kind: "local", base_url: "http://localhost:1234/v1" },
    ] };
    state.fleet = { agents: [
      { agent_id: "deepseek", healthy: true },
      { agent_id: "glm", healthy: false },
    ] };
    // Skip the prompt-preset fetch; the catalog isn't needed for the list.
    state.promptPresets = [{ id: "x" }];
    if (modal.open) closeModal();
  });

  it("lights each provider Ready/Offline from the fleet health", async () => {
    const { providerModal } = await import("./providers.js");
    providerModal();
    const buttons = [...document.querySelectorAll('[data-action="edit-provider"]')];
    expect(buttons.length).toBe(3);
    const light = (agentId) => buttons
      .find((b) => b.dataset.agent === agentId)
      .querySelector(".status-light");
    const deepseek = light("deepseek");
    const glm = light("glm");
    const local = light("local");
    // The state is a light: readable as a word for hover (title) and for
    // assistive tech (aria-label), never as body text competing with the name.
    expect(deepseek.getAttribute("aria-label")).toBe("Ready");
    expect(deepseek.getAttribute("title")).toBe("Ready");
    expect(deepseek.classList.contains("good")).toBe(true);
    expect(glm.getAttribute("aria-label")).toBe("Offline");
    expect(glm.classList.contains("bad")).toBe(true);
    // Local providers need no reachability probe — Ready, like the wizard grid.
    expect(local.getAttribute("aria-label")).toBe("Ready");
    expect(local.classList.contains("good")).toBe(true);
    expect(buttons[0].textContent).not.toContain("Ready");
  });

  it("traces the footer ratio to the down agent", async () => {
    const { providerModal } = await import("./providers.js");
    providerModal();
    const glm = [...document.querySelectorAll('[data-action="edit-provider"]')]
      .find((b) => b.dataset.agent === "glm");
    expect(glm.querySelector(".status-light").getAttribute("aria-label")).toBe("Offline");
    expect(glm.textContent).toContain("GLM");
    // The fleet chip's "1/3 healthy" maps to exactly this row.
    expect(glm.closest(".provider-model")).toBeTruthy();
  });

  it("keeps the row to one line: name is the flexible, ellipsized cell", async () => {
    const { providerModal } = await import("./providers.js");
    providerModal();
    const row = document.querySelector('.provider-model [data-action="edit-provider"][data-agent="deepseek"]');
    expect(row.classList.contains("provider-model-main")).toBe(true);
    expect(row.querySelector(".provider-model-name").textContent).toBe("DeepSeek");
    // The pick target owns the row; the role mark sits beside it, not inside.
    expect(row.querySelector(".brain-toggle")).toBeNull();
    expect(row.closest(".provider-model").querySelector(".brain-toggle")).toBeTruthy();
  });

  it("carries the swarm role as a sized mark that switches on click", async () => {
    const { state: s } = await import("../test/_harness.js");
    s.providerConfig = { providers: [
      { agent_id: "ds-big", display_name: "DeepSeek", role: "big", base_url: "https://openrouter.ai/api/v1" },
      { agent_id: "ds-small", display_name: "DeepSeek", role: "small", base_url: "https://openrouter.ai/api/v1" },
    ] };
    const { providerModal } = await import("./providers.js");
    providerModal();
    const mark = (id) => document
      .querySelector(`[data-action="edit-provider"][data-agent="${id}"]`)
      .closest(".provider-model")
      .querySelector(".brain-toggle");
    // Two profiles on one model read apart by the mark alone: the planner is
    // the big glyph, the delegated worker the small quiet one. The word is the
    // accessible name, never row text.
    const big = mark("ds-big");
    expect(big.classList.contains("is-big")).toBe(true);
    expect(big.getAttribute("aria-label")).toContain("Big Brain");
    expect(big.dataset.role).toBe("small");
    const small = mark("ds-small");
    expect(small.classList.contains("is-small")).toBe(true);
    expect(small.getAttribute("aria-label")).toContain("Small Brain");
    expect(small.dataset.role).toBe("big");
    expect(document.querySelector(".provider-model").textContent).not.toContain("Big Brain");
  });
});
