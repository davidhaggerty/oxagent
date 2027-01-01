// Definition rendering tests, consolidated from the former ux.test.js and
// benchmark-authoring.test.js: the read-only drill-in view (renderBenchmarkDefinition),
// the definition card's kebab (definitionCardActions), the lock badge, the
// right-click menu's definition items, and the scoringDescription helper that
// both the scorecard and definition views share.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat, modal, invokeMock, parse, SAMPLE_RUN } from "../../test/_harness.js";
import { renderBenchmarkDefinition, definitionCardActions, scoringDescription, benchmarkPanel, renderChat, closeModal } from "../../render.js";
// The right-click context-menu describe below dispatches real contextmenu
// events, which the document-level listener in actions.js handles. Importing
// it here wires that listener (and the click/submit dispatchers) for this file.
import "../../actions.js";

const DEFINITION = {
  benchmark_id: "oxmark-14",
  name: "OxMark 14",
  description: "Structured reasoning suite.",
  version: 1,
  updated_at: "2026-06-20T01:00:00Z",
  tasks: [
    { task_id: "t1", name: "exact_ready", prompt: "Reply with exactly: READY", allowed_tools: ["read"], scoring_rules: { scoring_rule: "expected_contains", expected_text: "READY" }, max_iterations: 5, timeout_seconds: 120, fixture_kind: "workspace", fixture_ref: "fixtures/python-coding-project" },
    { task_id: "t2", name: "summarize", prompt: "Summarize in three bullets.", allowed_tools: [], scoring_rules: {} },
  ],
};

describe("benchmark definition — drill-in to see all tasks", () => {
  // The definition card must offer a way to inspect the task set, not just
  // Run/Delete. The copy block is a view-benchmark-definition trigger, and a
  // renderBenchmarkDefinition view lists every task's prompt + scoring.
  beforeEach(() => {
    state.benchmarkResults = { benchmarks: [DEFINITION], runs: [] };
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.showOlderBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.loading = false;
    state.benchmarkDetailView = "oxmark-14";
    state.viewMode = "benchmark-definition";
    state.centerTab = "benchmarks";
    state.error = null;
  });

  it("renders a drill-in trigger on the definition card", () => {
    const node = parse(benchmarkPanel());
    const trigger = node.querySelector('[data-action="view-benchmark-definition"][data-benchmark="oxmark-14"]');
    expect(trigger).not.toBeNull();
    // The trigger carries the task count so the affordance is discoverable.
    expect(trigger.textContent).toContain("2 tasks");
  });

  it("carries the full description on the card's hover title", () => {
    // The card clamps its description to one line (the shared `.benchmark-copy
    // p` ellipsis). Truncation without a hover title hides the tail with no
    // recovery affordance — visual-audit finding F-VIS-7 — so the paragraph
    // carries the full text, and the drill-in still shows all of it.
    const node = parse(benchmarkPanel());
    const desc = node.querySelector(".benchmark-definition .benchmark-copy-text p");
    expect(desc.textContent).toBe(DEFINITION.description);
    expect(desc.getAttribute("title")).toBe(DEFINITION.description);
  });

  it("keeps the card compact: meta row carries count + lock badge, no badge-only row", () => {
    // Bench-ui the card's anatomy is the density budget — a lock
    // badge on its own grid row and a 150px min-height floor pushed cards to
    // ~184px rendered. The contract: ONE meta row holds the task count and
    // (when locked) the badge, and the card carries no fixed inline height.
    state.benchmarkResults = {
      benchmarks: [DEFINITION],
      runs: [{ run_id: "r1", benchmark_id: "oxmark-14", status: "finished", task_runs: [] }],
    };
    const node = parse(benchmarkPanel());
    const card = node.querySelector(".benchmark-definition");
    const meta = card.querySelector(".benchmark-definition-meta");
    expect(meta).not.toBeNull();
    expect(meta.textContent).toContain("2 tasks");
    // The badge rides the meta row, not its own row: it must be the meta
    // row's last child and the card must have exactly two grid children
    // (the copy button + the actions row).
    const badge = card.querySelector(".lock-badge");
    expect(badge).not.toBeNull();
    expect(badge.parentElement).toBe(meta);
    expect(card.children.length).toBe(2);
    expect(card.style.height).toBe("");
    expect(card.getAttribute("min-height")).toBeNull();
  });

  it("lists every task with its prompt and scoring in the definition view", () => {
    renderBenchmarkDefinition();
    const list = chat.querySelector(".task-result-list");
    expect(list).not.toBeNull();
    const rows = list.querySelectorAll(".task-result");
    expect(rows).toHaveLength(2);
    // Prompts render verbatim.
    expect(list.textContent).toContain("Reply with exactly: READY");
    expect(list.textContent).toContain("Summarize in three bullets.");
    // Scoring label derived from the free-form rules object.
    expect(list.textContent).toContain("Expected:");
    expect(list.textContent).toContain("READY");
    // Allowed tools + limits surface in the metadata trail.
    expect(list.textContent).toContain("read");
    expect(list.textContent).toContain("120s timeout");
  });

  it("collapses each task's prompt behind a closed disclosure", () => {
    // The drill-in used to print every prompt as a bare pre wall — a 14-task
    // suite rendered ~6000px of page before the facts could repeat. The
    // scorecard's prompt disclosure (closed by default, one-line preview +
    // line count, full text one click away) is now SHARED, so the row reads
    // head → prompt summary → description → facts trail.
    renderBenchmarkDefinition();
    const list = chat.querySelector(".task-result-list");
    const disclosures = list.querySelectorAll("details.task-prompt");
    expect(disclosures).toHaveLength(2);
    for (const d of disclosures) {
      // Closed until asked for — the row's facts read first (the scorecard
      // disclosure contract, now shared by the definition view).
      expect(d.hasAttribute("open")).toBe(false);
    }
    // The summary names the block and sizes it.
    const summary = disclosures[0].querySelector("summary");
    expect(summary.textContent).toContain("Prompt");
    expect(summary.textContent).toContain("1 line");
    // The full prompt stays reachable inside the disclosure.
    expect(disclosures[0].textContent).toContain("Reply with exactly: READY");
    // No bare prompt pre remains directly in the row copy.
    expect(list.querySelector(".task-result-copy > pre.skill-body")).toBeNull();
    // The facts trail still renders outside the disclosure.
    expect(list.querySelector(".task-result .task-trail")).not.toBeNull();
  });

  it("reads name → summary → brief → facts, with the brief rendered as markdown", () => {
    // The brief is a DOCUMENT, not source text: `##` headings and `**bold**`
    // are structure the operator reads, so the body renders markdown instead of
    // printing a monospace pre. Reading order is name, summary sentence, brief,
    // facts — a brief above its own summary sentence reads as a caption for the
    // wrong paragraph.
    state.benchmarkResults = {
      benchmarks: [{
        ...DEFINITION,
        tasks: [{
          task_id: "t1",
          name: "pagoda",
          description: "Build one orbitable voxel garden.",
          prompt: "# Jade Pagoda\n\n- a pond\n- a bridge",
          allowed_tools: ["write"],
          scoring_rules: { human_review: true },
          fixture_kind: "workspace",
          fixture_ref: "fixtures/jade-pagoda-garden",
        }],
      }],
      runs: [],
    };
    renderBenchmarkDefinition();
    const row = chat.querySelector(".task-result");
    const copy = row.querySelector(".task-result-copy");
    expect([...copy.children].slice(0, 4).map((el) => el.className)).toEqual([
      "task-result-head",
      "task-definition-summary",
      "task-prompt",
      "task-trail",
    ]);
    const body = row.querySelector(".task-prompt-body");
    expect(body.querySelector("h1").textContent).toContain("Jade Pagoda");
    expect(body.querySelectorAll("li")).toHaveLength(2);
    expect(body.textContent).not.toContain("##");
    // A `summary` laid out as a flex row loses the engine's own marker, so the
    // open/closed cue has to live in the markup.
    expect(row.querySelector("summary .task-prompt-caret")).not.toBeNull();
  });

  it("names the fixture each task runs in", () => {
    // The author picks the fixture and the runner uses it — so the read-only
    // view of a suite must show WHERE a task runs, not just what it asks.
    renderBenchmarkDefinition();
    const list = chat.querySelector(".task-result-list");
    const rows = list.querySelectorAll(".task-result");
    expect(rows[0].textContent).toContain("fixtures/python-coding-project");
    // A task with no workspace fixture says so, in the editor's own words.
    expect(rows[1].textContent).toContain("inline (prompt only)");
  });

  it("renders the back button to leave the definition view", () => {
    renderBenchmarkDefinition();
    expect(chat.querySelector('[data-action="back-to-lab"]')).not.toBeNull();
  });

  it("shows chat-appropriate recency for today's edits", () => {
    // A definition edited this morning must read "Updated 9:05 AM", not a
    // bare "Updated Aug 12" that looks identical to yesterday's (the rail
    // Got the same convention in).
    const today = new Date();
    today.setHours(9, 5, 0, 0);
    const fresh = { ...DEFINITION, updated_at: today.toISOString() };
    state.benchmarkResults = { benchmarks: [fresh], runs: [] };
    state.benchmarkDetailView = "oxmark-14";
    state.viewMode = "benchmark-definition";
    const node = parse(benchmarkPanel());
    const trigger = node.querySelector('[data-action="view-benchmark-definition"][data-benchmark="oxmark-14"]');
    expect(trigger.textContent).toMatch(/9:05 AM|09:05/);
    renderBenchmarkDefinition();
    expect(chat.textContent).toMatch(/9:05 AM|09:05/);
  });
});

describe("definitionCardActions — one primary + kebab (matches run cards)", () => {
  beforeEach(() => {
    state.benchmarkResults = { benchmarks: [], runs: [] };
    state.cardMenu = null;
  });

  it("renders exactly one primary (Run) and a kebab trigger when the menu is closed", () => {
    const node = parse(definitionCardActions({ benchmark_id: "b1" }));
    expect(node.querySelectorAll("button.primary")).toHaveLength(1);
    expect(node.querySelector('button.primary[data-action="run-benchmark"][data-benchmark="b1"]')).not.toBeNull();
    // No inline secondaries bleed out when the kebab is closed.
    expect(node.querySelector('[data-action="edit-benchmark"]')).toBeNull();
    expect(node.querySelector('[data-action="duplicate-benchmark"]')).toBeNull();
    expect(node.querySelector('[data-action="delete-benchmark-def"]')).toBeNull();
  });

  it("reveals View / Edit / Duplicate / Delete only when the kebab is open", () => {
    state.cardMenu = "def:b1";
    const node = parse(definitionCardActions({ benchmark_id: "b1" }));
    const menu = node.querySelector(".overflow-menu[data-menu]");
    expect(menu).not.toBeNull();
    expect(menu.querySelector('[data-action="view-benchmark-definition"][data-benchmark="b1"]')).not.toBeNull();
    expect(menu.querySelector('[data-action="edit-benchmark"][data-benchmark="b1"]')).not.toBeNull();
    expect(menu.querySelector('[data-action="duplicate-benchmark"][data-benchmark="b1"]')).not.toBeNull();
    const del = menu.querySelector('button.danger[data-action="delete-benchmark-def"][data-benchmark="b1"]');
    expect(del).not.toBeNull();
    // An unlocked suite needs no unlock affordance.
    expect(menu.querySelector('[data-action="delete-benchmark-runs"]')).toBeNull();
  });

  it("offers Edit fields as copy (not Edit) when the definition is locked", () => {
    // A locked definition has runs and can't be edited in place: the kebab shows
    // "Edit fields as copy…" instead of an Edit that would fail on save.
    state.cardMenu = "def:locked";
    const node = parse(definitionCardActions({ benchmark_id: "locked" }, true));
    const menu = node.querySelector(".overflow-menu[data-menu]");
    expect(menu.querySelector('[data-action="edit-benchmark"]')).toBeNull();
    const editCopy = menu.querySelector('[data-action="duplicate-benchmark"][data-benchmark="locked"]');
    expect(editCopy).not.toBeNull();
    expect(editCopy.textContent).toContain("Edit fields as copy");
    expect(menu.querySelector('[data-action="refine-benchmark-in-chat"][data-benchmark="locked"]')).not.toBeNull();
    const deleteRuns = menu.querySelector('button.danger[data-action="delete-benchmark-runs"][data-benchmark="locked"]');
    expect(deleteRuns).not.toBeNull();
    expect(deleteRuns.textContent).toContain("Delete runs");
  });

  it("keys the open state on the definition id, so two cards never share a menu", () => {
    state.cardMenu = "def:other";
    const node = parse(definitionCardActions({ benchmark_id: "b1" }));
    expect(node.querySelector(".overflow-menu[data-menu]")).toBeNull();
  });
});

describe("benchmark definition card — lock badge + kebab parity", () => {
  beforeEach(() => {
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "run-suite", name: "Run Suite", tasks: [{ task_id: "t1" }] }],
      runs: [{ run_id: "r1", benchmark_id: "run-suite" }],
    };
    state.cardMenu = null;
  });

  it("renders a lock badge on a definition that has runs", () => {
    const node = parse(benchmarkPanel());
    expect(node.querySelector(".lock-badge")).not.toBeNull();
  });

  it("omits the lock badge on a definition with no runs", () => {
    state.benchmarkResults.runs = [];
    const node = parse(benchmarkPanel());
    expect(node.querySelector(".lock-badge")).toBeNull();
  });
});

describe("right-click context menu — definition cards", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.contextMenu = null;
    state.comparisonRunIds = [];
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [] }],
      runs: [{ ...SAMPLE_RUN }],
    };
    document.querySelector("#threadContextMenu")?.remove();
  });

  // Mounts the benchmark panel into the live DOM so delegated document-level
  // listeners (contextmenu/click) receive bubbled events. parse() alone yields a
  // detached fragment whose events never reach document.
  function mountPanel() {
    renderChat();
    return document.querySelector("#chatWorkspace");
  }

  it("renders View / Refine in chat / Edit-fields-as-copy / Duplicate / Run / Delete for a definition that has runs (locked)", () => {
    // oxmark-14 has a run in this fixture, so it's immutable: Edit becomes
    // "Edit fields as copy" so the affordance never promises an in-place save
    // the backend would reject, and Refine in chat sits beside it. The card
    // kebab and the right-click menu must agree.
    const root = mountPanel();
    const card = root.querySelector('[data-context="benchmark-definition"][data-benchmark="oxmark-14"]');
    expect(card).not.toBeNull();
    card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 50, clientY: 50 }));
    const menu = document.querySelector("#threadContextMenu");
    expect(menu).not.toBeNull();
    const actions = [...menu.querySelectorAll("button")].map((b) => b.dataset.action);
    expect(actions).toEqual(["view-benchmark-definition", "refine-benchmark-in-chat", "duplicate-benchmark", "duplicate-benchmark", "run-benchmark", "delete-benchmark-runs", "delete-benchmark-def"]);
    // The first duplicate is "Edit fields as copy…", the second is "Duplicate".
    const labels = [...menu.querySelectorAll("button")].map((b) => b.textContent.trim());
    expect(labels[1]).toBe("Refine in chat…");
    expect(labels[2]).toBe("Edit fields as copy…");
    expect(labels[3]).toBe("Duplicate");
    // A locked suite also carries its unlock: delete the run history, then edit.
    expect(labels[5]).toBe("Delete runs…");
  });

  it("renders Edit fields… (not Edit fields as copy) for a definition with no runs", () => {
    // A fresh definition with no runs is editable in place: the menu offers
    // "Edit fields…" directly. (seed: extra benchmark + empty runs window)
    state.benchmarkResults = {
      benchmarks: [
        { benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [] },
        { benchmark_id: "fresh", name: "Fresh", tasks: [] },
      ],
      runs: [],
    };
    const root = mountPanel();
    root.querySelector('[data-context="benchmark-definition"][data-benchmark="fresh"]')
      .dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 50, clientY: 50 }));
    const menu = document.querySelector("#threadContextMenu");
    const labels = [...menu.querySelectorAll("button")].map((b) => b.textContent.trim());
    expect(labels).toContain("Edit fields…");
    expect(labels).not.toContain("Edit fields as copy…");
  });
});

describe("scoringDescription — reads the flat shape the editor writes", () => {
  // The editor's scoringPayload emits the *flat* shape ({expected_contains:"X"},
  // {expected_output:"X"}, {requires_verification:true}, {requires_changed_file:true}),
  // and the backend stores it verbatim. scoringDescription must read that shape
  // back into a human label — a legacy-shape-only read (the
  // {scoring_rule, expected_text} shape) renders raw key names.
  it("reads {expected_contains} into 'Expected: \"X\"'", () => {
    expect(scoringDescription({ expected_contains: "VERDICT:" })).toBe('Expected: "VERDICT:"');
  });

  it("reads {expected_output} into 'Output contains: \"X\"'", () => {
    expect(scoringDescription({ expected_output: "HELLO" })).toBe('Output contains: "HELLO"');
  });

  it("reads {requires_verification} into 'Requires verification'", () => {
    expect(scoringDescription({ requires_verification: true })).toBe("Requires verification");
  });

  it("reads {requires_changed_file} into 'Requires changed file'", () => {
    expect(scoringDescription({ requires_changed_file: true })).toBe("Requires changed file");
  });

  it("still reads the legacy {scoring_rule, expected_text} shape", () => {
    expect(scoringDescription({ scoring_rule: "expected_contains", expected_text: "READY" }))
      .toBe('Expected: "READY"');
  });

  it("returns '' for an empty / unknown rules object", () => {
    expect(scoringDescription({})).toBe("");
    expect(scoringDescription(null)).toBe("");
  });
});
