// Drag-to-sort for the Agents pill's subagent models (render/swarm.js).
//
// The picked list IS the rotation order the server hands delegated work out
// in, so reordering it is a setting, not a cosmetic: a drop PATCHes the same
// `oxagent.grug_roster.workers` axis the checkboxes write, and the row order
// the operator sees is that stored order.
//
// Wired once from main.js. The listeners are delegated because morphdom
// re-renders the rows on every state change — the grip is resolved from
// `[data-subagent-drag]` at event time, never cached. Pointer capture keeps the
// drag tracking outside the grip, and the same reorder is reachable from the
// keyboard: the grip is a button, so ↑/↓ step the model one slot.

import {
  state,
  grugRosterMirror,
  setGrugRosterMirror,
  requestRender,
} from "./state.js";
import { patchGrugRoster } from "./api.js";
import { showToast } from "./render.js";

// A drop lands before a row when the pointer is in its upper half, after it in
// the lower half — the same convention as every list that sorts by drag.
const DROP_MIDPOINT = 0.5;

/// The picked rows only: the unpicked tail is alphabetical and has no order of
/// its own, so a drag must never be able to land inside it.
function pickedRows(list) {
  if (!list) return [];
  return [...list.querySelectorAll("[data-subagent-row].is-picked")];
}

/// Where a drop at `clientY` would insert into `rows` — an index in 0..n.
/// `-1` means the geometry is unreadable, which aborts the drop rather than
/// guessing an order.
function dropIndexAt(rows, clientY) {
  for (let index = 0; index < rows.length; index += 1) {
    const rect = rows[index].getBoundingClientRect?.();
    if (!rect || !Number.isFinite(rect.top) || !Number.isFinite(rect.height)) return -1;
    if (clientY < rect.top + rect.height * DROP_MIDPOINT) return index;
  }
  return rows.length;
}

/// `order` with the entry at `from` moved to insert before index `to` in the
/// ORIGINAL list (the drop index a pointer produces). Pure so the keyboard path
/// and the pointer path can't disagree about what a move means.
export function moveWithin(order, from, to) {
  if (from < 0 || from >= order.length) return order.slice();
  const next = order.slice();
  const [moved] = next.splice(from, 1);
  const target = to > from ? to - 1 : to;
  next.splice(Math.max(0, Math.min(next.length, target)), 0, moved);
  return next;
}

/// Persist one order: optimistic mirror first (the rows repaint in the new
/// order immediately), then the server's answer — a rejected write restores
/// the previous roster and says so, exactly like the checkbox handler.
async function commitOrder(order) {
  const sessionId = state.selectedSessionId;
  if (!sessionId || order.length < 2) return;
  const previous = grugRosterMirror(sessionId);
  setGrugRosterMirror(sessionId, {
    ...(previous || {}),
    roster: { ...(previous?.roster || {}), workers: order },
  });
  requestRender();
  try {
    const payload = await patchGrugRoster(sessionId, { workers: order });
    if (payload) {
      setGrugRosterMirror(sessionId, {
        ...(previous || {}),
        ...payload,
        surface: payload.surface || previous?.surface,
      });
    }
  } catch (error) {
    if (previous) setGrugRosterMirror(sessionId, previous);
    else setGrugRosterMirror(sessionId, {});
    showToast(error?.message || "Couldn't save the subagent order.", "warn");
  }
  requestRender();
}

function clearDropMarks(rows) {
  rows.forEach((row) => row.classList.remove("is-drop-before", "is-drop-after"));
}

function markDrop(rows, dropIndex) {
  clearDropMarks(rows);
  if (dropIndex < 0) return;
  if (dropIndex < rows.length) rows[dropIndex].classList.add("is-drop-before");
  else rows[rows.length - 1]?.classList.add("is-drop-after");
}

function onPointerDown(event) {
  const grip = event.target?.closest?.("[data-subagent-drag]");
  if (!grip) return;
  if (typeof event.button === "number" && event.button !== 0) return;
  const row = grip.closest("[data-subagent-row]");
  const rows = pickedRows(row?.parentElement);
  if (!row || rows.length < 2) return;
  event.preventDefault();
  if (typeof grip.focus === "function") grip.focus({ preventScroll: true });
  if (typeof grip.setPointerCapture === "function") {
    // A press released before capture lands is not an error.
    try { grip.setPointerCapture(event.pointerId); } catch { /* released mid-press */ }
  }
  const root = document.documentElement;
  root.classList.add("subagent-reordering");
  row.classList.add("is-dragging");
  let dropIndex = -1;

  const onMove = (moveEvent) => {
    dropIndex = dropIndexAt(rows, moveEvent.clientY);
    markDrop(rows, dropIndex);
  };
  const onUp = () => finish(true);
  const onCancel = () => finish(false);

  function finish(commit) {
    grip.removeEventListener("pointermove", onMove);
    grip.removeEventListener("pointerup", onUp);
    grip.removeEventListener("pointercancel", onCancel);
    root.classList.remove("subagent-reordering");
    row.classList.remove("is-dragging");
    clearDropMarks(rows);
    if (!commit || dropIndex < 0) return;
    const order = rows.map((entry) => entry.dataset.value);
    const from = order.indexOf(row.dataset.value);
    const next = moveWithin(order, from, dropIndex);
    if (from < 0 || next.join("\u0000") === order.join("\u0000")) return;
    commitOrder(next);
  }

  grip.addEventListener("pointermove", onMove);
  grip.addEventListener("pointerup", onUp);
  grip.addEventListener("pointercancel", onCancel);
}

function onKeyDown(event) {
  const grip = event.target?.closest?.("[data-subagent-drag]");
  if (!grip) return;
  const step = event.key === "ArrowUp" ? -1 : event.key === "ArrowDown" ? 1 : 0;
  if (!step) return;
  const row = grip.closest("[data-subagent-row]");
  const rows = pickedRows(row?.parentElement);
  const order = rows.map((entry) => entry.dataset.value);
  const from = order.indexOf(row?.dataset.value);
  if (from < 0) return;
  event.preventDefault();
  // "Insert before" indices: one slot up is `from - 1`, one slot down is
  // `from + 2` (the entry between them is the one being stepped over).
  const to = step < 0 ? from - 1 : from + 2;
  const next = moveWithin(order, from, to);
  if (next.join("\u0000") === order.join("\u0000")) return;
  commitOrder(next);
  requestAnimationFrame(() => {
    document.querySelector(`[data-subagent-drag][data-value="${row.dataset.value.replace(/"/g, '\\"')}"]`)?.focus?.();
  });
}

let wired = false;

/// Bind the delegated listeners once. Idempotent so a hot reload or a second
/// init from the shell can't double-drive one drag.
export function initSubagentReorder() {
  if (wired) return;
  wired = true;
  document.addEventListener("pointerdown", onPointerDown);
  document.addEventListener("keydown", onKeyDown);
}
