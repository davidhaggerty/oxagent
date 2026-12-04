// The scoring-rule vocabulary the editor's dropdown serves: which rules
// exist, what shape each rule's value takes, and the label the dropdown and
// the value control show. The catalog itself comes from the backend
// (GET /api/v1/benchmark-authoring → scoring_rule_presets, derived from the
// SCORING_RULES table scoring.rs grades with); the fallbacks below mirror
// the rules the form already knew, for renders before the catalog lands
// (tests, first paint).

// The rule that means "a person decides" — the catalog's boolean rule with
// no grade of its own. The form's empty option IS this rule.
export const MANUAL_REVIEW_RULE = "human_review";

// The dropdown's short labels. The catalog carries a sentence per rule — too
// long for an option — so the label lives here while the rule's MEANING
// rides the grading note (the catalog's description).
export const SCORING_RULE_LABELS = {
  expected_contains: "Expected contains",
  expected_contains_all: "Expected contains — all of",
  expected_contains_any: "Expected contains — any of",
  expected_values: "Expected values",
  expected_output: "Expected output",
  requires_verification: "Requires verification",
  requires_changed_file: "Requires changed file",
  required_changed_paths: "Required changed paths",
  external_reward: "External reward",
  expected_tools: "Expected tools",
  forbidden_tools: "Forbidden tools",
  expected_tool_line: "Expected tool line",
  max_tool_call_counts: "Max tool calls",
  max_delegated_children: "Max delegated children",
  max_receipt_tokens: "Max receipt tokens",
  requires_subagent: "Requires a subagent",
};

// What the value control asks for, per rule. The generic shape hint rides
// the control's <small>; this is the part that says WHAT the value means.
export const RULE_VALUE_LABELS = {
  expected_contains: "Expected text",
  expected_output: "Text the run program's stdout must contain",
  expected_contains_all: "Substrings that must all appear",
  expected_contains_any: "Substrings, any of which may appear",
  required_changed_paths: "Paths that must change",
  expected_tools: "Tools that must be called",
  forbidden_tools: "Tools that must not be called",
  external_reward: "Minimum reward the run must report",
  max_delegated_children: "Most child tasks the run may delegate",
  max_receipt_tokens: "Most receipt tokens the run may burn",
  requires_subagent: "",
  requires_verification: "",
  requires_changed_file: "",
};

// The value shape each rule takes, mirroring the catalog for the rules the
// form already knew plus the ones the catalog added.
export const RULE_VALUE_TYPES = {
  expected_contains: "string",
  expected_contains_all: "array",
  expected_contains_any: "array",
  expected_output: "string",
  requires_verification: "boolean",
  requires_changed_file: "boolean",
  required_changed_paths: "array",
  external_reward: "number",
  expected_tools: "array",
  forbidden_tools: "array",
  max_delegated_children: "number",
  max_receipt_tokens: "number",
  requires_subagent: "boolean",
};

// The rules the dropdown offers before the catalog lands (tests, first
// paint). Once the catalog is here it is the only source of truth.
export const FALLBACK_OPTION_RULES = [
  "expected_contains",
  "expected_contains_all",
  "expected_contains_any",
  "expected_output",
  "requires_verification",
  "requires_changed_file",
];

// The rules whose value is an object — the dropdown cannot hold them, so the
// Advanced seam is their home and the seam names them.
export const FALLBACK_SEAM_RULES = ["expected_values", "expected_tool_line", "max_tool_call_counts"];

// The value shapes the form can hold: one text, a list of lines, a number, or
// nothing (a flag). A rule whose value is an object needs a structured
// editor, so it stays in the Advanced JSON seam — and the seam names it.
export const FORM_VALUE_TYPES = new Set(["string", "array", "number", "boolean"]);

// The shape hint each value control carries. A string needs no hint (one
// field holds it); a list needs the "one per line" contract; a number's input
// type already says it.
export const VALUE_TYPE_HINTS = {
  string: "",
  array: "one per line",
  number: "",
};

function presetId(preset) {
  return typeof preset === "string" ? preset : preset?.id || "";
}

// A rule's value shape: the catalog's answer, or the fallback for the rules
// the form knew before the catalog landed.
export function ruleValueType(rule, presets = []) {
  const entry = (presets || []).find((preset) => presetId(preset) === rule);
  return entry?.value_type || RULE_VALUE_TYPES[rule] || "";
}

// Whether the form can hold this rule's value.
export function formHoldsRule(rule, presets = []) {
  return FORM_VALUE_TYPES.has(ruleValueType(rule, presets));
}

// The dropdown's options: every catalog rule whose value the form can hold,
// in the catalog's order, each with the label and the shape it takes.
export function scoringRuleOptions(presets = []) {
  const ids = (presets || []).length ? (presets || []).map(presetId) : FALLBACK_OPTION_RULES;
  return ids
    .filter((id) => id && id !== MANUAL_REVIEW_RULE && formHoldsRule(id, presets))
    .map((id) => ({
      id,
      label: SCORING_RULE_LABELS[id] || id,
      value_type: ruleValueType(id, presets),
    }));
}

// The rules the dropdown cannot show — the object-shaped ones — so the
// Advanced seam can name them instead of leaving the author to guess.
export function seamRuleNames(presets = []) {
  const ids = (presets || []).length ? (presets || []).map(presetId) : FALLBACK_SEAM_RULES;
  return ids.filter((id) => id && id !== MANUAL_REVIEW_RULE && !formHoldsRule(id, presets));
}

// The rule's value, shaped by the rule's type: one text, a list of lines, a
// number, or the flag itself. `null` when the value is absent.
export function ruleValue(type, values = {}) {
  const text = values.text || "";
  const list = values.list || "";
  const number = values.number || "";
  if (type === "boolean") return true;
  if (type === "string") return text.trim() || null;
  if (type === "array") {
    const lines = list
      .split("\n")
      .map((line) => line.trim())
      .filter(Boolean);
    return lines.length ? lines : null;
  }
  if (type === "number") {
    if (String(number).trim() === "") return null;
    const parsed = Number(number);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

// The rule the dropdown should show for a stored task's rules, plus that
// rule's value — catalog-driven, so a task graded by a rule the form now
// holds opens with that rule selected (and its value in the control) instead
// of an empty dropdown. The first holdable rule in the catalog's order wins;
// the rest stay in the preserved extras.
export function seedRuleFromRules(rules = {}, presets = []) {
  const ids = (presets || []).length ? (presets || []).map(presetId) : FALLBACK_OPTION_RULES;
  for (const id of ids) {
    if (!id || id === MANUAL_REVIEW_RULE) continue;
    const type = ruleValueType(id, presets);
    if (!FORM_VALUE_TYPES.has(type)) continue;
    const value = rules[id];
    if (value === undefined || value === null) continue;
    if (type === "boolean") {
      if (value === true) return { rule: id, text: "", number: "" };
      continue;
    }
    if (type === "string") {
      if (typeof value === "string" && value) return { rule: id, text: value, number: "" };
      continue;
    }
    if (type === "array") {
      if (Array.isArray(value) && value.length) return { rule: id, text: value.join("\n"), number: "" };
      continue;
    }
    if (type === "number") {
      if (typeof value === "number" && Number.isFinite(value)) {
        return { rule: id, text: "", number: String(value) };
      }
      continue;
    }
  }
  return { rule: "", text: "", number: "" };
}
