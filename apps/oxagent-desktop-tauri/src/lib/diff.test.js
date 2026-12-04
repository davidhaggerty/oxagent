// Unit tests for the unified-diff parser (src/lib/diff.js). This is a faithful
// JS port of the gateway's parse_diff; the fixtures here mirror the cases the
// Rust parser handles so the two stay in lockstep. The parser powers the
// swarm child-diff view (the endpoint returns only raw diff text, not the
// structured files[] the project Changes endpoint returns).

import { describe, it, expect } from "vitest";
import { parseDiff } from "./diff.js";

describe("parseDiff", () => {
  it("returns an empty files array for empty/blank input", () => {
    expect(parseDiff("")).toEqual({ files: [] });
    expect(parseDiff(null)).toEqual({ files: [] });
    expect(parseDiff(undefined)).toEqual({ files: [] });
  });

  it("parses a simple modified file with add/delete/context lines and correct line numbers", () => {
    const diff = [
      "diff --git a/src/main.rs b/src/main.rs",
      "index 111..222 100644",
      "--- a/src/main.rs",
      "+++ b/src/main.rs",
      "@@ -1,3 +1,4 @@",
      " fn main() {",
      "-    println!(\"old\");",
      "+    println!(\"new\");",
      "+    println!(\"world\");",
      " }",
    ].join("\n");
    const { files } = parseDiff(diff);
    expect(files).toHaveLength(1);
    const file = files[0];
    expect(file.old_path).toBe("src/main.rs");
    expect(file.new_path).toBe("src/main.rs");
    expect(file.kind).toBe("modified");
    expect(file.hunks).toHaveLength(1);
    const hunk = file.hunks[0];
    expect(hunk.header).toBe("@@ -1,3 +1,4 @@");
    expect(hunk.old_start).toBe(1);
    expect(hunk.new_start).toBe(1);
    // Five lines: context, delete, add, add, context. Line numbers track the
    // hunk's old/new ranges; the kind + content are the load-bearing fields.
    const [c1, d1, a1, a2, c2] = hunk.lines;
    expect(c1.kind).toBe("context");
    expect(c1.content).toBe("fn main() {");
    expect(d1.kind).toBe("delete");
    expect(d1.content).toBe('    println!("old");');
    expect(a1.kind).toBe("add");
    expect(a1.content).toBe('    println!("new");');
    expect(a2.kind).toBe("add");
    expect(a2.content).toBe('    println!("world");');
    expect(c2.kind).toBe("context");
    expect(c2.content).toBe("}");
    // Line numbers are the file's own, not a running count from 1: the hunk's
    // `-1,3` / `+1,4` start IS the first displayed line's number on that side,
    // so a gutter reading one greater than the file is a line late.
    expect([c1.old_line_no, c1.new_line_no]).toEqual([1, 1]);
    expect(d1.old_line_no).toBe(2);
    expect(a1.new_line_no).toBe(2);
    expect(a2.new_line_no).toBe(3);
    expect([c2.old_line_no, c2.new_line_no]).toEqual([3, 4]);
    expect(d1.new_line_no).toBeNull();
    expect(a1.old_line_no).toBeNull();
  });

  it("marks a file added when the old side is /dev/null", () => {
    const diff = [
      "diff --git a/new.txt b/new.txt",
      "new file mode 100644",
      "--- /dev/null",
      "+++ b/new.txt",
      "@@ -0,0 +1,2 @@",
      "+first",
      "+second",
    ].join("\n");
    const { files } = parseDiff(diff);
    expect(files[0].kind).toBe("added");
    expect(files[0].hunks[0].lines.map((l) => ({ kind: l.kind, content: l.content }))).toEqual([
      { kind: "add", content: "first" },
      { kind: "add", content: "second" },
    ]);
    // Adds carry new-side numbers only.
    expect(files[0].hunks[0].lines.every((l) => l.old_line_no === null && l.new_line_no != null)).toBe(true);
  });

  it("marks a file deleted when the new side is /dev/null", () => {
    const diff = [
      "diff --git a/gone.txt b/gone.txt",
      "deleted file mode 100644",
      "--- a/gone.txt",
      "+++ /dev/null",
      "@@ -1,1 +0,0 @@",
      "-only line",
    ].join("\n");
    const { files } = parseDiff(diff);
    expect(files[0].kind).toBe("deleted");
    expect(files[0].hunks[0].lines.map((l) => ({ kind: l.kind, content: l.content }))).toEqual([
      { kind: "delete", content: "only line" },
    ]);
    // Deletes carry old-side numbers only.
    expect(files[0].hunks[0].lines.every((l) => l.new_line_no === null && l.old_line_no != null)).toBe(true);
  });

  it("marks a binary file and clears its hunks", () => {
    const diff = [
      "diff --git a/logo.png b/logo.png",
      "Binary files a/logo.png and b/logo.png differ",
    ].join("\n");
    const { files } = parseDiff(diff);
    expect(files[0].kind).toBe("binary");
    expect(files[0].hunks).toEqual([]);
  });

  it("parses multiple files and multiple hunks", () => {
    const diff = [
      "diff --git a/a.rs b/a.rs",
      "--- a/a.rs",
      "+++ b/a.rs",
      "@@ -1,1 +1,1 @@",
      "-old",
      "+new",
      "diff --git b/b.rs b/b.rs",
      "--- b/b.rs",
      "+++ b/b.rs",
      "@@ -1,1 +1,2 @@",
      " ctx",
      "+added",
    ].join("\n");
    const { files } = parseDiff(diff);
    expect(files).toHaveLength(2);
    expect(files[0].new_path).toBe("a.rs");
    expect(files[0].hunks[0].lines).toHaveLength(2);
    expect(files[1].new_path).toBe("b.rs");
    expect(files[1].hunks[0].lines).toHaveLength(2);
  });

  it("ignores the no-newline marker line", () => {
    const diff = [
      "diff --git a/f.txt b/f.txt",
      "--- a/f.txt",
      "+++ b/f.txt",
      "@@ -1,1 +1,1 @@",
      "-old",
      "\\ No newline at end of file",
      "+new",
    ].join("\n");
    const { files } = parseDiff(diff);
    // The "\ ..." line is dropped — only the delete + add remain.
    expect(files[0].hunks[0].lines).toHaveLength(2);
  });
});
