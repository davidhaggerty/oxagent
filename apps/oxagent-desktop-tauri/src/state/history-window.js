// Absolute-index helpers for a contiguous transcript window.
import { state } from "./core.js";

export function absoluteHistoryLength() {
  return Number.isInteger(state.historyTotal)
    ? state.historyTotal
    : (state.history?.length || 0) + (state.historyOffset || 0);
}

export function messageAtIndex(index) {
  if (!Number.isInteger(index)) return null;
  return state.history?.[index - (state.historyOffset || 0)] ?? null;
}

export function absoluteIndexOf(localIndex) {
  return localIndex + (state.historyOffset || 0);
}

export function mergeTailWindow(current, page) {
  const fresh = Array.isArray(page?.history) ? page.history : [];
  if (!Array.isArray(current) || !current.length || !fresh.length) return { history: fresh, replaced: true };
  const oldestFreshId = fresh[0]?.id;
  if (!Number.isInteger(oldestFreshId)) return { history: fresh, replaced: true };
  const cut = current.findIndex((row) => row.id === oldestFreshId);
  if (cut === -1) return { history: fresh, replaced: true };
  return { history: current.slice(0, cut).concat(fresh), replaced: false };
}
