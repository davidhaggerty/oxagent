// Save/exit interaction test for the benchmark authoring editor.
// The #655 pattern: every exit path of a save modal must route to the right
// side effect and close the dialog correctly. The editor has three outcomes
// (Cancel / Save Draft / Save & Run) but had no UI-interaction test guarding
// them — a regression (Cancel failing to close, or Save & Run not launching)
// would ship silently. These tests walk the exits end to end (real DOM clicks +
// form submits through the action handlers).

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { benchmarkModal, closeModal } from "../render.js";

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
});

describe("Benchmark editor — exit paths route correctly", () => {
  it("Cancel closes the dialog without saving", async () => {
    benchmarkModal();
    expect(modal.open).toBe(true);
    document.querySelector('[data-action="close-modal"]').click();
    await flush();
    expect(modal.open).toBe(false);
    expect(invokeMock.mock.calls.some(([, options]) => options?.path?.includes("/api/v1/benchmarks"))).toBe(false);
  });

  it("Save Draft creates the suite and closes the dialog", async () => {
    stubGateway({ "/api/v1/benchmarks": JSON.stringify({ benchmark: { benchmark_id: "my-suite" } }) });
    benchmarkModal();
    const form = document.querySelector('[data-form="benchmark"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="name"]').value = "My Suite";
    form.querySelector('[name="id"]').value = "my-suite";
    form.querySelector('[name="description"]').value = "desc";
    // The default editor ships one blank task; createBenchmark bails (toasts) when
    // every task is prompt-less, so give it a prompt.
    form.querySelector('[name="task-prompt"]').value = "Do the thing";

    // A bare submit event carries no submitter → the default (Save Draft) path.
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();

    expect(invokeMock.mock.calls.some(([, options]) => options?.path === "/api/v1/benchmarks" && options?.method === "POST")).toBe(true);
    expect(modal.open).toBe(false);
  });

  it("Save & Run launches a run and closes the dialog", async () => {
    stubGateway({
      "/api/v1/benchmarks": JSON.stringify({ benchmark: { benchmark_id: "my-suite" } }),
      "/api/v1/benchmarks/my-suite/runs": "{}",
    });
    benchmarkModal();
    const form = document.querySelector('[data-form="benchmark"]');
    form.querySelector('[name="name"]').value = "My Suite";
    form.querySelector('[name="id"]').value = "my-suite";
    form.querySelector('[name="task-prompt"]').value = "Do the thing";
    const runButton = form.querySelector('button[value="run"]');
    expect(runButton).not.toBeNull();
    // requestSubmit carries the run button as event.submitter → the Save & Run
    // branch (runImmediately).
    form.requestSubmit(runButton);
    await flush();
    await flush();

    expect(invokeMock.mock.calls.some(([, options]) => options?.path === "/api/v1/benchmarks" && options?.method === "POST")).toBe(true);
    expect(invokeMock.mock.calls.some(([, options]) => options?.path?.includes("/runs") && options?.method === "POST")).toBe(true);
    expect(modal.open).toBe(false);
  });
});
