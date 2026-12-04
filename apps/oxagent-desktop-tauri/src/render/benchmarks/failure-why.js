// What went wrong with a cell, in the operator's language.
//
// The expectation drives the wording: it comes from the task's SCORING RULES —
// the contract the author wrote — and NOT from the backend's reason string,
// which is a log line ("response missing 'VERDICT: PROVEN, …'"). The raw
// reason stays reachable (the row's tooltip), so nothing is lost; the row's
// own line becomes prose an operator can read at a glance.
//
// A cell that passed has nothing to explain: its verdict IS the statement, and
// a filler sentence on every passing row is noise the operator reads past.

import { isPendingReview } from "../../state.js";

// The noun phrase each kind is counted under in the run's story, in the
// singular and the plural (the count must agree with the noun: "1 answer
// missing the expected text", "9 answers missing the expected text"). The
// buckets sum to the failed-cell count — a cell is counted under its FIRST
// cause — so the story never claims more failures than the run had.
export const FAILURE_PHRASES = {
  expected_text: { one: "answer missing the expected text", many: "answers missing the expected text" },
  expected_any: { one: "answer matching none of the accepted forms", many: "answers matching none of the accepted forms" },
  expected_output: { one: "check that didn't print the expected output", many: "checks that didn't print the expected output" },
  expected_values: { one: "value that didn't match", many: "values that didn't match" },
  verification: { one: "verification that didn't pass", many: "verifications that didn't pass" },
  changed_file: { one: "cell that changed no file", many: "cells that changed no file" },
  required_path: { one: "cell that missed a required path", many: "cells that missed a required path" },
  timeout: { one: "timeout", many: "timeouts" },
  error: { one: "agent error", many: "agent errors" },
  other: { one: "failure", many: "failures" },
};

// “A” · “A and B” · “A, B and C” — the list a sentence reads best with.
function andList(items) {
  const quoted = items.map((item) => `“${item}”`);
  if (quoted.length <= 1) return quoted.join("");
  const last = quoted[quoted.length - 1];
  return `${quoted.slice(0, -1).join(", ")}${quoted.length > 2 ? "," : " and"} ${last}`;
}

// “A or B” · “A, B or C” — the list a "none of" sentence reads best with.
function orList(items) {
  const quoted = items.map((item) => `“${item}”`);
  if (quoted.length <= 1) return quoted.join("");
  const last = quoted[quoted.length - 1];
  return `${quoted.slice(0, -1).join(", ")} or ${last}`;
}

// Every cause of one cell's failure, in the order the rules read. Empty for a
// cell that passed or that is waiting for the operator's verdict (the review
// panel explains that one).
export function failureCauses(task, definitionTask) {
  if (!task || task.passed || isPendingReview(task)) return [];
  // A timeout and an agent error are not rule failures: whatever the task
  // expected, the cell ran out of time or the agent broke. They come first so
  // the row explains the real cause instead of blaming the expectation.
  const category = String(task.failure_category || "").toLowerCase();
  if (category === "timeout") return [{ kind: "timeout", sentence: "it timed out" }];
  if (category === "error") return [{ kind: "error", sentence: "the cell errored" }];
  const rules = definitionTask?.scoring_rules;
  if (!rules || typeof rules !== "object") return [{ kind: "other", sentence: "" }];
  const causes = [];
  if (typeof rules.expected_contains === "string") {
    causes.push({ kind: "expected_text", sentence: `the answer didn't include “${rules.expected_contains}”` });
  }
  if (Array.isArray(rules.expected_contains_all) && rules.expected_contains_all.length) {
    causes.push({ kind: "expected_text", sentence: `the answer was missing ${andList(rules.expected_contains_all)}` });
  }
  if (Array.isArray(rules.expected_contains_any) && rules.expected_contains_any.length) {
    causes.push({ kind: "expected_any", sentence: `the answer matched none of ${orList(rules.expected_contains_any)}` });
  }
  if (typeof rules.expected_output === "string") {
    causes.push({ kind: "expected_output", sentence: `the check didn't print “${rules.expected_output}”` });
  }
  if (rules.expected_values && typeof rules.expected_values === "object") {
    const labels = Object.keys(rules.expected_values);
    if (labels.length) causes.push({ kind: "expected_values", sentence: `no value matched ${andList(labels)}` });
  }
  if (rules.requires_verification === true) {
    causes.push({ kind: "verification", sentence: "the verification didn't pass" });
  }
  if (rules.requires_changed_file === true) {
    causes.push({ kind: "changed_file", sentence: "no file was changed" });
  }
  if (Array.isArray(rules.required_changed_paths) && rules.required_changed_paths.length) {
    causes.push({ kind: "required_path", sentence: `a required path wasn't changed` });
  }
  return causes.length ? causes : [{ kind: "other", sentence: "" }];
}

// The row's why, in one sentence: every cause, joined the way a sentence
// joins ("the check didn't print “TESTS_PASSED” and no file was changed").
// Empty when the cell passed or when nothing explains it — the caller falls
// back to the raw reason in that case.
export function failureSentence(task, definitionTask) {
  const causes = failureCauses(task, definitionTask);
  if (!causes.length) return "";
  const sentences = causes.map((cause) => cause.sentence).filter(Boolean);
  if (!sentences.length) return "";
  if (sentences.length === 1) return sentences[0];
  return `${sentences.slice(0, -1).join(", ")} and ${sentences[sentences.length - 1]}`;
}

// The kind a cell is counted under — its FIRST cause. The row, the run story
// and the task list's filter all read it, so a cell's class never depends on
// where it happens to be rendered.
export function failureKind(task, definitionTask) {
  return failureCauses(task, definitionTask)[0]?.kind || null;
}

// The run's failure buckets: one entry per cause, with the count and the noun
// phrase. The story line and the task list's filter read the SAME list, so a
// bucket always shows exactly the tasks the filter would open.
export function failureBuckets(failures, lookupDefinition) {
  const counts = new Map();
  for (const cell of failures) {
    const kind = failureKind(cell, lookupDefinition?.(cell)) || "other";
    counts.set(kind, (counts.get(kind) || 0) + 1);
  }
  return [...counts.entries()].map(([kind, count]) => {
    const phrases = FAILURE_PHRASES[kind] || FAILURE_PHRASES.other;
    return { kind, count, phrase: count === 1 ? phrases.one : phrases.many };
  });
}

// The run's story: how many cells failed, and why, in one line. The buckets
// count failed cells by their PRIMARY cause, so they sum to the failed-cell
// count. `lookupDefinition` resolves a cell's definition task (its rules are
// what the wording is built from); it may return null.
export function failureStory(failures, lookupDefinition) {
  return failureBuckets(failures, lookupDefinition)
    .map((bucket) => `${bucket.count} ${bucket.phrase}`)
    .join(", ");
}

// The run's causes as one line, for a surface that already carries the
// counts (the lab panel's run card): the SAME phrases and the SAME counts
// the story uses, joined for a card. Empty when no cause could be named — a
// line reading "14 failures" beside "14 failed" is noise, not information.
export function failureCauseLine(failures, lookupDefinition) {
  const buckets = failureBuckets(failures, lookupDefinition);
  if (!buckets.length) return "";
  if (buckets.every((bucket) => bucket.kind === "other")) return "";
  return buckets.map((bucket) => `${bucket.count} ${bucket.phrase}`).join(" · ");
}
