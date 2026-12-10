// Which session the right dock's Explorer answers for.
//
// The dock is shared by every center tab, but exactly one thing decides whose
// workspace its relative paths belong to: the transcript on screen. A
// benchmark cell drill-in shows a real session — `benchmark-task:<run>:<…>`,
// whose workspace is that cell's own fixture copy — and it deliberately does
// not move the thread selection: `state.benchTranscript` holds it, and
// `state/streaming.js` keys the cell's stream separately for the same reason.
// Reading the panel against `state.selectedSessionId` therefore resolved every
// cell-relative path against the wrong workspace — the tree showed the chat
// thread's repo while the viewer answered "Path not found in workspace:
// .oxagent/render/_diag26.png" about a screenshot the cell had just written.
//
// So every Explorer read asks this module for its session id, and the caches
// are stamped with it (`state.explorerScopeId`). A scope change — a cell
// opened, a cell closed, a thread switched — drops them: the tree, the file
// bytes, the media and the diff scopes all key on workspace-RELATIVE paths,
// which mean nothing outside the workspace they came from.

import { state } from "./core.js";

/// The session whose workspace the Explorer, its viewer, and its diff scopes
/// read: the benchmark cell on screen when one is open, else the selected
/// thread.
export function panelSessionId() {
  const cell = state.benchTranscript?.sessionId;
  // Only while that cell's pane is the visible surface: a transcript outlives
  // its drill-in (a rail tab switch clears `viewMode` but leaves the rows in
  // state), and the dock must not stay pointed at a workspace the operator is
  // no longer looking at.
  if (cell && state.viewMode === "benchmark-cell") return cell;
  return state.selectedSessionId || "";
}

const scopeListeners = new Set();

/// Register a callback for a real scope change (see `notifyPanelScopeChanged`).
export function registerPanelScopeChange(fn) {
  if (typeof fn !== "function") return () => {};
  scopeListeners.add(fn);
  return () => scopeListeners.delete(fn);
}

/// Drop every panel cache and stamp the scope it now reads. Entries are keyed
/// by workspace-relative path, so a cache can only be trusted inside the
/// workspace it was fetched from — the same reason `resetExplorerState` exists
/// for thread switches, minus the panel/canvas teardown a scope change must
/// not do (the operator is looking at the dock, not leaving it).
export function clearPanelScopeCaches() {
  state.projectTree = null;
  state.projectTreeLoading = false;
  state.projectTreeError = null;
  state.projectTreeChildren = {};
  state.selectedFilePath = null;
  state.projectFileCache = {};
  state.projectFileLoading = false;
  state.projectFileError = null;
  state.projectDiffCache = {};
  state.projectDiffLoading = false;
  state.projectDiffError = null;
  state.projectDiffNotice = null;
  state.projectFileIndex = null;
  // Object URLs stay pinned in the webview for the process's lifetime once
  // created, so dropped media is revoked before the map is replaced.
  for (const entry of Object.values(state.projectMediaCache)) {
    if (entry?.objectUrl) URL.revokeObjectURL(entry.objectUrl);
  }
  state.projectMediaCache = {};
  state.explorerScopeId = panelSessionId();
}

/// Re-stamp the panel's scope after the transcript on screen changed and say
/// whether it really did. Idempotent: listeners run only on a real change, so
/// a redundant call (a re-open of the same cell) repaints nothing.
export function notifyPanelScopeChanged() {
  if (state.explorerScopeId === panelSessionId()) return false;
  clearPanelScopeCaches();
  for (const listener of scopeListeners) listener();
  return true;
}
