// The Progress HUD — the one pinnable full-checklist surface, and for a goal
// session the goal's own panel. The plan strip's inline disclosure promoted to
// a float window (the Command Center/Context chrome): draggable, resizable,
// pinnable, dismissable on outside click when unpinned — so a long-horizon
// run's checklist can sit pinned over the transcript while the operator keeps
// their scroll position.
//
// Three openers, one window: the chat header's progress chip
// (`chat.js progressChip`), the hanging goal pill (`render/goal-overlay.js`),
// and the composer's Goal pill (`render/goal-mode.js`) all toggle this window —
// so the goal panel and the checklist can no longer disagree, and the pill /
// chip remain the openers that survive a dismissal (the auto-open latch never
// re-opens mid-run). The chat's goal pill stands down while this window is up
// (`hudOwnsCorner`) because this window carries everything the old goal card
// did.
//
// The goal section (objective, status line, budget, verification, operator
// actions) moved here from the goal overlay's card wholesale, inner class
// names included; a session without a goal renders exactly the checklist it
// always did.
//
// Data is `effectiveTodos(sessionId)` — the same resolver the plan strip reads
// (live streaming todos → swarm poll → cold list) — plus `goalForSession` for
// the goal row. No new fetch, no new activity type: `todos_updated` already
// carries the list, and the auto-open + repaint wiring lives in
// state/streaming.js's fold (a body-level float window is invisible to the
// chat-scoped render, so a run with the HUD open escalates to the full render
// there).
//
// Regrouping (the reason this is a window and not a list): the current
// in-progress item(s) first, then pending, then completed collapsed under a
// "N completed" disclosure — a 20-item plan otherwise buries the live item
// under a wall of struck lines.

import { state, esc, formatTokens } from "../state.js";
import { floatWindowChrome } from "./float-window.js";
import { todoCounts } from "./tool-row.js";
import { detailsOpenAttr } from "./_internal.js";
import { effectiveTodos, goalForSession } from "./chat.js";
import { goalPendingAction, goalJustSettled } from "../state/goal.js";

/// One checklist row: a status box — empty square while
/// pending, pulsing accent dot while in progress, checked square when done —
/// the title struck through when done, and an optional note (blocker /
/// outcome / file path) muted beneath the title. Same classes as the old
/// inline plan list, so the density and states carry over; the HUD scope
/// (`.progress-window`) re-rhythms the rows to the transcript's 28px.
function todoRow(t) {
  const status = String(t.status || "pending");
  const cls = status === "done" ? "is-done" : status === "in_progress" ? "is-active" : "is-todo";
  const note = t.note ? `<span class="plan-list__note">${esc(String(t.note))}</span>` : "";
  return `<li class="plan-list__item plan-list__item--${cls}">
      <span class="plan-list__box" aria-hidden="true"></span>
      <span class="plan-list__title">${esc(String(t.title || ""))}</span>
      ${note}
    </li>`;
}

/// A grouped checklist: in-progress items on top (the live item leads the
/// window), then pending, then completed collapsed under a disclosure. For a
/// goal session the F12 reconciliation head leads it: the list is the agent's
/// own working regrouping of the objective, and the incident's card read "5
/// completed" beside a verification digest naming "eight milestones" — two
/// different measures that read as a contradiction. The head says what the
/// count counts, so the numbers can't be read against each other.
function progressGroups(todos, sessionId, { goalSession = false } = {}) {
  const inProgress = todos.filter((t) => String(t.status || "pending") === "in_progress");
  const pending = todos.filter((t) => String(t.status || "pending") === "pending");
  const done = todos.filter((t) => String(t.status || "pending") === "done");
  const groups = [];
  if (goalSession) {
    groups.push(`<div class="goal-overlay__checklist-head">Working checklist · ${done.length} of ${todos.length} done<span class="goal-overlay__checklist-basis"> — the agent's regrouping of the objective, not the milestone list itself; the objective and the verification digest carry the definition-of-done counts</span></div>`);
  }
  if (inProgress.length) groups.push(`<ul class="plan-list progress-list">${inProgress.map(todoRow).join("\n")}</ul>`);
  if (pending.length) groups.push(`<ul class="plan-list progress-list">${pending.map(todoRow).join("\n")}</ul>`);
  if (done.length) {
    groups.push(`<details class="progress-done"${detailsOpenAttr(`progress-hud:${sessionId}`, false)}>
      <summary>${done.length} completed</summary>
      <ul class="plan-list progress-list">${done.map(todoRow).join("\n")}</ul>
    </details>`);
  }
  return groups.join("");
}

/// The budget line: used / budget with the thin fill; unbounded goals show the
/// plain used count.
function budgetBar(goal) {
  const used = Number(goal.tokens_used ?? 0);
  const budget = Number(goal.token_budget ?? 0);
  if (!budget || budget <= 0) {
    return `<div class="goal-overlay__budget"><span>${formatTokens(used)} tokens used · no budget</span></div>`;
  }
  const pct = Math.max(0, Math.min(100, Math.round((used / budget) * 100)));
  const exhausted = used >= budget;
  return `<div class="goal-overlay__budget">
      <span class="goal-overlay__budget-label">${formatTokens(used)} / ${formatTokens(budget)} tokens</span>
      <span class="goal-budget-track${exhausted ? " is-exhausted" : ""}" aria-hidden="true"><span class="goal-budget-fill" style="width:${pct}%"></span></span>
    </div>`;
}

/// The latest verification verdict: ✓ green, or the failed reason + next
/// action in red. Absent until the first verdict. The basis is explicit —
/// `source` separates a machine verdict from the operator's acceptance
/// (`✓ verified` vs `Accepted by operator`) — so a green status never shows a
/// stale failed verdict without saying who decided.
function verificationLine(goal) {
  const v = goal.latest_verification;
  if (!v) return "";
  const reason = esc(String(v.reason || ""));
  const mark = v.passed ? `✓ ${verificationBasis(v)}` : "✗";
  const next = v.next_action
    ? `<div class="goal-overlay__next">Next: ${esc(String(v.next_action))}</div>`
    : "";
  return `<div class="goal-overlay__verification ${v.passed ? "is-passed" : "is-failed"}">${mark}${reason ? ` — ${reason}` : ""}${next}</div>`;
}

/// Who decided a completion: a machine verdict, the operator's acceptance, or
/// the finished checklist. The server's `source` column is the authority — the
/// UI never labels an acceptance "verified".
function verificationBasis(verification) {
  switch (String(verification.source || "verifier")) {
    case "operator":
      return "Accepted by operator";
    case "checklist":
      return "checklist complete";
    default:
      return "verified";
  }
}

/// The verifier's health while it is failing: a dead verifier parks a goal
/// with nothing wrong with the work, and the operator needs to see that the
/// outage — not the work — is what stopped it (and that Retry verification is
/// the move). Silent when the verifier is answering.
function verifierHealthLine(goal) {
  const failures = Number(goal.consecutive_verifier_failures || 0);
  if (failures <= 0) return "";
  return `<div class="goal-overlay__blocked">verifier: ${failures} consecutive failure(s)</div>`;
}

/// The reject streak: consecutive verifier verdicts of "not done" on otherwise
/// productive runs — the counter that parks a goal the verifier keeps refusing.
/// Distinct from the outage line above (infrastructure) and visible before it
/// parks, so an unbounded reject loop is never silent.
function rejectsLine(goal) {
  const rejects = Number(goal.consecutive_verdict_rejects || 0);
  if (rejects <= 0) return "";
  return `<div class="goal-overlay__blocked">verifier: ${rejects} consecutive reject(s)</div>`;
}

/// The status line: `paused · <why> · window N[/ceiling]`, plus the resume
/// count when a goal has needed one. The park reason is the whole point of
/// persisting it — the panel says *why* it is parked instead of offering a
/// Resume button that cannot work. "Window", never "iteration": the field is
/// the continuation-window counter, and the transcript counts OxLoop turns
/// with the old word — same word for two units once read as a stuck run (F3).
function statusLine(goal, statusLabel) {
  const count = esc(String(goal.iteration ?? 0));
  const parts = [goal.iteration_ceiling
    ? `window ${count}/${esc(String(goal.iteration_ceiling))}`
    : `window ${count}`];
  // Window economics (F10): average tokens per continuation window — the burn
  // rate that made unbounded cycling invisible until the bill landed.
  const iteration = Number(goal.iteration ?? 0);
  const tokens = Number(goal.tokens_used ?? 0);
  if (iteration > 0 && tokens > 0) {
    parts.push(`~${esc(formatTokens(Math.round(tokens / iteration)))}/window`);
  }
  if (goal.resume_count) parts.push(`resumed ×${esc(String(goal.resume_count))}`);
  if (goal.paused_detail) parts.push(esc(String(goal.paused_detail)));
  return `${esc(statusLabel)} · ${parts.join(" · ")}`;
}

/// The live run's pace line under the window counter: the attached stream's
/// turn mirror plus its tool-row count — the unit the transcript uses, so a
/// healthy setup phase (window 1, turns climbing) never reads as a stuck
/// counter again. Silent unless this session's stream is attached and has
/// crossed a turn boundary; an unattached run is never guessed at. Reads the
/// session's own map entry — with parallel streams, the viewed thread's
/// stream must not paint onto a window rendering another session.
function currentRunLine(sessionId) {
  const stream = state.streams[sessionId];
  if (!stream) return "";
  const turn = Number(stream.turn ?? 0);
  if (turn <= 0) return "";
  const toolCalls = Array.isArray(stream.events)
    ? stream.events.filter((row) => row?.kind === "tool").length
    : 0;
  const tools = toolCalls ? ` · ${toolCalls} tool call${toolCalls === 1 ? "" : "s"}` : "";
  return `<div class="goal-overlay__current-run">Current run: turn ${esc(String(turn))}${tools}</div>`;
}

/// The continuation block line ("waiting on: a live run") — computed by the
/// server for a live goal, so a stalled goal explains itself. A
/// `pending_operator_input` block carries the server's own sentence naming the
/// queued message it is waiting on (age + failed launches), which is the only
/// way the operator can see *what* the loop is held on. Silent when the next
/// pass will fire.
function blockLine(goal) {
  if (!goal.blocked_by) return "";
  const detail = goal.blocked_detail || String(goal.blocked_by).replace(/_/g, " ");
  return `<div class="goal-overlay__blocked">waiting on: ${esc(String(detail))}</div>`;
}

/// The objective surface (desktop-freeze F5): when the goal carries a title
/// (operator-set or server-derived at set time), the title is the header and
/// the full raw objective folds under a "Show full objective" expander — a
/// 3,000-char objective no longer owns the panel. Untitled goals keep the raw
/// objective inline. The raw objective is what the agent brief carries;
/// nothing here changes that.
function objectiveBlock(goal, sessionId) {
  const raw = String(goal.objective || "");
  const title = String(goal.title || "").trim();
  if (!title) {
    return `<div class="goal-overlay__objective">${esc(raw)}</div>`;
  }
  return `<div class="goal-overlay__title-header">${esc(title)}</div>
    <details class="goal-overlay__objective-details"${detailsOpenAttr(`goal-objective:${sessionId}`, false)}>
      <summary>Show full objective</summary>
      <div class="goal-overlay__objective">${esc(raw)}</div>
    </details>`;
}

/// An event the panel itself witnessed (a re-park right after a resume)
/// renders in place, not as a toast per frame.
function noteLine(goal) {
  if (!goal.note) return "";
  return `<div class="goal-overlay__note">${esc(String(goal.note))}</div>`;
}

/// One operator action. Disabled while it is the action in flight, so the
/// six-clicks-in-six-seconds pattern that produced the repeated no-op status
/// flips cannot repeat itself.
function actionButton(sessionId, action, label, { primary = false, clear = false } = {}) {
  const pending = goalPendingAction();
  const className = [
    "goal-overlay__action",
    primary ? "goal-overlay__action--primary" : "",
    clear ? "goal-overlay__action--clear" : "",
  ]
    .filter(Boolean)
    .join(" ");
  const disabled = pending ? " disabled" : "";
  const text = pending === action ? `${esc(label)}…` : esc(label);
  return `<button type="button" class="${className}" data-action="${action}" data-session="${esc(sessionId)}"${disabled}>${text}</button>`;
}

/// The action set, by status and park reason — never a Resume on a goal it
/// cannot help (a spent budget, or continuation switched off: those park
/// reasons carry their own verb). The handlers are document-delegated
/// (`actions/sessions.js`), so every verb works unchanged from inside this
/// body-level float window.
function actions(goal, sessionId, status) {
  if (status === "complete") {
    return [
      actionButton(sessionId, "goal-replace", "Replace…", { primary: true }),
      actionButton(sessionId, "goal-clear", "Clear", { clear: true }),
    ].join("");
  }
  if (status === "active") {
    return [
      actionButton(sessionId, "goal-pause", "Pause"),
      actionButton(sessionId, "goal-complete", "Mark complete", { primary: true }),
      actionButton(sessionId, "goal-replace", "Replace…"),
      actionButton(sessionId, "goal-clear", "Clear", { clear: true }),
    ].join("");
  }
  const budgetSpent =
    status === "budget_limited" &&
    Number(goal.token_budget || 0) > 0 &&
    Number(goal.tokens_used || 0) >= Number(goal.token_budget);
  if (budgetSpent) {
    return [
      actionButton(sessionId, "goal-budget", "Raise budget…", { primary: true }),
      actionButton(sessionId, "goal-complete", "Mark complete"),
      actionButton(sessionId, "goal-clear", "Clear", { clear: true }),
    ].join("");
  }
  const buttons = [];
  if (goal.paused_reason === "verifier_unavailable") {
    buttons.push(actionButton(sessionId, "goal-verify", "Retry verification", { primary: true }));
    buttons.push(actionButton(sessionId, "goal-resume", "Resume"));
  } else {
    const label = goal.paused_reason === "iteration_cap" || goal.paused_reason === "window_cycling"
      ? "Resume (grants a new window)"
      : "Resume";
    buttons.push(actionButton(sessionId, "goal-resume", label, { primary: true }));
  }
  buttons.push(actionButton(sessionId, "goal-complete", "Mark complete"));
  buttons.push(actionButton(sessionId, "goal-replace", "Replace…"));
  buttons.push(actionButton(sessionId, "goal-clear", "Clear", { clear: true }));
  return buttons.join("");
}

/// The goal panel: objective + status line + the state lines + budget +
/// verification + the operator actions. Rendered only for a goal session; the
/// checklist follows it.
function goalSection(goal, sessionId, todos) {
  const status = String(goal.status || "active");
  const statusLabel = status === "budget_limited" ? "budget limited" : status;
  const total = Array.isArray(todos) ? todos.length : 0;
  return `<div class="progress-goal-panel${goalJustSettled(sessionId) ? " is-settled" : ""}" role="region" aria-label="Session goal details">
      ${objectiveBlock(goal, sessionId)}
      <div class="goal-overlay__meta">
        <span class="goal-status-dot goal-status-dot--${esc(status)}" aria-hidden="true"></span>
        <span>${statusLine(goal, statusLabel)}</span>
      </div>
      ${currentRunLine(sessionId)}
      ${blockLine(goal)}
      ${verifierHealthLine(goal)}
      ${rejectsLine(goal)}
      ${noteLine(goal)}
      ${budgetBar(goal)}
      ${verificationLine(goal)}
      ${status === "complete" ? '<div class="goal-overlay__next">Replace… to keep working toward a related objective.</div>' : ""}
      <div class="goal-overlay__actions">
        ${actions(goal, sessionId, status)}
      </div>
      ${total ? "" : status === "active"
        ? `<p class="progress-empty">Setting up — the agent is probing the environment; the checklist lands with the first plan write.</p>`
        : `<p class="progress-empty">No checklist items yet — the agent hasn't planned this goal.</p>`}
    </div>`;
}

/// The HUD body: the goal panel (when the session has a goal), the N/M summary
/// row with the plan strip's meter, then the regrouped checklist. Exported for
/// direct unit testing.
export function progressWindowBody(sessionId = state.selectedSessionId) {
  const todos = effectiveTodos(sessionId);
  const goal = sessionId ? goalForSession(sessionId) : null;
  const goalPanel = goal ? goalSection(goal, sessionId, todos) : "";

  if (!todos.length) {
    return goalPanel || `<p class="progress-empty">No checklist items yet.</p>`;
  }

  const counts = todoCounts(todos);
  const pct = todos.length ? Math.round((counts.done / todos.length) * 100) : 0;
  const summary = `<div class="progress-summary">
      <span class="progress-summary__count">${counts.done}/${todos.length} done</span>
      <span class="plan-strip__meter" aria-hidden="true"><span class="plan-strip__meter-fill" style="width:${pct}%"></span></span>
    </div>`;

  return `${goalPanel}${summary}${progressGroups(todos, sessionId, { goalSession: Boolean(goal) })}`;
}

/// The floating window: the generic chrome around the HUD body. Exported for
/// renderFloatWindows (main.js). Minimize replaces close: the
/// window collapses to a capsule — expand glyph + the current item + the
/// done/total count — instead of disappearing; clicking it expands again, and
/// the dismissal stays the outside click / Escape peel.
export function progressFloatWindow() {
  const sessionId = state.selectedSessionId;
  const todos = effectiveTodos(sessionId);
  const counts = todoCounts(todos);
  const goal = sessionId ? goalForSession(sessionId) : null;
  return floatWindowChrome({
    id: "progress",
    title: goal ? "Goal · Progress" : "Progress",
    titleIcon: "checklist",
    body: () => progressWindowBody(),
    minimize: true,
    capsule: currentCapsuleLabel(todos),
    badge: todos.length ? `${counts.done}/${todos.length}` : "",
    // Minimized, the body never renders (floatWindowChrome skips `body()`), so
    // the panel's settle has no surface while the arpeggio plays. The capsule
    // is the only thing on screen — it has to carry the moment.
    settled: goalJustSettled(sessionId),
  });
}

/// The minimized capsule's live label: the in-progress item (what the agent is
/// on right now), else the first pending one. A FLOOR label guarantees the
/// capsule never degenerates to a bare caret: an all-done checklist reports
/// its total, and a pre-checklist thread (the setup window before the first
/// plan write) says so instead of rendering an empty glyph.
function currentCapsuleLabel(todos) {
  const current = todos.find((t) => String(t.status || "pending") === "in_progress")
    ?? todos.find((t) => String(t.status || "pending") === "pending");
  const title = String(current?.title || "").trim();
  if (title) return esc(title.length > 48 ? `${title.slice(0, 47).trimEnd()}…` : title);
  if (todos.length) {
    const done = todos.filter((t) => String(t.status || "pending") === "done").length;
    return `Progress · ${done}/${todos.length}`;
  }
  return "No checklist yet";
}
