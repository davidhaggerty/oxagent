// Goal-mode render surface: the "Goal" composer pill.
//
// Goal mode is the autonomous objective loop (`/goal <text>` pins the
// objective; the goal drain drives continuation runs). This pill is its
// composer presence beside Plan/Subagents/Bench — a state indicator, not a
// toggle: it renders only while a live goal (active, paused, or
// budget-limited) belongs to the selected session, and hides when the goal
// completes or the session has none. Like the Plan and Bench pills it layers
// on whichever dispatch mode (Chat/Auto/Swarm) is active.
//
// Clicking opens/closes the Progress HUD — the same `goal-overlay-toggle`
// action the hanging pill and the header's progress chip run, so there is
// exactly one checklist surface and one open state.
//
// The tooltip names the tool-surface contract: the `todo` checklist tool is
// core — it rides every session's wire, goal or not, so the checklist
// machinery (planning nudge, completion gate, the HUD's N/N badge) works
// everywhere; the goal pill just surfaces the autonomous loop driving it.
//
// This module owns no state: it reads `state.goal` (hydrated by loadSession,
// kept live by the goal SSE subscription in state/goal.js), scoped to the
// rendered session the same way chat.js's goalForSession scopes it.

import { state } from "../state.js";
import { isLiveGoalStatus } from "../state/goal.js";

const TOOLTIP_GOAL = "Goal mode — the loop works autonomously toward the pinned objective (set one with /goal). The `todo` checklist tool rides every session's wire, goal or not.";

/// The "Goal" pill — green while a live goal belongs to the session, absent
/// otherwise (matching planModeToggle's no-session "" contract). Renders ""
/// when no session is selected.
export function goalModeToggle(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return "";
  const goal = state.goal;
  const live = goal && goal.sessionId === id && isLiveGoalStatus(goal.status);
  if (!live) return "";
  const open = state.floatWindows.progress?.open === true;
  return `<button type="button" class="composer-mode-option goal-mode-toggle is-active" data-action="goal-overlay-toggle" aria-expanded="${open}" title="${TOOLTIP_GOAL}">Goal</button>`;
}
