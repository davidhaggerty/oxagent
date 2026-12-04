// The Review tab's session-changes index (state/changed-files.js): the fold
// over the transcript's recorded per-call `file_diffs`. The point of the fold
// is that it reads the transcript and not git, so the assertions here are all
// about ordering, identity and the newest-diff-wins rule — never about a tree.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { recentlyChangedFiles, recordedDiffForPath, RECENT_FILES_LIMIT } from "./changed-files.js";

// The patch engine's unified-diff shape, one file, `count` added lines.
function diffFor(path, count) {
  const body = Array.from({ length: count }, (_, i) => `+line ${i}`).join("\n");
  return `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -0,0 +1,${count} @@\n${body}\n`;
}

function toolMessage(entries) {
  return { role: "tool", tool_call_id: `c${Math.random()}`, tool_results: [{ data: { file_diffs: entries } }] };
}

const entry = (path, count) => ({ path, diff: diffFor(path, count), truncated: false });

beforeEach(() => {
  state.history = [];
});

describe("the session-changes fold", () => {
  it("returns nothing for an empty or absent transcript", () => {
    expect(recentlyChangedFiles()).toEqual([]);
    state.history = null;
    expect(recentlyChangedFiles()).toEqual([]);
  });

  it("lists the newest edit first", () => {
    // Oldest message first, so the walk has to reverse to get recency right.
    state.history = [toolMessage([entry("old.rs", 1)]), toolMessage([entry("new.rs", 2)])];
    expect(recentlyChangedFiles().map((row) => row.path)).toEqual(["new.rs", "old.rs"]);
  });

  it("keeps one row per path, counting the edits and keeping the newest diff", () => {
    // Two edits of the same file: the row is the file, not the edit — and its
    // stat has to describe the edit it was last met with, or the index reports
    // a stale +/− next to a path whose change has moved on.
    state.history = [toolMessage([entry("src/a.rs", 5)]), toolMessage([entry("src/a.rs", 2)])];
    const rows = recentlyChangedFiles();
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ path: "src/a.rs", added: 2, removed: 0, edits: 2 });
  });

  it("counts additions and deletions off the recorded hunks", () => {
    const diff = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@\n-gone\n+kept\n context\n";
    state.history = [toolMessage([{ path: "x.rs", diff }])];
    const [row] = recentlyChangedFiles();
    expect(row).toMatchObject({ added: 1, removed: 1 });
  });

  it("reads the change kind the parser derives", () => {
    const added = "diff --git a/n.md b/n.md\nnew file mode 100644\n--- /dev/null\n+++ b/n.md\n@@ -0,0 +1,1 @@\n+hi\n";
    const deleted = "diff --git a/gone.md b/gone.md\n--- a/gone.md\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-bye\n";
    state.history = [toolMessage([{ path: "n.md", diff: added }]), toolMessage([{ path: "gone.md", diff: deleted }])];
    const kinds = Object.fromEntries(recentlyChangedFiles().map((row) => [row.path, row.kind]));
    expect(kinds).toEqual({ "n.md": "added", "gone.md": "deleted" });
  });

  it("still yields a row for a diff it cannot parse", () => {
    // A path with no readable diff is still a file the run touched; a stat of
    // zero is the honest report, and dropping the row would hide the edit.
    state.history = [toolMessage([{ path: "weird.bin", diff: "not a diff at all" }])];
    expect(recentlyChangedFiles()).toEqual([
      { kind: "modified", added: 0, removed: 0, path: "weird.bin", edits: 1 },
    ]);
  });

  it("ignores non-tool messages and tool results that carry no diffs", () => {
    state.history = [
      { role: "assistant", content: "I edited src/a.rs" },
      { role: "tool", tool_call_id: "c1", tool_results: [{ data: {} }] },
      { role: "tool", tool_call_id: "c2", tool_results: [{ data: { file_diffs: [] } }] },
      { role: "tool", tool_call_id: "c3" },
    ];
    expect(recentlyChangedFiles()).toEqual([]);
  });

  it("skips entries that name no path", () => {
    state.history = [toolMessage([{ diff: diffFor("x.rs", 1) }, entry("real.rs", 1)])];
    expect(recentlyChangedFiles().map((row) => row.path)).toEqual(["real.rs"]);
  });

  it("caps the list at the index's own limit", () => {
    state.history = [toolMessage(
      Array.from({ length: RECENT_FILES_LIMIT + 5 }, (_, i) => entry(`f${i}.rs`, 1)),
    )];
    expect(recentlyChangedFiles()).toHaveLength(RECENT_FILES_LIMIT);
  });

  it("memoizes on the history array's identity", () => {
    // The transcript repaints far more often than it changes, so the parse has
    // to be keyed on the array identity — the same array must not re-fold, and
    // a replaced one must.
    const history = [toolMessage([entry("a.rs", 1)])];
    state.history = history;
    const first = recentlyChangedFiles();
    expect(recentlyChangedFiles()).toBe(first);
    state.history = [...history, toolMessage([entry("b.rs", 1)])];
    expect(recentlyChangedFiles()).not.toBe(first);
    expect(recentlyChangedFiles()).toHaveLength(2);
  });
});

// The Review tab's answer for a scope the working tree has nothing to say
// about: the newest entry for that path, which is the same entry the index
// row's +/− was counted from. One copy, two surfaces — a fix that reached into
// the fold a second way would let the row and the diff drift apart.
describe("the newest recorded diff for a path", () => {
  it("hands back the newest entry, matching the row's stat", () => {
    state.history = [toolMessage([entry("src/a.rs", 5)]), toolMessage([entry("src/a.rs", 2)])];
    expect(recordedDiffForPath("src/a.rs").diff).toBe(diffFor("src/a.rs", 2));
    // Same source as the row: what the click renders is what the index counted.
    expect(recentlyChangedFiles()[0]).toMatchObject({ path: "src/a.rs", added: 2 });
  });

  it("answers null for a path the session never wrote", () => {
    state.history = [toolMessage([entry("src/a.rs", 1)])];
    expect(recordedDiffForPath("src/b.rs")).toBeNull();
    expect(recordedDiffForPath("")).toBeNull();
    expect(recordedDiffForPath(null)).toBeNull();
  });

  it("keeps answering across the transcript's repaints", () => {
    // The panel repaints far more often than the transcript changes; the lookup
    // rides the same identity-keyed fold as the index, not a second walk.
    const history = [toolMessage([entry("a.rs", 1)])];
    state.history = history;
    expect(recordedDiffForPath("a.rs")).toBe(recordedDiffForPath("a.rs"));
    state.history = [...history, toolMessage([entry("b.rs", 2)])];
    expect(recordedDiffForPath("b.rs").diff).toBe(diffFor("b.rs", 2));
  });
});
