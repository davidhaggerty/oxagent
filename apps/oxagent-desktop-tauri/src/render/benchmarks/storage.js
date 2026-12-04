// The Storage modal: bulk benchmark-run reclamation over the gateway's purge
// route (CLI `oxagent benchmark purge` parity — the desktop reach that route
// was built for). Two scopes — age (`older_than_days`) or per-benchmark count
// (`keep` newest terminal runs retained). A dry-run preview sits between the
// operator's intent and the destructive confirm: the Purge button exists only
// after a preview, and the preview's scope + numbers stay rendered beside it,
// so a stale preview can't masquerade as a fresh one.
//
// THE PREVIEW IS A SNAPSHOT. It carries the scope + value it was computed
// from, the Purge button acts on that snapshot, and an edit to the scope or
// the number invalidates the preview — the gate is re-earned by a fresh
// preview. The operator's cutoff and the set the purge takes are therefore
// the same thing: the field says one thing and the modal deletes that.

import { esc } from "../../state/format.js";
import { showModal, modalHead, patch } from "../_internal.js";
import { state } from "../../state.js";

// The most recent modal state — the action layer re-renders through
// setStorageState without re-reading the DOM (the checkpoints-modal shape).
// `preview` holds the snapshot ({ scope, value, count, … }); `scope`/`days`/
// `keep` are the form's current values; `stale` marks a preview that an edit
// invalidated.
let last = { scope: "age", days: 30, keep: 5, preview: null, error: null, stale: false };

/// Read side for action handlers (what the current preview was computed from).
export function lastStorageState() {
  return last;
}

/// Patch the module state and repaint the review region in place — the scope
/// + number inputs belong to the operator, so they keep their focus, caret,
/// and value across a repaint.
export function setStorageState(patchState) {
  last = { ...last, ...patchState };
  paintReview();
}

/// Open the Storage modal. A fresh open drops any prior preview/error (the
/// destructive gate must be re-earned each session) but keeps the last-chosen
/// scope + numbers — the operator usually retries a nearby cutoff.
export function openStorageModal() {
  last = { ...last, preview: null, error: null, stale: false };
  storageModal();
}

/// The live form's scope + value — what the operator has set right now.
export function storageFormState(form) {
  const scope = form?.querySelector('[name="scope"]')?.value === "keep" ? "keep" : "age";
  const raw = scope === "age" ? form?.querySelector('[name="days"]')?.value : form?.querySelector('[name="keep"]')?.value;
  const value = Math.max(1, Math.floor(Number(raw) || 0));
  return { scope, value };
}

/// Fold the form's live values into the module state (the form is the
/// operator's; the state follows it).
function syncForm(form) {
  const days = Number(form?.querySelector('[name="days"]')?.value) || 0;
  const keep = Number(form?.querySelector('[name="keep"]')?.value) || 0;
  const scope = form?.querySelector('[name="scope"]')?.value === "keep" ? "keep" : "age";
  last = { ...last, scope, days: days || last.days, keep: keep || last.keep };
}

/// An edit to the scope or the number invalidates the preview: the armed
/// button acts on the previewed cutoff, so it must not stay armed for a form
/// that disagrees with it. Returns true when the preview was dropped.
export function invalidateStoragePreview(form = document.querySelector('#modal form[data-form="storage-purge"]')) {
  if (!form || !last.preview) return false;
  syncForm(form);
  const live = storageFormState(form);
  if (live.scope === last.preview.scope && live.value === last.preview.value) return false;
  last = { ...last, preview: null, stale: true };
  paintReview();
  return true;
}

// The ids a group shows before the "... +N more" tail; groups beyond
// MAX_PREVIEW_GROUPS fold into a trailing more-line.
const MAX_PREVIEW_IDS = 8;
const MAX_PREVIEW_GROUPS = 8;

/// The dry-run candidates rendered as per-benchmark groups: head = the
/// definition's name (id fallback), ids beneath. Group order follows the
/// route's selection order (first appearance in `candidates`).
function groupedPreviewBlock(preview) {
  const definitions = state.benchmarkResults?.benchmarks || [];
  const nameFor = (benchmarkId) => {
    const def = definitions.find((d) => d.benchmark_id === benchmarkId);
    return def?.name || benchmarkId;
  };
  const groups = [];
  for (const candidate of preview.candidates) {
    const id = String(candidate.benchmark_id ?? "");
    let group = groups.find((g) => g.benchmarkId === id);
    if (!group) {
      group = { benchmarkId: id, ids: [] };
      groups.push(group);
    }
    group.ids.push(String(candidate.run_id ?? ""));
  }
  const shown = groups.slice(0, MAX_PREVIEW_GROUPS);
  const extraGroups = groups.length - shown.length;
  return `<div class="storage-preview-groups">
    ${shown.map((group) => `
      <div class="storage-preview-group">
        <div class="storage-preview-group-head">${esc(nameFor(group.benchmarkId))} · ${group.ids.length} run${group.ids.length === 1 ? "" : "s"}</div>
        <pre class="storage-preview-ids">${esc(group.ids.slice(0, MAX_PREVIEW_IDS).join("\n"))}${group.ids.length > MAX_PREVIEW_IDS ? `\n… +${group.ids.length - MAX_PREVIEW_IDS} more` : ""}</pre>
      </div>`).join("")}
    ${extraGroups > 0 ? `<p class="storage-preview-more">… +${extraGroups} more benchmark${extraGroups === 1 ? "" : "s"}</p>` : ""}
  </div>`;
}

// The flat fallback (a response without `candidates`): the capped id list.
function flatPreviewBlock(preview) {
  return `<pre class="storage-preview-ids">${esc(preview.would_purge.slice(0, 8).join("\n"))}${preview.would_purge.length > 8 ? `\n… +${preview.would_purge.length - 8} more` : ""}</pre>`;
}

// The scope the preview was computed from, in words.
function scopeSentence(preview) {
  return preview.scope === "age"
    ? `older than ${preview.value} days`
    : `beyond the newest ${preview.value} per benchmark`;
}

// The destructive-review region: what a preview found, the error, and the
// button that acts on it. ONE region, so a repaint can disarm the button
// without touching the operator's half-typed cutoff.
function reviewRegion() {
  const { preview, stale, error } = last;
  const body = preview
    ? `<div class="storage-preview">
        <p><strong>${preview.count}</strong> terminal run${preview.count === 1 ? "" : "s"} would be purged (${esc(scopeSentence(preview))}).</p>
        ${preview.candidates && preview.candidates.length
          ? groupedPreviewBlock(preview)
          : preview.would_purge && preview.would_purge.length
            ? flatPreviewBlock(preview)
            : ""}
      </div>`
    : stale
      ? `<p class="muted" data-storage-stale>The scope changed since this preview — preview again to arm the purge.</p>`
      : `<p class="muted">Preview first — nothing is deleted until you review the list and confirm.</p>`;
  const errorBlock = error ? `<p class="modal-error">${esc(error)}</p>` : "";
  const purgeButton = preview
    ? `<button type="button" class="danger" data-action="purge-storage-runs">Purge ${preview.count} run${preview.count === 1 ? "" : "s"}</button>`
    : "";
  return `${body}${errorBlock}
      <div class="form-row">
        <button class="ghost" type="submit">Preview</button>
        ${purgeButton}
        <button type="button" data-action="close-modal">Close</button>
      </div>`;
}

// Repaint the review region in place (the inputs keep the operator's focus).
function paintReview() {
  const region = document.querySelector("#modal [data-storage-review]");
  if (!region) return;
  patch(region, reviewRegion());
}

export function storageModal() {
  const { scope, days, keep } = last;
  showModal(`
    ${modalHead({
      title: "Benchmark Storage",
      subtitle: "Bulk-delete terminal runs to reclaim clutter. Running and queued runs are never touched.",
    })}
    <form class="form-stack" data-form="storage-purge">
      <label class="form-field"><span>Scope</span>
        <select name="scope" autofocus data-input="select">
          <option value="age" ${scope === "age" ? "selected" : ""}>Older than N days</option>
          <option value="keep" ${scope === "keep" ? "selected" : ""}>Keep N newest per benchmark</option>
        </select>
      </label>
      <div class="form-row">
        <label class="form-field"><span>Older than (days)</span><input type="number" name="days" min="1" max="3650" value="${esc(String(days))}"></label>
        <label class="form-field"><span>Keep newest per benchmark</span><input type="number" name="keep" min="1" max="1000" value="${esc(String(keep))}"></label>
      </div>
      <p class="muted">Only the number for the selected scope is used.</p>
      <div data-storage-review>${reviewRegion()}</div>
    </form>
    <p class="muted">Purged runs keep their flight receipts — produced code stays recoverable; scorecards and isolated workspaces go.</p>
  `);
}
