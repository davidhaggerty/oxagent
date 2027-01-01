// The read-only definition drill-in view (every task with its prompt, scoring,
// tools, and limits) plus the definition *card* shown in the Lab panel grid.
// `definitionCardActions` is exported because tests assert on its kebab markup;
// `benchmarkDefinitionCard` is private here and imported by lab-panel.js (its
// sole caller). Imports `taskFactsTrail` and `taskPromptDisclosure` from
// scorecard.js — the two views share the task's facts trail and prompt
// disclosure rather than duplicating them, so they cannot show different
// facts (or different prompt geometry) about the same task.

import { state, esc, chatTimeText, empty, selectedBenchmarkDefinition, definitionHasRuns } from "../../state.js";
import { icon as svgIcon } from "../../lib/icons.js";
import { taskFactsTrail, taskPromptDisclosure } from "./scorecard.js";
import { benchmarkSubpage, notAvailableSubpage } from "./_shell.js";
import { benchmarkDefinitionMenuItems, menuItemButton } from "../_internal.js";

// The drill-in view for a benchmark definition: lists every task with its
// prompt, scoring rule, allowed tools/skills, and limits. Read-only — the
// suite is refined in chat (Refine in chat) or field by field in the
// authoring editor (Edit fields). Uses the shared subpage shell for the
// header/strip/transcript chrome.
export function renderBenchmarkDefinition() {
  const definition = selectedBenchmarkDefinition(state.benchmarkDetailView);
  if (!definition) {
    // Definition was deleted or isn't loaded — show an inline notice rather
    // than silently toasting and swapping back to chat.
    notAvailableSubpage("That benchmark is no longer available. It may have been deleted.", "Definition");
    return;
  }
  const tasks = definition.tasks || [];
  // Chat-appropriate recency: "Updated 9:05 AM" for today,
  // "Updated Aug 1 · 7:33 PM" this year, the date for older — the rail got
  // The same convention in.
  const updated = chatTimeText(definition.updated_at);
  const locked = definitionHasRuns(definition.benchmark_id);
  // Refine in chat opens a benchmark-mode thread naming this suite (the agent
  // reads the stored definition before editing it). The edit affordance
  // respects the lock: a run definition edits as a copy (new suite) rather
  // than promising an in-place save the backend will reject. The label makes
  // the behavior explicit.
  const refineButton = `<button type="button" class="ghost" data-action="refine-benchmark-in-chat" data-benchmark="${esc(definition.benchmark_id)}" title="Open a benchmark-mode chat that refines this suite">Refine in chat</button>`;
  const editButton = locked
    ? `<button type="button" class="primary" data-action="duplicate-benchmark" data-benchmark="${esc(definition.benchmark_id)}">Edit fields as copy…</button>`
    : `<button type="button" class="primary" data-action="edit-benchmark" data-benchmark="${esc(definition.benchmark_id)}">Edit fields</button>`;
  const deleteRunsButton = locked
    ? `<button type="button" class="danger" data-action="delete-benchmark-runs" data-benchmark="${esc(definition.benchmark_id)}">Delete runs…</button>`
    : "";
  const lockNote = locked
    ? `<p class="lock-note">${svgIcon("lock")}<span>This suite has runs and can't be edited in place. "Delete runs" permanently removes its run history (task results, scorecards, and each run's hidden sessions) and unlocks editing; "Edit fields as copy" saves your changes as a new suite instead, keeping this one's history intact.</span></p>`
    : "";
  benchmarkSubpage({
    title: esc(definition.name || definition.benchmark_id),
    meta: `${esc(definition.benchmark_id)} · ${tasks.length} task${tasks.length === 1 ? "" : "s"} · v${definition.version ?? 1} · Updated ${esc(updated)}`,
    stripTitle: "Definition",
    stripBody: esc(definition.description || "The full task set this benchmark evaluates."),
    controls: `${refineButton}${editButton}${deleteRunsButton}`,
    bodyClass: "benchmark-definition-detail",
    body: `${lockNote}<section class="task-result-list">${tasks.map(definitionTaskRow).join("") || empty("This benchmark has no tasks defined yet.")}</section>`,
  });
}

// One read-only row per task: ordinal, name, the prompt the agent receives,
// and the scoring/tools/limits metadata. Mirrors the scorecard task row's
// article structure so it shares the same card styling. Exported for the
// drill-in measurement harness and the co-located tests, the same way
// definitionCardActions is.
//
// Reading order is the author's own: the task's name, the one-line description
// of what it asks for, then the full brief, then the facts it was evaluated
// under. The brief hangs off that description rather than between the name and
// it — a brief wedged above the summary sentence makes the sentence read as a
// caption for the wrong paragraph.
export function definitionTaskRow(task, index) {
  const verify = (task.verification_commands || []).join("\n");
  return `<article class="task-result task-definition-row">
    <span>${index + 1}</span>
    <div class="task-result-copy">
      <div class="task-result-head"><strong title="${esc(task.name || task.task_id)}">${esc(task.name || task.task_id)}</strong></div>
      ${task.description ? `<p class="task-definition-summary">${esc(task.description)}</p>` : ""}
      ${taskPromptDisclosure(task, "Prompt")}
      <div class="task-trail">${taskFactsTrail(task)}</div>
      ${verify ? `<details class="task-verify"><summary>Verification commands</summary><pre class="skill-body">${esc(verify)}</pre></details>` : ""}
    </div>
  </article>`;
}

// One card in the Lab panel's Definitions grid: name, description, task count,
// lock badge (when the suite has runs), and the Run + kebab actions. The whole
// card is a button that drills into the read-only definition view. The card is
// A density budget: ONE meta row carries the task count and
// the lock badge, so a locked card is the same height as an unlocked one.
export function benchmarkDefinitionCard(benchmark) {
  const tasks = benchmark.tasks?.length || 0;
  const locked = definitionHasRuns(benchmark.benchmark_id);
  // A locked definition has been executed — the backend rejects in-place edits
  // (definitions are immutable once they have runs). The lock badge tells the
  // user up front; Edit/Duplicate both clone it as a new suite so history is
  // never rewritten. Matches the run-card pattern: one primary action (Run) +
  // a kebab of secondaries, instead of a flat row of three buttons.
  const lockBadge = locked
    ? `<span class="lock-badge" title="Has runs — edit as a copy to keep history intact">${svgIcon("lock")} Locked</span>`
    : "";
  // A <div>, not an <article>: inside the role=list definition grid the card's
  // announced role IS listitem, and axe forbids role="listitem" on <article>
  // (aria-allowed-role) — the a11y gate flagged it the first time the grid
  // ever held a real benchmark.
  return `<div class="benchmark-definition hover-lift" role="listitem" data-context="benchmark-definition" data-benchmark="${esc(benchmark.benchmark_id)}">
    <button type="button" class="benchmark-copy benchmark-copy-link" data-action="view-benchmark-definition" data-benchmark="${esc(benchmark.benchmark_id)}" title="View the ${tasks} task${tasks === 1 ? "" : "s"} and scoring rules">
      <div class="benchmark-definition-head">
        <div class="benchmark-icon">B</div>
        <div class="benchmark-copy-text">
          <strong title="${esc(benchmark.name || benchmark.benchmark_id)}">${esc(benchmark.name || benchmark.benchmark_id)}</strong>
          <p title="${esc(benchmark.description || "Custom benchmark suite")}">${esc(benchmark.description || "Custom benchmark suite")}</p>
        </div>
      </div>
      <div class="benchmark-definition-meta">
        <small title="${tasks} task${tasks === 1 ? "" : "s"} · Updated ${esc(chatTimeText(benchmark.updated_at))}">${tasks} task${tasks === 1 ? "" : "s"} · Updated ${esc(chatTimeText(benchmark.updated_at))}</small>
        ${lockBadge}
      </div>
    </button>
    ${definitionCardActions(benchmark, locked)}
  </div>`;
}

// Primary Run + a kebab of secondary actions, keyed on the definition id so two
// cards never share an open menu. Mirrors runCardActions so definition and run
// cards read as the same component.
// The menu renders the ONE shared definition item list
// (benchmarkDefinitionMenuItems in _internal.js) minus the run item — the
// primary "Run" button covers it — so the kebab and the right-click context
// menu can't drift (the D9 pattern, benchmark domain; thread precedent #451).
export function definitionCardActions(benchmark, locked = false) {
  const id = benchmark.benchmark_id;
  const cardKey = `def:${id}`;
  const open = state.cardMenu === cardKey;
  const menu = open
    ? `<div class="overflow-menu card-menu" data-menu role="menu" aria-label="Benchmark actions">
        ${benchmarkDefinitionMenuItems(benchmark, locked)
          .filter((item) => item !== "hr" && item.action !== "run-benchmark")
          .map((item) => menuItemButton(item)).join("")}
      </div>`
    : "";
  const kebabTitle = locked ? "More — edit a copy, duplicate, delete" : "More — edit, duplicate, delete";
  return `<div class="run-actions">
    <button type="button" class="primary" data-action="run-benchmark" data-benchmark="${esc(id)}">Run</button>
    <div class="menu-wrap">
      <button type="button" class="icon" data-action="toggle-card-menu" data-card="${esc(cardKey)}" aria-label="More actions" title="${esc(kebabTitle)}">${svgIcon("more-horizontal")}</button>
      ${menu}
    </div>
  </div>`;
}
