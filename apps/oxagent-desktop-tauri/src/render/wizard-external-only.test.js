// An external-only benchmark (`fixture_kind = "external"` on every task) runs
// only inside the container harness, so its run wizard offers ONLY external
// targets: the provider grid is not rendered at all (a cell on a non-pier target
// fails loudly instead of measuring anything), the sampling fields are gone
// (Pier owns them — a run-level override never reaches inside its container),
// and the empty state names the target editor rather than a config file.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal } from "../test/_harness.js";
import "../actions.js";
import { runWizardModal, closeModal } from "../render.js";

const PIER_TARGET = {
  id: "pier:oxagent",
  model: "deepseek/deepseek-v4.1-flash",
  provider_type: "external",
  base_url: "",
  role: "pier",
};

beforeEach(() => {
  if (modal.open) closeModal();
  state.providerConfig = {
    connections: [],
    providers: [{ agent_id: "local", display_name: "Local", model: "test-model", provider_type: "local" }],
  };
  state.fleet = { agents: [{ agent_id: "local", model: "test-model", healthy: true, is_default: true }] };
  state.runWizardBenchmarkId = null;
  state.runWizardAgents = [];
  state.pierTargets = null;
  state.benchmarkTargets = [];
  state.benchmarkResults = {
    benchmarks: [
      {
        benchmark_id: "deep-swe",
        name: "DeepSWE",
        tasks: [
          { task_id: "t1", fixture_kind: "external" },
          { task_id: "t2", fixture_kind: "external" },
        ],
      },
      {
        benchmark_id: "oxmark-14",
        name: "OxMark 14",
        tasks: [{ task_id: "t1", fixture_kind: "inline" }],
      },
    ],
  };
});

describe("Run wizard — external-only benchmarks", () => {
  it("hides the provider grid and the harness-owned sampling fields", () => {
    state.benchmarkTargets = [PIER_TARGET];
    runWizardModal("deep-swe");

    // No in-process profile is offered: it could not run a single task here.
    expect(document.querySelector('[data-agent="local"]')).toBeNull();
    expect(document.body.textContent).not.toContain("Select models to evaluate");

    // The external card is the whole target surface, and it launches.
    const card = document.querySelector('[data-agent="pier:oxagent"]');
    expect(card).not.toBeNull();
    card.click();
    expect(document.querySelector('[data-action="wizard-launch"]').disabled).toBe(false);

    // Temperature / max turns are the harness's: absent, with one sentence
    // saying where they live instead of two inputs that would do nothing.
    expect(document.querySelector('[data-input="wizard-temperature"]')).toBeNull();
    expect(document.querySelector('[data-input="wizard-max-turns"]')).toBeNull();
    expect(document.body.textContent).toContain("belong to the harness");
    // Samples still apply — maj@k runs the same target k times.
    expect(document.querySelector('[data-input="wizard-samples"]')).not.toBeNull();
    // And the run-level reasoning picker, which a pier target does honor.
    expect(document.querySelector('[data-input="wizard-reasoning"]')).not.toBeNull();
  });

  it("sends the operator to the target editor when the host has none", () => {
    state.providerConfig = { connections: [], providers: [] };
    state.fleet = { agents: [] };
    runWizardModal("deep-swe");

    expect(document.body.textContent).toContain("No external target is configured on this host");
    // The provider banner would be the wrong advice — an added model cannot run
    // these tasks — so the empty state carries the editor entry point instead.
    expect(document.querySelector('[data-action="wizard-add-provider"]')).toBeNull();
    expect(document.querySelector('[data-action="new-pier-target"]')).not.toBeNull();
    expect(document.querySelector('[data-action="wizard-launch"]').disabled).toBe(true);
  });

  it("names the harness switch when the section is off on this host", () => {
    state.pierTargets = { harness: { enabled: false, configured: false }, targets: [] };
    runWizardModal("deep-swe");
    // A target can be added; nothing runs until the section is armed. Saying so
    // is the difference between a dead button and a next step.
    expect(document.body.textContent).toContain("Pier harness is off");
    expect(document.querySelector('[data-action="new-pier-target"]')).not.toBeNull();
  });

  it("keeps the provider grid for an in-process benchmark", () => {
    state.benchmarkTargets = [PIER_TARGET];
    runWizardModal("oxmark-14");
    expect(document.querySelector('[data-agent="local"]')).not.toBeNull();
    expect(document.querySelector('[data-input="wizard-temperature"]')).not.toBeNull();
    // A mixed benchmark still shows its external section beside the grid.
    expect(document.body.textContent).toContain("External harness targets");
  });
});
