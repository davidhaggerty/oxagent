// Per-call change stats for tool-row summaries: the
// compact "+N -N" line counts beside a patch row's target chip.
// Two sources, in fidelity order:
//
//   1. The patch engine's unified diffs (persisted rows ride them on the
//      result's data.file_diffs) — count the +/- payload lines for the exact
//      stat, deletions and all (including whole-file deletes, whose call
//      arguments carry no text at all).
//   2. The call's own arguments (live rows, before any result exists) —
//      coarse estimate: full line counts of the before/after texts.
//      OxAgent's update ops carry small replace blocks, so the estimate
//      lands on the exact number for the common edit; a present-but-empty
//      file_diffs array (bytes unchanged) suppresses the chip rather than
//      falling back to it.
//
// Pure module — no DOM, no imports.

const PATCH_NAME = /(edit|patch|write|str_replace|multi.?edit)/i;

const BEFORE_FIELDS = ["old_text", "oldString", "oldText", "before"];
const AFTER_FIELDS = ["new_text", "new_string", "newString", "newText", "after", "content"];

export function countLines(text) {
  const value = String(text ?? "");
  if (value.length === 0) return 0;
  let count = 1;
  for (let i = 0; i < value.length; i++) {
    if (value.charCodeAt(i) === 10) count++;
  }
  if (value.charCodeAt(value.length - 1) === 10) count--;
  return count;
}

function firstString(record, fields) {
  if (!record || typeof record !== "object") return undefined;
  for (const field of fields) {
    const value = record[field];
    if (typeof value === "string") return value;
  }
  return undefined;
}

function recordStat(record) {
  const before = firstString(record, BEFORE_FIELDS);
  const after = firstString(record, AFTER_FIELDS);
  return {
    removed: before !== undefined ? countLines(before) : 0,
    added: after !== undefined ? countLines(after) : 0,
  };
}

export function diffStatFromArgs(name, args) {
  if (!PATCH_NAME.test(String(name ?? ""))) return null;
  if (!args || typeof args !== "object") return null;
  let added = 0;
  let removed = 0;
  const operations = Array.isArray(args.operations) ? args.operations : [args];
  for (const op of operations) {
    if (!op || typeof op !== "object") continue;
    const stat = recordStat(op);
    added += stat.added;
    removed += stat.removed;
  }
  if (added === 0 && removed === 0) return null;
  return { added, removed };
}

export function diffStatFromDiffs(entries) {
  if (!Array.isArray(entries)) return null;
  let added = 0;
  let removed = 0;
  for (const entry of entries) {
    const text = String(entry?.diff ?? "");
    if (!text) continue;
    for (const line of text.split("\n")) {
      // Unified-diff payload only: the +++/--- headers share the +/- prefix
      // and hunk metadata starts with @@ — none of it is a changed line.
      if (line.startsWith("+") && !line.startsWith("+++")) added++;
      else if (line.startsWith("-") && !line.startsWith("---")) removed++;
    }
  }
  if (added === 0 && removed === 0) return null;
  return { added, removed };
}

/// The row's stat: exact when the patch engine reported diffs (an empty
/// array means "ran, changed nothing" — no chip), estimate for live rows.
export function diffStat(name, args, fileDiffs) {
  if (Array.isArray(fileDiffs)) return diffStatFromDiffs(fileDiffs);
  return diffStatFromArgs(name, args);
}
