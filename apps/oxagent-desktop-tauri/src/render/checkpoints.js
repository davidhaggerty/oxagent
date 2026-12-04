// Operator checkpoint surface — the desktop sibling of
// `oxagent sessions checkpoints` / `checkpoint-restore` (gateway routes
// `GET /api/v1/sessions/:id/checkpoints` and
// `POST /api/v1/sessions/:id/checkpoints/restore`).
//
// The model-facing `workspace_snapshot` / `workspace_restore` tools and the
// runner's continuous auto-checkpoint-before-mutation write into
// a private shadow git repo; this modal gives the OPERATOR the same view the CLI
// exposes: list every snapshot (hash + reason, newest first) and rewind the
// workspace to one. Restore is destructive by design, so it confirms first.

import { esc } from "../state/format.js";
import { showModal, modalHead } from "./_internal.js";

// Module-local render state (the memoryDraft pattern) so the action layer can
// re-render the modal with an opened diff without re-fetching the list.
let lastEntries = [];
let lastHead = null;
let lastDiffs = {};

/// The most recent modal render's inputs — for action-layer re-renders.
export function lastCheckpointsState() {
  return { entries: lastEntries, head: lastHead, diffs: lastDiffs };
}

/// Render the checkpoints modal from already-fetched `entries` (the
/// `checkpoints` array from `getCheckpoints`, newest first) plus the live
/// workspace HEAD so the current position is marked. `head` is optional
/// (best-effort: not every workspace has one exposed); when present and matching
/// an entry's hash, that row is marked "current".
///
/// Each row carries `data-hash` for the restore action. The first (root) commit
/// is the empty baseline — restoring to it returns the workspace to empty, so it
/// gets its own muted label rather than a Restore button only.
///
/// `diffs` (hash → diff text) carries per-row diffs the operator already opened
/// (the CLI `/diff` parity): a row whose diff is present renders it inline
/// instead of the "View diff" button, so an open diff survives re-renders.
export function checkpointsModal(entries, { head = null, diffs = {} } = {}) {
  lastEntries = entries || [];
  lastHead = head;
  lastDiffs = diffs;
  const rows = (entries || []).map((entry, index) =>
    checkpointRow(entry, index, entries.length, head, diffs[entry.hash]),
  );
  const count = (entries || []).length;
  const subtitle = count
    ? `${count} snapshot${count === 1 ? "" : "s"} — the workspace is rewound on restore.`
    : "No snapshots yet — the runner auto-checkpoints before each edit.";
  showModal(`
    ${modalHead({
      title: "Workspace Checkpoints",
      subtitle,
    })}
    <div class="checkpoints-list">
      ${rows.join("") || `<p class="empty">No checkpoints for this workspace.</p>`}
    </div>
    <p class="checkpoints-foot">Restore rewinds every non-ignored file to the snapshot — modified files revert, deleted files return, files created after the snapshot are removed. Ignored files (<code>.oxagent/</code>, <code>target/</code>, …) are never touched.</p>
  `);
}

function checkpointRow(entry, index, total, head, diff) {
  const isRoot = index === total - 1;
  const isCurrent = head && entry.hash === head;
  const shortHash = (entry.hash || "").slice(0, 12);
  const subject = entry.subject || (isRoot ? "baseline (empty workspace)" : "(no message)");
  const label = isRoot ? "baseline" : `#${total - 1 - index}`;
  const currentBadge = isCurrent
    ? `<span class="checkpoint-current">current</span>`
    : "";
  // The root baseline is restorable too (returns the workspace to empty), so it
  // keeps the Restore button — the operator may want to discard everything.
  // The per-row diff shows what a restore to this
  // snapshot would change, so the destructive action is a reviewed one.
  const diffBlock = diff !== undefined && diff !== null
    ? `<pre class="checkpoint-diff">${esc(diff || "(no changes since this snapshot)")}</pre>`
    : `<button type="button" class="ghost checkpoint-diff-btn" data-action="view-checkpoint-diff" data-hash="${esc(entry.hash)}">View diff</button>`;
  return `<article class="checkpoint-row${isCurrent ? " is-current" : ""}">
    <div class="checkpoint-row-head">
      <code class="checkpoint-hash" title="${esc(entry.hash)}">${esc(shortHash)}</code>
      <span class="checkpoint-label">${esc(label)}</span>
      ${currentBadge}
    </div>
    <p class="checkpoint-subject" title="${esc(subject)}">${esc(subject)}</p>
    <div class="checkpoint-row-actions">${diffBlock}<button type="button" class="ghost checkpoint-restore" data-action="restore-checkpoint" data-hash="${esc(entry.hash)}">Restore</button></div>
  </article>`;
}
