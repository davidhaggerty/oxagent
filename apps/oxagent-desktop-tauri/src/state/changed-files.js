// The session's recently edited files — a fold over the transcript's recorded
// per-call `file_diffs`, never over git.
//
// The working tree answers "what differs from HEAD right now", which is empty
// whenever a run committed its work or wrote into a gitignored path. The
// transcript keeps the record in both cases: the patch engine stamps one entry
// per changed file onto each tool result's `data.file_diffs`, and those rows
// outlive commits, later edits, and ignored paths. So this module is the
// panel's memory of what the run touched, while the tree stays the panel's
// view of what is on disk now — two bases, deliberately.

import { state } from "./core.js";
import { countDiffLines, parseDiff } from "../lib/diff.js";

/// How many files the index lists. A long session can touch hundreds; the
/// index is a way back to the recent few, not a file manager.
export const RECENT_FILES_LIMIT = 12;

const EMPTY_FOLD = { rows: [], newest: new Map() };

let memo = { history: null, folded: EMPTY_FOLD };

/// The files this session's transcript recorded an edit to, newest first:
/// `{ path, kind, added, removed, edits }`.
///
/// `state.history` is a tail window — older messages can sit outside it — which
/// suits a recents list: the newest edits are always inside the window.
export function recentlyChangedFiles() {
  return folded().rows;
}

/// The newest diff entry this session recorded for `path` — byte for byte the
/// entry the index's row counted its +/− off — or null when the session never
/// wrote that path inside the visible window.
///
/// The Review tab needs it for the one answer the working tree cannot give: a
/// scoped read of a path the tree has nothing to say about. A run that works in
/// a nested checkout (`.oxagent/worktrees/<name>/…`), writes under a gitignored
/// root, or commits before the operator clicks its row leaves the tree clean,
/// and "No changes to <path>" printed under a row reading +7 −0 is the panel
/// contradicting its own index.
export function recordedDiffForPath(path) {
  if (!path) return null;
  return folded().newest.get(path) || null;
}

/// Memoized on the history array's identity. Every writer replaces that array
/// wholesale (load, tail-window merge, session switch), so identity is a sound
/// change signal and the parse runs once per change rather than once per paint
/// — and the transcript repaints a lot.
function folded() {
  const history = state.history;
  if (memo.history === history) return memo.folded;
  memo = { history, folded: foldChangedFiles(history) };
  return memo.folded;
}

/// Fold the transcript newest-first. A backward walk makes insertion order
/// recency order, so the rows need no sort: a path's first meeting is its
/// newest edit, and every later (older) meeting only counts another edit.
function foldChangedFiles(history) {
  const byPath = new Map();
  const newest = new Map();
  const messages = Array.isArray(history) ? history : [];
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const entries = fileDiffEntries(messages[index]);
    if (!entries) continue;
    for (let entry = entries.length - 1; entry >= 0; entry -= 1) {
      const path = String(entries[entry]?.path || "");
      if (!path) continue;
      const seen = byPath.get(path);
      if (seen) {
        seen.edits += 1;
        continue;
      }
      byPath.set(path, { ...statsForEntry(entries[entry]?.diff), path, edits: 1 });
      newest.set(path, entries[entry]);
    }
  }
  return { rows: [...byPath.values()].slice(0, RECENT_FILES_LIMIT), newest };
}

/// The `file_diffs` one persisted tool message carries, or null. The engine
/// omits the key for a write that changed no bytes and for binary payloads, so
/// an absent key is an ordinary outcome rather than a failure to report.
function fileDiffEntries(message) {
  if (String(message?.role || "").toLowerCase() !== "tool") return null;
  const entries = message.tool_results?.[0]?.data?.file_diffs;
  return Array.isArray(entries) && entries.length ? entries : null;
}

/// Line counts + change kind for one recorded diff entry. An entry the parser
/// cannot read still yields a row: the path is the point of the index, and a
/// stat of zero is honest about a diff that carried no readable lines.
function statsForEntry(diffText) {
  const files = parseDiff(diffText).files;
  let added = 0;
  let removed = 0;
  for (const file of files) {
    const counts = countDiffLines(file);
    added += counts.added;
    removed += counts.removed;
  }
  return { kind: files[0]?.kind || "modified", added, removed };
}
