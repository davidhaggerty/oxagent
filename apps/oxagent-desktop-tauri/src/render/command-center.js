// The Command Center: a cross-session view of everything in flight — which
// agent (big/small brain, model, provider) is working on which thread, with
// operator pause/resume/cancel and click-through into the thread — plus the
// recently-ended tail (the audit's last finished runs, outcome-tinted) so a
// completion sound is answerable after the fact: which thread finished, and
// did it end well. A thread that is idle but NOT done — a parked goal, a goal
// blocked on a guard the loop will not cross, an armed session with nothing to
// work — has no live run and so no card of its own; its waiting state rides
// the tail row for the same thread rather than floating a second surface.
//
// It renders as a FLOATING WINDOW — a non-modal "model window" that overlays
// whichever tab is active, can be dragged by its title bar, resized by its
// corner handle, and pinned so it stays up while the user works elsewhere.
// The chrome is the generic float-window template (render/float-window.js)
// shared with the Context window; this module supplies the body. Data is the
// GET /api/v1/command-center snapshot (the gateway enriches the supervisor's
// live run registry with session + agent context, and appends the durable
// run audit's recently-finished rows), polled while the window is open.
// Purely presentational — the pause/resume/cancel actions and the
// drag/resize/pin behavior live in actions/command-center.js + actions.js.

import { state, esc, humanDuration, formatTokens, dateTimeText, contextFrame } from "../state.js";
import { icon } from "../lib/icons.js";
import { compactsClauseText, contextPressureClass, contextRingHtml, windowUsageView } from "./context.js";
import { floatWindowChrome } from "./float-window.js";
import { watchingChipHtml } from "./watching.js";
import { compactionState } from "../state/context-usage.js";

// Kinds whose card click opens the session thread. Benchmark rows aren't
// threads — cells run in disposable workspaces and the run row isn't bound to
// a chat session.
const THREAD_KINDS = new Set(["chat", "auto", "swarm", "swarm_child", "consult", "scheduled_work"]);
// Kinds that carry the agent-loop pause gate. Benchmark runs/cells don't
// (their agent loops carry no pause signal — pausing a cell mid-eval would
// skew the measured trajectory), so their cards show Cancel only.
const PAUSABLE_KINDS = new Set(["chat", "auto", "swarm", "swarm_child", "consult", "scheduled_work"]);

const KIND_LABELS = {
  chat: "Chat",
  auto: "Auto",
  swarm: "Swarm",
  swarm_child: "Swarm child",
  consult: "Consult",
  benchmark: "Benchmark",
  benchmark_cell: "Cell",
  scheduled_work: "Scheduled",
};

// The recently-ended tail speaks a DIFFERENT vocabulary from the live cards:
// its `channel` is the durable audit's record of the SENDING CLIENT
// (`desktop`, `cli`, `api`) plus the harness channels the runners set
// (`benchmark`, `benchmark-task`, `swarm-task`), where a live card's `kind` is
// the supervisor's run kind. They overlap by spelling, never by meaning, so
// the two get separate label maps rather than one shared table that quietly
// implies they are the same field.
const CHANNEL_LABELS = {
  chat: "Chat",
  desktop: "Desktop",
  cli: "CLI",
  api: "API",
  consult: "Consult",
  "swarm-task": "Swarm child",
  skill: "Skill",
  goal: "Goal",
  benchmark: "Benchmark",
  "benchmark-task": "Cell",
  benchmark_cell: "Cell",
};

// Channels whose runs are not threads: benchmark rows and per-cell runs, which
// evaluate in disposable workspaces and are never operator conversations.
const NON_THREAD_CHANNELS = new Set(["benchmark", "benchmark_cell", "benchmark-task"]);
// ...and the same rows by their session id, which the harness namespaces as
// `benchmark:<run_id>` (the run's execution session) and
// `benchmark-task:<run_id>:<target>:<task>[:<sample>]` (each cell). The id is
// the decisive signal — a channel this list missed still cannot fake a thread.
const NON_THREAD_SESSION_PREFIXES = ["benchmark:", "benchmark-task:"];

/// The session an ended row opens, or null when the row isn't a thread. The
/// tail's rows ARE the "which thread just ended?" answer, so navigability is
/// resolved from what a run row actually is: a session id, and not a
/// benchmark harness session. Gating on the live cards' THREAD_KINDS instead
/// matched none of the client channels and left every ended row a dead static
/// span.
function endedThreadSession(row) {
  const sessionId = row.session_id;
  if (!sessionId) return null;
  if (NON_THREAD_CHANNELS.has(row.channel || "")) return null;
  if (NON_THREAD_SESSION_PREFIXES.some((prefix) => sessionId.startsWith(prefix))) return null;
  return sessionId;
}

/// The floating window: the generic chrome (render/float-window.js) wrapped
/// around this panel. Rendered at <body> level by renderFloatWindows in
/// main.js so it floats over any tab and never gets clipped by a pane.
/// `commandCenterPanel()` supplies the body content. `resizeEdges` adds the
/// right/bottom grips: run cards reflow with the width, so resizing one axis
/// at a time from a corner grip was the window's main papercut.
export function commandCenterWindow() {
  return floatWindowChrome({
    id: "command",
    title: "Command Center",
    titleIcon: "command",
    body: () => commandCenterPanel(),
    resizeEdges: true,
  });
}

/// The panel body. Exported for direct unit testing (the window chrome just
/// frames it in the floating overlay).
// The hero leads with the numbers — the reason to open the window — over one
// trailing row carrying the freshness stamp and Refresh, so the glanceable
// tiles and the deliberate action never compete for the same corner.
function hero(runs, refreshedAt) {
  const note = refreshedAt
    ? `<span class="cc-last-refresh">Updated ${esc(dateTimeText(refreshedAt))}</span>`
    : "";
  return `<div class="cc-hero">
    ${summaryChips(runs)}
    <div class="cc-foot-row">
      ${note}
      <button type="button" class="ghost cc-hero-refresh" data-action="command-refresh" title="Refresh now" aria-label="Refresh now">${icon("refresh")} Refresh</button>
    </div>
  </div>`;
}

/// The panel body. Exported for direct unit testing (the window chrome just
/// frames it in the floating overlay).
export function commandCenterPanel() {
  const cc = state.commandCenter;
  const ended = cc.recentlyEnded || [];
  const header = hero(cc.runs, null);
  // First load (no data yet): skeleton instead of a flash of "Nothing in
  // flight" before the first snapshot lands.
  if (cc.loading && cc.runs.length === 0 && ended.length === 0) {
    return `${header}<p class="empty"><span class="spinner" aria-hidden="true"></span> Loading in-flight runs…</p>`;
  }
  if (cc.error && cc.runs.length === 0 && ended.length === 0) {
    // The Command Center's fetch error lives in its own state slot (not the
    // global banner, which the poll would otherwise trip on every tick), so
    // the retry is a local control wired to command-refresh.
    return `${header}<div class="cc-error" role="alert"><strong>Couldn't load in-flight runs</strong><span>${esc(cc.error)}</span><button type="button" class="ghost" data-action="command-refresh">Retry</button></div>`;
  }
  if (cc.runs.length === 0) {
    // Recently ended still renders with nothing in flight — the section is
    // the answer to "I heard the completion sound: which thread was it?"
    // This snapshot is settled and the poll keeps `lastRefresh` current, so
    // "idle" carries its confirmation time; the loading and error headers
    // above pass null because a stamp beside a skeleton or a failure would
    // claim a freshness the data doesn't have.
    return `${hero(cc.runs, cc.lastRefresh)}
      ${ended.length || (cc.endedFilter || "all") !== "all" ? "" : `<p class="empty cc-empty">Nothing in flight — every session is idle. Run an agent or a benchmark.</p>`}
      ${recentlyEndedSection(ended)}`;
  }
  const { agentWork, benchmarks } = partitionRuns(cc.runs);
  return `
    ${hero(cc.runs, cc.lastRefresh)}
    ${agentWork.length ? agentSection(agentWork) : ""}
    ${benchmarks.length ? benchmarkSection(benchmarks) : ""}
    ${recentlyEndedSection(ended)}`;
}

/* ─── Waiting threads ───
   A parked goal, a goal blocked on a guard the loop will not cross, and an
   armed session with nothing to work have NO live run, so the board's `runs`
   never carries them — "is anything stuck?" would be a thread-by-thread
   question, which is how a quiet loop goes unnoticed for an hour. The answer
   rides the RECENTLY-ENDED row for the same thread: the pill below beside the
   run's own status, the guard's reason sentence when the loop stopped at a
   guard, and the Resume verb where a loop can be restarted. One board, one row
   per thread, and no second surface for the operator to dismiss. */
const ATTENTION_LABELS = {
  goal_parked: "paused",
  goal_blocked: "blocked",
  autonomous_no_plan: "no plan",
};

// The guard codes `goal_block` reports, in the operator's words. Each names a
// state the loop will not leave on its own — the sentence is the whole value of
// the row, so an unmapped code falls back to the raw token rather than a blank.
const ATTENTION_BLOCKS = {
  pending_operator_input: "your queued message is the next turn",
  iteration_ceiling: "the iteration cap is reached",
  failure_streak: "consecutive failures hit the pause threshold",
  budget: "the token budget is spent",
  continuation_disabled: "continuation is off in the config",
};

/* ─── Section folds ───
   The board can be long — a day of ended runs alone is twenty rows — so every
   section folds, and the fold belongs to the operator: it lives in
   `state.commandCenter.sections` (persisted like the other small prefs, so a
   fold survives a window close and an app restart) rather than in the DOM.
   State rather than a native <details> element: the board repaints every couple
   of seconds, and a disclosure whose state the template does not carry snaps
   back on the next poll. The control is a button element so it is
   keyboard-reachable and announces itself as a disclosure.

   Defaults reproduce the board as it read before folds existed: open. */
const SECTION_DEFAULT_OPEN = {
  work: true,
  benchmarks: true,
  ended: true,
};

function sectionOpen(name) {
  const chosen = state.commandCenter.sections?.[name];
  return chosen === undefined ? SECTION_DEFAULT_OPEN[name] !== false : !!chosen;
}

/// Flip a section's fold, in state and in the store. Owned here because the
/// default table lives here — an action handler carrying a second copy of that
/// table is exactly how the two drift.
export function toggleCommandCenterSection(name) {
  const sections = state.commandCenter.sections || (state.commandCenter.sections = {});
  sections[name] = !sectionOpen(name);
  try {
    localStorage.setItem("oxagent.ccSections", JSON.stringify(sections));
  } catch {
    // A full or unavailable store must not fail the paint: the fold still holds
    // for this session, it just will not survive the next launch.
  }
  return sections[name];
}

/// A section header that is also its fold control. `trailing` renders BESIDE
/// the button rather than inside it (the ended tail's filter chips), so a click
/// there filters instead of folding.
function sectionHead(name, label, count, trailing = "") {
  const open = sectionOpen(name);
  return `<div class="cc-section-bar">
    <button type="button" class="cc-section-head" data-action="command-section" data-section="${esc(name)}" aria-expanded="${open}" title="${open ? "Collapse" : "Expand"} ${esc(label)}">
      ${icon(open ? "caret-down" : "caret-right")}
      <span class="cc-section-title">${esc(label)}</span>
      <span class="cc-section-count">${count}</span>
    </button>
    ${trailing}
  </div>`;
}

/// The gateway's waiting-state rows, keyed by session: a parked goal, a loop
/// blocked at a guard, an armed session with nothing to work (`ATTENTION_LABELS`
/// above). Built once per paint so a long tail does not re-scan the list per row.
function waitingBySession() {
  const map = new Map();
  for (const row of state.commandCenter.attention || []) map.set(row.session_id, row);
  return map;
}

/// The waiting state a thread's tail row wears, as `{ pill, note }`. The pill
/// is ALWAYS shown — it is a fact about the thread the row belongs to, and the
/// run's own status pill beside it is a different fact (a run that ended
/// `cancelled` under a goal that is now paused) — while the note carries the
/// guard's sentence for a BLOCKED loop only: that sentence names a state the
/// loop will not leave on its own, which is the whole reason the row exists. A
/// parked goal and an unfed session need no prose; the pill is the answer, and
/// the stall's age is already on the row as the run's own recency.
function waitingDecor(row) {
  if (!row) return { pill: "", note: "" };
  const label = ATTENTION_LABELS[row.kind] || "idle";
  const since = row.stalled_since ? ` — idle since ${dateTimeText(row.stalled_since)}` : "";
  const reason = row.kind === "goal_blocked" ? ATTENTION_BLOCKS[row.reason] || row.reason || "" : "";
  const warn = row.kind === "goal_blocked" && stallIsNews(row);
  return {
    pill: `<span class="pill cc-waiting${warn ? " cc-waiting--blocked" : ""}" title="${esc(`No run in flight${since}`)}">${esc(label)}</span>`,
    note: reason ? `<span class="cc-waiting-note">${esc(reason)}</span>` : "",
  };
}

/// The stalled loop's way back, which REPLACES the run-level Retry/Continue
/// control rather than sitting beside it: both say "get this thread going
/// again", and a parked goal's honest path is the loop — it grants a fresh
/// window inside the goal — not a re-sent message that would land outside it.
/// Only a resumable thread gets it: the server marks a spent budget and a
/// disabled continuation unresumable, and those want a config answer, not a
/// button that would no-op.
function resumeLoopControl(sessionId) {
  return `<button type="button" class="ghost cc-ended-restart" data-action="command-resume-idle" data-session="${esc(sessionId)}" title="Resume this loop — it grants a fresh window">${icon("play")} Resume loop</button>`;
}

/// Whether a stall is young enough to be worth ink. It decides ONE thing: warn
/// on a blocked loop's pill. Past `[command_center]`'s `stalled_after_minutes`
/// a stall is not news — the pill still names the state, it just stops
/// shouting — because warn that fires on every parked goal is warn that means
/// nothing. `0` = never age a stall out, and a row whose age the board cannot
/// date never shouts: a wall of orange rows is exactly how the board stopped
/// meaning anything.
function stallIsNews(row) {
  const cutoffMinutes = Number(state.commandCenter.stalledAfterMinutes) || 0;
  if (!(cutoffMinutes > 0)) return true;
  const stalledMs = Date.parse(row.stalled_since || "");
  if (Number.isNaN(stalledMs)) return false;
  return Date.now() - stalledMs <= cutoffMinutes * 60_000;
}

function summaryChips(runs) {
  const active = runs.filter((run) => run.status === "running" || run.status === "queued").length;
  const paused = runs.filter((run) => run.status === "paused").length;
  const awaiting = runs.reduce((sum, run) => sum + (run.pending_approvals || 0), 0);
  return `<div class="cc-chips">
    <span class="metric live"${active ? "" : ' data-idle="true"'}><strong>${active}</strong><span>in flight</span></span>
    <span class="metric ${paused ? "warn" : ""}"${paused ? "" : ' data-idle="true"'}><strong>${paused}</strong><span>paused</span></span>
    <span class="metric ${awaiting ? "good" : ""}"${awaiting ? "" : ' data-idle="true"'}><strong>${awaiting}</strong><span>awaiting approval</span></span>
  </div>`;
}

/// Split the snapshot into thread-backed agent work (top-level runs + their
/// nested children) and benchmark rows (+ nested cells). Top-level kinds are
/// chat / auto / swarm / consult / scheduled; children attach to the parent
/// whose run_id matches their parent_run_id.
function partitionRuns(runs) {
  const byId = new Map(runs.map((run) => [run.run_id, run]));
  const agentWork = [];
  const benchmarks = [];
  const childrenOf = (run) =>
    runs.filter((candidate) => candidate.parent_run_id === run.run_id);
  for (const run of runs) {
    if (run.parent_run_id && byId.has(run.parent_run_id)) continue; // nested under its parent
    if (run.kind === "benchmark" || run.kind === "benchmark_cell") {
      benchmarks.push({ run, children: childrenOf(run) });
    } else {
      agentWork.push({ run, children: childrenOf(run) });
    }
  }
  return { agentWork, benchmarks };
}

function runGroupList(groups) {
  return groups
    .map(({ run, children }) => `${runCard(run, { workerCount: children.filter((item) => item.kind === "swarm_child").length })}${children.map((child) => runCard(child, { child: true })).join("")}`)
    .join("");
}

/// A section of live runs. The count is the runs themselves, children included
/// — the number an operator is scanning the board for.
function runSection(name, label, groups) {
  const runs = groups.reduce((sum, group) => sum + 1 + group.children.length, 0);
  return `<section class="cc-section">
    ${sectionHead(name, label, runs)}
    ${sectionOpen(name) ? `<div class="cc-list" role="list">${runGroupList(groups)}</div>` : ""}
  </section>`;
}

function agentSection(groups) {
  return runSection("work", "Agent work", groups);
}

function benchmarkSection(groups) {
  return runSection("benchmarks", "Benchmarks", groups);
}

// Terminal run statuses that read as "ended well" vs "ended badly". Anything
// not listed (cancelled, interrupted, blocked, max_iterations) renders
// neutral — the operator cancelled it or the loop hit a bound, which is
// neither a success to celebrate nor an error to alert on.
const ENDED_OUTCOMES = {
  completed: "good",
  succeeded: "good",
  failed: "bad",
  llm_error: "bad",
  tool_error: "bad",
};

// Ended rows that stopped short of a finished answer, so pushing them again
// is the honest next move — the same set the thread's run banner offers Retry
// for. Cancelled belongs here: an operator stop and a rebuild-and-relaunch
// kill leave the work half-done either way, and the row's two controls (Retry
// re-sends the last message, Continue carries the persisted state onward) are
// exactly the path back after a relaunch. Only a finished-green run falls to
// the carry-on control below.
const RETRYABLE_ENDED = new Set(["failed", "llm_error", "tool_error", "interrupted", "timed_out", "cancelled"]);
// max_iterations stopped a HALF-DONE run with its state persisted, so the fix
// is a continuation prompt — re-sending the original request would redo the
// work from scratch and hit the same budget.
const CONTINUEABLE_ENDED = new Set(["max_iterations"]);

/// The recently-ended tail: the gateway's finished agent runs inside the
/// tunable window (default: the last 24 hours, page of 40), newest first.
/// This is the "I heard the completion sound — which thread was it?" surface:
/// outcome-tinted rows (red on error, a quiet green dot on success, grey
/// otherwise) with click-through into the thread. A filter row splits the
/// tail chat-side from benchmark-side — the split the live board draws as two
/// sections — and "Show older" pages deeper into the audit.
///
/// It is also the board's only card for a thread that is idle but NOT done:
/// the waiting pill rides the row for the same session (see `waitingDecor`).
function recentlyEndedSection(rows) {
  const filter = state.commandCenter.endedFilter || "all";
  // With no filter the section vanishes when empty (the board is the whole
  // story); a narrowed filter keeps its chips rendered even on zero rows —
  // the only way back to "All" must not require an eligible row.
  if (!rows.length && filter === "all") return "";
  const chip = ([value, label]) =>
    `<button type="button" class="cc-ended-filter${filter === value ? " is-active" : ""}" data-action="command-ended-filter" data-filter="${value}" aria-pressed="${filter === value}">${label}</button>`;
  // One lookup for the page: the gateway reports a waiting state once per
  // thread, and every row of that thread wears it — the state belongs to the
  // thread, so a thread with two recent runs must not read idle on one row and
  // stuck on the next.
  const waiting = waitingBySession();
  const list = rows.length
    ? `<div class="cc-ended-list" role="list">${rows
        .map((row) => endedCard(row, waiting.get(endedThreadSession(row)) || null))
        .join("")}</div>`
    : `<p class="empty cc-ended-empty">Nothing ended on this side of the filter — switch back to All.</p>`;
  const more = (state.commandCenter.endedLimit || 0) < ENDED_LIMIT_MAX
    ? `<button type="button" class="ghost cc-ended-more" data-action="command-ended-more" title="Reach further back through the run audit">Show older</button>`
    : "";
  // The filter chips ride the bar BESIDE the fold control rather than inside it:
  // a click on a chip must filter, never fold.
  const filters = `<div class="cc-ended-filters" role="group" aria-label="Filter recently ended runs">${ENDED_FILTERS.map(chip).join("")}</div>`;
  return `<section class="cc-section cc-section-ended">
    ${sectionHead("ended", "Recently ended", rows.length, filters)}
    ${sectionOpen("ended") ? `${list}${more}` : ""}
  </section>`;
}

// The tail's page-depth ceiling — mirrors the gateway's `ended_limit` clamp,
// so the button retires exactly when the server stops widening.
const ENDED_LIMIT_MAX = 200;
const ENDED_FILTERS = [
  ["all", "All"],
  ["chat", "Chats"],
  ["bench", "Benchmarks"],
];

/// A row of the recently-ended tail. `waiting` is the same thread's idle-but-
/// not-done state when the gateway reported one — a parked goal, a loop blocked
/// at a guard, an armed session with nothing to work. Such a thread has no live
/// run, so this row is the only card the board has for it.
function endedCard(row, waiting = null) {
  const outcome = ENDED_OUTCOMES[row.status] || "ended";
  const kind = CHANNEL_LABELS[row.channel] || row.channel || "Run";
  const sessionId = endedThreadSession(row);
  const clickable = sessionId !== null;
  const project = row.project_root ? basename(row.project_root) : null;
  const endedAgoText = endedAgo(row.finished_at);
  const meta = [
    contextLeftChip(sessionId),
    endedAgoText ? `<time title="Ended ${esc(dateTimeText(row.finished_at))}">ended ${esc(endedAgoText)}</time>` : "",
    row.duration_ms != null ? humanDuration((row.duration_ms || 0) / 1000) : "",
    row.tokens_used != null ? `${formatTokens(row.tokens_used)} tokens` : "",
  ].filter(Boolean).join(" · ");
  // A benchmark row's own name — the run's label, or the task a cell ran —
  // rides the payload as `label`, and the live cards above name their rows the
  // same way. The session title of a cell is the harness's prompt (an
  // instruction, not a name), so the tail must not fall back to it for one.
  const rowName = row.label || row.session_title || row.session_id || "—";
  const thread = clickable
    ? `<button type="button" class="cc-thread" data-action="command-open-thread" data-session="${esc(sessionId)}" title="Open ${esc(row.session_title || sessionId)}">${esc(row.session_title || sessionId)}</button>`
    : `<span class="cc-thread cc-thread--static" title="${esc(rowName)}">${esc(rowName)}</span>`;
  // The error line only on bad outcomes: a failed run should say why at a
  // glance; a cancelled one needs no apology.
  const errorLine = outcome === "bad" && row.error
    ? `<span class="cc-ended-error" title="${esc(row.error)}">${esc(row.error)}</span>`
    : "";
  const { pill: waitingPill, note: waitingNote } = waitingDecor(waiting);
  // Re-run affordance on the row itself: the operator's path back to a failed
  // run should not be "find the thread, then find the banner's Retry". It only
  // rides a thread-backed row (a benchmark cell is not an operator
  // conversation) and only when the run ended without an answer — the same
  // gate the thread banner applies. A thread whose goal is PARKED takes the
  // loop's Resume instead: the same intent, aimed through the goal rather than
  // at the run that ended under it.
  const restart = waiting?.resumable
    ? resumeLoopControl(sessionId)
    : endedRestartControl(row, sessionId, outcome);
  // Thread-backed rows are click-through end to end: the card surface itself
  // carries the open-thread action (the dispatcher's closest() lets the inner
  // verbs win), because "something failed, take me to the thread" should not
  // demand a bullseye on the title. A non-thread row keeps a plain surface —
  // there is nowhere to go.
  return `<div class="cc-ended-card cc-ended--${outcome}${clickable ? " is-clickable" : ""}" role="listitem" data-run="${esc(row.run_id)}"${clickable ? ` data-action="command-open-thread" data-session="${esc(sessionId)}" title="Open ${esc(row.session_title || sessionId)}"` : ""}>
    <span class="cc-ended-dot" aria-hidden="true"></span>
    <div class="cc-ended-main">
      <span class="cc-card-title">${thread}${project ? `<span class="cc-project" title="${esc(project)}">${esc(project)}</span>` : ""}</span>
      ${errorLine}
      ${waitingNote}
    </div>
    <div class="cc-ended-side">
      <span class="cc-kind">${esc(kind)}</span>
      <span class="pill cc-status cc-status--${esc(row.status)}">${esc(row.status)}</span>
      ${waitingPill}
      <span class="cc-ended-meta">${meta}</span>
      ${compactControl(sessionId)}
      ${restart}
    </div>
  </div>`;
}

// The row's re-run controls, or nothing. Gated on navigability (a non-thread row
// has nowhere to send a message) and on how the run ended: a failure, an
// interruption, or a cancellation gets BOTH ways forward — Retry re-sends the
// thread's last message (falling back to the nudge when there is none to
// replay), Continue nudges the persisted state onward without redoing the
// work — a max_iterations stop or a green finish (completed/succeeded) gets
// Continue alone, and every other ending gets neither.
function endedRestartControl(row, sessionId, outcome) {
  if (!sessionId) return "";
  const label = row.session_title || sessionId;
  const retry = `<button type="button" class="ghost cc-ended-restart" data-action="command-retry" data-session="${esc(sessionId)}" title="Re-send the last message in ${esc(label)}">${icon("refresh")} Retry</button>`;
  const carryOn = `<button type="button" class="ghost cc-ended-restart" data-action="command-continue" data-session="${esc(sessionId)}" title="Ask ${esc(label)} to continue from where it stopped">${icon("play")} Continue</button>`;
  if (RETRYABLE_ENDED.has(row.status)) {
    return `${retry}${carryOn}`;
  }
  if (CONTINUEABLE_ENDED.has(row.status)) {
    return carryOn;
  }
  // A green row is the "it finished — take it further" moment: the work
  // landed and the thread is warm, so the honest next move is a carry-on
  // prompt, one click from the row that names the run.
  if (outcome === "good") {
    return `<button type="button" class="ghost cc-ended-restart" data-action="command-continue" data-session="${esc(sessionId)}" title="Send a continue message to ${esc(label)}">${icon("play")} Continue</button>`;
  }
  return "";
}

function endedAgo(finishedAt) {
  const thenMs = Date.parse(finishedAt || "");
  if (Number.isNaN(thenMs)) return "";
  return `${humanDuration(Math.max(0, (Date.now() - thenMs) / 1000))} ago`;
}

/// The "context left" chip — the fleet's answer to "how much room is left in
/// this thread?". It reads the SAME session-scoped frame the header meter,
/// composer ring, and Context window read (state/context-usage.js), so the
/// board and the thread can never disagree, and draws the shared context ring
/// at reminder size (render/context.js) — one visual language across every
/// context surface. The face answers "left"; the ring fills by the USED share
/// of the window (the house meter language), amber/red on the compaction
/// pressure thresholds exactly like the header meter. Hidden until a frame
/// exists for the session — never a fabricated 0%. Rides the existing meta
/// line (nowrap, ellipsizing), so the card stays two rows.
function contextLeftChip(sessionId) {
  const cp = sessionId ? contextFrame(sessionId) : null;
  if (!cp || (!cp.budget && !cp.window)) return "";
  const usageView = windowUsageView(cp.tokens ?? 0, { window: cp.window ?? 0, budget: cp.budget ?? 0 });
  if (usageView.denominator <= 0) return "";
  const leftPct = Math.max(0, 100 - usageView.pct);
  const compacts = compactsClauseText(usageView, cp.budget);
  const title = `${formatTokens(cp.tokens ?? 0)} / ${formatTokens(usageView.denominator)} tokens (projected)${compacts ? ` · ${compacts}` : ""} · ${leftPct}% of the ${usageView.windowKnown ? "window" : "budget"} left`;
  return `<span class="cc-ctx ${contextPressureClass(cp.pressure)}" title="${esc(title)}">${contextRingHtml(usageView.pct, { small: true })}<span class="cc-ctx-left">${leftPct}% left</span></span>`;
}

/// The row's Compact command (POST /api/v1/sessions/:id/compact): summarize
/// the older message prefix and pin the compaction checkpoint the thread's
/// NEXT run honors — safe to fire while this row's run is live (the live turn
/// keeps its already-built context; the pin lands for what comes next), which
/// is exactly the moment the chip beside it turns amber. One compaction in
/// flight is PER SESSION: one thread compacting leaves every other row's
/// command live, and a compaction fired from the chat or the Context window
/// reads here too — all three surfaces answer from the one session-scoped
/// store (state/context-usage.js). Thread-backed rows only — a benchmark cell
/// is no operator conversation to compact.
function compactControl(sessionId) {
  if (!sessionId) return "";
  const compaction = compactionState(sessionId);
  const last = compaction.last?.compacted_at ? endedAgo(compaction.last.compacted_at) : "";
  const title = compaction.in_flight
    ? "Compaction in flight"
    : `Compact this thread's context now — applies to its next run${last ? ` · last compacted ${last}` : ""}`;
  return `<button type="button" class="ghost cc-compact" data-action="command-compact" data-session="${esc(sessionId)}"${compaction.in_flight ? ' disabled aria-busy="true"' : ""} title="${esc(title)}">${icon("compress")} ${compaction.in_flight ? "Compacting…" : "Compact"}</button>`;
}

function runCard(run, { child = false, workerCount = 0 } = {}) {
  const kind = KIND_LABELS[run.kind] || run.kind;
  const pausable = PAUSABLE_KINDS.has(run.kind);
  const clickable = THREAD_KINDS.has(run.kind) && !!run.session_id;
  const paused = run.status === "paused";
  const project = run.project_root ? basename(run.project_root) : null;
  const agent = run.agent;
  const controls = [
    paused
      ? `<button type="button" class="ghost" data-action="command-resume" data-run="${esc(run.run_id)}" title="Resume this run">${icon("play")} Resume</button>`
      : pausable
        ? `<button type="button" class="ghost" data-action="command-pause" data-run="${esc(run.run_id)}" title="Pause after the current step">${icon("pause")} Pause</button>`
        : "",
    clickable ? compactControl(run.session_id) : "",
    clickable && workerCount ? `<button type="button" class="ghost" data-action="command-open-delegations" data-session="${esc(run.session_id)}" title="Open this thread’s Delegations window">${workerCount} worker${workerCount === 1 ? "" : "s"}</button>` : "",
    `<button type="button" class="ghost cc-cancel" data-action="command-cancel" data-run="${esc(run.run_id)}" title="Cancel this run">${icon("close")} Cancel</button>`,
  ].join("");
  // The badge is the go-decide target on a parked run: on a thread-backed
  // row it opens the thread (the approval gate lives there), so the loudest
  // chip on the card is also the shortest path to resolving it. A non-thread
  // row keeps the alerting span — there is no thread to open.
  const approvalText = `${run.pending_approvals} ${run.pending_approvals === 1 ? "approval" : "approvals"} waiting`;
  const approvalBadge = run.pending_approvals > 0
    ? clickable
      ? `<button type="button" class="cc-approval-badge" data-action="command-open-thread" data-session="${esc(run.session_id)}" title="Open ${esc(run.session_title || run.session_id)} to decide">${approvalText}</button>`
      : `<span class="cc-approval-badge" role="alert">${approvalText}</span>`
    : "";
  // Who else has this run's thread open right now ("the phone is watching
  // this run") — the read-only view-state lists fanned out by
  // loadCommandCenter, self excluded. The chip renders nothing when the list
  // is empty, so an idle Command Center looks exactly like before.
  const watchingBadge = watchingChipHtml(state.commandCenter.viewers?.[run.session_id]);
  const meta = [
    contextLeftChip(clickable ? run.session_id : null),
    `<time title="Started ${esc(dateTimeText(run.created_at))}">${humanDuration((run.duration_ms || 0) / 1000)}</time>`,
    run.tokens_used != null ? `${formatTokens(run.tokens_used)} tokens` : "",
    approvalBadge,
    watchingBadge,
  ].filter(Boolean).join(" · ");
  // The thread title is the card's headline — the thing the operator is
  // scanning for — so it leads the body row and everything else is supporting
  // ink around it. A benchmark row is titled by the run's own label and a cell
  // by its task (the gateway's `label`): their pseudo-session ids
  // (`benchmark:<uuid>`) and the harness prompt seeded on a cell session
  // (`[Benchmark task 1/1: …]`) are not titles, and clipped to a card width
  // they read as gibberish.
  const bench = isBenchmarkKind(run.kind);
  const headline = (bench ? run.label : null) || run.session_title || run.session_id || "—";
  const thread = clickable
    ? `<button type="button" class="cc-thread" data-action="command-open-thread" data-session="${esc(run.session_id)}" title="Open ${esc(run.session_title || run.session_id)}">${esc(run.session_title || run.session_id)}</button>`
    : `<span class="cc-thread cc-thread--static" title="${esc(headline)}">${esc(headline)}</span>`;
  const label = !bench && run.label ? `<span class="cc-label" title="${esc(run.label)}">${esc(run.label)}</span>` : "";
  return `<div class="cc-card cc-card--${esc(run.status)}${child ? " cc-card--child" : ""}${paused ? " cc-card--paused" : ""}" role="listitem" data-run="${esc(run.run_id)}">
    <div class="cc-card-head">
      ${agentChip(agent, run)}
      <span class="cc-kind">${esc(kind)}</span>
      <span class="pill cc-status cc-status--${esc(run.status)}">${esc(run.status)}</span>
      ${controls ? `<div class="cc-card-controls">${controls}</div>` : ""}
    </div>
    <div class="cc-card-body">
      <span class="cc-card-title">${thread}${project ? `<span class="cc-project" title="${esc(project)}">${esc(project)}</span>` : ""}${label}</span>
      <div class="cc-card-meta">${meta}</div>
    </div>
  </div>`;
}

/// Who is working the run, in the run's own vocabulary.
///
/// Benchmark rows speak a different language from brain-bearing chat work: a
/// benchmark run is a matrix of MODELS, and a cell is one model on one task, so
/// BIG/SMALL (a planner tier) is a fact neither has. A multi-target run carries
/// no single agent on purpose — the gateway sends its `targets` list instead,
/// and the chip names that list rather than reporting a resolution failure.
function agentChip(agent, run) {
  if (!agent) {
    const targets = (run?.targets || []).filter(Boolean);
    if (targets.length > 1) {
      return `<span class="cc-agent cc-agent--targets" title="${esc(targets.join(" · "))}"><span class="cc-role">${targets.length} MODELS</span><strong>${esc(targets.join(" · "))}</strong></span>`;
    }
    if (isBenchmarkKind(run?.kind)) {
      return `<span class="cc-agent cc-agent--targets"><span class="cc-role">MODEL</span><small>target not recorded</small></span>`;
    }
    return `<span class="cc-agent cc-agent--unknown"><span class="cc-role">AGENT</span><small>not resolved</small></span>`;
  }
  // `target` is the gateway's word for a benchmark target: a model under test,
  // not a brain tier.
  const role = agent.role === "target" ? "MODEL" : agent.role === "small" ? "SMALL" : "BIG";
  // External harness targets report their configured reasoning pin — the
  // one launch dial that reaches inside the container.
  const reasoning = agent.reasoning_effort ? ` · reasoning ${esc(agent.reasoning_effort)}` : "";
  return `<span class="cc-agent"><span class="cc-role cc-role--${esc(agent.role)}">${role}</span><strong>${esc(agent.profile_id)}</strong><small>${esc(agent.model)} · ${esc(agent.provider)}${reasoning}</small></span>`;
}

function isBenchmarkKind(kind) {
  return kind === "benchmark" || kind === "benchmark_cell";
}

function basename(path) {
  const parts = String(path || "").split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : path;
}
