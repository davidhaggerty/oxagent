// Run view (delegation mode): while the viewed session's chat run has LIVE
// delegated children, the chat pane's primary surface flips from the
// transcript to the run view — the waves/children grid plus the parent's live
// Turn — with the transcript demoted to a tab (2026-09-28: "the swarm
// chat needs a new UI — it shouldn't also have the subagents pill below").
// The composer already becomes Queue/Steer/Stop mid-run, which IS the run
// view's steer box; nothing about sending changes.
//
// The tab choice is per delegation INSTANCE (keyed by the mirror's monotonic
// epoch): a fresh delegation auto-selects the run view, an operator who
// flipped to the transcript keeps that choice for the rest of THIS
// delegation, and the tabs disappear entirely once no child is live — the
// transcript is the post-run surface, so the run view never outlives the run.

import { state } from "./core.js";
import { chatSubagentsFor, childPhaseIsLive } from "./chat-subagents.js";

// sessionId -> { epoch, tab } — the operator's tab choice for the delegation
// instance whose mirror carries `epoch` (chat-subagents.js's monotonic counter).
const choiceBySession = new Map();

/// The session's chat-subagents mirror while at least one child is still
/// live (started phase), else null. This is the run view's liveness: a mirror
/// whose every child reached a terminal phase is a finished delegation —
/// its receipts live in the child cards' expand + the transcript, and the
/// ordinary chat surface returns.
export function delegationMirrorLive(sessionId) {
  const id = sessionId || state.selectedSessionId;
  const mirror = chatSubagentsFor(id);
  if (!mirror) return null;
  const children = Object.values(mirror.waves || {}).flatMap((wave) => wave.children || []);
  if (!children.length) return null;
  return children.some((child) => childPhaseIsLive(child.phase))
    ? mirror
    : null;
}

/// Whether the run view (not the transcript) is the primary pane for the
/// session right now. Tabs render whenever a live delegation exists; this
/// answers which of the two bodies is on screen.
export function runViewActive(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!delegationMirrorLive(id)) return false;
  const choice = choiceBySession.get(id);
  if (choice && choice.epoch === chatSubagentsFor(id)?.epoch) {
    return choice.tab === "run";
  }
  return true;
}

/// The tab switch ("set-run-view-tab"): records the operator's choice for
/// THIS delegation instance. Unknown tabs are refused — a stale data attribute
/// must not silently re-flip the pane.
export function setRunViewTab(sessionId, tab) {
  const id = sessionId || state.selectedSessionId;
  const mirror = chatSubagentsFor(id);
  if (!id || !mirror) return;
  if (tab !== "run" && tab !== "transcript") return;
  choiceBySession.set(id, { epoch: mirror.epoch, tab });
}

/// Test isolation only.
export function resetRunViewForTest() {
  choiceBySession.clear();
}
