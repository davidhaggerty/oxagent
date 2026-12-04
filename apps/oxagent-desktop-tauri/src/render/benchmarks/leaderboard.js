// The Lab's headline answer: which model is winning, one row per model (the
// run's own model fact, so a multi-model run groups as its combination), best
// average score first. A scope switch on the heading picks WHICH runs feed
// the board: an average across suites mixes easy and hard benchmarks into one
// number that ranks nothing, so the board opens pinned to the most recently
// run suite and "All suites" stays one chip away.

import { esc, state, selectedBenchmarkDefinition } from "../../state.js";
import { runModel } from "../../state/benchmarks.js";

// Runs without a benchmark_id land under one bucket named by this id.
const UNKNOWN_BENCHMARK = "Unknown";

// Terminal runs only — the same predicate the Lab panel's runs sections use.
// Aggregation is per model-combination: runs counted, pass/fail cell totals
// summed, average score over SCORED runs only (an unscored run must not drag
// the average; if nothing scored, the row says so instead of inventing 0%).
export function leaderboardRows(runs) {
  const byModel = new Map();
  for (const run of runs || []) {
    if (run.status === "running" || run.status === "queued") continue;
    const model = runModel(run);
    const row = byModel.get(model) || { model, runs: 0, passed: 0, failed: 0, scoredRuns: 0, scoreSum: 0 };
    row.runs += 1;
    row.passed += run.passed || 0;
    row.failed += run.failed || 0;
    if (typeof run.score === "number") {
      row.scoredRuns += 1;
      row.scoreSum += run.score;
    }
    byModel.set(model, row);
  }
  return [...byModel.values()]
    .map((row) => ({ ...row, avgScore: row.scoredRuns ? Math.round((row.scoreSum / row.scoredRuns) * 100) : null }))
    .sort((a, b) => (b.avgScore ?? -1) - (a.avgScore ?? -1) || b.runs - a.runs);
}

// Suites with terminal runs, newest activity first — the order the scope
// chips render in, and where the auto-pick takes the first chip: the board
// opens on the suite the operator just ran, not on a cross-suite average.
function leaderboardScopes(runs) {
  const groups = new Map();
  for (const run of runs || []) {
    if (run.status === "running" || run.status === "queued") continue;
    const id = run.benchmark_id || UNKNOWN_BENCHMARK;
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id).push(run);
  }
  const lastActivity = (group) => Math.max(
    0,
    ...group.map((r) => Date.parse(r.finished_at || r.updated_at || r.started_at || "") || 0),
  );
  return [...groups.entries()]
    .map(([id, group]) => ({
      id,
      name: selectedBenchmarkDefinition(id)?.name || id,
      runCount: group.length,
      activity: lastActivity(group),
    }))
    .sort((a, b) => b.activity - a.activity || a.name.localeCompare(b.name));
}

// Which suite the board shows. An explicit pick wins while its suite still
// has runs; a pick hidden by the Lab filter parks the board on All suites
// (the chip row only ever shows what the filter shows) and resumes when the
// suite returns; no pick yet means the newest suite.
function resolvedLeaderboardScope(scopes) {
  const stored = state.labLeaderboardBenchmark;
  if (stored === null) return scopes[0]?.id ?? "";
  return scopes.some((scope) => scope.id === stored) ? stored : "";
}

function leaderboardScopeChip(id, label, selected) {
  return `<button type="button" data-action="lab-leaderboard-scope" data-benchmark="${esc(id)}" aria-pressed="${selected === id}" title="${esc(label)}">${esc(label)}</button>`;
}

function leaderboardScopeSwitch(scopes, selected) {
  return `<div class="leaderboard-scope" role="group" aria-label="Leaderboard scope">
    ${leaderboardScopeChip("", "All suites", selected)}
    ${scopes.map((scope) => leaderboardScopeChip(scope.id, scope.name, selected)).join("")}
  </div>`;
}

// The leaderboard section for the Lab panel: a scope switch (rendered once
// more than one suite has runs) over ranked rows, best first. Empty string
// when there is nothing to rank (the panel hides the section and its jump
// chip together).
export function benchmarkLeaderboard(runs) {
  const terminal = (runs || []).filter((r) => r.status !== "running" && r.status !== "queued");
  if (!terminal.length) return "";
  const scopes = leaderboardScopes(terminal);
  const selected = resolvedLeaderboardScope(scopes);
  const scopedRuns = selected
    ? terminal.filter((r) => (r.benchmark_id || UNKNOWN_BENCHMARK) === selected)
    : terminal;
  const rows = leaderboardRows(scopedRuns);
  if (!rows.length) return "";
  const scopeName = selected
    ? scopes.find((scope) => scope.id === selected)?.name || selected
    : "all suites";
  return `<section id="lab-leaderboard" tabindex="-1" class="benchmark-section benchmark-leaderboard">
    <div class="section-heading"><span>Leaderboard</span><small>Average score across ${rows.length} model${rows.length === 1 ? "" : "s"} · ${esc(scopeName)}</small></div>
    ${scopes.length > 1 ? leaderboardScopeSwitch(scopes, selected) : ""}
    <div class="leaderboard-list" role="list" aria-label="Models by average score">
      ${rows.map((row, index) => `<div role="listitem"><button type="button" class="leaderboard-row" data-action="filter-lab-model" data-model="${esc(row.model)}" aria-label="Rank ${index + 1}: ${esc(row.model)} — average ${row.avgScore === null ? "not scored" : `${row.avgScore}%`}, ${row.runs} run${row.runs === 1 ? "" : "s"}, ${row.passed} passed, ${row.failed} failed" title="Filter Recent runs to ${esc(row.model)}">
        <span class="leaderboard-rank" aria-hidden="true">${index + 1}</span>
        <strong class="leaderboard-model" title="${esc(row.model)}">${esc(row.model)}</strong>
        <small class="leaderboard-facts">${row.runs} run${row.runs === 1 ? "" : "s"} · ${row.passed} passed · ${row.failed} failed${row.scoredRuns && row.scoredRuns < row.runs ? ` · ${row.scoredRuns} of ${row.runs} scored` : ""}</small>
        <span class="leaderboard-score">${row.avgScore === null ? "No scores yet" : `${row.avgScore}%`}</span>
      </button></div>`).join("")}
    </div>
  </section>`;
}
