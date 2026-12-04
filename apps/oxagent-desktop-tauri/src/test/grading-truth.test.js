// The verifier block tells the TRUTH about a task's grading.
//
// The operator's own templates grade with rules the dropdown cannot show
// (expected_tools, required_changed_paths, forbidden_tools, …) — the editor
// preserves them through the round-trip, but the form used to describe only
// the one rule it could edit, and told a task graded by those rules that it
// had "no automated grade" at all.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../test/_harness.js";
import { benchmarkTaskField, gradingTruth, otherScoringRules } from "../render.js";
import "../actions.js";

const EXTRAS = { expected_tools: ["swarm_spawn"], required_changed_paths: ["src/main.rs"] };

describe("gradingTruth — the note describes the task's whole contract", () => {
  it("says nothing extra when the form shows every rule", () => {
    expect(gradingTruth("expected_contains", [])).toContain("Pass only when the final response contains this text");
  });

  it("names the rules the dropdown cannot show", () => {
    const note = gradingTruth("expected_contains", ["expected_tools", "required_changed_paths"]);
    expect(note).toContain("Also graded by: expected_tools, required_changed_paths");
  });

  it("never calls a graded task ungraded", () => {
    const note = gradingTruth("", ["expected_tool_line", "expected_tools"]);
    expect(note).toContain("Graded by other rules: expected_tool_line, expected_tools");
    expect(note).not.toMatch(/no automated grade/i);
  });

  it("reads the task's other rules off its seed", () => {
    expect(otherScoringRules({ extra_scoring_rules: EXTRAS })).toEqual(["expected_tools", "required_changed_paths"]);
    expect(otherScoringRules(null)).toEqual([]);
  });
});

describe("the task card's verifier block", () => {
  beforeEach(() => {
    state.benchmarkAuthoring = { tool_catalog: [] };
    state.skills = [];
  });

  function card(task) {
    const node = parse(benchmarkTaskField(0, task));
    document.body.innerHTML = "";
    document.body.appendChild(node.querySelector(".benchmark-task"));
    return document.querySelector(".benchmark-task");
  }

  it("names the task's other rules in the grading note", () => {
    const task = card({ name: "t", prompt: "p", scoring_rule: "expected_contains", extra_scoring_rules: EXTRAS });
    const note = task.querySelector("[data-grading-note]");
    expect(note.textContent).toContain("Also graded by: expected_tools, required_changed_paths");
    expect(note.dataset.otherRules).toBe("expected_tools,required_changed_paths");
  });

  it("never tells a task graded by other rules that it has no grade", () => {
    const task = card({ name: "t", prompt: "p", extra_scoring_rules: EXTRAS });
    const note = task.querySelector("[data-grading-note]");
    expect(note.textContent).toContain("Graded by other rules: expected_tools, required_changed_paths");
    expect(note.textContent).not.toMatch(/no automated grade/i);
  });

  it("does not offer 'manual review' for a task graded by other rules", () => {
    const task = card({ name: "t", prompt: "p", extra_scoring_rules: EXTRAS });
    const first = task.querySelector('[name="task-scoring"] option[value=""]');
    expect(first.textContent.trim()).toBe("Graded by other rules");
  });

  it("keeps the other rules named when the author switches the rule", () => {
    const task = card({ name: "t", prompt: "p", extra_scoring_rules: EXTRAS });
    const select = task.querySelector('[name="task-scoring"]');
    select.value = "expected_contains";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    const note = task.querySelector("[data-grading-note]");
    expect(note.textContent).toContain("Also graded by: expected_tools, required_changed_paths");
  });

  it("follows the rules the author types into the Advanced seam", () => {
    // The other rules are set THERE — so the note must follow them, or the
    // form lies about the task being graded right now.
    const task = card({ name: "t", prompt: "p" });
    const seam = task.querySelector('[name="task-extra-rules"]');
    seam.value = '{"expected_tools": ["read"]}';
    seam.dispatchEvent(new Event("input", { bubbles: true }));
    const note = task.querySelector("[data-grading-note]");
    expect(note.textContent).toContain("Graded by other rules: expected_tools");
    expect(note.textContent).not.toMatch(/no automated grade/i);
    expect(task.querySelector('[name="task-scoring"] option[value=""]').textContent.trim()).toBe("Graded by other rules");
  });
});
