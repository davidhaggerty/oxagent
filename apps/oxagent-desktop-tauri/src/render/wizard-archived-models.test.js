// Archived profiles are retired models: the catalog keeps their rows so
// recorded runs, logs, and artifacts still resolve, but nothing OFFERS them (the
// Providers modal lists them apart, saying so). The run wizard is an offer
// surface — every card it renders is a target the operator can put into a run —
// so a retired slug must not appear there, and the bulk pick must not sweep one
// in either.

import { describe, it, expect, beforeEach } from "vitest";
import { state, invokeMock, modal } from "../test/_harness.js";
import "../actions.js";
import { runWizardModal, closeModal } from "../render.js";

const live = {
  agent_id: "live",
  display_name: "Live Local",
  base_url: "http://127.0.0.1:8091/v1",
  model: "qwen3.6-35b-a3b-mlx-mtp",
  provider_type: "local",
  role: "big",
};
const retired = {
  agent_id: "retired",
  display_name: "Retired Local",
  base_url: "https://retired.example.com/v1",
  model: "qwen3-legacy",
  provider_type: "local",
  role: "big",
  archived: true,
};

function seed(providers) {
  state.fleet = { agents: [] };
  state.providerConfig = { connections: [], providers };
  state.benchmarkResults = {
    benchmarks: [{ benchmark_id: "bench-1", name: "Bench", tasks: [{ task_id: "t1" }] }],
    runs: [],
  };
}

/// Open the wizard once and hand back a re-render, so a test can plant a
/// selection the modal's first-open initialization would otherwise clear.
function openWizard() {
  runWizardModal("bench-1");
  return () => runWizardModal("bench-1");
}

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) closeModal();
  state.runWizardBenchmarkId = null;
  state.runWizardAgents = [];
  state.runWizardTemperature = 0.7;
  state.runWizardMaxTurns = null;
  state.runWizardSamples = 1;
});

describe("run wizard offers only live profiles", () => {
  it("renders no card for an archived profile", () => {
    seed([live, retired]);
    runWizardModal("bench-1");
    const cards = [...document.querySelectorAll("[data-action='wizard-toggle-agent']")];
    expect(cards.map((card) => card.dataset.agent)).toEqual(["live"]);
    // Not merely unbadged — the retired model's name and slug are absent too.
    expect(document.querySelector("#modalContent").textContent).not.toContain("Retired Local");
    expect(document.querySelector("#modalContent").textContent).not.toContain("qwen3-legacy");
  });

  it("drops an endpoint group whose every model is archived", () => {
    // The archived row carries its own base_url, so a naive group-by would leave
    // an empty section heading for an endpoint with nothing left to offer.
    seed([live, retired]);
    runWizardModal("bench-1");
    const labels = [...document.querySelectorAll(".wizard-model-group-label")].map((l) => l.textContent);
    expect(labels).toEqual(["127.0.0.1:8091"]);
  });

  it("Select All Healthy skips an archived profile that still looks ready", () => {
    // The archived row is a local provider, so the readiness compose calls it
    // usable; only the offer filter keeps it out of the bulk pick.
    seed([live, retired]);
    runWizardModal("bench-1");
    document.querySelector('[data-action="wizard-select-all"]').click();
    expect(state.runWizardAgents).toEqual(["live"]);
  });

  it("drops a stale pick for a profile archived while the wizard was open", () => {
    // The card is gone, so the operator cannot deselect it — a pick left behind
    // would launch a model the grid no longer shows.
    seed([live, retired]);
    const repaint = openWizard();
    state.runWizardAgents = ["live", "retired"];
    repaint();
    expect(state.runWizardAgents).toEqual(["live"]);
    expect(document.querySelector(".wizard-summary").textContent).toContain("1 model selected");
  });

  it("keeps an external target pick, which names no catalog profile", () => {
    seed([live, retired]);
    const repaint = openWizard();
    state.runWizardAgents = ["pier:harness"];
    repaint();
    expect(state.runWizardAgents).toEqual(["pier:harness"]);
  });
});
