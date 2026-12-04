// Diff-stat unit contract: the +N -N chip's numbers.
// Two sources — the patch engine's unified diffs (exact, persisted rows) and
// the call's own arguments — plus the
// precedence rule that a PRESENT file_diffs array wins even when it reports
// no change (a no-op patch must not resurrect the estimate as a fake chip).

import { describe, it, expect } from "vitest";
import { countLines, diffStatFromArgs, diffStatFromDiffs, diffStat } from "./diff-stat.js";

describe("countLines", () => {
  it("counts lines the way the estimate needs: empty 0, no trailing newline, trailing newline", () => {
    expect(countLines("")).toBe(0);
    expect(countLines("a")).toBe(1);
    expect(countLines("a\nb")).toBe(2);
    expect(countLines("a\nb\n")).toBe(2);
    expect(countLines("\n")).toBe(1);
  });
});

describe("diffStatFromArgs — the live-row estimate", () => {
  it("reads the replace pair of an edit", () => {
    expect(diffStatFromArgs("edit", { path: "a.rs", old_text: "x\ny\nz", new_text: "x\ny" }))
      .toEqual({ added: 2, removed: 3 });
  });

  it("counts a write's content as additions only", () => {
    expect(diffStatFromArgs("write", { path: "new.txt", content: "one\ntwo\n" }))
      .toEqual({ added: 2, removed: 0 });
  });

  it("sums a patch's operations, skipping ops that carry no text (delete)", () => {
    expect(diffStatFromArgs("workspace_patch", {
      operations: [
        { op: "update", path: "a.rs", old_text: "a\nb", new_text: "a\nb\nc" },
        { op: "create", path: "b.rs", content: "hello" },
        { op: "delete", path: "c.rs" },
      ],
    })).toEqual({ added: 4, removed: 2 });
  });

  it("accepts the alternate field families", () => {
    expect(diffStatFromArgs("str_replace", { oldString: "1\n2", newString: "9" }))
      .toEqual({ added: 1, removed: 2 });
  });

  it("nulls out for non-patch tools, empty args, and textless patches", () => {
    expect(diffStatFromArgs("grep", { pattern: "x" })).toBeNull();
    expect(diffStatFromArgs("edit", {})).toBeNull();
    expect(diffStatFromArgs("edit", null)).toBeNull();
  });
});

describe("diffStatFromDiffs — the exact stat", () => {
  const diff = [
    "diff --git a/a.rs b/a.rs",
    "--- a/a.rs",
    "+++ b/a.rs",
    "@@ -1,3 +1,3 @@",
    " keep",
    "-gone",
    "-also gone",
    "+here",
    "\\ No newline at end of file",
  ].join("\n");

  it("counts payload lines only — headers, hunk metadata, and no-newline marks excluded", () => {
    expect(diffStatFromDiffs([{ diff }])).toEqual({ added: 1, removed: 2 });
  });

  it("sums across files and skips empty entries", () => {
    expect(diffStatFromDiffs([{ diff }, { diff: "" }, { diff: "--- x\n+++ y\n+new" }]))
      .toEqual({ added: 2, removed: 2 });
  });

  it("nulls out for absent diffs and for a changed-nothing array", () => {
    expect(diffStatFromDiffs(null)).toBeNull();
    expect(diffStatFromDiffs([])).toBeNull();
    expect(diffStatFromDiffs([{ diff: "context only" }])).toBeNull();
  });
});

describe("diffStat precedence", () => {
  it("prefers the exact stat when file_diffs is present", () => {
    expect(diffStat("workspace_patch", { operations: [{ op: "update", path: "a", old_text: "1\n2\n3", new_text: "1\n2\n3\n4\n5" }] }, [{ diff: "-z" }]))
      .toEqual({ added: 0, removed: 1 });
  });

  it("a present empty array reports no change — never the args estimate", () => {
    expect(diffStat("workspace_patch", { operations: [{ op: "update", path: "a", old_text: "1\n2", new_text: "1\n2" }] }, []))
      .toBeNull();
  });

  it("falls back to the estimate when file_diffs is absent", () => {
    expect(diffStat("edit", { path: "a", old_text: "x", new_text: "y\nz" }, undefined))
      .toEqual({ added: 2, removed: 1 });
  });
});
