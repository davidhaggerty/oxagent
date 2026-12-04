// The failure vocabulary: what went wrong with a cell, in the operator's
// language. The expectation drives the wording (the task's scoring rules), the
// cell's category covers what no rule explains, and a passing cell explains
// nothing at all.

import { describe, it, expect } from "vitest";
import { failureCauses, failureSentence, failureStory, failureCauseLine } from "./failure-why.js";

const definition = (scoring_rules) => ({ task_id: "t1", prompt: "p", scoring_rules });

describe("failureSentence — the row's why, in prose", () => {
  it("says nothing for a cell that passed", () => {
    expect(failureSentence({ passed: true }, definition({ expected_contains: "X" }))).toBe("");
  });

  it("says nothing for a cell awaiting the operator's verdict", () => {
    expect(failureSentence({ passed: false, review_state: "pending" }, definition({ expected_contains: "X" }))).toBe("");
  });

  it("names the expected text the answer was missing", () => {
    expect(
      failureSentence({ passed: false }, definition({ expected_contains: "VERDICT: PROVEN" })),
    ).toBe("the answer didn't include “VERDICT: PROVEN”");
  });

  it("lists every text an all-of rule wanted", () => {
    expect(
      failureSentence({ passed: false }, definition({ expected_contains_all: ["A", "B"] })),
    ).toBe("the answer was missing “A” and “B”");
  });

  it("names the accepted forms an any-of rule wanted", () => {
    expect(
      failureSentence({ passed: false }, definition({ expected_contains_any: ["A", "B"] })),
    ).toBe("the answer matched none of “A” or “B”");
  });

  it("names the output a check had to print", () => {
    expect(
      failureSentence({ passed: false }, definition({ expected_output: "TESTS_PASSED" })),
    ).toBe("the check didn't print “TESTS_PASSED”");
  });

  it("names the values that had to match", () => {
    expect(
      failureSentence({ passed: false }, definition({ expected_values: { P1: {}, P2: {} } })),
    ).toBe("no value matched “P1” and “P2”");
  });

  it("explains a verification and a changed-file failure together", () => {
    expect(
      failureSentence(
        { passed: false },
        definition({ expected_output: "TESTS_PASSED", requires_changed_file: true }),
      ),
    ).toBe("the check didn't print “TESTS_PASSED” and no file was changed");
  });

  it("blames the timeout, not the expectation", () => {
    // A cell that ran out of time failed for its own reason — naming the
    // expectation instead would send the operator after the wrong thing.
    expect(
      failureSentence(
        { passed: false, failure_category: "timeout" },
        definition({ expected_contains: "X" }),
      ),
    ).toBe("it timed out");
  });

  it("blames an agent error, not the expectation", () => {
    expect(
      failureSentence(
        { passed: false, failure_category: "error" },
        definition({ expected_contains: "X" }),
      ),
    ).toBe("the cell errored");
  });

  it("falls back to the raw reason when no rule explains the failure", () => {
    expect(failureSentence({ passed: false }, definition({}))).toBe("");
    expect(failureCauses({ passed: false }, null)[0].kind).toBe("other");
  });
});

describe("failureStory — the run's story, counted by cause", () => {
  const cell = (passed, category, rules) => ({
    passed,
    failure_category: category,
    task_id: "t1",
    scoring_rules: rules,
  });

  it("counts failed cells by their primary cause", () => {
    const failures = [
      cell(false, "mismatch", { expected_contains: "A" }),
      cell(false, "mismatch", { expected_contains: "B" }),
      cell(false, "timeout", { expected_contains: "C" }),
    ];
    const story = failureStory(failures, (c) => definition(c.scoring_rules));
    expect(story).toBe("2 answers missing the expected text, 1 timeout");
  });

  it("agrees the count with the noun", () => {
    const story = failureStory([cell(false, "mismatch", { expected_contains: "A" })], (c) => definition(c.scoring_rules));
    expect(story).toBe("1 answer missing the expected text");
  });

  it("says nothing when nothing failed", () => {
    expect(failureStory([], () => null)).toBe("");
  });

  it("falls back to the raw category when the definition is gone", () => {
    const story = failureStory([cell(false, "timeout", {})], () => null);
    expect(story).toBe("1 timeout");
  });
});

describe("failureCauseLine — the run's causes as a card's line", () => {
  const cell = (passed, category, rules) => ({
    passed,
    failure_category: category,
    task_id: "t1",
    scoring_rules: rules,
  });

  it("carries the same phrases and counts as the story", () => {
    const failures = [
      cell(false, "mismatch", { expected_contains: "A" }),
      cell(false, "mismatch", { expected_contains: "B" }),
      cell(false, "timeout", { expected_contains: "C" }),
    ];
    const line = failureCauseLine(failures, (c) => definition(c.scoring_rules));
    expect(line).toBe("2 answers missing the expected text · 1 timeout");
  });

  it("says nothing when nothing failed", () => {
    expect(failureCauseLine([], () => null)).toBe("");
  });

  it("says nothing when no cause could be named", () => {
    // "14 failures" beside "14 failed" is noise, not information.
    expect(failureCauseLine([cell(false, "mismatch", {})], () => null)).toBe("");
  });

  it("still names the causes it knows when one cell has none", () => {
    const failures = [
      cell(false, "mismatch", { expected_contains: "A" }),
      cell(false, "mismatch", {}),
    ];
    const line = failureCauseLine(failures, (c) => definition(c.scoring_rules));
    expect(line).toBe("1 answer missing the expected text · 1 failure");
  });
});
