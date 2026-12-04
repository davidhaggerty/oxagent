// The goal pill — the compact launcher for the Progress HUD, docked to the
// chat column's top-right corner. It replaced the plan-strip goal chip (whose
// popover was a dropdown, not a place): the pill hangs above the transcript
// while a goal exists — target glyph, short title, status dot, done/total —
// and one click opens the Progress HUD (`render/progress-window.js`), which
// carries the objective, status line, budget bar, verification, the operator
// actions, and the live checklist.
//
// One window, three openers: this pill, the composer's Goal pill
// (`render/goal-mode.js`), and the chat header's progress chip all run
// `goal-overlay-toggle` → `toggleFloatWindow("progress")`, so the goal panel
// and the checklist live in exactly one place with one open state. The pill
// stands down while that window is up (chat.js `hudOwnsCorner`) so the window
// never paints over a stranded pill.
//
// The pill is a real grid item sharing the transcript's cell
// (`.chat-workspace` row 3, `goal-overlay` CSS) so it hangs over the
// transcript's top-right without scrolling with it, slides when the inspector
// dock opens, and never covers the header's overflow menu. `pointer-events`
// stays on the pill only, so the transcript beneath remains clickable.
//
// Data comes in as arguments — `goal` (the `state.goal` row for this session)
// and `todos` (`effectiveTodos`) — so this module stays free of chat.js and the
// renderer owns the session scoping (`goalForSession` already guards a stale
// goal bleeding across threads).

import { state, esc } from "../state.js";
import { icon } from "../lib/icons.js";
import { todoCounts } from "./tool-row.js";

/// The pill's compact title: the operator-set goal title, else the first ~28
/// characters of the objective.
function shortTitle(goal) {
  const title = String(goal.title || "").trim() || String(goal.objective || "").trim();
  return title.length > 28 ? `${title.slice(0, 27).trimEnd()}…` : title;
}

/// The composer's one-click offer while a parked goal exists: a parked goal
/// stays parked when the operator types (no implicit revive — Stop would mean
/// nothing), so the verb the operator almost certainly wants sits where they
/// are typing. `goal` comes from the caller (the same scoping contract as
/// `goalOverlay`); `sessionId` scopes the button.
export function parkedGoalHint(sessionId, goal) {
  if (!goal) return "";
  const status = String(goal.status || "");
  if (status !== "paused" && status !== "budget_limited") return "";
  const budgetSpent =
    status === "budget_limited" &&
    Number(goal.token_budget || 0) > 0 &&
    Number(goal.tokens_used || 0) >= Number(goal.token_budget);
  // The verb that can actually work: a spent budget needs the raise, a
  // verifier outage is recovered by re-verifying, anything else is a resume.
  const [action, label] = budgetSpent
    ? ["goal-budget", "Raise budget…"]
    : goal.paused_reason === "verifier_unavailable"
      ? ["goal-verify", "Retry verification"]
      : ["goal-resume", "Resume"];
  const detail = goal.paused_detail ? ` — ${esc(String(goal.paused_detail))}` : "";
  return `<div class="swarm-hint swarm-hint--warning goal-parked-hint"><span>This goal is ${esc(status === "budget_limited" ? "budget limited" : "paused")}${detail}.</span><button type="button" data-action="${action}" data-session="${esc(sessionId || "")}">${esc(label)}</button></div>`;
}

/// The hanging pill for the session's goal, or "" when there is none.
/// `sessionId` scopes the opener; `goal` and `todos` come from the caller (see
/// the module header). `aria-expanded` reads the HUD window's own open state —
/// the single source of truth the header chip and the composer pill read too.
export function goalOverlay(sessionId, goal, todos) {
  if (!goal) return "";
  const status = String(goal.status || "");
  const statusLabel = status === "budget_limited" ? "budget limited" : status;
  const open = state.floatWindows.progress?.open === true;
  const list = Array.isArray(todos) ? todos : [];
  const counts = todoCounts(list);
  const progress = list.length
    ? `<span class="goal-overlay__count">${counts.done}/${list.length}</span>`
    : "";

  return `<div class="goal-overlay"><button type="button" class="goal-overlay__pill" data-action="goal-overlay-toggle"
      aria-expanded="${open}" aria-controls="floatWindow-progress"
      title="Open the progress window — session goal ${esc(statusLabel)} · window ${esc(String(goal.iteration ?? 0))}">
      ${icon("target")}
      <span class="goal-overlay__title">${esc(shortTitle(goal))}</span>
      <span class="goal-status-dot goal-status-dot--${esc(status)}" aria-hidden="true"></span>
      ${progress}
    </button></div>`;
}
