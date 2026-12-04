// Generic floating-window handlers shared by every non-modal overlay surface
// (Command Center, Context): the chrome's own pin + close buttons. Surface-
// specific verbs (run controls, the window's toggle affordances) stay with
// their surfaces — actions/command-center.js and actions/sessions.js.
//
// Closing a window can carry side effects (the Command Center stops its 2s
// poll, the Context window stops its 5s refresh), so every operator path —
// these buttons, the outside-click dismissal, and the Escape peel in
// actions.js — runs through closeFloatWindowSurface, which closes the generic
// state slot and then fires the window's registered close hook. Hooks import
// their stop functions directly from the owning modules (no registration
// indirection for two windows).

import { state, closeFloatWindow, toggleFloatWindow, toggleFloatWindowPin, toggleFloatWindowMinimized, unsetCanvasFloat } from "../state.js";
import { stopCommandCenterPoll, releaseCommandCenterSnapshot } from "../api.js";
import { stopContextWindowRefresh } from "../render/context-window.js";

const closeHooks = {
  // The Command Center stops its 2s poll AND drops the last cross-session
  // snapshot; the board re-fetches on reopen (overlay close-retain audit).
  command: () => {
    stopCommandCenterPoll();
    releaseCommandCenterSnapshot();
  },
  context: stopContextWindowRefresh,
  // The Canvas has no poll to stop — closing it detaches back to the dock
  // (tabs are durable server rows; nothing is destroyed).
  canvas: unsetCanvasFloat,
};

/// Close a floating window and run its close hook (stop polls/refreshes so an
/// idle app never works in the background). Safe for unknown ids.
export function closeFloatWindowSurface(id) {
  if (!state.floatWindows[id]) return;
  closeFloatWindow(id);
  closeHooks[id]?.();
}

export const clicks = {
  // The chat header's progress chip: toggle the HUD. No side effects — the
  // HUD renders from state the streaming fold and loadSession already
  // maintain, so unlike the Command Center there is no poll to start/stop.
  "toggle-progress-window"() {
    toggleFloatWindow("progress");
  },
  "float-window-close"({ target }) {
    closeFloatWindowSurface(target.dataset.window);
  },
  // Pin/unpin: pinned ⇒ an outside click keeps the window overlayed;
  // unpinned ⇒ an outside click dismisses it.
  "float-window-pin"({ target }) {
    toggleFloatWindowPin(target.dataset.window);
  },
  // Minimize/restore: the window collapses to its header bar instead of
  // disappearing (the Progress HUD's minimize — the close
  // dismissal stays the outside click / Escape peel).
  "float-window-min"({ target }) {
    toggleFloatWindowMinimized(target.dataset.window);
  },
};

export const submits = {};
