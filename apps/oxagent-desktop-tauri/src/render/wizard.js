// The benchmark run wizard (pick models → launch).

// Launch defaults per the operator's standing directive: the
// interactive-standard temperature 1.0 — an explicit 0 stays the greedy
// opt-in — and one sample per cell (raise it for maj@k voting).
// `[gateway.runtime] benchmark_default_samples` still wins when the operator
// set it; `gatewaySettings` is fetched at boot.
export function defaultWizardTemperature() {
  return 1;
}

export function defaultWizardSamples() {
  const configured = Number(state.gatewaySettings?.benchmark_default_samples);
  return Number.isFinite(configured) && configured >= 1 ? Math.floor(configured) : 1;
}

/// The "more" disclosure's one-line truth: the ACTIVE launch values, not the
/// theory — the same numbers the dials hold, restated so folding hides
/// nothing the operator would need to catch a surprise (directive 4).
function wizardDefaultsLine(temperature, maxTurns, cellConcurrency, samples) {
  return `temperature ${temperature} · max turns ${maxTurns ?? "task default"} · cells ${cellConcurrency} · samples ${samples}`;
}

/// Keep that line truthful while the operator edits inside the folded
/// dials — a text-node update, no re-render, so input focus survives.
export function refreshWizardMoreSummary() {
  const summary = document.querySelector("[data-wizard-more-summary]");
  if (!summary) return;
  summary.textContent = wizardDefaultsLine(
    state.runWizardTemperature ?? defaultWizardTemperature(),
    state.runWizardMaxTurns,
    state.runWizardCellConcurrency ?? defaultWizardCellConcurrency(state.benchmarkResults?.benchmarks?.find((b) => b.benchmark_id === state.runWizardBenchmarkId)),
    state.runWizardSamples ?? defaultWizardSamples(),
  );
}

/// The cell fan-out a launch will use if the operator leaves the field alone:
/// the benchmark definition's own default, else the gateway setting, else 1.
/// The wizard pre-fills it so the launch screen states the width instead of
/// hiding a machine-wide knob behind a run the operator is about to pay for.
export function defaultWizardCellConcurrency(benchmark) {
  const definition = Number(benchmark?.cell_concurrency);
  if (Number.isFinite(definition) && definition >= 1) return Math.floor(definition);
  const configured = Number(state.gatewaySettings?.benchmark_cell_concurrency);
  return Number.isFinite(configured) && configured >= 1 ? Math.floor(configured) : 1;
}

import { state, esc, pill, agents, offeredProviders, archivedProviderIds, providerHealthy, setCenterTab, endpointLabel, profileLabel, modelDetail } from "../state.js";
import { gateway, mutate, refreshAll } from "../api.js";
import { brainMark, showModal, showToast, closeModal, modalHead, statusLight } from "./_internal.js";
import { icon as svgIcon } from "../lib/icons.js";

export function runWizardModal(benchmarkId) {
  const benchmark = state.benchmarkResults?.benchmarks?.find((b) => b.benchmark_id === benchmarkId);
  const allAgents = agents();
  // Archived profiles are retired models: the catalog keeps their rows so
  // recorded runs, logs, and artifacts still resolve (the Providers modal lists
  // them apart), but no surface OFFERS them. The grid is an offer surface, so
  // it reads the offered set — a retired slug must not sit here as a card the
  // operator can click into a run.
  const allProviders = offeredProviders();
  const hasProviders = allProviders.length > 0;
  // External harness targets (`pier:<name>` — the container harness runs the
  // task and its verifier owns the score). Fetched when the wizard opens; an
  // empty roster just omits the section.
  const externalTargets = (state.benchmarkTargets || []).filter(
    (target) => typeof target?.id === "string" && target.id.startsWith("pier:"),
  );
  const hasExternalTargets = externalTargets.length > 0;
  // A benchmark whose every task is `fixture_kind = "external"` can only be run
  // by an external target: the cell skips host workspace prep and scores from
  // the harness verifier's reward, so an in-process profile fails every task it
  // is pointed at. Offering it would be offering an option that cannot succeed,
  // so the provider grid is not rendered at all for one of these.
  const isExternalBenchmark = Array.isArray(benchmark?.tasks)
    && benchmark.tasks.length > 0
    && benchmark.tasks.every((task) => task?.fixture_kind === "external");
  // Human-reviewed tasks: scoring hands the verdict to a person. Their cells
  // finish unscored and wait for the operator's 1–10 rating (excluded from the
  // pass rate until then), so the launch surface must say so — and the sample
  // estimate must not promise a majority vote that no machine will take.
  const humanReviewTasks = (benchmark?.tasks || []).filter((task) => task?.scoring_rules?.human_review === true);
  const isHumanReview = humanReviewTasks.length > 0;
  // The same readiness compose the grid badges and the handler use — when zero
  // providers are healthy, Select All Healthy is a dead click (it would select
  // Nothing), so the button disables and says why.
  const healthyProviderCount = allProviders.filter((p) =>
    providerHealthy(p, allAgents.find((a) => a.agent_id === p.agent_id)),
  ).length;

  // Initialize wizard selection state.
  if (!state.runWizardBenchmarkId || state.runWizardBenchmarkId !== benchmarkId) {
    state.runWizardBenchmarkId = benchmarkId;
    state.runWizardAgents = [];
    state.runWizardTemperature = defaultWizardTemperature();
    state.runWizardMaxTurns = null;
    state.runWizardSamples = defaultWizardSamples();
    state.runWizardReasoning = null;
    state.runWizardCellConcurrency = defaultWizardCellConcurrency(benchmark);
    state.runWizardRunName = "";
    state.runWizardMoreOpen = false;
  }

  // A profile archived before this open — or while the modal sat open — leaves
  // no card to toggle, so its stale pick would ride a launch the grid no longer
  // shows. Picks naming no profile at all (the `pier:` external targets) are
  // not archived rows and stay.
  const retiredAgentIds = new Set(archivedProviderIds());
  const selectedAgents = (state.runWizardAgents || []).filter((agentId) => !retiredAgentIds.has(agentId));
  state.runWizardAgents = selectedAgents;
  const selectedCount = selectedAgents.length;
  const temperature = state.runWizardTemperature ?? defaultWizardTemperature();
  const maxTurns = state.runWizardMaxTurns;
  const samples = state.runWizardSamples ?? defaultWizardSamples();
  const cellConcurrency = state.runWizardCellConcurrency ?? defaultWizardCellConcurrency(benchmark);
  const reasoning = state.runWizardReasoning || "";
  const runName = state.runWizardRunName || "";

  const modelGrid = hasProviders && !isExternalBenchmark ? wizardModelGrid(allProviders, allAgents, selectedAgents) : wizardNoProviders();
  // The banner fires only when NEITHER surface has anything to run — and never
  // on an external-only benchmark, which has its own empty state (it can only
  // run on an external target, so "no models configured" is the wrong advice).
  const showProviderBanner = !isExternalBenchmark && !hasProviders && !hasExternalTargets;
  const canLaunch = selectedCount > 0 && (isExternalBenchmark ? hasExternalTargets : (hasProviders || hasExternalTargets));


  const taskCount = typeof benchmark?.tasks?.length === "number" ? benchmark.tasks.length : null;
  // Safety: if the benchmark definition isn't loaded (re-run after a task list
  // was deleted) we can't count tasks or estimate evaluations — render an
  // honest "unknown" instead of "? tasks × N = NaN evaluations".
  const taskLabel = taskCount === null ? "Unknown task count" : `${taskCount} ${taskCount === 1 ? "task" : "tasks"}`;
  // With samples > 1 each task × model cell runs k times and passes on a
  // majority vote — except in a human-reviewed benchmark, where no machine
  // vote exists: every execution lands in the review queue as its own verdict.
  const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
  const cells = taskCount * selectedCount * samples;
  const estLabel = selectedCount > 0 && taskCount !== null
    ? samples > 1
      ? isHumanReview
        ? `${plural(taskCount, "task")} × ${plural(selectedCount, "model")} × ${plural(samples, "sample")} = ${plural(cells, "human verdict")} (each rated, no majority vote)`
        : `${plural(taskCount, "task")} × ${plural(selectedCount, "model")} × ${plural(samples, "sample")} = ${plural(cells, "model run")} (majority vote)`
      : isHumanReview
        ? `${plural(taskCount, "task")} × ${plural(selectedCount, "model")} = ${plural(cells, "result")} awaiting your verdict`
        : `${plural(taskCount, "task")} × ${plural(selectedCount, "model")} = ${plural(cells, "evaluation")}`
    : taskLabel;

  // The effective per-cell budgets, from the tasks themselves — a blank
  // run-level max-turns override means each task's own budget applies. Mixed
  // budgets show as a range; a task without a cap is simply not named.
  // Minutes read fine under an hour; at the 4-h ceiling only "240 min" wouldn't.
  const cellWallTime = (seconds) => {
    const minutes = Math.round(seconds / 60);
    return minutes >= 120 ? `${Math.round((minutes / 60) * 10) / 10} h` : `${minutes} min`;
  };
  const turnBudgets = [...new Set(humanReviewTasks.map((task) => (maxTurns ?? task.max_iterations) ?? null))].filter((value) => value !== null);
  const timeoutBudgets = [...new Set(humanReviewTasks.map((task) => task.timeout_seconds).filter((value) => value != null))];
  const humanReviewNote = [
    humanReviewTasks.length === taskCount
      ? "Every task is human-reviewed"
      : `${humanReviewTasks.length} of ${taskCount} tasks are human-reviewed`,
    "cells finish unscored and wait for your 1–10 verdict — out of the pass rate until rated",
    turnBudgets.length === 1 ? `turn budget ${turnBudgets[0]}/cell` : turnBudgets.length > 1 ? `turn budgets ${Math.min(...turnBudgets)}–${Math.max(...turnBudgets)}/cell` : "",
    timeoutBudgets.length === 1 ? `time cap ${cellWallTime(timeoutBudgets[0])}/cell` : timeoutBudgets.length > 1 ? `time caps ${cellWallTime(Math.min(...timeoutBudgets))}–${cellWallTime(Math.max(...timeoutBudgets))}/cell` : "",
  ].filter(Boolean).join("; ") + ".";

  // Compose the subtitle from plain (unescaped) values; modalHead escapes it.
  const benchName = benchmark?.name || benchmarkId || "";
  const subtitle = benchmark?.description ? `${benchName} — ${benchmark.description}` : benchName;
  showModal(`
    ${modalHead({ title: "Choose Models", subtitle, eyebrow: "RUN BENCHMARK" })}
    ${showProviderBanner ? `<div class="wizard-setup-banner"><strong>No models configured.</strong><p>Add at least one model to run benchmarks.</p><button type="button" class="primary" data-action="wizard-add-provider">+ Add model</button></div>` : ""}
    <div class="wizard-body">
      ${isExternalBenchmark ? externalOnlySection(externalTargets, selectedAgents) : `
      <div class="wizard-models-section">
        <div class="wizard-section-head">
          <div><h3>Select models to evaluate</h3><p>Pick multiple models to compare them head-to-head.</p></div>
          ${hasProviders ? `<div class="wizard-select-all"><button type="button" data-action="wizard-select-all" ${healthyProviderCount === 0 ? "disabled" : ""} title="Select every provider the grid badges as ready">Select All Healthy</button>${healthyProviderCount === 0 ? `<span class="wizard-select-all-reason">No healthy providers</span>` : ""}<button type="button" data-action="wizard-select-none">Clear</button></div>` : ""}
        </div>
        <div class="wizard-models">${modelGrid}</div>
      </div>
      ${externalTargetsSection(externalTargets, selectedAgents)}`}
      <div class="wizard-footer">
        <div class="wizard-summary">
          <span class="hint">${esc(estLabel)}</span>
          ${isHumanReview ? `<span class="pill review" title="Every finished cell waits for your 1–10 verdict and stays out of the pass rate until rated.">human-reviewed</span>` : ""}
          ${selectedCount > 0 ? `${pill(`${selectedCount} model${selectedCount === 1 ? "" : "s"} selected`)}` : `<span class="hint">Select at least one model to launch.</span>`}
        </div>
        ${wizardNoteLane(isExternalBenchmark, isHumanReview, humanReviewNote)}
        <div class="wizard-settings">
          <label class="wizard-setting">
            <span>Run name<small>Optional — names this run on every surface.</small></span>
            <input type="text" data-input="wizard-run-name" value="${esc(runName)}" placeholder="e.g. baseline arm" maxlength="200" autocomplete="off">
          </label>
          <details class="wizard-more"${state.runWizardMoreOpen ? " open" : ""}>
            <summary data-action="wizard-more-toggle">More launch settings<span class="wizard-more-defaults" data-wizard-more-summary>${esc(wizardDefaultsLine(temperature, maxTurns, cellConcurrency, samples))}</span></summary>
            <div class="wizard-more-settings">
          ${isExternalBenchmark ? "" : `
          <label class="wizard-setting">
            <span>Temperature<small>1 = the interactive standard; 0 = greedy.</small></span>
            <input type="number" data-input="wizard-temperature" step="0.1" min="0" max="2" value="${esc(temperature)}">
          </label>
          <label class="wizard-setting">
            <span>Max turns<small>Blank = the task's own turn budget.</small></span>
            <input type="number" data-input="wizard-max-turns" min="1" step="1" placeholder="default"${maxTurns != null ? ` value="${esc(maxTurns)}"` : ""}>
          </label>
          <label class="wizard-setting">
            <span title="Fan-out buys wall clock, not tokens.">Cells in parallel<small>1–4 — the definition's default, else the gateway setting.</small></span>
            <input type="number" data-input="wizard-cell-concurrency" min="1" max="4" step="1" value="${esc(cellConcurrency)}">
          </label>`}
          <label class="wizard-setting">
            <span>Samples<small>1 = one verdict per cell; raise for majority vote.</small></span>
            <input type="number" data-input="wizard-samples" min="1" step="1" value="${esc(samples)}">
          </label>
          ${hasExternalTargets ? `
          <label class="wizard-setting">
            <span>Reasoning<small>Pier targets only — replaces the target's configured effort for this run.</small></span>
            <select data-input="wizard-reasoning">
              <option value="">target default</option>
              ${["off", "minimal", "low", "medium", "high", "max"].map((effort) => `<option value="${effort}"${reasoning === effort ? " selected" : ""}>${effort}</option>`).join("")}
            </select>
          </label>` : ""}
            </div>
          </details>
        </div>
        <div class="button-row">
          <button type="button" data-action="close-modal">Cancel</button>
          <button type="button" class="primary" data-action="wizard-launch" data-benchmark="${esc(benchmarkId)}" ${canLaunch ? "" : "disabled"}>${svgIcon("rocket")} Launch Benchmark</button>
        </div>
      </div>
    </div>`);
}

function wizardModelGrid(allProviders, allAgents, selectedAgents) {
  const connections = state.providerConfig?.connections || [];
  // Group the cards by the endpoint each profile runs on, so a
  // provider's models sit together under one heading: the endpoint
  // is named once per group instead of repeated on every card, and a
  // model that landed on the wrong endpoint reads as the odd card
  // under a heading it does not belong to.
  const groups = new Map();
  for (const provider of allProviders) {
    const endpoint = endpointLabel(provider, connections);
    if (!groups.has(endpoint)) groups.set(endpoint, []);
    groups.get(endpoint).push(provider);
  }
  return [...groups.entries()].map(([endpoint, groupProviders]) => `
    <section class="wizard-model-group">
      <h4 class="wizard-model-group-label">${esc(endpoint)}</h4>
      <div class="wizard-model-grid">${groupProviders.map((provider) => wizardModelCard(provider, allAgents, selectedAgents)).join("")}</div>
    </section>`).join("");
}

function wizardModelCard(provider, allAgents, selectedAgents) {
  const agentId = provider.agent_id;
  const live = allAgents.find((a) => a.agent_id === agentId);
  // Shared compose (state/format.js): the same readiness definition as the
  // Providers modal's rows, and the same status light for it (render/
  // _internal.js) — one vocabulary for "ready" across both surfaces.
  const healthy = providerHealthy(provider, live);
  const isSelected = selectedAgents.includes(agentId);
  const name = profileLabel(provider) || agentId;
  // The model detail line drops out when the label already states it (an
  // auto-labeled profile is named for its model) — the card then leads
  // with the name instead of printing the model twice.
  const modelLabel = provider.model ? modelDetail(provider) : "no model set";
  return `<button type="button" class="wizard-model-card ${isSelected ? "selected" : ""} ${healthy ? "" : "unhealthy"}" data-action="wizard-toggle-agent" data-agent="${esc(agentId)}" aria-pressed="${isSelected}">
      <div class="wizard-model-head">
        <span class="wizard-check">${isSelected ? svgIcon("check") : ""}</span>
        <span class="wizard-model-name" title="${esc(name)}">${esc(name)}</span>
        ${brainMark(provider.role)}
        ${statusLight(healthy)}
      </div>
      <div class="wizard-model-detail">
        ${modelLabel ? `<small class="wizard-model-id" title="${esc(modelLabel)}">${esc(modelLabel)}</small>` : ""}
      </div>
    </button>`;
}

function wizardNoProviders() {
  return `<div class="wizard-empty"><p>No providers available.</p><p class="hint">Configure a model provider first to run benchmarks.</p></div>`;
}

function wizardExternalCard(target, selectedAgents) {
  const isSelected = selectedAgents.includes(target.id);
  return `<button type="button" class="wizard-model-card ${isSelected ? "selected" : ""}" data-action="wizard-toggle-agent" data-agent="${esc(target.id)}" aria-pressed="${isSelected}">
      <div class="wizard-model-head">
        <span class="wizard-check">${isSelected ? svgIcon("check") : ""}</span>
        <span class="wizard-model-name" title="${esc(target.id)}">${esc(target.id)}</span>
      </div>
      <div class="wizard-model-detail">
        ${target.model ? `<small class="wizard-model-id" title="${esc(target.model)}">${esc(target.model)}</small>` : ""}
        <small class="wizard-model-type">external container harness</small>
      </div>
    </button>`;
}

/// The external-target section for a mixed benchmark: cards plus the entry
/// point into the target editor. Omitted entirely when the host has none — a
/// nonexistent surface is quieter than an empty one.
function externalTargetsSection(externalTargets, selectedAgents) {
  if (!externalTargets.length) return "";
  return `
      <div class="wizard-models-section">
        <div class="wizard-section-head">
          <div><h3>External harness targets</h3><p>Tasks run inside the external container harness — its verifier owns the score.</p></div>
          <div class="wizard-select-all"><button type="button" data-action="new-pier-target">New / edit targets…</button></div>
        </div>
        <div class="wizard-model-grid">${externalTargets.map((target) => wizardExternalCard(target, selectedAgents)).join("")}</div>
      </div>`;
}

/// An external-only benchmark's whole target surface. The provider grid is gone
/// (no in-process model can run these tasks), so this section has to carry the
/// empty state itself — naming the editor, never a config file to hand-edit.
function externalOnlySection(externalTargets, selectedAgents) {
  if (externalTargets.length) return externalTargetsSection(externalTargets, selectedAgents);
  return `
      <div class="wizard-models-section">
        <div class="wizard-section-head">
          <div><h3>External harness targets</h3><p>Every task in this benchmark runs inside the external container harness — its verifier owns the score, and an in-process model cannot run them.</p></div>
        </div>
        <div class="wizard-empty">
          <p>No external target is configured on this host.</p>
          <p class="hint">${esc(externalHarnessHint())}</p>
          <button type="button" class="primary" data-action="new-pier-target">+ New external target</button>
        </div>
      </div>`;
}

/// Why there is no target to pick, in the order the operator would hit it:
/// the roster never loaded, the section is off, or its paths are unset.
function externalHarnessHint() {
  const harness = state.pierTargets?.harness;
  if (harness && !harness.enabled) {
    return "This host's Pier harness is off. A target added here is kept, but nothing runs until [benchmark.pier] is armed — its project/dataset/runs paths are machine-specific, so they are set once by hand.";
  }
  if (harness && !harness.configured) {
    return "[benchmark.pier] has no dataset/run paths yet — set those once, then add targets here.";
  }
  return "Add one here — name it, point it at a model, and give it the harness's arguments. No config edit or restart needed.";
}

/// The wizard's explainer notes share ONE full-width lane above the settings
/// row: inside that flex row a prose block was a squeezed flex item and read
/// One word per line. Hover-only clauses fold into `title`s per
/// the standing prose diet (directive 3).
function wizardNoteLane(isExternalBenchmark, isHumanReview, humanReviewNote) {
  const notes = [];
  if (isExternalBenchmark) {
    const externalNote = "Temperature, turn budget, and cell fan-out belong to the harness — a pier target's args carry them.";
    notes.push(`<p class="hint wizard-setting-note" title="A run-level override never reaches inside its container.">${esc(externalNote)}</p>`);
  }
  if (isHumanReview) {
    notes.push(`<p class="hint wizard-setting-note">${esc(humanReviewNote)}</p>`);
  }
  return notes.length ? `<div class="wizard-note-lane">${notes.join("")}</div>` : "";
}

export async function launchBenchmark(benchmarkId, agentIds, temperature = defaultWizardTemperature(), maxTurns = null, samples = defaultWizardSamples(), reasoning = null, cellConcurrency = null, runName = "") {
  const targets = agentIds.length > 0 ? agentIds : [];
  const name = String(runName || "").trim();
  showToast("Benchmark launching…", "live");
  await mutate(async () => {
    const body = { agents: targets, temperature, samples };
    if (maxTurns != null) body.max_turns = maxTurns;
    if (reasoning) body.reasoning_effort = reasoning;
    // Omitted means "take the definition's default, else the gateway
    // setting" — a null from the wizard is a real answer, not a zero.
    if (cellConcurrency != null) body.cell_concurrency = cellConcurrency;
    const result = await gateway(`/api/v1/benchmarks/${encodeURIComponent(benchmarkId)}/runs`, {
      method: "POST",
      body,
    });
    // The run's NAME, given while it starts. Every surface that shows a run
    // names it by the operator's own word for it (the shared run identity),
    // so the name belongs to the surface that starts the run — not to a
    // second trip to the lab panel's Rename once the run is on screen.
    const runId = result?.run?.run_id || result?.run_id || "";
    if (runId && name) {
      await gateway(`/api/v1/benchmark-runs/${encodeURIComponent(runId)}`, {
        method: "PATCH",
        body: { label: name },
      });
    }
  }, async () => {
    closeModal();
    state.runWizardBenchmarkId = null;
    state.runWizardAgents = [];
    state.runWizardTemperature = defaultWizardTemperature();
    state.runWizardMaxTurns = null;
    state.runWizardSamples = defaultWizardSamples();
    state.runWizardReasoning = null;
    state.runWizardRunName = "";
    state.runWizardMoreOpen = false;
    setCenterTab("benchmarks");
    await refreshAll();
  });
}
