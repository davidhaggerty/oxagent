// Project Explorer and swarm artifact review action handlers.
// Each click handler receives { event, target, sessionId }.

import {
  state,
  esc,
  requestRender,
  openSidePanel,
  openSidePanelTab,
  closeSidePanel,
  closeSidePanelTab,
  activateSidePanelTab,
  floatSidePanel,
  returnSidePanelToDock,
  selectedSession,
  sidePanelVisible,
  openCanvas,
} from "../state.js";
import { confirmModal } from "../render.js";
import { writeClipboardText } from "../lib/clipboard-write.js";
import { closeFloatWindowSurface } from "./float-windows.js";
import {
  loadProjectTree,
  loadProjectTreeChildren,
  loadProjectFile,
  loadProjectDiff,
  refreshHistoryTail,
  draftCommitMessage,
  getChildArtifact,
  getChildDiff,
  applyChildArtifact,
  discardChildArtifact,
  revokeProjectMedia,
} from "../api.js";
import {
  reviewDiffScope,
  registerProjectDiffRefresh,
} from "../state/project-diff.js";
import { showToast, showModal } from "../render/_internal.js";

/// Load (or revalidate) the diff the Review tab is scoped to. Every path that
/// shows that tab converges here — opening or activating it, a transcript file
/// link, the run boundary, and the panel's own scope controls. A first load
/// paints the panel's spinner; a revalidation leaves the painted diff up until
/// the fresh one lands (loadProjectDiff owns that distinction).
export function ensureProjectDiff(filePath = reviewDiffScope()) {
  if (!state.selectedSessionId) return null;
  return loadProjectDiff(filePath || null);
}

/// The path a tool row's chip opens, named the way the panel names a file. The
/// chip carries the tool call's own path, and an agent working in its workspace
/// usually names a file absolutely; the tree, the `@` index, the diff scope, and
/// the viewer's title all speak workspace-relative, so an absolute path inside
/// the workspace is written that way before anything keys a cache on it. The
/// gateway accepts either form; this is what keeps one file from being two.
function explorerPathFor(rawPath) {
  const raw = String(rawPath || "").trim();
  const root = String(selectedSession()?.project_root || "").trim().replace(/\/+$/, "");
  if (!root || !raw.startsWith(`${root}/`)) return raw;
  return raw.slice(root.length + 1);
}

/* ─── Close-retain: an opened overlay does not keep its last fetch ─── */

/// Drop the Explorer tab's fetched payload. The tree and the lazily fetched
/// children are re-read the next time the tab opens; the media cache is
/// dropped entry by entry so an object URL is revoked rather than left pinned
/// for the webview's lifetime. `explorerExpanded` is a persisted operator
/// preference, not fetched data, so it survives — as does `selectedFilePath`,
/// which the Review tab reads as its scope.
export function releaseExplorerPayload() {
  state.projectTree = null;
  state.projectTreeChildren = {};
  state.projectTreeLoading = false;
  state.projectTreeError = null;
  state.projectFileCache = {};
  state.projectFileLoading = false;
  state.projectFileError = null;
  for (const entry of Object.values(state.projectMediaCache)) revokeProjectMedia(entry);
  state.projectMediaCache = {};
  state.inspectorKind = null;
}

/// Drop the Review tab's fetched payload: the working-tree diffs, the swarm
/// artifact under review, and the per-call diff view. Both re-fetch (or
/// re-open) on demand; the call's own diff still lives in the transcript.
/// `selectedFilePath` survives — it is the shared Explorer focus, not a
/// Review-only payload.
export function releaseReviewPayload() {
  state.projectDiffCache = {};
  state.projectDiffLoading = false;
  state.projectDiffError = null;
  state.projectDiffNotice = null;
  state.artifactReview = null;
  state.reviewCallDiff = null;
  state.inspectorKind = null;
}

/// Release the payload belonging to one side-panel tab type. A close of the
/// whole panel releases every payload it was holding.
export function releaseSidePanelTabPayload(type) {
  if (type === "explorer") releaseExplorerPayload();
  if (type === "review") releaseReviewPayload();
}

/// The whole panel's close path. The Explorer and Review payloads above cover
/// every fetched surface the dock holds today; Canvas tabs are durable
/// server rows and are re-read from the session snapshot on the next open, so
/// close does not destroy them. `selectedFilePath` is only dropped here — no
/// other tab can still be showing the file it names.
export function releaseSidePanelPayload() {
  releaseExplorerPayload();
  releaseReviewPayload();
  state.selectedFilePath = null;
}

// A run reaching a terminal state drops the cached diffs — the streaming state
// layer calls that invalidation, and it must not import this module (api.js
// imports streaming.js; the reverse edge would close a cycle), so it calls back
// through this registration instead.
registerProjectDiffRefresh(() => ensureProjectDiff());

/// The file diffs one tool call persisted on its result — the exact unified
/// diffs the patch engine wrote (`{ path, diff, truncated }` entries). The
/// transcript is the store: tool messages pair to calls by `tool_call_id`, so
/// a chip's click can answer from what the call did without a second fetch.
/// Null when the call is unknown or predates `file_diffs`.
///
/// The walk runs newest-first: provider ids are not unique across a session
/// (some restart them every turn — `call_0` in each), and the row that was
/// clicked is the newest one wearing the id.
function callFileDiffs(callId) {
  const history = state.history || [];
  for (let index = history.length - 1; index >= 0; index -= 1) {
    const message = history[index];
    if (String(message?.role || "").toLowerCase() !== "tool") continue;
    if (String(message.tool_call_id || "") !== String(callId)) continue;
    const entries = message.tool_results?.[0]?.data?.file_diffs;
    if (Array.isArray(entries) && entries.length) return entries;
  }
  return null;
}

export const clicks = {
  // Select a file in the explorer tree → load it into the viewer beneath the
  // tree (the Explorer tab is already open; the open call just focuses it —
  // transcript-path clicks land on the same tab through it).
  "select-explorer-file"({ target }) {
    const path = target.dataset.path;
    if (!path) return;
    state.selectedFilePath = path;
    openSidePanelTab("explorer");
    // Load file content if not cached.
    if (!state.projectFileCache[path]) {
      loadProjectFile(path);
    }
    // Load file diff for the Changes tab.
    const cacheKey = path || "__full__";
    if (!state.projectDiffCache[cacheKey]) {
      loadProjectDiff(path);
    }
    requestRender();
  },

  // Toggle directory expand/collapse in the explorer tree (P5.2).
  // Expanded dirs are tracked in a persisted Set so the collapse state
  // survives sidebar mode switches and re-renders. On expand, children are
  // lazy-loaded into the per-directory cache (loadProjectTreeChildren) — the
  // renderer recurses into the cache to render them indented beneath the dir.
  "toggle-explorer-dir"({ target }) {
    const path = target.dataset.path;
    if (!path) return;
    if (!state.explorerExpanded) state.explorerExpanded = new Set();
    if (state.explorerExpanded.has(path)) {
      state.explorerExpanded.delete(path);
    } else {
      state.explorerExpanded.add(path);
      // Lazy-load this directory's children on first expand (cached thereafter).
      if (!state.projectTreeChildren?.[path]) {
        loadProjectTreeChildren(path);
      }
    }
    persistExplorerExpanded();
    requestRender();
  },

  // Refresh the project tree from the gateway. Clears the per-directory children
  // cache too so stale subdirectory listings don't survive a manual refresh.
  "refresh-project-tree"() {
    state.projectTree = null;
    state.projectTreeChildren = {};
    state.projectTreeLoading = false;
    state.projectTreeError = null;
    loadProjectTree();
  },

  // Close the side panel (the header's ×).
  "close-side-panel"() {
    releaseSidePanelPayload();
    closeSidePanel();
  },

  // The chat header's persistent panel toggle — the always-available entry
  // point (the panel's own chrome exists only while it is open). Opens the
  // dock on its launcher grid (Canvas, Review, Activity, Explorer are reached
  // there — no dedicated Canvas header button), closes the dock when open,
  // and recalls a floated panel to the dock.
  "toggle-side-panel"() {
    if (state.sidePanel.floating) {
      returnSidePanelToDock();
    } else if (sidePanelVisible()) {
      releaseSidePanelPayload();
      closeSidePanel();
    } else {
      openSidePanel();
    }
  },

  // Activate one of the panel's open tabs.
  "activate-panel-tab"({ target }) {
    const tabId = target.dataset.tabId;
    if (tabId === "canvas" && state.canvasEnabled) openCanvas();
    else activateSidePanelTab(tabId);
    // Switching TO the Review tab is a request to read the working tree, so
    // the diff is re-read here too — a panel left open across a run would
    // otherwise show what the tree looked like before it. The per-call view
    // reads the transcript, not the tree, so it stays exactly as painted.
    if (tabId === "review" && !state.artifactReview && !state.reviewCallDiff) ensureProjectDiff();
    // Switching TO the Explorer tab fetches the tree when this session has
    // none yet (a session switch resets it) — the tab must not open onto a
    // stale empty placeholder after the tree moved underneath it.
    if (tabId === "explorer" && !state.projectTree && !state.projectTreeLoading && !state.projectTreeError) {
      loadProjectTree();
    }
  },

  // Close one panel tab (the strip's ×; middle-click closes via the
  // auxclick listener in render/side-panel.js).
  "close-panel-tab"({ target }) {
    const tabId = target.dataset.tabId;
    // Closing the last tab closes the whole panel, so its shared file focus
    // is released too; with another tab still open that pointer is that
    // tab's scope, not a closed payload.
    if (state.sidePanel.tabs.length <= 1) releaseSidePanelPayload();
    else releaseSidePanelTabPayload(tabId);
    closeSidePanelTab(tabId);
  },

  // The Open-tab menu / launcher grid: open (or focus) a registered type.
  "open-panel-tab"({ target }) {
    if (state.menuOpen) state.menuOpen = false;
    const type = target.dataset.panelType;
    // The Canvas tab is more than a tab: opening it loads the session's tab
    // snapshot and installs the client-only preview tab when it has none
    // (`openCanvas` owns that flow).
    if (type === "canvas" && state.canvasEnabled) openCanvas();
    else openSidePanelTab(type);
    // The Review tab renders from the diff cache, and nothing else loads it:
    // the tab opened onto "No diff loaded." until an explorer click happened
    // to fetch first. Opening it is the fetch — scoped to the file in focus,
    // or to the whole working tree when there is none.
    if (type === "review" && !state.artifactReview && !state.reviewCallDiff) ensureProjectDiff();
    // The Explorer tab's tree fetches on first open per session (the session
    // reset drops the cached tree); re-opens reuse the cache.
    if (type === "explorer" && !state.projectTree && !state.projectTreeLoading && !state.projectTreeError) {
      loadProjectTree();
    }
    requestRender();
  },

  // The Review tab's scope control: "All changes" (empty path) returns the
  // panel to the whole working tree; the per-file chips inside the diff viewer
  // come through here too. The scope IS the file in focus, the same pointer
  // the Explorer viewer reads, so clearing it means no file is in focus
  // anywhere. An explicit scope choice also leaves the per-call view — the
  // operator is asking about the tree now.
  "review-diff-scope"({ target }) {
    const path = target.dataset.path || null;
    state.selectedFilePath = path;
    state.reviewCallDiff = null;
    // An explicit scope choice supersedes the "that file is gone" line the
    // recovery left up.
    state.projectDiffNotice = null;
    ensureProjectDiff(path);
  },

  // The per-call view's exit: back to the working tree for the scope the
  // click left in focus. The call's diff stays put in the transcript either
  // way — this only changes what the panel reads.
  "review-working-tree"() {
    state.reviewCallDiff = null;
    ensureProjectDiff();
    requestRender();
  },

  // Re-read the working-tree diff for the scope the Review tab is showing —
  // the toolbar's Refresh, and the Retry on a failed first load.
  "refresh-project-diff"() {
    state.projectDiffError = null;
    state.projectDiffNotice = null;
    ensureProjectDiff();
  },

  // Draft a commit message from the working-tree diff (one-shot provider
  // call on the gateway) and copy it to the clipboard. Where the clipboard
  // is unavailable (a plain-http web session), the draft lands in a modal
  // with a selectable textarea instead — same result, one more step.
  async "draft-commit-message"() {
    if (state.commitDraftBusy) return;
    if (!state.selectedSessionId) {
      showToast("No session selected.", "error");
      return;
    }
    state.commitDraftBusy = true;
    requestRender();
    try {
      const result = await draftCommitMessage(state.selectedSessionId);
      const message = result?.message || "";
      // Every write path is exhausted before the modal fallback: the shell's
      // native pasteboard write covers the packaged app, where the webview's
      // async clipboard API is refused.
      if (await writeClipboardText(message)) {
        showToast("Commit message copied — paste it into your commit.", "info");
      } else {
        showModal(`
          <p class="modal-note">Clipboard is unavailable here — select and copy the message:</p>
          <textarea class="commit-draft-textarea" rows="6" readonly>${esc(message)}</textarea>
        `);
      }
    } catch (error) {
      showToast(String(error?.message ?? error), "error");
    } finally {
      state.commitDraftBusy = false;
      requestRender();
    }
  },

  // Open a workspace path a transcript cell linked to, in the surface its tool
  // call calls for: a patch-family call wrote the file, so the answer is its
  // diff (the Review tab, scoped to that path); a read opens the file itself
  // (the Explorer tab's viewer, the same surface a tree click fills).
  async "open-workspace-path"({ event, target }) {
    const path = explorerPathFor(target.dataset.path);
    if (!path) return;
    // The chip sits inside a tool cell's <summary>, whose own behavior is to
    // fold the cell: a click asking for the diff must not also collapse the
    // row it came from.
    event?.preventDefault();
    state.selectedFilePath = path;
    if (target.dataset.mode === "file") {
      openSidePanelTab("explorer");
      // The panel can open here onto a never-loaded tree (a thread switch
      // whose reloadProjectTreeIfOpen ran while the panel was still closed):
      // without a fetch the pane renders the "No files in this project."
      // empty state over a workspace that has files.
      if (!state.projectTree && !state.projectTreeLoading && !state.projectTreeError) {
        loadProjectTree();
      }
      if (!state.projectFileCache[path]) loadProjectFile(path);
    } else {
      // A swarm child's artifact review owns the Review tab's body while it is
      // open. This click asks for a diff, so it steps aside.
      state.artifactReview = null;
      openSidePanelTab("review");
      // The call's own persisted diff is what the chip promises — the change
      // as the call made it, which no working-tree read can show once the run
      // committed, staged, or reverted the file. Legacy rows (predating
      // file_diffs) and live calls with no result yet fall back to the tree.
      const callId = target.dataset.callId ? String(target.dataset.callId) : "";
      let entries = callId ? callFileDiffs(callId) : null;
      // A LIVE row is the one chip the transcript cannot answer for itself:
      // the run persists each result as the call lands, but the client reloads
      // history at run boundaries, so mid-run the result is on the gateway and
      // not in the visible window. Without this read the click falls straight
      // to the working tree, which cannot see a run working in a linked
      // worktree (`.oxagent/worktrees/<name>/…`, gitignored in the workspace
      // that recorded it), a gitignored root, or a change already committed —
      // and answers "No changes to <path>" under a row that just reported the
      // write.
      if (!entries && callId) {
        await refreshHistoryTail();
        entries = callFileDiffs(callId);
      }
      if (entries) {
        state.reviewCallDiff = { callId, path, entries };
      } else {
        state.reviewCallDiff = null;
        ensureProjectDiff(path);
      }
    }
    requestRender();
  },

  // The tab strip's "+": the Open-tab menu (slot "panel-launcher" in the
  // shared menuOpen machinery, so Escape/outside-click/item-click dismissal
  // all come for free).
  "toggle-panel-launcher"() {
    state.menuOpen = state.menuOpen === "panel-launcher" ? false : "panel-launcher";
    requestRender();
  },

  // Detach the panel into its keep-on-top float window.
  "float-panel"() {
    floatSidePanel();
  },

  // The dock stub's return button (the float window's close paths land on
  // the same state through the close hook).
  "return-panel-to-dock"() {
    returnSidePanelToDock();
  },

  // Toggle between unified and split diff view (P5.4).
  "toggle-diff-view"({ target }) {
    const mode = target.dataset.mode;
    if (mode === "unified" || mode === "split") {
      state.diffViewMode = mode;
      requestRender();
    }
  },

  // Toggle a markdown file's inspector view between rendered preview and
  // raw source.
  "toggle-file-view"({ target }) {
    const mode = target.dataset.mode;
    if (mode === "preview" || mode === "source") {
      state.fileViewMode = mode;
      requestRender();
    }
  },

  // Retry loading a file after an error. Both views rebuild from this: a
  // binary image's refusal (415/413/404 from the raw route) is replaced when
  // `loadProjectFile` refetches the bytes, so the viewer's Retry and the meta
  // row's share one action.
  "retry-load-file"({ target }) {
    const path = target.dataset.path;
    if (path) {
      state.projectFileError = null;
      loadProjectFile(path);
    }
  },

  // Retry loading a diff after an error.
  "retry-load-diff"() {
    state.projectDiffError = null;
    state.projectDiffNotice = null;
    ensureProjectDiff();
  },

  // Open a swarm child artifact for review in the inspector.
  "review-artifact"({ target }) {
    const childIndex = Number(target.dataset.child);
    const runId = target.dataset.run;
    if (!Number.isFinite(childIndex) || !runId) return;
    // The inspector renders docked, beneath the float host — the swarm float
    // would cover it and swallow the Apply/Discard clicks (the button that
    // opened the review lives on the float itself). The review action moves
    // the operator's attention to the inspector, so the float closes.
    closeFloatWindowSurface("swarm");
    openSidePanelTab("review");
    state.artifactReview = {
      childIndex,
      swarmRunId: runId,
      artifact: null,
      diff: null,
      loading: true,
      diffLoading: false,
      error: null,
      diffError: null,
      applying: false,
      discarding: false,
      result: null,
    };
    requestRender();
    // Fetch artifact metadata and diff in parallel.
    const sessionId = state.selectedSessionId;
    getChildArtifact(sessionId, runId, childIndex).then((artifact) => {
      if (state.artifactReview?.childIndex === childIndex && state.artifactReview?.swarmRunId === runId) {
        state.artifactReview = { ...state.artifactReview, artifact, loading: false };
        requestRender();
      }
    }).catch((error) => {
      if (state.artifactReview?.childIndex === childIndex) {
        state.artifactReview = { ...state.artifactReview, loading: false, error: error.message || String(error) };
        requestRender();
      }
    });
    state.artifactReview.diffLoading = true;
    getChildDiff(sessionId, runId, childIndex).then((diff) => {
      if (state.artifactReview?.childIndex === childIndex && state.artifactReview?.swarmRunId === runId) {
        state.artifactReview = { ...state.artifactReview, diff, diffLoading: false };
        requestRender();
      }
    }).catch((error) => {
      if (state.artifactReview?.childIndex === childIndex) {
        state.artifactReview = { ...state.artifactReview, diffLoading: false, diffError: error.message || String(error) };
        requestRender();
      }
    });
  },

  // Leave a swarm child's artifact review and hand the tab back to the
  // working-tree diff. The artifact view is opened from a swarm card and had
  // no way out: it kept the Review tab for the rest of the session, so the
  // panel's diff was unreachable behind it.
  "close-artifact-review"() {
    state.artifactReview = null;
    ensureProjectDiff();
  },

  // Apply a swarm child artifact (P5.5). Requires confirmation — cherry-picking
  // onto the user's repo is irreversible. Errors (dirty-tree, base-drift,
  // conflict) are shown inline without closing the inspector.
  "apply-artifact"({ target }) {
    const childIndex = Number(target.dataset.child);
    const art = state.artifactReview;
    if (!art || !Number.isFinite(childIndex)) return;
    if (art.applying) return;
    const fileCount = art.artifact?.changed_file_count || art.artifact?.changed_files?.length || "the";
    confirmModal({
      title: "Apply changes to project?",
      message: `This cherry-picks ${fileCount} ${fileCount === 1 ? "file" : "files"} from the child's worktree commit onto your project's current branch. The target tree must be clean.`,
      confirmLabel: "Apply changes",
      destructive: false,
      onConfirm: () => doApply(childIndex),
    });
  },

  // Discard a swarm child artifact (P5.5). Requires confirmation.
  "discard-artifact"({ target }) {
    const childIndex = Number(target.dataset.child);
    const art = state.artifactReview;
    if (!art || !Number.isFinite(childIndex)) return;
    if (art.discarding) return;
    confirmModal({
      title: "Discard changes?",
      message: "This deletes the durable ref and marks the artifact as discarded. The captured diff is retained on the receipt for audit.",
      confirmLabel: "Discard",
      destructive: true,
      onConfirm: () => doDiscard(childIndex),
    });
  },
};

export const submits = {};

/* ─── Helpers ─── */

// Persist expanded directory paths to localStorage so the explorer tree
// collapse state survives re-renders and sidebar mode switches.
function persistExplorerExpanded() {
  try {
    const paths = [...(state.explorerExpanded || [])];
    localStorage.setItem("oxagent.explorerExpanded", JSON.stringify(paths));
  } catch { /* ignore quota errors */ }
}

/* ─── Apply / Discard helpers ─── */

// Execute the cherry-pick apply. Errors are shown inline in the artifact
// review pane (dirty-tree, base-drift, conflict) without closing the inspector.
function doApply(childIndex) {
  const art = state.artifactReview;
  if (!art || art.childIndex !== childIndex) return;
  art.applying = true;
  art.result = null;
  requestRender();
  const sessionId = state.selectedSessionId;
  const runId = art.swarmRunId;
  // The apply TOCTOU guard compares expected_head against the PARENT project's
  // current HEAD. The artifact's `head` field is that live parent HEAD (added
  // for this); `head_revision` is the CHILD's commit and is the wrong value
  // here. Fall back to base_revision (parent HEAD at child-spawn time) if the
  // live field is absent, then null.
  const a = art.artifact || {};
  const expectedHead = a.head || a.base_revision || null;
  applyChildArtifact(sessionId, runId, childIndex, expectedHead).then((result) => {
    if (state.artifactReview?.childIndex === childIndex) {
      const msg = result.status === "applied"
        ? "Changes applied successfully."
        : result.message
          ? `Conflict: ${result.message}`
          : `Result: ${result.status}`;
      state.artifactReview = {
        ...state.artifactReview,
        applying: false,
        result: msg,
        artifact: { ...(state.artifactReview.artifact || {}), integration_state: result.status },
      };
      requestRender();
    }
  }).catch((error) => {
    if (state.artifactReview?.childIndex === childIndex) {
      state.artifactReview = {
        ...state.artifactReview,
        applying: false,
        result: `Error: ${error.message || String(error)}`,
      };
      requestRender();
    }
  });
}

function doDiscard(childIndex) {
  const art = state.artifactReview;
  if (!art || art.childIndex !== childIndex) return;
  art.discarding = true;
  art.result = null;
  requestRender();
  const sessionId = state.selectedSessionId;
  const runId = art.swarmRunId;
  discardChildArtifact(sessionId, runId, childIndex).then(() => {
    if (state.artifactReview?.childIndex === childIndex) {
      state.artifactReview = {
        ...state.artifactReview,
        discarding: false,
        result: "Changes discarded.",
        artifact: { ...(state.artifactReview.artifact || {}), integration_state: "discarded" },
      };
      requestRender();
    }
  }).catch((error) => {
    if (state.artifactReview?.childIndex === childIndex) {
      state.artifactReview = {
        ...state.artifactReview,
        discarding: false,
        result: `Error: ${error.message || String(error)}`,
      };
      requestRender();
    }
  });
}