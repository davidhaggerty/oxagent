// Benchmark-authoring-domain handlers: creating/editing/duplicating
// definitions, the task add/remove/move flow inside the editor modal, the run
// wizard (agent selection, launch, add-provider), and delete-definition. The
// benchmark form submit (createBenchmark) lives here too.
//
// `benchmarkEditorDirty` is the unsaved-changes flag owned by _internal.js; the
// add/remove/move handlers set it via markBenchmarkEditorDirty so the modal
// discard guard knows there's work to lose. Editor-opening handlers clear it
// via resetBenchmarkEditorDirty.
//
// Each click handler receives { event, target, sessionId }; each submit
// receives { event, form, data, id }.

import {
  state,
  agents,
  offeredProviders,
  providerHealthy,
  selectedBenchmarkDefinition,
  definitionHasRuns,
  requestRender,
} from "../state.js";
import { mutate, gateway, refreshBenchmarkTargets, refreshPierTargets } from "../api.js";
import {
  showToast,
  confirmModal,
  benchmarkModal,
  updateBenchmarkTaskCount,
  benchmarkTaskField,
  commandPolicyRow,
  verificationCommandRow,
  runWizardModal,
  launchBenchmark,
  defaultWizardTemperature,
  defaultWizardSamples,
  createBenchmark,
} from "../render.js";
import { resetBenchmarkEditorDirty, markBenchmarkEditorDirty, closeModalGuarded, benchmarkEditorOpen } from "./_internal.js";
import { createThread } from "./sessions.js";

function render() {
  requestRender();
}

// In-flight latch for the Run Wizard's Launch button. The launch POSTs a
// benchmark run and rides the async gateway round-trip; a fast double-click
// would otherwise fire two POSTs (two runs). The button is disabled + labeled
// for the duration; on failure it reverts so the user can retry.
let wizardLaunching = false;

// The chat-first authoring prefill: stops at the colon so the operator types
// the suite's subject (and can erase it for a blank conversation). The thread
// opens already in benchmark-engineer mode, so the agent starts from the
// authoring docs with no slash command typed.
const BENCHMARK_CREATE_PREFILL = "Create a benchmark suite: ";

export const clicks = {
  "create-example"() {
    benchmarkModal(true);
    resetBenchmarkEditorDirty();
  },
  // The Python Coding starter needs its fixture project materialized into the
  // configured workspace before the editor opens (the task's fixture_ref points
  // at it). Create it idempotently, then load the editor pre-filled with the
  // expected_output scoring rule wired to the scaffolded entry point.
  "create-python-benchmark"() {
    showToast("Preparing Python coding fixture…", "live");
    mutate(
      async () => { await gateway("/api/v1/benchmark-authoring/fixture", { method: "POST", body: { kind: "python-coding-project" } }); },
      async () => { benchmarkModal(false, "python-coding"); resetBenchmarkEditorDirty(); },
    );
  },
  // Add another verification command. The backend stores one command per
  // entry, and the harness only accepts the programs the authoring catalog
  // lists — so the program is picked, not typed.
  "add-verification-command"({ target }) {
    const list = target.closest(".benchmark-task")?.querySelector(".verify-command-list");
    if (!list) return;
    const programs = state.benchmarkAuthoring?.verification?.allowed_programs || [];
    list.insertAdjacentHTML("beforeend", verificationCommandRow("", programs));
    markBenchmarkEditorDirty();
  },
  // Remove one verification command row.
  "remove-verification-command"({ target }) {
    const row = target.closest(".verify-command-rule");
    if (!row) return;
    row.remove();
    markBenchmarkEditorDirty();
  },
  // Add another allowed-command policy. The backend stores a LIST, and a task
  // that needs two runners (`uv run pytest` AND `npm test`) could not say so
  // while the editor showed a single rule.
  "add-command-policy"({ target }) {
    const list = target.closest(".benchmark-task")?.querySelector(".command-policy-list");
    if (!list) return;
    list.insertAdjacentHTML("beforeend", commandPolicyRow({}, list.querySelectorAll(".command-policy-rule").length));
    markBenchmarkEditorDirty();
  },
  // Remove one allowed-command policy row.
  "remove-command-policy"({ target }) {
    const row = target.closest(".command-policy-rule");
    if (!row) return;
    row.remove();
    markBenchmarkEditorDirty();
  },
  // Materialize the picked fixture scaffold into the workspace and point the
  // task at the path the server hands back. A path that is not there fails at
  // RUN time as a cell that could not start — the error arrives long after
  // the field that caused it, so the path comes from the server that writes
  // the fixture.
  "materialize-fixture"({ target }) {
    const task = target.closest(".benchmark-task");
    if (!task) return;
    const scaffold = task.querySelector('[name="task-fixture-scaffold"]')?.value || "";
    if (!scaffold) {
      showToast("Pick a fixture scaffold first — Materialize writes it into the workspace.", "warn");
      return;
    }
    mutate(async () => {
      const result = await gateway("/api/v1/benchmark-authoring/fixture", { method: "POST", body: { kind: scaffold } });
      const ref = result?.fixture_ref || "";
      const input = task.querySelector('[name="task-fixture-ref"]');
      if (input && ref) input.value = ref;
      showToast(ref ? `Fixture ready — ${ref}` : "Fixture written into the workspace.", "info");
    });
  },
  // Template-backed starters: the two newer fixture scaffolds ship
  // as full benchmark templates, so the affordance instantiates them
  // server-side instead of seeding the editor — round-tripping their tasks
  // through the form would rely entirely on preservation for the wiring that
  // makes them what they are. The fixture still materializes first: run-time
  // fixture_ref resolves under the workspace root, and an unmaterialized
  // fixture is a floor-! artifact (ledger F7). The welcome surface only
  // renders with zero definitions, so the template id cannot collide with an
  // existing one.
  "create-template-benchmark"({ target }) {
    const template = target.dataset.template;
    if (!template) return;
    showToast(`Creating ${template} from its template…`, "live");
    mutate(async () => {
      await gateway("/api/v1/benchmark-authoring/fixture", { method: "POST", body: { kind: template } });
      await gateway("/api/v1/benchmarks", { method: "POST", body: { template } });
    });
  },
  // Opens the run wizard from a definition card. The wizard itself is the seam
  // between authoring (the definition) and runs (launching), but it's reached
  // from the definition surface, so it lives in the authoring domain.
  async "run-benchmark"({ target }) {
    // Both rosters ride the wizard: the run targets (provider profiles + the
    // `pier:` ids) and the external target detail the editor writes. A failed
    // fetch opens the wizard without it — provider targets always render.
    await Promise.all([refreshBenchmarkTargets(), refreshPierTargets()]);
    runWizardModal(target.dataset.benchmark);
  },
  "wizard-toggle-agent"({ target }) {
    const agentId = target.dataset.agent;
    if (!state.runWizardAgents) state.runWizardAgents = [];
    const idx = state.runWizardAgents.indexOf(agentId);
    if (idx >= 0) state.runWizardAgents.splice(idx, 1);
    else state.runWizardAgents.push(agentId);
    if (state.runWizardBenchmarkId) runWizardModal(state.runWizardBenchmarkId);
  },
  "wizard-select-all"() {
    // The grid's own roster: an archived profile is not offered, so the bulk
    // pick must not sweep one in either — it would launch a retired slug into
    // every task of the run.
    const allProviders = offeredProviders();
    const allAgents = agents();
    state.runWizardAgents = allProviders
      .filter((p) => {
        const live = allAgents.find((a) => a.agent_id === p.agent_id);
        // Shared compose (state/format.js) — the same readiness definition as
        // the wizard grid and the Providers modal badges.
        return providerHealthy(p, live);
      })
      .map((p) => p.agent_id);
    if (state.runWizardBenchmarkId) runWizardModal(state.runWizardBenchmarkId);
  },
  "wizard-select-none"() {
    state.runWizardAgents = [];
    if (state.runWizardBenchmarkId) runWizardModal(state.runWizardBenchmarkId);
  },
  "wizard-more-toggle"() {
    // Record the post-toggle open: a selection toggle re-renders the whole
    // modal, and morphdom syncs the open attribute from the template — so
    // the operator's folded-open state must live in state, not the DOM.
    const details = document.querySelector("details.wizard-more");
    state.runWizardMoreOpen = Boolean(details?.open);
  },
  "wizard-launch"({ target }) {
    const benchmarkId = target.dataset.benchmark;
    const selected = [...(state.runWizardAgents || [])];
    if (wizardLaunching) return;
    wizardLaunching = true;
    // Disable + relabel the button for the POST's duration so a second click
    // can't double-launch; reverts on failure (the modal stays open, the user
    // can retry). On success the modal closes and the button detaches.
    const idleLabel = target.textContent;
    target.disabled = true;
    if (idleLabel?.trim()) target.textContent = "Launching…";
    Promise.resolve(launchBenchmark(
      benchmarkId,
      selected,
      state.runWizardTemperature ?? defaultWizardTemperature(),
      state.runWizardMaxTurns,
      state.runWizardSamples ?? defaultWizardSamples(),
      state.runWizardReasoning,
      state.runWizardCellConcurrency ?? null,
      state.runWizardRunName || "",
    )).finally(() => {
      wizardLaunching = false;
      target.disabled = false;
      if (target.isConnected && idleLabel?.trim()) target.textContent = idleLabel;
    });
  },
  // Chat-first authoring: New Benchmark opens a fresh thread already in
  // benchmark-engineer mode (system-prompt preset + domain tools armed) with
  // the composer focused on the creation prefill. The editor modal is the
  // fields surface — reached from here (Build by hand) or a definition's
  // Edit fields.
  "new-benchmark"() {
    void createThread({ armBenchmark: true, draft: BENCHMARK_CREATE_PREFILL });
  },
  "new-benchmark-form"() {
    benchmarkModal();
    resetBenchmarkEditorDirty();
  },
  // Refine a stored suite in chat: a benchmark-mode thread whose prefill names
  // the suite by id so the agent reads the stored definition
  // (benchmark_inspect get_definition) instead of guessing it. A locked suite
  // (it has runs) saves its revision under a new id, matching the editor's
  // edit-as-copy path.
  "refine-benchmark-in-chat"({ target }) {
    const benchmarkId = target.dataset.benchmark;
    const definition = selectedBenchmarkDefinition(benchmarkId);
    if (!definition) {
      showToast("That benchmark is no longer available.", "info");
      return;
    }
    const name = definition.name || definition.benchmark_id;
    const draft = definitionHasRuns(benchmarkId)
      ? `Edit the benchmark suite “${name}” (\`${benchmarkId}\`). It has runs, so save the revised suite under a new id: `
      : `Edit the benchmark suite “${name}” (\`${benchmarkId}\`): `;
    void createThread({ armBenchmark: true, draft });
  },
  // The editor's chat handoff: the stated description becomes the first
  // message of a benchmark-mode thread. The form's fields are not carried
  // over, so the guarded close asks before discarding typed work; a declined
  // discard leaves the form and never creates a thread.
  "describe-benchmark-in-chat"({ target }) {
    const form = target.closest("form");
    const textarea = form?.querySelector('[name="draft-description"]');
    const description = textarea?.value.trim() || "";
    if (!description) {
      showToast("Describe the benchmark first — the description starts the chat.", "warn");
      textarea?.focus();
      return;
    }
    closeModalGuarded();
    if (benchmarkEditorOpen()) return;
    void createThread({ armBenchmark: true, draft: description });
  },
  "add-benchmark-task"() {
    const tasks = document.querySelector(".benchmark-tasks");
    tasks.insertAdjacentHTML("beforeend", benchmarkTaskField(tasks.children.length));
    updateBenchmarkTaskCount();
    markBenchmarkEditorDirty();
    const newCard = tasks.lastElementChild;
    const textarea = newCard.querySelector("textarea");
    // Focus + scroll the new card into view. On a long task list the appended
    // card renders below the fold; without scrollIntoView the focus jump lands
    // the caret somewhere the user can't see.
    if (textarea) {
      textarea.focus();
      // "auto" under prefers-reduced-motion — the CSS reduce block kills
      // animations/transitions, but a JS scrollIntoView option bypasses it.
      const reduceMotion = window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches;
      newCard.scrollIntoView({ behavior: reduceMotion ? "auto" : "smooth", block: "nearest" });
    }
  },
  "remove-benchmark-task"({ target }) {
    const tasks = document.querySelectorAll(".benchmark-task");
    if (tasks.length > 1) target.closest(".benchmark-task").remove();
    updateBenchmarkTaskCount();
    markBenchmarkEditorDirty();
  },
  "move-task-up"({ target }) {
    // Reorder by swapping DOM nodes, then refresh the count. A native DOM swap
    // preserves focus and input values (unlike an innerHTML rebuild), so an
    // in-progress edit survives the move.
    const task = target.closest(".benchmark-task");
    if (!task) return;
    if (task.previousElementSibling) task.parentNode.insertBefore(task, task.previousElementSibling);
    updateBenchmarkTaskCount();
    markBenchmarkEditorDirty();
  },
  "move-task-down"({ target }) {
    const task = target.closest(".benchmark-task");
    if (!task) return;
    if (task.nextElementSibling) task.parentNode.insertBefore(task.nextElementSibling, task);
    updateBenchmarkTaskCount();
    markBenchmarkEditorDirty();
  },
  "remove-task-attachment"({ target }) {
    // The row carries the attachment's full JSON (data-attachment); removing
    // the row removes it from the preserved set on the next save.
    const row = target.closest("[data-attachment]");
    if (!row) return;
    row.remove();
    markBenchmarkEditorDirty();
  },
  "delete-benchmark-def"({ target }) {
    const benchmarkId = target.dataset.benchmark;
    confirmModal({
      title: "Delete benchmark?",
      message: `“${benchmarkId}” and all of its runs will be permanently deleted.`,
      confirmLabel: "Delete",
      destructive: true,
      onConfirm: () => {
        showToast("Deleting benchmark…", "live");
        mutate(() => gateway(`/api/v1/benchmarks/${encodeURIComponent(benchmarkId)}`, { method: "DELETE" }));
      },
    });
  },
  "delete-benchmark-runs"({ target }) {
    const benchmarkId = target.dataset.benchmark;
    confirmModal({
      title: "Delete this suite's runs?",
      message: `Every run of “${benchmarkId}” will be permanently deleted — task results, scorecards, and each run's hidden sessions. The suite itself stays and becomes editable.`,
      confirmLabel: "Delete runs",
      destructive: true,
      onConfirm: () => {
        showToast("Deleting runs…", "live");
        // The RUNS route, not the definition route: this is the unlock, and
        // the suite (its tasks, prompts, scoring rules) must survive it.
        // `DELETE /api/v1/benchmarks/:id` deletes the DEFINITION — the
        // promise the confirm makes is the opposite.
        // The mutate refresh reloads has_runs, so once it settles the suite is
        // genuinely unlocked and edit mode is the honest mode to open.
        mutate(() => gateway(`/api/v1/benchmarks/${encodeURIComponent(benchmarkId)}/runs`, { method: "DELETE" })).then(() => {
          const definition = selectedBenchmarkDefinition(benchmarkId);
          if (definition) {
            benchmarkModal({ mode: "edit", definition });
            resetBenchmarkEditorDirty();
          }
        });
      },
    });
  },
  "edit-benchmark"({ target }) {
    const definition = selectedBenchmarkDefinition(target.dataset.benchmark);
    if (!definition) {
      showToast("That benchmark is no longer available.", "info");
      return;
    }
    // A definition with runs is immutable server-side. Opening it in edit mode
    // anyway would let the user change fields only to hit a rejected save, so a
    // locked definition edits as a copy instead — same editor, fresh id, saved
    // as a new suite. The definition drill-in's Edit button already routes here.
    const locked = definitionHasRuns(target.dataset.benchmark);
    benchmarkModal({ mode: locked ? "duplicate" : "edit", definition });
    resetBenchmarkEditorDirty();
  },
  "duplicate-benchmark"({ target }) {
    const definition = selectedBenchmarkDefinition(target.dataset.benchmark);
    if (!definition) {
      showToast("That benchmark is no longer available.", "info");
      return;
    }
    benchmarkModal({ mode: "duplicate", definition });
    resetBenchmarkEditorDirty();
  },
};

export const submits = {
  benchmark({ event, form, data }) {
    createBenchmark(form, data, event.submitter?.value === "run", event.submitter?.value);
  },
};
