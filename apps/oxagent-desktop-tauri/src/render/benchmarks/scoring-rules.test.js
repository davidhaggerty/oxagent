// The scoring-rule vocabulary the editor's dropdown serves. The catalog
// (GET /api/v1/benchmark-authoring → scoring_rule_presets, derived from the
// SCORING_RULES table scoring.rs grades with) decides which rules exist and
// what shape each rule's value takes; these tests pin the three contracts
// that follow from it: the dropdown serves every rule the form can hold, the
// value control follows the rule's shape, and the rules the form cannot hold
// stay named in the Advanced seam.

import { describe, it, expect } from "vitest";
import {
  FALLBACK_SEAM_RULES,
  MANUAL_REVIEW_RULE,
  formHoldsRule,
  ruleValue,
  ruleValueType,
  scoringRuleOptions,
  seedRuleFromRules,
  seamRuleNames,
} from "./scoring-rules.js";

// The catalog as the backend serves it: every SCORING_RULES entry with its
// value type.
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
  { id: MANUAL_REVIEW_RULE, value_type: "boolean", description: "Hand the verdict to a person." },
];

describe("the dropdown serves the catalog", () => {
  it("offers every rule whose value the form can hold", () => {
    const ids = scoringRuleOptions(CATALOG).map((option) => option.id);
    expect(ids).toContain("expected_contains");
    expect(ids).toContain("expected_tools");
    expect(ids).toContain("forbidden_tools");
    expect(ids).toContain("required_changed_paths");
    expect(ids).toContain("external_reward");
    expect(ids).toContain("max_delegated_children");
    expect(ids).toContain("max_receipt_tokens");
    expect(ids).toContain("requires_subagent");
    // 13 of the catalog's 16 named rules are reachable; the three
    // object-shaped ones need a structured editor and stay in the JSON seam.
    // With the manual-review mode (the catalog's own rule) the form reaches
    // 14 of the catalog's 17.
    expect(ids.length).toBe(13);
    expect(ids.length + 1).toBe(14);
  });

  it("keeps the manual-review mode out of the rule list", () => {
    const ids = scoringRuleOptions(CATALOG).map((option) => option.id);
    expect(ids).not.toContain(MANUAL_REVIEW_RULE);
  });

  it("carries each rule's value shape on its option", () => {
    const options = scoringRuleOptions(CATALOG);
    const shape = (id) => options.find((option) => option.id === id)?.value_type;
    expect(shape("expected_contains")).toBe("string");
    expect(shape("expected_tools")).toBe("array");
    expect(shape("max_receipt_tokens")).toBe("number");
    expect(shape("requires_subagent")).toBe("boolean");
  });

  it("gives every offered rule a label the dropdown can show", () => {
    for (const option of scoringRuleOptions(CATALOG)) {
      expect(option.label).toBeTruthy();
      expect(option.label).not.toBe(option.id);
    }
  });

  it("falls back to the rules the form knew before the catalog landed", () => {
    const ids = scoringRuleOptions([]).map((option) => option.id);
    expect(ids).toEqual([
      "expected_contains",
      "expected_contains_all",
      "expected_contains_any",
      "expected_output",
      "requires_verification",
      "requires_changed_file",
    ]);
  });
});

describe("the rules the dropdown cannot hold", () => {
  it("names the object-shaped rules for the seam", () => {
    expect(seamRuleNames(CATALOG)).toEqual(["expected_values", "expected_tool_line", "max_tool_call_counts"]);
    expect(seamRuleNames([])).toEqual(FALLBACK_SEAM_RULES);
  });

  it("keeps them out of the dropdown", () => {
    for (const id of seamRuleNames(CATALOG)) {
      expect(formHoldsRule(id, CATALOG)).toBe(false);
    }
  });
});

describe("the rule's value, shaped by its type", () => {
  it("keeps a text rule's value as one text", () => {
    expect(ruleValue("string", { text: " DONE " })).toBe("DONE");
    expect(ruleValue("string", { text: "  " })).toBeNull();
  });

  it("keeps a list rule's value as a list of lines", () => {
    expect(ruleValue("array", { list: " PROVEN \n UNPROVEN \n\n" })).toEqual(["PROVEN", "UNPROVEN"]);
    expect(ruleValue("array", { list: "  \n" })).toBeNull();
  });

  it("keeps a number rule's value a number", () => {
    expect(ruleValue("number", { number: "5000" })).toBe(5000);
    expect(ruleValue("number", { number: "" })).toBeNull();
    expect(ruleValue("number", { number: "abc" })).toBeNull();
  });

  it("keeps a flag rule's value true", () => {
    expect(ruleValue("boolean", {})).toBe(true);
  });

  it("reads the type from the catalog, not from a hand-written list", () => {
    expect(ruleValueType("max_receipt_tokens", CATALOG)).toBe("number");
    expect(ruleValueType("expected_tool_line", CATALOG)).toBe("object");
  });
});

describe("a stored task's rules seed the dropdown", () => {
  it("picks the first holdable rule the task carries", () => {
    const picked = seedRuleFromRules({ expected_contains: "READY", expected_tools: ["swarm_spawn"] }, CATALOG);
    expect(picked.rule).toBe("expected_contains");
    expect(picked.text).toBe("READY");
  });

  it("puts a list rule's value in the list carrier", () => {
    const picked = seedRuleFromRules({ expected_tools: ["swarm_spawn", "consult"] }, CATALOG);
    expect(picked.rule).toBe("expected_tools");
    expect(picked.text).toBe("swarm_spawn\nconsult");
  });

  it("puts a number rule's value in the number carrier", () => {
    const picked = seedRuleFromRules({ max_receipt_tokens: 5000 }, CATALOG);
    expect(picked.rule).toBe("max_receipt_tokens");
    expect(picked.number).toBe("5000");
  });

  it("skips a rule the form cannot hold", () => {
    const picked = seedRuleFromRules({ max_tool_call_counts: { swarm_spawn: 1 } }, CATALOG);
    expect(picked.rule).toBe("");
  });

  it("selects nothing when the task carries no holdable rule", () => {
    expect(seedRuleFromRules({}, CATALOG)).toEqual({ rule: "", text: "", number: "" });
  });
});
