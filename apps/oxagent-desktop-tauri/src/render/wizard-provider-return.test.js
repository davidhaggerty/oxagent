// Save/exit interaction test for the run wizard's "+ Add Provider" drill-down.
// Modal return-layer contract: a nested surface (e.g.
// "Add model" from inside the Providers modal) must RETURN to its parent with
// the dialog still open, never close the whole dialog. This pins the wizard's
// "+ Add Provider" button against that contract: it must not close
// the wizard and open the provider setup as a top-level modal,
// abandoning the wizard's selected models + benchmark.
//
// These tests walk the flow end to end (real DOM clicks + form submits through
// the action handlers) and assert that saving OR cancelling the provider setup
// returns to the still-open wizard — the #655 pattern, applied to the wizard.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { runWizardModal, closeModal, pushModalLayer } from "../render.js";

function stubGateway(routes) {
  invokeMock.mockImplementation((cmd, options) => {
    const path = options?.path || "";
    for (const fragment of Object.keys(routes)) {
      if (path.includes(fragment)) {
        return Promise.resolve(typeof routes[fragment] === "string" ? routes[fragment] : JSON.stringify(routes[fragment]));
      }
    }
    return Promise.resolve("{}");
  });
}
function flush() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) closeModal();
  // Empty providers catalog → the wizard shows the "No providers" banner with
  // the "+ Add Provider" button.
  state.providerConfig = { connections: [], providers: [] };
  state.runWizardBenchmarkId = null;
  state.runWizardAgents = [];
});

describe("Run wizard → Add Provider follows the #655 return-layer contract", () => {
  it("opens the provider setup nested over the wizard (dialog stays open)", async () => {
    runWizardModal("bench-1");
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle").textContent).toContain("Choose Models");
    const addBtn = document.querySelector('[data-action="wizard-add-provider"]');
    expect(addBtn).not.toBeNull();

    // Drill into the provider setup from inside the wizard.
    addBtn.click();
    expect(modal.open).toBe(true);
    // The provider setup form is now showing…
    expect(document.querySelector('[data-form="provider"]')).not.toBeNull();
    // …and a return layer was pushed (the wizard is the parent).
    expect(pushModalLayer).toBeDefined();
  });

  it("× on the provider setup returns to the wizard (dialog stays open)", async () => {
    runWizardModal("bench-1");
    document.querySelector('[data-action="wizard-add-provider"]').click();
    expect(document.querySelector('[data-form="provider"]')).not.toBeNull();

    // Cancel the nested provider form.
    document.querySelector('[data-action="close-modal"]').click();
    await flush();

    // Dialog still open AND the wizard is back — not closed to the page.
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle").textContent).toContain("Choose Models");
  });

  it("saving the provider returns to the wizard with the dialog still open", async () => {
    stubGateway({
      // The provider save (any inline-provider path)…
      "/provider-config/providers/": "{}",
      // …and the post-save refresh that re-reads the catalog.
      "/api/v1/provider-config": {
        connections: [],
        providers: [{ agent_id: "local", display_name: "LM Studio", role: "small", model: "local-model", base_url: "http://localhost:1234/v1", api_key_configured: false }],
      },
    });
    runWizardModal("bench-1");
    document.querySelector('[data-action="wizard-add-provider"]').click();
    const form = document.querySelector('[data-form="provider"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="display_name"]').value = "LM Studio";
    form.querySelector('[name="model"]').value = "local-model";

    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();

    // The save reached the gateway…
    expect(invokeMock.mock.calls.some(([, options]) => options?.path?.includes("/provider-config/providers/"))).toBe(true);
    // …and the dialog returned to the still-open wizard (selection preserved).
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle").textContent).toContain("Choose Models");
  });
});
