// Benchmark-authoring action tests: the editor's add/remove/reorder task flows,
// the unsaved-changes discard guard, the duplicate-mode (locked-definition edit)
// path, and the run-wizard temperature override. These exercise the action
// handlers via real DOM clicks (data-action dispatch). Moved here from the
// former test/ux.test.js.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import { benchmarkModal, runWizardModal, launchBenchmark, closeModal, createBenchmark } from "../render.js";
import { resetBenchmarkEditorDirty } from "../actions.js";

describe("benchmark editor — add/remove task flow", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.benchmarkAuthoring = { tool_catalog: [] };
    state.skills = [];
    if (modal.open) closeModal();
    resetBenchmarkEditorDirty();
    benchmarkModal();
  });

  it("starts with one task and adds a second on + Add Task", () => {
    expect(document.querySelectorAll(".benchmark-task")).toHaveLength(1);
    document.querySelector('[data-action="add-benchmark-task"]').click();
    expect(document.querySelectorAll(".benchmark-task")).toHaveLength(2);
    // The task counter reflects the new count.
    expect(document.querySelector("#benchmarkTaskCount").textContent).toContain("2 tasks");
  });

  it("scrolls the new card into view with motion per the reduced-motion preference", () => {
    // L3 probe: the CSS reduce block kills animations/transitions but
    // a JS scrollIntoView({ behavior: "smooth" }) bypassed it — the one JS
    // driven motion in the app. "auto" under prefers-reduced-motion, else
    // "smooth".
    const spy = vi.spyOn(HTMLElement.prototype, "scrollIntoView").mockImplementation(() => {});
    const originalMatchMedia = window.matchMedia;
    const media = (matches) => ({ matches });
    window.matchMedia = vi.fn(() => media(true));
    document.querySelector('[data-action="add-benchmark-task"]').click();
    expect(spy).toHaveBeenCalledWith(expect.objectContaining({ behavior: "auto" }));
    window.matchMedia = vi.fn(() => media(false));
    document.querySelector('[data-action="add-benchmark-task"]').click();
    expect(spy).toHaveBeenLastCalledWith(expect.objectContaining({ behavior: "smooth" }));
    window.matchMedia = originalMatchMedia;
    spy.mockRestore();
  });

  it("renumbers tasks after removing one", () => {
    document.querySelector('[data-action="add-benchmark-task"]').click();
    document.querySelector('[data-action="add-benchmark-task"]').click();
    expect(document.querySelectorAll(".benchmark-task")).toHaveLength(3);
    // Remove the middle task (index 1).
    document.querySelectorAll('[data-action="remove-benchmark-task"]')[1].click();
    expect(document.querySelectorAll(".benchmark-task")).toHaveLength(2);
    const numbers = [...document.querySelectorAll(".task-number")].map((el) => el.textContent.trim());
    expect(numbers).toEqual(["1", "2"]);
  });

  it("never removes the last task (minimum-1 guard)", () => {
    expect(document.querySelectorAll(".benchmark-task")).toHaveLength(1);
    document.querySelector('[data-action="remove-benchmark-task"]').click();
    expect(document.querySelectorAll(".benchmark-task")).toHaveLength(1);
    // The remove button is disabled when only one task remains.
    expect(document.querySelector('[data-action="remove-benchmark-task"]').disabled).toBe(true);
  });
});

describe("benchmark editor — task reorder flow", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.benchmarkAuthoring = { tool_catalog: [] };
    state.skills = [];
    if (modal.open) closeModal();
    resetBenchmarkEditorDirty();
    benchmarkModal();
  });

  it("renders move-up / move-down controls on each task", () => {
    document.querySelector('[data-action="add-benchmark-task"]').click();
    expect(document.querySelectorAll('[data-action="move-task-up"]')).toHaveLength(2);
    expect(document.querySelectorAll('[data-action="move-task-down"]')).toHaveLength(2);
  });

  it("disables move-up on the first task and move-down on the last", () => {
    document.querySelector('[data-action="add-benchmark-task"]').click();
    const ups = [...document.querySelectorAll('[data-action="move-task-up"]')];
    const downs = [...document.querySelectorAll('[data-action="move-task-down"]')];
    expect(ups[0].disabled).toBe(true);   // first task can't move up
    expect(downs[0].disabled).toBe(false);
    expect(ups[1].disabled).toBe(false);
    expect(downs[1].disabled).toBe(true); // last task can't move down
  });

  it("swaps two tasks on move-down and renumbers them", () => {
    // Two tasks: name them so we can detect the swap.
    document.querySelector('[data-action="add-benchmark-task"]').click();
    const names = [...document.querySelectorAll('[name="task-name"]')];
    names[0].value = "first";
    names[1].value = "second";
    // Move the first task down — it should become the second.
    document.querySelectorAll('[data-action="move-task-down"]')[0].click();
    const after = [...document.querySelectorAll('[name="task-name"]')].map((i) => i.value);
    expect(after).toEqual(["second", "first"]);
    // Numbers are renumbered 1, 2 regardless of order.
    const numbers = [...document.querySelectorAll(".task-number")].map((el) => el.textContent.trim());
    expect(numbers).toEqual(["1", "2"]);
  });

  it("swaps two tasks on move-up and renumbers them", () => {
    document.querySelector('[data-action="add-benchmark-task"]').click();
    const names = [...document.querySelectorAll('[name="task-name"]')];
    names[0].value = "first";
    names[1].value = "second";
    // Move the second task up — it should become the first.
    document.querySelectorAll('[data-action="move-task-up"]')[1].click();
    const after = [...document.querySelectorAll('[name="task-name"]')].map((i) => i.value);
    expect(after).toEqual(["second", "first"]);
  });

  it("preserves input values through a move (native DOM swap, no rebuild)", () => {
    document.querySelector('[data-action="add-benchmark-task"]').click();
    const prompts = [...document.querySelectorAll('[name="task-prompt"]')];
    prompts[0].value = "AAA";
    prompts[1].value = "BBB";
    document.querySelectorAll('[data-action="move-task-down"]')[0].click();
    const after = [...document.querySelectorAll('[name="task-prompt"]')].map((i) => i.value);
    expect(after).toEqual(["BBB", "AAA"]);
  });

  it("marks the editor dirty after a reorder so the discard guard fires", () => {
    document.querySelector('[data-action="add-benchmark-task"]').click();
    resetBenchmarkEditorDirty(); // adding a task set it; clear to isolate the move
    document.querySelectorAll('[data-action="move-task-down"]')[0].click();
    // A close attempt now prompts via the native confirm (not the in-app
    // confirmModal, which would destroy the form's DOM). Cancel the prompt —
    // the editor must stay open with its content intact.
    const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(false);
    document.querySelector('[data-action="close-modal"]').click();
    expect(confirmSpy).toHaveBeenCalled();
    expect(modal.open).toBe(true);
    confirmSpy.mockRestore();
  });
});

describe("benchmark editor — unsaved-changes guard", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.benchmarkAuthoring = { tool_catalog: [] };
    state.skills = [];
    if (modal.open) closeModal();
    resetBenchmarkEditorDirty();
    benchmarkModal(); // opens clean (not dirty)
  });

  it("closes immediately when nothing has been edited", () => {
    expect(modal.open).toBe(true);
    document.querySelector('[data-action="close-modal"]').click();
    expect(modal.open).toBe(false);
  });

  it("prompts for confirmation before discarding an edited benchmark", () => {
    // Mark it dirty by editing a field.
    document.querySelector('[name="name"]').value = "Edited";
    document.querySelector('[name="name"]').dispatchEvent(new Event("input", { bubbles: true }));
    // A close attempt prompts via the native confirm. Confirming discards.
    const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(true);
    document.querySelector('[data-action="close-modal"]').click();
    expect(confirmSpy).toHaveBeenCalled();
    expect(modal.open).toBe(false);
    confirmSpy.mockRestore();
  });

  it("preserves the editor form when the user cancels the discard prompt", () => {
    // Regression for the data-loss path: the old confirmModal overwrote
    // modalContent.innerHTML, destroying the form before the user decided.
    // The native confirm doesn't touch the DOM, so canceling preserves edits.
    document.querySelector('[name="name"]').value = "Important unsaved work";
    document.querySelector('[name="name"]').dispatchEvent(new Event("input", { bubbles: true }));
    const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(false);
    document.querySelector('[data-action="close-modal"]').click();
    expect(modal.open).toBe(true);
    // The form's input value survived the cancel.
    expect(document.querySelector('[name="name"]').value).toBe("Important unsaved work");
    confirmSpy.mockRestore();
  });
});

describe("benchmarkModal — duplicate mode (locked-definition edit path)", () => {
  // A definition with runs is immutable; editing it opens the editor in
  // duplicate mode so the save lands as a new suite (POST), never an in-place
  // PUT the backend would reject. This is the path the "Edit a copy…"
  // affordances route to.
  beforeEach(() => {
    invokeMock.mockReset();
    state.benchmarkAuthoring = { tool_catalog: [] };
    state.skills = [];
    state.benchmarkResults = { benchmarks: [], runs: [] };
    if (modal.open) closeModal();
    resetBenchmarkEditorDirty();
  });

  it("seeds a -copy id and marks the form as duplicate (POST path)", () => {
    benchmarkModal({ mode: "duplicate", definition: { benchmark_id: "orig", name: "Orig", tasks: [] } });
    const form = document.querySelector('form[data-form="benchmark"]');
    expect(form).not.toBeNull();
    expect(form.dataset.editorMode).toBe("duplicate");
    expect(form.dataset.originalId).toBe("orig");
    // The id input holds the fresh -copy id, not the original — so the submit
    // handler's data.id !== originalId branch routes to POST.
    expect(form.querySelector('[name="id"]').value).toBe("orig-copy");
    // The "Save as New" button is edit-mode only; duplicate omits it.
    expect(form.querySelector('button[name="submit_action"][value="save-as-new"]')).toBeNull();
  });

  it("labels the modal as a duplication, not an edit", () => {
    benchmarkModal({ mode: "duplicate", definition: { benchmark_id: "orig", name: "Orig", tasks: [] } });
    expect(modal.querySelector(".eyebrow").textContent).toBe("DUPLICATE BENCHMARK");
    expect(modal.querySelector("h2").textContent).toBe("Duplicate Benchmark Suite");
  });

  it("appends (copy) to the name", () => {
    benchmarkModal({ mode: "duplicate", definition: { benchmark_id: "orig", name: "My Suite", tasks: [] } });
    expect(document.querySelector('[name="name"]').value).toBe("My Suite (copy)");
  });
});

describe("run wizard — human-reviewed benchmarks", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.fleet = { agents: [{ agent_id: "local", model: "test-model", healthy: true, is_default: true }] };
    state.providerConfig = { providers: [{ agent_id: "local", display_name: "Local", model: "test-model", provider_type: "local" }] };
    state.benchmarkResults = {
      benchmarks: [{
        benchmark_id: "jade-pagoda", name: "Jade Pagoda",
        tasks: [{ task_id: "t1", scoring_rules: { human_review: true }, max_iterations: 120, timeout_seconds: 1800 }],
      }],
      runs: [],
    };
    state.runWizardBenchmarkId = "jade-pagoda";
    state.runWizardAgents = ["local"];
    state.runWizardTemperature = 0;
    state.runWizardMaxTurns = null;
    state.runWizardSamples = 1;
    if (modal.open) closeModal();
  });

  it("names the review queue in the estimate instead of a machine evaluation", () => {
    runWizardModal("jade-pagoda");
    expect(document.querySelector(".wizard-summary .hint").textContent)
      .toContain("1 result awaiting your verdict");
  });

  it("carries the human-reviewed pill and the per-cell budgets", () => {
    runWizardModal("jade-pagoda");
    expect(document.querySelector(".wizard-summary .pill.review")?.textContent).toBe("human-reviewed");
    const note = document.querySelector(".wizard-setting-note");
    expect(note.textContent).toContain("Every task is human-reviewed");
    expect(note.textContent).toContain("turn budget 120/cell");
    expect(note.textContent).toContain("time cap 30 min/cell");
  });

  it("a run-level max-turns override replaces the task budget in the note", () => {
    state.runWizardMaxTurns = 40;
    runWizardModal("jade-pagoda");
    expect(document.querySelector(".wizard-setting-note").textContent).toContain("turn budget 40/cell");
  });

  it("an hour-scale time cap reads in hours, not raw minutes", () => {
    state.benchmarkResults.benchmarks[0].tasks[0].timeout_seconds = 14400;
    runWizardModal("jade-pagoda");
    expect(document.querySelector(".wizard-setting-note").textContent).toContain("time cap 4 h/cell");
  });

  it("samples stay honest: each execution is its own verdict, no majority vote", () => {
    state.runWizardSamples = 3;
    runWizardModal("jade-pagoda");
    expect(document.querySelector(".wizard-summary .hint").textContent)
      .toContain("3 human verdicts (each rated, no majority vote)");
  });

  it("machine-scored benchmarks keep the evaluation estimate and no review pill", () => {
    state.benchmarkResults.benchmarks[0].tasks = [{ task_id: "t1", scoring_rules: { expected_contains: "x" } }];
    runWizardModal("jade-pagoda");
    expect(document.querySelector(".wizard-summary .hint").textContent).toContain("1 evaluation");
    expect(document.querySelector(".wizard-summary .pill.review")).toBeNull();
  });
});

describe("editor helper text — the one-line diet", () => {
  // Directive 3: helper text ≤ 1 short line; explainers fold into tooltips.
  // The census renders the whole editor and holds every helper node to the
  // bound — a new wall fails here by name before it ships.
  const censusTask = {
    task_id: "t1",
    benchmark_id: "census",
    name: "Census task",
    ordinal: 1,
    prompt: "Say READY.",
    fixture_kind: "workspace",
    fixture_ref: "fixtures/python-coding-project",
    allowed_tools: ["read"],
    allowed_skills: [],
    verification_commands: [],
    scoring_rules: { expected_contains: "READY" },
    max_iterations: 20,
    timeout_seconds: 600,
    protected_paths: [],
    command_policy: [],
    network_policy: { enabled: false },
  };

  beforeEach(() => {
    invokeMock.mockReset();
    state.benchmarkAuthoring = { tool_catalog: [] };
    state.skills = [];
    state.benchmarkResults = { benchmarks: [], runs: [] };
    if (modal.open) closeModal();
    resetBenchmarkEditorDirty();
    benchmarkModal({ mode: "create", definition: { benchmark_id: "census", name: "Census", tasks: [censusTask] } });
  });

  it("holds every helper node to one short line", () => {
    const walls = [...document.querySelectorAll("#modal small, #modal .hint")]
      .map((node) => (node.textContent || "").replace(/\s+/g, " ").trim())
      .filter((text) => text.length > 72);
    expect(walls).toEqual([]);
  });

  it("the folded enumeration survives on the extra-rules tooltip", () => {
    const small = [...document.querySelectorAll("#modal label small")]
      .find((node) => node.textContent.includes("rules the dropdown cannot hold"));
    expect(small?.getAttribute("title")).toContain("expected_values");
  });
});

describe("run wizard — the note's lane and the prose diet", () => {
  // The explainer notes used to render INSIDE `.wizard-settings` — a flex row
  // of narrow settings — so the long human-review note was squeezed into a
  // ~10-char column and read one word per line (operator screenshot,
  // 2026-10-29). The notes get a real full-width lane, and the two
  // TLDR helper smalls go on the standing prose diet (directive 3: helper
  // text ≤ 1 short line; explainers fold into tooltips).
  beforeEach(() => {
    invokeMock.mockReset();
    state.fleet = { agents: [{ agent_id: "local", model: "test-model", healthy: true, is_default: true }] };
    state.providerConfig = { providers: [{ agent_id: "local", display_name: "Local", model: "test-model", provider_type: "local" }] };
    state.benchmarkResults = {
      benchmarks: [{
        benchmark_id: "jade-pagoda", name: "Jade Pagoda",
        tasks: [{ task_id: "t1", scoring_rules: { human_review: true }, max_iterations: 120, timeout_seconds: 1800 }],
      }],
      runs: [],
    };
    state.benchmarkTargets = [];
    state.runWizardBenchmarkId = "jade-pagoda";
    state.runWizardAgents = ["local"];
    state.runWizardMaxTurns = null;
    state.runWizardSamples = 1;
    if (modal.open) closeModal();
  });

  const settingLabel = (inputName) =>
    [...document.querySelectorAll("label.wizard-setting")].find((label) => label.querySelector(`[data-input="${inputName}"]`));

  it("the explainer note renders in its own lane, never inside the settings row", () => {
    runWizardModal("jade-pagoda");
    const note = document.querySelector(".wizard-setting-note");
    expect(note).not.toBeNull();
    expect(note.closest(".wizard-settings")).toBeNull();
    expect(note.closest(".wizard-note-lane")).not.toBeNull();
  });

  it("the run name's helper is one short line", () => {
    runWizardModal("jade-pagoda");
    const small = settingLabel("wizard-run-name")?.querySelector("small");
    expect(small?.textContent).toBe("Optional — names this run on every surface.");
  });

  it("the cells helper is one short line, the fan-out explainer folded into the tooltip", () => {
    runWizardModal("jade-pagoda");
    const label = settingLabel("wizard-cell-concurrency");
    expect(label?.querySelector("small")?.textContent)
      .toBe("1–4 — the definition's default, else the gateway setting.");
    expect(label?.querySelector("span")?.getAttribute("title")).toContain("Fan-out buys wall clock");
  });

  it("the external-harness note diets to one line and leaves the settings row", () => {
    state.benchmarkResults.benchmarks[0].tasks = [{ task_id: "t1", fixture_kind: "external", scoring_rules: {} }];
    state.benchmarkTargets = [{ id: "pier:box", model: "test-model" }];
    runWizardModal("jade-pagoda");
    const note = document.querySelector(".wizard-setting-note");
    expect(note.closest(".wizard-settings")).toBeNull();
    expect(note.textContent).toBe("Temperature, turn budget, and cell fan-out belong to the harness — a pier target's args carry them.");
    expect(note.getAttribute("title")).toContain("never reaches inside its container");
  });
});

describe("run wizard — advanced under 'more' ", () => {
  // Directive 4: the first screen is run name + models + launch. The launch
  // dials fold under a disclosure whose summary states the ACTIVE values;
  // open-state is state-driven because a selection toggle re-renders the
  // whole modal (morphdom would snap a user-opened details closed).
  beforeEach(() => {
    invokeMock.mockReset();
    state.fleet = { agents: [{ agent_id: "local", model: "test-model", healthy: true, is_default: true }] };
    state.providerConfig = { providers: [{ agent_id: "local", display_name: "Local", model: "test-model", provider_type: "local" }] };
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [{ task_id: "t1" }] }],
      runs: [],
    };
    state.benchmarkTargets = [];
    state.runWizardBenchmarkId = "oxmark-14";
    state.runWizardAgents = ["local"];
    state.runWizardTemperature = 1;
    state.runWizardSamples = 1;
    state.runWizardCellConcurrency = 1;
    state.runWizardMoreOpen = false;
    state.runWizardMaxTurns = null;
    if (modal.open) closeModal();
  });

  const settingLabel = (inputName) =>
    [...document.querySelectorAll("label.wizard-setting")].find((label) => label.querySelector(`[data-input="${inputName}"]`));

  it("the launch dials fold under the disclosure; the run name does not", () => {
    runWizardModal("oxmark-14");
    const details = document.querySelector("details.wizard-more");
    expect(details).not.toBeNull();
    for (const dial of ["wizard-temperature", "wizard-max-turns", "wizard-cell-concurrency", "wizard-samples"]) {
      expect(settingLabel(dial)?.closest("details.wizard-more")).toBe(details);
    }
    expect(settingLabel("wizard-run-name")?.closest("details.wizard-more")).toBeNull();
  });

  it("the disclosure starts closed and the summary states the active defaults", () => {
    runWizardModal("oxmark-14");
    const details = document.querySelector("details.wizard-more");
    expect(details?.open).toBe(false);
    const line = document.querySelector("[data-wizard-more-summary]")?.textContent;
    expect(line).toContain("temperature 1");
    expect(line).toContain("max turns task default");
    expect(line).toContain("cells 1");
    expect(line).toContain("samples 1");
  });

  it("an override the operator typed shows in the summary line", () => {
    state.runWizardTemperature = 0;
    state.runWizardSamples = 3;
    state.runWizardMaxTurns = 40;
    runWizardModal("oxmark-14");
    const line = document.querySelector("[data-wizard-more-summary]")?.textContent;
    expect(line).toContain("temperature 0");
    expect(line).toContain("max turns 40");
    expect(line).toContain("samples 3");
  });

  it("open state survives the re-render a selection toggle fires", () => {
    state.runWizardMoreOpen = true;
    runWizardModal("oxmark-14");
    expect(document.querySelector("details.wizard-more")?.open).toBe(true);
  });

  it("the summary is keyboard-reachable (a real button-ish control with an action)", () => {
    runWizardModal("oxmark-14");
    const summary = document.querySelector("details.wizard-more > summary");
    expect(summary?.getAttribute("data-action")).toBe("wizard-more-toggle");
  });
});

describe("run wizard — the run's own name", () => {
  // Every surface that shows a run names it by the operator's own word for
  // it (the shared run identity), so the surface that STARTS the run is where
  // that word is asked for — the operator named a run in a place that had
  // nothing to do with starting it, and had to go rename it afterwards.
  beforeEach(() => {
    invokeMock.mockReset();
    state.fleet = { agents: [{ agent_id: "local", model: "test-model", healthy: true, is_default: true }] };
    state.providerConfig = { providers: [{ agent_id: "local", display_name: "Local", model: "test-model", provider_type: "local" }] };
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [{ task_id: "t1" }] }],
      runs: [],
    };
    state.runWizardBenchmarkId = null;
    state.runWizardAgents = [];
    state.runWizardRunName = "";
    if (modal.open) closeModal();
  });

  it("asks for the name the run will carry", () => {
    runWizardModal("oxmark-14");
    const input = document.querySelector('[data-input="wizard-run-name"]');
    expect(input).not.toBeNull();
    expect(input.getAttribute("type")).toBe("text");
    expect(input.value).toBe("");
  });

  it("mirrors the name into state.runWizardRunName", () => {
    runWizardModal("oxmark-14");
    const input = document.querySelector('[data-input="wizard-run-name"]');
    input.value = "baseline arm";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    expect(state.runWizardRunName).toBe("baseline arm");
  });

  it("names the run it starts", async () => {
    // The proxy answers `{ status, body }` (api.js gatewayText) — the launch
    // returns the new run, and the name is then set on it.
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ run: { run_id: "run-77" } }) }));
    await launchBenchmark("oxmark-14", ["local"], 0, null, 1, null, null, "after the prompt tweak");
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/benchmark-runs/run-77",
      method: "PATCH",
    }));
  });

  it("leaves the run unnamed when the operator left the field blank", async () => {
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ run: { run_id: "run-78" } }) }));
    await launchBenchmark("oxmark-14", ["local"], 0, null, 1, null, null, "   ");
    expect(invokeMock).not.toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ method: "PATCH" }),
    );
  });
});

describe("the editor's 'Save as New' creates a NEW suite", () => {
  // "Save as New" promised a copy. With the id unchanged, the POST landed on
  // the SAME id and upserted the suite being edited — the operator's original
  // (and the run history that points at its version) replaced by the edit,
  // under a button that said it would keep both.
  const DEFINITION = {
    benchmark_id: "orig-suite",
    name: "Orig suite",
    description: "The suite being edited.",
    version: 3,
    created_at: "2026-10-20T00:00:00Z",
    updated_at: "2026-10-20T00:00:00Z",
    tasks: [{ task_id: "orig-suite:t1", name: "t1", prompt: "Say READY." }],
  };

  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ benchmark: DEFINITION }) }));
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "orig-suite", name: "Orig suite", tasks: [] }],
      runs: [],
    };
    if (modal.open) closeModal();
    benchmarkModal({ mode: "edit", definition: DEFINITION });
  });

  it("mints a fresh id so the suite being edited survives", async () => {
    const form = document.querySelector('form[data-form="benchmark"]');
    expect(form).not.toBeNull();
    await createBenchmark(form, { id: "orig-suite", name: "Orig suite", description: "The suite being edited." }, false, "save-as-new");
    const post = invokeMock.mock.calls.find(([, args]) => args?.method === "POST");
    expect(post).toBeTruthy();
    const scaffold = JSON.parse(post[1].body).scaffold;
    // The copy lands beside the original, not on top of it.
    expect(scaffold.id).toBe("orig-suite-copy");
    // The name says which is which when the operator typed none of their own.
    expect(scaffold.name).toBe("Orig suite (copy)");
  });

  it("keeps the operator's own name for the copy", async () => {
    const form = document.querySelector('form[data-form="benchmark"]');
    await createBenchmark(form, { id: "orig-suite", name: "My new arm", description: "" }, false, "save-as-new");
    const post = invokeMock.mock.calls.find(([, args]) => args?.method === "POST");
    const scaffold = JSON.parse(post[1].body).scaffold;
    expect(scaffold.id).toBe("orig-suite-copy");
    expect(scaffold.name).toBe("My new arm");
  });

  it("still saves in place when the operator did not ask for a copy", async () => {
    const form = document.querySelector('form[data-form="benchmark"]');
    await createBenchmark(form, { id: "orig-suite", name: "Orig suite", description: "" }, false, "save");
    const put = invokeMock.mock.calls.find(([, args]) => args?.method === "PUT");
    expect(put).toBeTruthy();
    expect(put[1].path).toContain("/api/v1/benchmarks/orig-suite");
  });
});

describe("run wizard — temperature override", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.fleet = { agents: [{ agent_id: "local", model: "test-model", healthy: true, is_default: true }] };
    state.providerConfig = { providers: [{ agent_id: "local", display_name: "Local", model: "test-model", provider_type: "local" }] };
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [{ task_id: "t1" }] }],
      runs: [],
    };
    state.runWizardBenchmarkId = null;
    state.runWizardAgents = [];
    state.runWizardTemperature = 0.7;
    state.runWizardMaxTurns = null;
    state.runWizardSamples = 1;
    if (modal.open) closeModal();
  });

  it("renders a temperature input defaulting to 1.0 and a samples input defaulting to 1", () => {
    runWizardModal("oxmark-14");
    const input = document.querySelector('[data-input="wizard-temperature"]');
    expect(input).not.toBeNull();
    expect(input.getAttribute("step")).toBe("0.1");
    expect(input.value).toBe("1");
    const samples = document.querySelector('[data-input="wizard-samples"]');
    expect(samples.value).toBe("1");
  });

  it("mirrors the temperature input into state.runWizardTemperature", () => {
    runWizardModal("oxmark-14");
    const input = document.querySelector('[data-input="wizard-temperature"]');
    input.value = "0.3";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    expect(state.runWizardTemperature).toBe(0.3);
  });

  it("clamps the temperature to [0, 2] on change", () => {
    runWizardModal("oxmark-14");
    const input = document.querySelector('[data-input="wizard-temperature"]');
    // Above max → clamped to 2.
    input.value = "5";
    input.dispatchEvent(new Event("change", { bubbles: true }));
    expect(input.value).toBe("2");
    expect(state.runWizardTemperature).toBe(2);
    // Below min → clamped to 0.
    input.value = "-1";
    input.dispatchEvent(new Event("change", { bubbles: true }));
    expect(input.value).toBe("0");
    expect(state.runWizardTemperature).toBe(0);
  });

  it("renders a max-turns input (empty by default = task default)", () => {
    runWizardModal("oxmark-14");
    const input = document.querySelector('[data-input="wizard-max-turns"]');
    expect(input).not.toBeNull();
    expect(input.getAttribute("min")).toBe("1");
    expect(input.value).toBe("");
    expect(input.placeholder).toBe("default");
  });

  it("explains blank max-turns without the stale '(2/4)' referent", () => {
    // The old hint's numbers came from #85 ("2 reasoning, 4 coding") — no
    // current OxMark-14 task carries 4 (defaults are 2, long-horizon up to
    // 24). The hint must not cite numbers it can't back.
    runWizardModal("oxmark-14");
    const small = document.querySelector('label.wizard-setting [data-input="wizard-max-turns"]')?.parentElement
      ?.querySelector("small");
    expect(small).not.toBeNull();
    expect(small.textContent).toBe("Blank = the task's own turn budget.");
    expect(small.textContent).not.toMatch(/2\/4|\(2, 4\)/);
  });

  it("mirrors the max-turns input into state.runWizardMaxTurns", () => {
    runWizardModal("oxmark-14");
    const input = document.querySelector('[data-input="wizard-max-turns"]');
    input.value = "6";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    expect(state.runWizardMaxTurns).toBe(6);
  });

  it("clears max-turns to null when emptied on change", () => {
    runWizardModal("oxmark-14");
    const input = document.querySelector('[data-input="wizard-max-turns"]');
    input.value = "6";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    expect(state.runWizardMaxTurns).toBe(6);
    input.value = "";
    input.dispatchEvent(new Event("change", { bubbles: true }));
    expect(state.runWizardMaxTurns).toBeNull();
  });

  it("renders a samples input defaulting to the configured default (1)", () => {
    runWizardModal("oxmark-14");
    const input = document.querySelector('[data-input="wizard-samples"]');
    expect(input).not.toBeNull();
    expect(input.getAttribute("min")).toBe("1");
    // gatewaySettings is unset in the test harness → the standing default, 1.
    expect(input.value).toBe("1");
  });

  it("explains samples as single-shot vs majority vote, not the cryptic maj@k", () => {
    runWizardModal("oxmark-14");
    const caption = document.querySelector('[data-input="wizard-samples"]').closest("label").querySelector("small");
    expect(caption.textContent).toContain("majority vote");
    expect(caption.textContent).not.toContain("maj@k");
  });

  it("keeps the plain evaluation count in the estimate at samples=1", () => {
    runWizardModal("oxmark-14");
    // Set after the first open — the open itself seeds the default (1).
    state.runWizardSamples = 1;
    state.runWizardAgents = ["local"];
    runWizardModal("oxmark-14"); // same benchmark, so re-render without reset
    const hint = document.querySelector(".wizard-summary .hint").textContent;
    expect(hint).toBe("1 task × 1 model = 1 evaluation");
  });

  it("folds samples into the estimate as per-sample model runs with majority vote", () => {
    runWizardModal("oxmark-14");
    state.runWizardAgents = ["local"];
    state.runWizardSamples = 2;
    runWizardModal("oxmark-14");
    const hint = document.querySelector(".wizard-summary .hint").textContent;
    expect(hint).toBe("1 task × 1 model × 2 samples = 2 model runs (majority vote)");
  });

  it("clamps samples to at least 1 on change", () => {
    runWizardModal("oxmark-14");
    const input = document.querySelector('[data-input="wizard-samples"]');
    input.value = "0";
    input.dispatchEvent(new Event("change", { bubbles: true }));
    expect(input.value).toBe("1");
    expect(state.runWizardSamples).toBe(1);
  });

  it("renders a cells-in-parallel input seeded from the definition, then the setting", () => {
    // No definition default and no gateway setting in the harness → 1.
    runWizardModal("oxmark-14");
    let input = document.querySelector('[data-input="wizard-cell-concurrency"]');
    expect(input).not.toBeNull();
    expect(input.getAttribute("min")).toBe("1");
    expect(input.getAttribute("max")).toBe("4");
    expect(input.value).toBe("1");

    // The definition's own default outranks the machine-wide knob …
    state.benchmarkResults.benchmarks[0].cell_concurrency = 3;
    state.gatewaySettings = { benchmark_cell_concurrency: 2 };
    state.runWizardBenchmarkId = null; // force the open to re-seed
    runWizardModal("oxmark-14");
    input = document.querySelector('[data-input="wizard-cell-concurrency"]');
    expect(input.value).toBe("3");

    // … and with no definition opinion the setting supplies the width.
    state.benchmarkResults.benchmarks[0].cell_concurrency = null;
    state.runWizardBenchmarkId = null;
    runWizardModal("oxmark-14");
    input = document.querySelector('[data-input="wizard-cell-concurrency"]');
    expect(input.value).toBe("2");
    delete state.gatewaySettings;
  });

  it("clamps the cells field to 1–4 and treats a blank as 'inherit'", () => {
    runWizardModal("oxmark-14");
    const input = document.querySelector('[data-input="wizard-cell-concurrency"]');
    input.value = "9";
    input.dispatchEvent(new Event("change", { bubbles: true }));
    expect(state.runWizardCellConcurrency).toBe(4);
    input.value = "";
    input.dispatchEvent(new Event("change", { bubbles: true }));
    expect(state.runWizardCellConcurrency).toBeNull();
  });

  it("sends cell_concurrency only when the launch sets one", async () => {
    invokeMock.mockImplementation(() => Promise.resolve({ run_id: "r1" }));
    await launchBenchmark("oxmark-14", ["local"], 0.0, null, 1, null, 3);
    expect(JSON.parse(invokeMock.mock.calls[0][1].body).cell_concurrency).toBe(3);
    invokeMock.mockClear();
    await launchBenchmark("oxmark-14", ["local"], 0.0, null, 1);
    expect(JSON.parse(invokeMock.mock.calls[0][1].body).cell_concurrency).toBeUndefined();
  });

  it("the editor form carries the definition's cells-in-parallel field", () => {
    benchmarkModal({
      mode: "edit",
      definition: { benchmark_id: "b1", name: "B", tasks: [], cell_concurrency: 3 },
    });
    const input = document.querySelector('form[data-form="benchmark"] [name="cell_concurrency"]');
    expect(input).not.toBeNull();
    expect(input.value).toBe("3");
  });

  it("includes temperature and samples in the launch request body", async () => {
    invokeMock.mockImplementation(() => Promise.resolve({ run_id: "r1" }));
    state.runWizardAgents = ["local"];
    // Explicit temperature; samples falls back to the launch default (the
    // standing default, 1 with no gatewaySettings in the harness).
    await launchBenchmark("oxmark-14", ["local"], 0.4);
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/benchmarks/oxmark-14/runs",
      method: "POST",
      body: JSON.stringify({ agents: ["local"], temperature: 0.4, samples: 1 }),
    }));
  });

  it("includes max_turns in the launch body when set", async () => {
    invokeMock.mockImplementation(() => Promise.resolve({ run_id: "r1" }));
    await launchBenchmark("oxmark-14", ["local"], 0.7, 6, 3);
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/benchmarks/oxmark-14/runs",
      method: "POST",
      body: JSON.stringify({ agents: ["local"], temperature: 0.7, samples: 3, max_turns: 6 }),
    }));
  });

  it("omits max_turns from the launch body when null", async () => {
    invokeMock.mockImplementation(() => Promise.resolve({ run_id: "r1" }));
    await launchBenchmark("oxmark-14", ["local"], 0.7, null, 1);
    const call = invokeMock.mock.calls[0][1];
    const body = JSON.parse(call.body);
    expect(body.max_turns).toBeUndefined();
  });

  it("includes reasoning_effort in the launch body when set", async () => {
    invokeMock.mockImplementation(() => Promise.resolve({ run_id: "r1" }));
    await launchBenchmark("deep-swe", ["pier:oxagent-mimo26pro"], 0.0, null, 1, "high");
    const call = invokeMock.mock.calls[0][1];
    const body = JSON.parse(call.body);
    expect(body.reasoning_effort).toBe("high");
  });

  it("omits reasoning_effort from the launch body when unset", async () => {
    invokeMock.mockImplementation(() => Promise.resolve({ run_id: "r1" }));
    await launchBenchmark("deep-swe", ["pier:oxagent-mimo26pro"], 0.0, null, 1, null);
    const body = JSON.parse(invokeMock.mock.calls[0][1].body);
    expect(body.reasoning_effort).toBeUndefined();
  });

  it("resets launch settings to defaults when the wizard reopens for a different benchmark", () => {
    // Opening the wizard for a new benchmark clears prior wizard state, so a
    // stale temperature/max-turns/samples from a previous run doesn't bleed in.
    state.runWizardBenchmarkId = "other-benchmark";
    state.runWizardTemperature = 0.9;
    state.runWizardMaxTurns = 8;
    state.runWizardSamples = 5;
    runWizardModal("oxmark-14");
    expect(state.runWizardTemperature).toBe(1);
    expect(state.runWizardMaxTurns).toBeNull();
    expect(state.runWizardSamples).toBe(1);
  });

  it("renders an honest task count instead of NaN when the definition is missing", () => {
    // A re-run whose benchmark definition was deleted has no task list — the
    // wizard must not stringify "? × 1 = NaN evaluations".
    runWizardModal("missing-bench");
    const body = document.querySelector("#modalContent").textContent;
    expect(body).not.toContain("NaN");
    expect(body).toContain("Unknown task count");
  });

  it("ignores a second launch click while the first POST is in flight", async () => {
    // Hold the first run POST open so a second rapid click hits the latch.
    let resolvePost;
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.method === "POST" && opts?.path.endsWith("/runs")) {
        return new Promise((resolve) => { resolvePost = resolve; });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    const { clicks } = await import("./benchmark-authoring.js");
    const button = { dataset: { benchmark: "oxmark-14" }, textContent: "Launch Benchmark" };
    clicks["wizard-launch"]({ target: button });
    clicks["wizard-launch"]({ target: button });
    const posts = invokeMock.mock.calls.filter(([, opts]) => opts?.method === "POST");
    expect(posts.length).toBe(1);
    // Release the first launch so the module-level latch resets for later tests.
    resolvePost({ status: 200, body: "{}" });
    await new Promise((resolve) => setTimeout(resolve, 10));
  });
});

describe("benchmark wizard — Launch gate hint", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.fleet = { agents: [{ agent_id: "local", model: "test-model", healthy: true, is_default: true }] };
    state.providerConfig = { providers: [{ agent_id: "local", display_name: "Local", model: "test-model", provider_type: "local" }] };
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [{ task_id: "t1" }] }],
      runs: [],
    };
    state.runWizardBenchmarkId = null;
    state.runWizardAgents = [];
    state.runWizardTemperature = 0.7;
    state.runWizardMaxTurns = null;
    state.runWizardSamples = 1;
    if (modal.open) closeModal();
  });

  it("explains the disabled Launch when no model is selected", () => {
    runWizardModal("oxmark-14");
    const launch = document.querySelector('[data-action="wizard-launch"]');
    expect(launch.disabled).toBe(true);
    const summary = document.querySelector(".wizard-summary").textContent;
    expect(summary).toContain("Select at least one model to launch.");
  });

  it("replaces the hint with the selected pill once a model is chosen", () => {
    runWizardModal("oxmark-14"); // first open initializes the wizard state
    state.runWizardAgents = ["local"];
    runWizardModal("oxmark-14");
    const launch = document.querySelector('[data-action="wizard-launch"]');
    expect(launch.disabled).toBe(false);
    const summary = document.querySelector(".wizard-summary").textContent;
    expect(summary).not.toContain("Select at least one");
    expect(summary).toContain("1 model selected");
  });
});

describe("benchmark wizard — Select All Healthy uses the shared compose", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    // One healthy local + one unhealthy cloud without auth — the exact
    // readiness semantics the grid badges use (providerHealthy).
    state.fleet = {
      agents: [
        { agent_id: "local", model: "test-model", healthy: true },
        { agent_id: "cloud", model: "x", healthy: false },
      ],
    };
    state.providerConfig = { providers: [
      { agent_id: "local", display_name: "Local", model: "test-model", provider_type: "local" },
      { agent_id: "cloud", display_name: "Cloud", model: "x", provider_type: "cloud" },
    ] };
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [{ task_id: "t1" }] }],
      runs: [],
    };
    state.runWizardBenchmarkId = null;
    state.runWizardAgents = [];
    state.runWizardTemperature = 0.7;
    state.runWizardMaxTurns = null;
    state.runWizardSamples = 1;
    if (modal.open) closeModal();
  });

  it("selects exactly the providers the grid would badge Ready", async () => {
    runWizardModal("oxmark-14");
    document.querySelector('[data-action="wizard-select-all"]').click();
    expect(state.runWizardAgents).toEqual(["local"]);
  });

  it("disables Select All Healthy with a visible reason when no provider is healthy", () => {
    // Every provider offline and non-local (local providers are always
    // "usable" by the shared compose) — the button would click and silently
    // select nothing; the gate must disable and say why (the #520 family).
    state.fleet = {
      agents: [
        { agent_id: "cloud-a", model: "x", healthy: false },
        { agent_id: "cloud-b", model: "y", healthy: false },
      ],
    };
    state.providerConfig = { providers: [
      { agent_id: "cloud-a", display_name: "A", model: "x", provider_type: "cloud" },
      { agent_id: "cloud-b", display_name: "B", model: "y", provider_type: "cloud" },
    ] };
    runWizardModal("oxmark-14");
    const btn = document.querySelector('[data-action="wizard-select-all"]');
    expect(btn.disabled).toBe(true);
    const reason = document.querySelector(".wizard-select-all-reason");
    expect(reason).not.toBeNull();
    expect(reason.textContent).toBe("No healthy providers");
  });

  it("renders no reason span when at least one provider is healthy", () => {
    runWizardModal("oxmark-14");
    const btn = document.querySelector('[data-action="wizard-select-all"]');
    expect(btn.disabled).toBe(false);
    expect(document.querySelector(".wizard-select-all-reason")).toBeNull();
  });

  it("clears the selection via Clear", () => {
    runWizardModal("oxmark-14");
    state.runWizardAgents = ["local"];
    runWizardModal("oxmark-14");
    document.querySelector('[data-action="wizard-select-none"]').click();
    expect(state.runWizardAgents).toEqual([]);
  });
});

describe("materialize-fixture — the fixture path the server hands back", () => {  beforeEach(() => {
    invokeMock.mockReset();
    state.benchmarkAuthoring = { tool_catalog: [], fixture_scaffolds: ["python-coding-project"] };
    state.skills = [];
    if (modal.open) closeModal();
    resetBenchmarkEditorDirty();
    benchmarkModal();
  });

  it("materializes the picked scaffold and points the task at the returned path", async () => {
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ fixture_ref: "fixtures/python-coding-project", kind: "python-coding-project" }),
    });
    const task = document.querySelector(".benchmark-task");
    const kind = task.querySelector('[name="task-fixture-kind"]');
    kind.value = "workspace";
    // The kind's change is what enables the picker and the button.
    kind.dispatchEvent(new Event("change", { bubbles: true }));
    expect(task.querySelector('[data-action="materialize-fixture"]').disabled).toBe(false);
    task.querySelector('[name="task-fixture-scaffold"]').value = "python-coding-project";
    task.querySelector('[data-action="materialize-fixture"]').click();
    // The gateway call carries the picked scaffold.
    await Promise.resolve();
    await Promise.resolve();
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(call).toBeTruthy();
    expect(call[1].path).toBe("/api/v1/benchmark-authoring/fixture");
    expect(JSON.parse(call[1].body)).toEqual({ kind: "python-coding-project" });
    // The path field carries the SERVER's path — the one that is really there.
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(task.querySelector('[name="task-fixture-ref"]').value).toBe("fixtures/python-coding-project");
  });

  it("says so when no scaffold is picked", async () => {
    const task = document.querySelector(".benchmark-task");
    const kind = task.querySelector('[name="task-fixture-kind"]');
    kind.value = "workspace";
    kind.dispatchEvent(new Event("change", { bubbles: true }));
    task.querySelector('[name="task-fixture-scaffold"]').value = "";
    task.querySelector('[data-action="materialize-fixture"]').click();
    await Promise.resolve();
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(call).toBeFalsy();
  });
});

describe("add-command-policy — a task may need more than one runner", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.benchmarkAuthoring = { tool_catalog: [] };
    state.skills = [];
    if (modal.open) closeModal();
    resetBenchmarkEditorDirty();
    benchmarkModal();
  });

  it("adds a second allowed-command row", () => {
    const task = document.querySelector(".benchmark-task");
    expect(task.querySelectorAll(".command-policy-rule").length).toBe(1);
    task.querySelector('[data-action="add-command-policy"]').click();
    expect(task.querySelectorAll(".command-policy-rule").length).toBe(2);
  });

  it("removes the row its button belongs to", () => {
    const task = document.querySelector(".benchmark-task");
    task.querySelector('[data-action="add-command-policy"]').click();
    const rows = task.querySelectorAll(".command-policy-rule");
    rows[1].querySelector('[data-action="remove-command-policy"]').click();
    expect(task.querySelectorAll(".command-policy-rule").length).toBe(1);
  });
});

describe("the suite's unlock deletes its RUNS, not the suite", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    // The refresh after the mutation reads the results back; the mock's body
    // carries the shape the loader expects.
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ benchmarks: [], runs: [] }) }));
    // The unlock's post-mutation step looks the suite up in the loaded
    // results; the tab loads them before the affordance exists.
    state.benchmarkResults = { benchmarks: [], runs: [] };
    if (modal.open) closeModal();
  });

  const confirmTheSheet = async () => {
    const confirm = document.querySelector('#modal form[data-form="confirm"]');
    expect(confirm).not.toBeNull();
    confirm.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await new Promise((resolve) => setTimeout(resolve, 0));
  };

  it("'Delete runs…' calls the RUNS route, so the suite survives the unlock", async () => {
    const { clicks } = await import("./benchmark-authoring.js");
    clicks["delete-benchmark-runs"]({ target: { dataset: { benchmark: "oxmark-14" } } });
    // The confirm promises the suite stays — the request must agree.
    expect(document.querySelector("#modal").textContent).toContain("suite itself stays");
    await confirmTheSheet();
    const call = invokeMock.mock.calls.find(([, opts]) => opts?.method === "DELETE");
    expect(call).toBeTruthy();
    expect(call[1].path).toBe("/api/v1/benchmarks/oxmark-14/runs");
  });

  it("'Delete' (the suite itself) still calls the definition route", async () => {
    const { clicks } = await import("./benchmark-authoring.js");
    clicks["delete-benchmark-def"]({ target: { dataset: { benchmark: "oxmark-14" } } });
    await confirmTheSheet();
    const call = invokeMock.mock.calls.find(([, opts]) => opts?.method === "DELETE");
    expect(call).toBeTruthy();
    expect(call[1].path).toBe("/api/v1/benchmarks/oxmark-14");
  });
});
