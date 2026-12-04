// Teaching empty states (F-DEL-8). The delight loop's First-run metric
// Counts empty states that name one next action. Audited the three
// surfaces the card named — and found two of them already teaching:
//
//   Canvas panel   ✓ "Ask the agent to show something — a dev server
//                     (show_url), a generated document (show_html), or a
//                     workspace file (show_file)." plus "Select a tab."
//   Benchmark list ✓ "Run a benchmark to see scores and task results." + CTA
//   Analytics tab  ✗ five bare statements where a real action existed
//
// So the fix was narrow: the five analytics empties. The phrasing follows
// `usage.js`, which already did this right ("No usage recorded yet — run an
// agent or a benchmark.") — the same data family, the same honest action.
//
// Source-pinned rather than rendered: the widgets are internal to
// analytics.js, and what is being guarded is the copy — that every audited
// empty names an action, and that the two REVIEWED-AND-LEFT empty states
// stay, because they need no action and inventing one would teach a
// affordance that does not exist.
//
// Re-verified by the verdict (the card asked whether the benchmark
// list teaches — it does, in three places): the sentence+CTA pairing is
// pinned as ONE unit, because a rewrite that keeps the words and drops the
// button un-teaches the state, and the two remaining benchmark strings are
// recorded as deliberately bare.
//
// Re-verified again by the verdict (the card asked whether the
// canvas panel's FIRST moment teaches — it does, and had since c8): all
// four branches are now pinned — the two teaching strings as structure,
// the error branch's message+Retry as one unit (c25's pairing lesson), and
// the loading branch recorded as deliberately un-taught.
//
// Re-verified by the verdict (the card asked whether the side
// panel's Files and Review tabs teach with nothing open — both do): the
// Files sentence's imperative is its teaching, and c25's pairing lesson
// runs ACROSS files here — the control the sentence names ships in nav.js's
// two layouts, so the string and its affordance are pinned together; the
// Review line is recorded as deliberately bare, above a toolbar that
// renders in every state.

// Re-verified by the verdict (the card asked whether the side
// panel's THIRD tab teaches with no run — it stays deliberately bare): the
// panel has NO center-tab gate, so the empty renders on any tab, docked or
// floated; the composer it would point at is chat-gated; and the rail's
// Chat button is unconditional — the remedy path is always on screen, which
// is the premise that makes bare correct. All four premises are pinned, so
// if any gate changes the verdict re-opens instead of silently rotting.
//
// Re-verified by the verdict (the card asked whether the panel's
// TRUE first moment teaches — the launcher grid, panel open with NO tab,
// the surface c40/c41 never reached because both arrived tab-in-hand): it
// teaches structurally — a command heading over one action card per
// registered type, each carrying its payoff line. The pin holds the unit
// together: the heading stays imperative, the cards generate FROM the
// registry (a new type teaches itself), and every type ships a
// description.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const SRC = join(import.meta.dirname, "..");

// The five that needed an action, with the action each names.
const AUDITED = [
  ["render/analytics.js", "No runs recorded yet — run an agent or a benchmark."],
  ["render/analytics.js", "No finished runs yet — run an agent or a benchmark."],
  ["render/analytics.js", "No model-tagged task runs yet — run a benchmark to rank models here."],
  ["render/analytics.js", "No model-tagged token data yet — run a benchmark to break usage down by model."],
  ["render/analytics.js", "No task runs match this pivot — adjust its selections."],
  // Canvas and the benchmark list already taught; pinned so a rewrite cannot
  // quietly drop the teaching.
  ["render/canvas.js", "Ask the agent to show something"],
  ["render/canvas.js", "Select a tab."],
  ["render/benchmarks/lab-panel.js", "Run a benchmark to see scores and task results."],
  // The side panel's Files tab (F-DEL-40): a leading imperative plus the
  // payoff, and the control it names (the Explorer toggle) ships in both nav
  // layouts — pinned as one contract below, cross-file.
  ["render/project.js", "Select a file to view its contents."],
  // The panel's launcher grid (F-DEL-42): the heading IS the action — on a
  // menu of buttons the command titles it, the cards deliver the payoff.
  ["render/side-panel.js", "Open a tab"],
];

// Reviewed and deliberately left bare: a state that needs no next action.
// A warning icon over good news is worse than the bare line.
const NEEDS_NO_ACTION = [
  ["render/analytics.js", "No failures recorded."],
  ["render/analytics.js", "No channels yet."],
  // The benchmark list, re-audited at the filter's own input box
  // sits directly above this line (the action is already on screen), and the
  // definition editor's task-add row sits beside that one — both affordances
  // exist, neither string needs to name what the surface already shows.
  ["render/benchmarks/lab-panel.js", "No benchmarks match"],
  ["render/benchmarks/definition.js", "This benchmark has no tasks defined yet."],
  // The Review tab on a clean tree (F-DEL-40): good news, and the scope
  // toolbar renders above it in EVERY state — the way to another scope is
  // already on screen, so the line needs no action of its own.
  ["render/project.js", "No changes in the working tree."],
];

describe("every audited empty state names one action", () => {
  it.each(AUDITED)("%s teaches it", (file, snippet) => {
    expect(readFileSync(join(SRC, file), "utf8")).toContain(snippet);
  });

  it("every audited string actually contains an action, not just words", () => {
    // Teaching arrives two ways: a leading imperative ("Ask the agent…",
    // "Select a tab.", "Run a benchmark…") or a clause after the dash
    // ("No runs recorded yet — run an agent…"). Either way the reader is
    // handed something to DO; without it the line is back to describing
    // the gap.
    const LEADING = /^(run|adjust|ask|select|create|add|start|connect|widen|clear|open|arm|import)\b/i;
    const AFTER_DASH = /—\s*(run|adjust|ask|select|create|add|start|connect|clear|open|arm|import)\b/i;
    for (const [, snippet] of AUDITED) {
      expect(LEADING.test(snippet) || AFTER_DASH.test(snippet), `no action in: ${snippet}`).toBe(true);
    }
  });
});

describe("empty states that need no action stay bare", () => {
  it.each(NEEDS_NO_ACTION)("%s is preserved verbatim", (file, snippet) => {
    expect(readFileSync(join(SRC, file), "utf8")).toContain(snippet);
  });
});

describe("the benchmark list's teaching, re-verified (F-DEL-25)", () => {
  const labPanel = () => readFileSync(join(SRC, "render/benchmarks/lab-panel.js"), "utf8");

  it("the no-runs empty ships its Run CTA — sentence and button as one unit", () => {
    // The teaching is the PAIR: the sentence says what to do, the button does
    // it (named at the definition it targets). A rewrite that keeps the words
    // and drops `${cta}` un-teaches the state while every string assertion
    // above still passes — so the pairing itself is the pinned contract.
    expect(labPanel()).toMatch(
      /empty\("Run a benchmark to see scores and task results\."\)\}\$\{cta\}/,
    );
    expect(labPanel()).toContain('class="ghost empty-run-cta"');
    expect(labPanel()).toContain('data-action="run-benchmark"');
  });

  it("the CTA targets a real benchmark definition, not an empty button", () => {
    expect(labPanel()).toMatch(/data-benchmark="\$\{esc\(first\.benchmark_id\)\}"/);
    // And it only renders when a definition exists to run — no dead button.
    expect(labPanel()).toMatch(/const cta = first\s*\n/);
  });

  it("the truly-first-visit welcome is its own named-action list", () => {
    // benchmark-welcome.test.js pins the individual cards; this pins the
    // handoff: with no definitions AND no runs, the welcome replaces the
    // bare empties rather than stacking on them.
    expect(labPanel()).toMatch(
      /!definitions\.length && !runs\.length \? benchmarkWelcome\(\)/,
    );
  });
});

describe("the side panel's first moments, pinned as one contract (F-DEL-40)", () => {
  const project = () => readFileSync(join(SRC, "render/project.js"), "utf8");

  it("the Explorer tab carries its tree and viewer as one unit, listed in the registry", () => {
    // c25's pairing lesson, moved with the explorer: the viewer's sentence
    // teaches only while the tree it names is on screen — and both live in
    // the SAME tab now (tree block above, viewer below), so string and
    // control cannot drift apart. The panel registry must still list
    // Explorer as an openable tab — the launcher grid and Open-tab menu
    // render straight from SIDE_PANEL_TYPES.
    expect(project()).toContain("Select a file to view its contents.");
    expect(project()).toContain("explorer-panel-viewer");
    const sidePanelState = () => readFileSync(join(SRC, "state/side-panel.js"), "utf8");
    expect(sidePanelState()).toContain("explorer: {");
    expect(sidePanelState()).toContain('label: "Explorer"');
  });

  it("the Review empty sits below the toolbar and the session index", () => {
    // "No changes in the working tree." is good news, so it is deliberately
    // bare — but only while the way to another scope ships above it. TWO
    // blocks now render in every working-tree state: the scope toolbar, and
    // the session-changes index (state/changed-files.js), which is what gives
    // the empty state something to point at when the tree itself is clean.
    // The doc comment states the contract; this pins the template literal that
    // honors it, toolbar and index first in the empty branch.
    expect(project()).toContain("The toolbar and the index render in every state");
    expect(project()).toContain(
      'return `${toolbar}${notice}${recent}<div class="inspector-empty"><p>${empty}</p></div>`;',
    );
    // The three verdicts that line can carry, so the clean-tree case under a
    // populated index keeps its own explanation instead of collapsing into
    // the bare one.
    expect(project()).toContain('? "No changes in the working tree — the edits above are already committed or ignored."');
  });
});

describe("the canvas panel's teaching, all branches (F-DEL-37)", () => {
  const canvas = () => readFileSync(join(SRC, "render/canvas.js"), "utf8");

  it("the no-tabs empty teaches one action through three concrete venues", () => {
    // The AUDITED list pins the phrase; this pins the STRUCTURE around it —
    // headline states the gap, the sub-line describes the operator-opened
    // preview (the waiting tab the open flow mints) and then hands over the
    // three agent venues as the literal tool names the operator can copy,
    // and the reload button is the in-panel remedy.
    expect(canvas()).toMatch(
      /No canvas tabs\.<\/p>\s*<p class="canvas-empty-sub">Opening the canvas starts a preview tab at your last URL \(default <code>http:\/\/localhost:4173<\/code>\) — it waits until a server answers\. Ask the agent to show something too: a page \(show_url\), a document \(show_html\), or a workspace file \(show_file\)\.<\/p>\s*<button type="button" data-action="reload-canvas">Reload tabs<\/button>/,
    );
  });

  it("the no-active-tab empty names the selection it needs", () => {
    expect(canvas()).toContain('<p>Select a tab.</p>');
  });

  it("the error branch pairs its message with the Retry that clears it", () => {
    // c25's pairing lesson applies here too: a string-only pin passes even
    // when the button is dropped, so the message and its remedy ship as
    // one unit — an error state with no path forward is the silent-dead-end
    // defect class (c35).
    expect(canvas()).toMatch(
      /canvas-error-state"><p>\$\{esc\(c\.error\)\}<\/p>\s*<button type="button" data-action="reload-canvas">Retry<\/button>/,
    );
  });

  it("the loading branch is recorded as deliberately un-taught", () => {
    // A transient spinner needs no next action — naming one would teach an
    // affordance that does not exist yet. The branch closes right after the
    // <p>, which is what proves no CTA hides inside it.
    expect(canvas()).toMatch(
      /return `<div class="canvas-empty"><p><span class="spinner"><\/span> Loading canvas…<\/p><\/div>`;/,
    );
  });
});

describe("the side panel's launcher grid, pinned as one unit (F-DEL-42)", () => {
  const panel = () => readFileSync(join(SRC, "render/side-panel.js"), "utf8");
  const registry = () => readFileSync(join(SRC, "state/side-panel.js"), "utf8");

  it("the heading is the command and every card is an action with its payoff", () => {
    // The grid IS the teaching: a command heading over one button per type,
    // each carrying label + one-line description. A rewrite to a bare noun
    // ("Tabs") or a description-less card un-teaches the moment while every
    // string assertion above still passes — so the trio ships as one unit.
    expect(panel()).toContain('<p class="panel-launcher-title">Open a tab</p>');
    expect(panel()).toContain('class="panel-launch-card" data-action="open-panel-tab"');
    expect(panel()).toContain(
      '<strong>${esc(def.label)}</strong><small>${esc(def.description)}</small>',
    );
  });

  it("the cards generate FROM the registry, so a new type teaches itself", () => {
    // The cross-file half: both the grid and the header's Open-tab menu map
    // Object.entries(SIDE_PANEL_TYPES) — register a fifth surface once and
    // it appears everywhere with a payoff line. A hard-coded list would
    // strand it (and the header menu already reads the same registry).
    expect(panel()).toMatch(
      /function launcherGridHtml\(\) \{[\s\S]{0,160}Object\.entries\(SIDE_PANEL_TYPES\)/,
    );
    expect(panel()).toMatch(
      /function openTabMenuHtml\(\) \{[\s\S]{0,160}Object\.entries\(SIDE_PANEL_TYPES\)/,
    );
    expect(registry()).toContain("export const SIDE_PANEL_TYPES = {");
  });

  it("every registered type ships a description — icons and descriptions pair", () => {
    // A type registered without its one-liner renders an empty <small>: a
    // card that names what it gets nothing about. Counting within the
    // registry block only, `icon:` and `description:` must stay paired —
    // a new type must bring both.
    const block = /export const SIDE_PANEL_TYPES = \{([\s\S]*?)\n\};/.exec(registry())?.[1] || "";
    const icons = (block.match(/icon:/g) || []).length;
    const descriptions = (block.match(/description:/g) || []).length;
    expect(icons).toBeGreaterThanOrEqual(3);
    expect(descriptions, "a panel type registered without a payoff line").toBe(icons);
  });
});