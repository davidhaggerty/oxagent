// Auto-mode (Brain Router) handlers: the run Stop button, the post-completion
// summary dismiss, and retry. The send-message submit branches on the model
// picker's one-shot Auto arm in sessions.js. Each click handler receives
// { event, target, sessionId }.

import {
  state,
  setPickerAuto,
  launchRouter,
  cancelRouter,
  clearRouter,
  loadRouterHistory,
} from "../state.js";
import { requestRender } from "../state.js";
import { confirmModal } from "../render.js";
import { routerHistoryModal } from "../render/router.js";

export const clicks = {
  // Cancel the active router run. A router run is one turn, so confirm to
  // avoid tearing down a long generation the user meant to keep.
  "stop-router"() {
    confirmModal({
      title: "Stop Auto run?",
      message: "This cancels the chosen brain's turn. The partial transcript stays.",
      confirmLabel: "Stop",
      destructive: true,
      onConfirm: () => { cancelRouter(); },
    });
  },
  // Dismiss the post-completion summary card.
  "dismiss-router"() {
    clearRouter(state.selectedSessionId);
    requestRender();
  },
  // Retry the last Auto run with the same message. Re-arms the picker's
  // one-shot Auto so the NEXT send routes too — the same sticky behavior the
  // old Auto mode had.
  "retry-router"() {
    // Fall back to the message captured for THIS session only — never a
    // background thread's last message.
    const message = state.router?.message || state.lastUserMessageBySession?.[state.selectedSessionId];
    if (!message) return;
    clearRouter(state.selectedSessionId);
    setPickerAuto(true, state.selectedSessionId);
    launchRouter(message);
  },
  // The summary card's "Decision history": fetch the session's routed turns
  // (the newest 20) and open the modal. On-demand — one fetch per open, the
  // same read the CLI `sessions router-runs` verb uses.
  "router-history"() {
    const sessionId = state.selectedSessionId;
    loadRouterHistory(sessionId).then(() => {
      routerHistoryModal(sessionId);
    });
  },
};

// No dedicated Auto submits — sending an Auto message goes through the shared
// `send-message` form (sessions.js), which branches on the picker's Auto arm
// to call launchRouter. Kept as an empty export so the dispatcher spread is
// uniform.
export const submits = {};
