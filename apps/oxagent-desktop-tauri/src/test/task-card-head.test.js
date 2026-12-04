// The task card's focused head: the fields that decide whether a task is
// graded come FIRST, and the tool/skill chips (30+ checkboxes) collapse into
// one disclosure whose summary line says what the task may use.
//
// The chips used to sit ABOVE the verifier block, so a fresh task card led
// with the least-changed controls and buried the task's contract. These tests
// pin the new order, the collapsed block, and the summary's count.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../test/_harness.js";
import { benchmarkTaskField, capabilitiesSummary } from "../render.js";
import "../actions.js";

const REAL_TOOLS = [
  { name: "read", category: "workspace", description: "Read a workspace file." },
  { name: "grep", category: "workspace", description: "Search workspace files." },
  { name: "process_exec", category: "commands", description: "Run a command." },
  { name: "skill_load", category: "skills", description: "Load an Agent Skill." },
];

const sectionOrder = (node) =>
  [...node.querySelector(".benchmark-task").children].map((el) => el.className || el.tagName);

describe("the task card's focused head", () => {
  beforeEach(() => {
    state.benchmarkAuthoring = { tool_catalog: REAL_TOOLS };
    state.skills = [{ name: "code-review", description: "Review code.", package_hash: "abc" }];
  });

  it("reads name → prompt → verifier → execution → capabilities → advanced", () => {
    const order = sectionOrder(parse(benchmarkTaskField(0)));
    const verifierAt = order.findIndex((c) => c.includes("task-scoring"));
    const execAt = order.findIndex((c) => c.includes("task-exec"));
    const capabilitiesAt = order.findIndex((c) => c.includes("task-capabilities"));
    const advancedAt = order.findIndex((c) => c.includes("task-advanced"));
    expect(verifierAt).toBeGreaterThanOrEqual(0);
    expect(verifierAt).toBeLessThan(execAt);
    expect(execAt).toBeLessThan(capabilitiesAt);
    expect(capabilitiesAt).toBeLessThan(advancedAt);
  });

  it("keeps every capability chip inside the collapsed block", () => {
    const node = parse(benchmarkTaskField(0));
    const chips = [...node.querySelectorAll('[name="task-tools"], [name="task-skills"]')];
    expect(chips.length).toBe(REAL_TOOLS.length + 1);
    // The chips are still there (the save path reads them by name) — they are
    // just no longer above the verifier.
    expect(chips.every((chip) => chip.closest(".task-capabilities"))).toBe(true);
  });

  it("collapses the capabilities block and summarises the selection", () => {
    const node = parse(benchmarkTaskField(0, { allowed_tools: ["read", "grep"], allowed_skills: ["code-review"] }));
    const details = node.querySelector(".task-capabilities");
    expect(details.hasAttribute("open")).toBe(false);
    const summary = details.querySelector("summary");
    expect(summary.textContent).toContain("Capabilities");
    expect(summary.querySelector("[data-capabilities-count]").textContent).toBe("2 tools · 1 skill");
  });

  it("says so when a task may use nothing", () => {
    const node = parse(benchmarkTaskField(0));
    expect(node.querySelector("[data-capabilities-count]").textContent).toBe("None selected");
  });

  it("counts the selection in the operator's words", () => {
    expect(capabilitiesSummary(0, 0)).toBe("None selected");
    expect(capabilitiesSummary(1, 0)).toBe("1 tool");
    expect(capabilitiesSummary(3, 2)).toBe("3 tools · 2 skills");
    expect(capabilitiesSummary(0, 1)).toBe("1 skill");
  });

  it("keeps the summary honest while the author picks chips", () => {
    // The block is collapsed, so a summary that goes stale would misreport
    // what the task may use. The change handler recounts the selection.
    const node = parse(benchmarkTaskField(0));
    document.body.innerHTML = "";
    document.body.appendChild(node.querySelector(".benchmark-task"));
    const count = document.querySelector("[data-capabilities-count]");
    expect(count.textContent).toBe("None selected");
    const read = document.querySelector('[name="task-tools"][value="read"]');
    read.checked = true;
    read.dispatchEvent(new Event("change", { bubbles: true }));
    expect(count.textContent).toBe("1 tool");
    const skill = document.querySelector('[name="task-skills"][value="code-review"]');
    skill.checked = true;
    skill.dispatchEvent(new Event("change", { bubbles: true }));
    expect(count.textContent).toBe("1 tool · 1 skill");
  });
});
