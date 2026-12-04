// Working-tree diff lifecycle for the Review tab: the cache key, the file in
// focus, and the invalidation that keeps a painted diff honest after a run
// writes to the tree.
//
// The Review tab renders from `state.projectDiffCache` and nothing else, so
// every path that can open the panel or change the tree has to come through
// here — an absent entry is the difference between a diff and the panel's
// empty state, and a stale one is a diff that quietly lies about the tree.

import { state } from "./core.js";
import { requestRender } from "./render-scheduling.js";

// The re-fetch, registered by the actions layer (which owns the gateway
// client). api.js imports the streaming state, so importing the API client
// here to call the fetch directly would close an import cycle the wrong way
// round.
let refreshRegistered = null;

/// Register the Review tab's diff re-fetch. Called once at module scope by the
/// actions layer; without it an invalidation still clears the cache, it just
/// cannot immediately re-read the scope.
export function registerProjectDiffRefresh(refresh) {
  refreshRegistered = refresh;
}

/// Cache key for a diff scope: a workspace-relative path, or the whole working
/// tree (the `__full__` scope) when no file is in focus.
export function projectDiffCacheKey(filePath) {
  return filePath || "__full__";
}

/// The file the Review tab is scoped to, or null for the whole working tree.
/// One pointer serves both panel tabs — the explorer tree, a transcript file
/// link, and the panel's own scope controls all steer it, and the Files tab
/// reads the same path for its contents. Clearing it ("All changes" in the
/// Review tab) means no file is in focus for either.
export function reviewDiffScope() {
  return state.selectedFilePath || null;
}

/// Whether the panel has a diff to paint for a scope. A load over cached
/// content revalidates in the background rather than blanking the viewer, so
/// this is what tells "first load" from "refresh".
export function hasProjectDiff(filePath) {
  return Boolean(state.projectDiffCache[projectDiffCacheKey(filePath)]);
}

/// Whether a fetch failure says the path is GONE rather than unreachable.
///
/// The gateway answers two shapes for a path it cannot resolve — the explorer's
/// `Path not found in workspace: X` and the raw-read route's `Path not found:
/// X` — and both mean the same thing to a panel: the file is not there, and no
/// amount of re-asking changes that. The live case is a chip to a file the
/// agent created and later removed (`Scripts/last_crash.sh`): the panel offered
/// Retry forever for a path that could not come back. Retry stays for the
/// transient failures (timeouts, 5xx, a gateway restarting), so the two have to
/// be told apart.
///
/// This was the first statement of the rule; it now lives in the shared
/// classifier (`isGoneError`), which also answers for artifacts that 404 —
/// flight receipts. Keep the name here for the panel's call sites.
export function isMissingPathError(message) {
  return /^Path not found\b/.test(String(message || "").trim());
}

/// Drop a scope whose path the gateway cannot resolve: its cached entry, and
/// the file focus itself when it names that path (both panel tabs read the one
/// pointer). Returns `true` when the focus was that path and therefore moved to
/// the whole working tree — the caller re-fetches only then, which is what
/// keeps the recovery to one extra request.
export function dropDeadDiffScope(filePath) {
  if (!filePath) return false;
  const key = projectDiffCacheKey(filePath);
  if (state.projectDiffCache[key]) {
    const { [key]: _dropped, ...rest } = state.projectDiffCache;
    state.projectDiffCache = rest;
  }
  if (reviewDiffScope() !== filePath) return false;
  state.selectedFilePath = null;
  return true;
}

/// Drop every cached diff — a run just reached a terminal state, so each entry
/// is a pre-run view — and re-read the scope the panel is showing.
export function invalidateProjectDiffs() {
  state.projectDiffCache = {};
  refreshRegistered?.();
  requestRender();
}
