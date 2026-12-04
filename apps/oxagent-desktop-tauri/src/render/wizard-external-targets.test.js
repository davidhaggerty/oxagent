// The run wizard's external-target section: `pier:<name>` targets render as
// toggleable cards beside provider profiles and keep Launch enabled even when
// no provider exists — the external container harness is a first-class target,
// selected through the same toggle + launch path as provider profiles.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal } from "../test/_harness.js";
import "../actions.js";
import { runWizardModal, closeModal } from "../render.js";

beforeEach(() => {
  if (modal.open) closeModal();
  state.providerConfig = { connections: [], providers: [] };
  state.runWizardBenchmarkId = null;
  state.runWizardAgents = [];
  state.benchmarkResults = {
    benchmarks: [{ benchmark_id: "deep-swe", name: "DeepSWE", tasks: [] }],
  };
  state.benchmarkTargets = [];
});

describe("Run wizard external targets", () => {
  it("renders pier target cards and enables launch once one is selected", () => {
    state.benchmarkTargets = [
      {
        id: "pier:oxagent",
        model: "deepseek/deepseek-v4.1-flash",
        provider_type: "external",
        base_url: "",
        role: "pier",
      },
    ];
    runWizardModal("deep-swe");
    // Nothing selected yet: the launch button waits, like the provider flow.
    expect(document.querySelector('[data-action="wizard-launch"]').disabled).toBe(true);

    // The same toggle handler providers use selects the external target and
    // re-renders the wizard.
    document.querySelector('[data-agent="pier:oxagent"]').click();
    expect(state.runWizardAgents).toContain("pier:oxagent");
    const card = document.querySelector('[data-agent="pier:oxagent"]');
    expect(card.className).toContain("selected");
    expect(document.querySelector('[data-action="wizard-launch"]').disabled).toBe(false);
    expect(document.body.textContent).toContain("External harness targets");
    expect(document.body.textContent).toContain("deepseek/deepseek-v4.1-flash");

    // Pier targets get the run-level reasoning picker; picking an effort
    // mirrors into wizard state and rides the launch body.
    const reasoning = document.querySelector('[data-input="wizard-reasoning"]');
    expect(reasoning).not.toBeNull();
    const efforts = [...reasoning.options].map((option) => option.value);
    expect(efforts).toEqual(["", "off", "minimal", "low", "medium", "high", "max"]);
    reasoning.value = "high";
    reasoning.dispatchEvent(new Event("input", { bubbles: true }));
    expect(state.runWizardReasoning).toBe("high");
  });

  it("omits the section with no external targets and launch stays disabled", () => {
    runWizardModal("deep-swe");
    expect(document.body.textContent).not.toContain("External harness targets");
    expect(document.querySelector('[data-action="wizard-launch"]').disabled).toBe(true);
    // No pier targets → no reasoning picker (it would be dead wiring).
    expect(document.querySelector('[data-input="wizard-reasoning"]')).toBeNull();
  });
});
