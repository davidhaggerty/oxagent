// Parse a unified git diff text into the structured shape the gateway returns
// for `/api/v1/sessions/:id/project/diff` — `{ files: [{old_path, new_path,
// kind, hunks: [{header, old_start, old_lines, new_start, new_lines, lines:
// [{kind, old_line_no, new_line_no, content}]}]}] }`.
//
// This is a faithful JS port of the gateway's `parse_diff`
// (crates/gateway/src/http/project_explorer.rs), kept in lockstep so the same
// raw diff text produces identical structure on both sides. It exists because
// the swarm child-diff endpoint returns only the raw `diff` string (captured on
// the flight receipt), not the parsed `files[]` — so the client parses it to
// reuse the same diff renderer the project Changes tab uses.
//
// Behavior notes (mirroring the Rust parser):
// - `diff --git a/X b/Y` starts a file; paths are the `a/`/`b/`-stripped parts.
// - `--- /dev/null` => kind "added"; `+++ /dev/null` => kind "deleted".
// - `Binary files ... differ` => kind "binary", hunks cleared.
// - `@@ -os,ol +ns,nl @@` starts a hunk; line numbers are computed by counting
//   prior context/add/delete lines within the hunk from the hunk's own start
//   (git's `-os`/`+ns` ARE the first displayed lines' numbers), so the renderer
//   gets exact old/new gutter numbers, including gaps where the other side has
//   no line.
// - `\ No newline at end of file` lines are ignored (they start with `\`).
// - A line that's part of the diff metadata but doesn't match any prefix
//   (e.g. `index abc..def`, `new file mode`, `rename from`) is skipped — only
//   the prefixes below are structurally meaningful.

/// Parse unified diff text into structured files/hunks/lines. Returns
/// `{ files: [...] }`. An empty or non-diff input returns `{ files: [] }`.
export function parseDiff(diffText) {
  const text = String(diffText ?? "");
  if (!text) return { files: [] };
  const files = [];
  let currentFile = null;
  let currentHunk = null;
  const lines = text.split("\n");
  for (const line of lines) {
    if (line.startsWith("diff --git ")) {
      if (currentHunk) { currentFile?.hunks.push(currentHunk); currentHunk = null; }
      if (currentFile) files.push(currentFile);
      const rest = line.slice("diff --git ".length);
      const parts = rest.split(" ");
      const oldPath = (parts[0] || "").startsWith("a/") ? parts[0].slice(2) : (parts[0] || "");
      const newPath = (parts[1] || "").startsWith("b/") ? parts[1].slice(2) : (parts[1] || "");
      currentFile = { old_path: oldPath, new_path: newPath, kind: "modified", hunks: [] };
    } else if (line.startsWith("--- ")) {
      if (line.startsWith("--- /dev/null") && currentFile) currentFile.kind = "added";
    } else if (line.startsWith("+++ ")) {
      if (line.startsWith("+++ /dev/null") && currentFile) currentFile.kind = "deleted";
    } else if (line.startsWith("Binary files ")) {
      if (currentFile) { currentFile.kind = "binary"; currentFile.hunks = []; currentHunk = null; }
    } else if (line.startsWith("@@ ")) {
      if (currentHunk) { currentFile?.hunks.push(currentHunk); }
      // Parse "@@ -old_start,old_lines +new_start,new_lines @@ optional section heading"
      const rest = line.slice("@@ ".length);
      const atEnd = rest.lastIndexOf(" @@");
      const ranges = atEnd >= 0 ? rest.slice(0, atEnd) : rest;
      const parts = ranges.split(" ");
      const oldRange = (parts[0] || "").startsWith("-") ? (parts[0] || "").slice(1) : "0,0";
      const newRange = (parts[1] || "").startsWith("+") ? (parts[1] || "").slice(1) : "0,0";
      const [oldStart, oldLines] = parseRange(oldRange);
      const [newStart, newLines] = parseRange(newRange);
      currentHunk = { header: line, old_start: oldStart, old_lines: oldLines, new_start: newStart, new_lines: newLines, lines: [] };
    } else if (line.startsWith("+") && !line.startsWith("+++ ")) {
      // Addition. The hunk's new_start IS the first line's number, so the
      // running count of add/context lines is already the offset within the
      // hunk — adding one numbered every line a line late.
      if (currentHunk) {
        const newLineNo = currentHunk.new_start + currentHunk.lines.filter((l) => l.kind === "add" || l.kind === "context").length;
        currentHunk.lines.push({ kind: "add", old_line_no: null, new_line_no: newLineNo, content: line.slice(1) });
      }
    } else if (line.startsWith("-") && !line.startsWith("--- ")) {
      // Deletion.
      if (currentHunk) {
        const oldLineNo = currentHunk.old_start + currentHunk.lines.filter((l) => l.kind === "delete" || l.kind === "context").length;
        currentHunk.lines.push({ kind: "delete", old_line_no: oldLineNo, new_line_no: null, content: line.slice(1) });
      }
    } else if (line.startsWith(" ")) {
      // Context — numbered on both sides, each from its own start.
      if (currentHunk) {
        const oldLineNo = currentHunk.old_start + currentHunk.lines.filter((l) => l.kind === "delete" || l.kind === "context").length;
        const newLineNo = currentHunk.new_start + currentHunk.lines.filter((l) => l.kind === "add" || l.kind === "context").length;
        currentHunk.lines.push({ kind: "context", old_line_no: oldLineNo, new_line_no: newLineNo, content: line.slice(1) });
      }
    }
    // "\ No newline at end of file" and unrecognized metadata lines are ignored.
  }
  // Finalize the last hunk/file.
  if (currentHunk) currentFile?.hunks.push(currentHunk);
  if (currentFile) files.push(currentFile);
  return { files };
}

/// Additions/deletions across a parsed file's hunks. The one fold every stat
/// reader goes through, so a single file cannot report two different stat
/// pairs depending on which surface asked.
export function countDiffLines(file) {
  let added = 0;
  let removed = 0;
  for (const hunk of file?.hunks || []) {
    for (const line of hunk.lines || []) {
      if (line.kind === "add") added += 1;
      else if (line.kind === "delete") removed += 1;
    }
  }
  return { added, removed };
}

function parseRange(range) {
  const parts = range.split(",");
  const start = Number.parseInt(parts[0] || "0", 10) || 0;
  const count = Number.parseInt(parts[1] || "0", 10) || 0;
  return [start, count];
}
