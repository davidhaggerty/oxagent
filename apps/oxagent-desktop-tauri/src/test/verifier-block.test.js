// Verifier-block contract: the task editor's grading controls map 1:1 to
// what crates/benchmarks/src/scoring.rs grades. The two list-valued contains
// rules ride expected_text as one substring per line (the scaffold seam
// splits them; scoringPayload emits real arrays for the PUT path), every
// mode states what it grades, and the expected_output ↔ verification-command
// coupling warns when the command half is missing.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
const { taskToEditorSeed, benchmarkTaskField, scoringPayload, gradingNote, verificationNote, isListScoringRule } =
  await import("../render/editor.js");

// The catalog as the backend serves it (GET /api/v1/benchmark-authoring →
// scoring_rule_presets, derived from the SCORING_RULES table scoring.rs
// grades with).
const CATALOG = [
  { id: "expected_contains", value_type: "string", description: "Pass only when the final response contains this text." },
  { id: "expected_contains_all", value_type: "array", description: "Pass only when the final response contains ALL of the given substrings." },
  { id: "expected_contains_any", value_type: "array", description: "Pass when the final response contains ANY of the given substrings." },
  { id: "expected_values", value_type: "object", description: "Pass when every label appears as LABEL=<number> in the response." },
  { id: "expected_output", value_type: "string", description: "Run a verification command and pass when its stdout contains this text." },
  { id: "requires_verification", value_type: "boolean", description: "Pass only when a verification record exists and has no failures." },
  { id: "requires_changed_file", value_type: "boolean", description: "Pass only when a changed-file record exists." },
  { id: "required_changed_paths", value_type: "array", description: "Pass only when every listed workspace-relative path changed." },
  { id: "external_reward", value_type: "number", description: "Pass only when the run's receipt metadata carries `reward` at or above this minimum." },
  { id: "expected_tools", value_type: "array", description: "Pass only when the receipt shows a call to every named tool." },
  { id: "forbidden_tools", value_type: "array", description: "Fail when the receipt shows a call to ANY named tool." },
  { id: "expected_tool_line", value_type: "object", description: "Pass only when the final response reports the named tool's last line verbatim." },
  { id: "max_tool_call_counts", value_type: "object", description: "Fail when any named tool is called more than its capped number of times." },
  { id: "max_delegated_children", value_type: "number", description: "Fail when the total child tasks across every swarm_spawn call exceeds this." },
  { id: "max_receipt_tokens", value_type: "number", description: "Fail when the run's receipt token total exceeds this ceiling." },
  { id: "requires_subagent", value_type: "boolean", description: "Fail unless the run's receipt carries the `subagent_used` stamp." },
  { id: "human_review", value_type: "boolean", description: "Hand the verdict to a person." },
];

describe("list-form scoring rules round-trip", () => {
  it("taskToEditorSeed maps the array rules to a line-joined expected_text", () => {
    const all = taskToEditorSeed({
      name: "t",
      prompt: "p",
      scoring_rules: { expected_contains_all: ["PROVEN", "UNPROVEN"] },
    });
    expect(all.scoring_rule).toBe("expected_contains_all");
    expect(all.expected_text).toBe("PROVEN\nUNPROVEN");

    const any = taskToEditorSeed({
      name: "t",
      prompt: "p",
      scoring_rules: { expected_contains_any: ["yes", "no"] },
    });
    expect(any.scoring_rule).toBe("expected_contains_any");
    expect(any.expected_text).toBe("yes\nno");
  });

  it("scoringPayload emits real arrays and drops an empty list", () => {
    expect(
      scoringPayload({ scoring_rule: "expected_contains_all", expected_text: " PROVEN \n UNPROVEN\n\n" }),
    ).toEqual({ expected_contains_all: ["PROVEN", "UNPROVEN"] });
    expect(
      scoringPayload({ scoring_rule: "expected_contains_any", expected_text: "yes" }),
    ).toEqual({ expected_contains_any: ["yes"] });
    expect(scoringPayload({ scoring_rule: "expected_contains_all", expected_text: "  \n" })).toEqual({});
  });

  it("a full round-trip preserves the list rules through seed → payload", () => {
    const seed = taskToEditorSeed({
      name: "t",
      prompt: "p",
      scoring_rules: { expected_contains_all: ["A", "B"] },
    });
    expect(scoringPayload({ scoring_rule: seed.scoring_rule, expected_text: seed.expected_text })).toEqual({
      expected_contains_all: ["A", "B"],
    });
  });
});

describe("the verifier block renders what scoring.rs grades", () => {
  it("offers every simple grading mode with its grading note", () => {
    const host = document.createElement("div");
    host.innerHTML = benchmarkTaskField(0, {
      name: "t",
      prompt: "p",
      scoring_rule: "expected_output",
      expected_text: "HELLO",
      verification_commands: ["uv run python -m src.main"],
    });
    const options = [...host.querySelectorAll('[name="task-scoring"] option')].map((o) => o.value);
    expect(options).toEqual([
      "",
      "expected_contains",
      "expected_contains_all",
      "expected_contains_any",
      "expected_output",
      "requires_verification",
      "requires_changed_file",
    ]);
    expect(host.querySelector("[data-grading-note]").textContent).toContain("stdout");
    expect(host.querySelector("[data-verify-note]").textContent).toContain("stdout");
    // The list textarea exists and is bound to the list value shape.
    const list = host.querySelector('[name="task-expected-list"]').closest(".scoring-detail");
    expect(list.dataset.valueTypes).toBe("array");
    // Verification commands live in the verifier block (the coupling is
    // visible), not buried under Execution — one row per command, with the
    // program picked from the list the harness accepts.
    const verifyRow = host.querySelector(".verifier-block .verify-command-rule");
    expect(verifyRow.querySelector('[name="task-verify-program"]').value).toBe("uv");
    expect(verifyRow.querySelector('[name="task-verify-args"]').value).toBe("run python -m src.main");
  });

  it("warns when expected_output has no verification command, and stays quiet otherwise", () => {
    const host = document.createElement("div");
    host.innerHTML = benchmarkTaskField(0, { name: "t", prompt: "p", scoring_rule: "expected_output", expected_text: "X" });
    expect(host.querySelector("[data-verifier-warn]").style.display).toBe("block");
    const host2 = document.createElement("div");
    host2.innerHTML = benchmarkTaskField(0, { name: "t", prompt: "p", scoring_rule: "expected_contains", expected_text: "X" });
    expect(host2.querySelector("[data-verifier-warn]").style.display).toBe("none");
  });

  it("grading notes prefer the server catalog over the fallback", () => {
    expect(gradingNote("expected_contains")).toContain("contains this text");
    // The fallback mirrors the SCORING_RULES catalog text.
    expect(verificationNote("requires_verification")).toContain("exit 0");
    expect(verificationNote("")).toContain("not graded");
    expect(isListScoringRule("expected_contains_all")).toBe(true);
    expect(isListScoringRule("expected_output")).toBe(false);
  });
});

describe("the dropdown serves the catalog's rules", () => {
  beforeEach(() => {
    state.benchmarkAuthoring = { scoring_rule_presets: CATALOG };
  });

  it("offers the rules the catalog adds and keeps the object ones in the seam", () => {
    const host = document.createElement("div");
    host.innerHTML = benchmarkTaskField(0, { name: "t", prompt: "p" });
    const options = [...host.querySelectorAll('[name="task-scoring"] option')].map((o) => o.value);
    expect(options).toContain("expected_tools");
    expect(options).toContain("forbidden_tools");
    expect(options).toContain("max_receipt_tokens");
    expect(options).not.toContain("max_tool_call_counts");
    // The seam names the rules the dropdown cannot hold — on the tooltip
    // Since the one-line diet folded the enumeration out of the
    // visible helper.
    expect(host.querySelector('[name="task-extra-rules"]').closest("label").querySelector("small").getAttribute("title")).toContain("max_tool_call_counts");
  });

  it("shows the control the rule's value shape needs", () => {
    const list = document.createElement("div");
    list.innerHTML = benchmarkTaskField(0, {
      name: "t",
      prompt: "p",
      scoring_rule: "expected_tools",
      expected_text: "swarm_spawn",
    });
    expect(list.querySelector('[name="task-expected-list"]').closest(".scoring-detail").style.display).toBe("block");
    expect(list.querySelector('[name="task-expected"]').closest(".scoring-detail").style.display).toBe("none");

    const number = document.createElement("div");
    number.innerHTML = benchmarkTaskField(0, {
      name: "t",
      prompt: "p",
      scoring_rule: "max_receipt_tokens",
      expected_number: "5000",
    });
    expect(number.querySelector('[name="task-expected-number"]').value).toBe("5000");
    expect(number.querySelector('[name="task-expected-number"]').closest(".scoring-detail").style.display).toBe("block");
  });

  it("stores a list rule's value as a list and a number rule's as a number", () => {
    expect(scoringPayload({ scoring_rule: "expected_tools", expected_text: "swarm_spawn\nconsult" })).toEqual({
      expected_tools: ["swarm_spawn", "consult"],
    });
    expect(scoringPayload({ scoring_rule: "max_receipt_tokens", expected_number: "5000" })).toEqual({
      max_receipt_tokens: 5000,
    });
    expect(scoringPayload({ scoring_rule: "requires_subagent" })).toEqual({ requires_subagent: true });
  });

  it("opens a task graded by a catalog rule with that rule selected", () => {
    const seed = taskToEditorSeed({
      name: "t",
      prompt: "p",
      scoring_rules: { expected_tools: ["swarm_spawn"], max_tool_call_counts: { swarm_spawn: 1 } },
    });
    expect(seed.scoring_rule).toBe("expected_tools");
    expect(seed.expected_text).toBe("swarm_spawn");
    expect(seed.extra_scoring_rules).toEqual({ max_tool_call_counts: { swarm_spawn: 1 } });
  });
});
