// The chat's always-alive run status line:
// while ANY run is live on the viewed session, one compact animated row mounts
// at the top of the composer so the app never reads idle in the
// gaps between activities (a finished read with the next model call in
// flight, a drain window between goal windows, a run parked on an
// approval). A CSS keyframe carries the animation, so the line keeps spinning
// through silent stretches that schedule no renders at all.
//
// One module owns the whole concern on purpose:
//   - `activeRunActivity` is the single resolver across every run kind —
//     chat stream, adopted gateway run, swarm, Auto router, goal loop — so
//     goal runs ride the exact same animation as chat runs and no parallel
//     goal/terminal/classic implementation can drift apart. The density
//     system may restyle the strip in CSS ([data-density]); the markup never
//     forks on it.
//
// The strip is the composer's first row (directly under the newest transcript
// content, at the top of the input form), so
// it reads as part of the running conversation instead of chrome bolted on
// beside it — and the message bubbles carry no duplicate spinners. It is
// deliberately NOT
// a live region: it re-renders on every tool start/finish, and aria-live
// would re-announce on each of those paints (the same screen-reader-spam
// concern documented on approvalFloater). The run's narration already lives
// in the transcript.

import {
  state,
  esc,
  truncateText,
  isSwarmActive,
  isRouterActive,
  approvalsForSession,
} from "../state.js";
import { toolVerbAndTarget, todoCounts } from "./tool-row.js";
import { patch } from "./_internal.js";
import { loadingSpinner } from "../lib/icons.js";
import { compactionState } from "../state/context-usage.js";

/// Statuses that mean the client-side stream is actively producing. Kept here
/// so the strip, its fast-path gate, and the chat render all read one
/// definition of "producing".
export function activeStreamStatus(status) {
  return status === "thinking" || status === "reasoning" || status === "streaming" || status === "executing";
}

/// The session's live streaming state, or null — read from the per-session
/// stream map so a background run never paints onto another thread.
function liveStream(sessionId) {
  return (sessionId && state.streams[sessionId]) || null;
}

/// True while the operator's `/compact` is in flight.
///
/// `/compact` is dispatched SERVER-side (it must window + summarize the
/// history before anything else reads it), so it produces no tool rows and no
/// oxloop frames — the strip had nothing to name and fell through to the
/// generic "Working"/"Thinking" label, which read as a frozen app for the
/// several seconds an LLM summary takes. The sent text is the only signal the
/// client has, and it is exact: the command was typed verbatim.
function isCompacting(s) {
  return !!s && typeof s.lastMessage === "string" && /^\/compact\s*$/i.test(s.lastMessage.trim());
}

/// The still-running tool row's display target, resolved through the same
/// verb/target mapping the tool rows use so the strip's "Running <target>"
/// reads exactly like the transcript row it mirrors.
function runningToolTarget(s) {
  const rows = s.events || [];
  for (let i = rows.length - 1; i >= 0; i--) {
    const row = rows[i];
    if (row.kind !== "tool" || row.done) continue;
    let args = {};
    if (row.argumentsJson) {
      try {
        const parsed = JSON.parse(row.argumentsJson);
        if (parsed && typeof parsed === "object") args = parsed;
      } catch {
        // Non-JSON arguments — the raw string is display-only anyway.
      }
    }
    const raw = String(args.command || args.cmd || args.path || args.pattern || args.query || args.input || "");
    return toolVerbAndTarget(String(row.name || "tool"), raw, args).target;
  }
  // A producer that never folded chronological rows still carries the
  // activeTool mirror — summary text beats nothing.
  return String(s.activeTool?.summary || s.activeTool?.name || "");
}

/// The run-watch summary's in-flight tool target — server truth for a run
/// the client attached to blind (BG-1's second leg). Activity envelopes are
/// not persisted, so the SSE replay reconstructs the ledger but cannot name
/// the call in flight; the supervisor's live RunSnapshot (`state.oxloop`)
/// carries the current step's tool calls, and a step with more calls than
/// results has one running now.
function oxloopRunToolTarget(run) {
  if (!run || String(run.status || "") !== "running") return "";
  // PC-4.2's light snapshot (?detail=false) names the in-flight step
  // server-side (`running_step`: the newest step whose calls outnumber its
  // results) instead of shipping the whole steps history — same truth, one
  // step. The full hydration shape keeps `steps`; the backward walk below
  // stays its reader.
  const runningStep = run.running_step;
  if (runningStep !== undefined) {
    return runningStep ? runningStepTarget(runningStep) : "";
  }
  const steps = Array.isArray(run.steps) ? run.steps : [];
  for (let i = steps.length - 1; i >= 0; i--) {
    const step = steps[i];
    const calls = Array.isArray(step?.tool_calls) ? step.tool_calls : [];
    const results = Array.isArray(step?.tool_results) ? step.tool_results : [];
    if (calls.length <= results.length) continue;
    return runningStepTarget(step);
  }
  return "";
}

/// Compose the same display command the transcript summary uses (`command` +
/// the args array), so the strip reads like the row it mirrors.
function runningStepTarget(step) {
  const calls = Array.isArray(step?.tool_calls) ? step.tool_calls : [];
  const results = Array.isArray(step?.tool_results) ? step.tool_results : [];
  if (calls.length <= results.length) return "";
  const call = calls[calls.length - 1];
  let args = {};
  if (call?.arguments) {
    try {
      const parsed = typeof call.arguments === "string" ? JSON.parse(call.arguments) : call.arguments;
      if (parsed && typeof parsed === "object") args = parsed;
    } catch {
      // Non-JSON arguments — the raw string is display-only anyway.
    }
  }
  let command = String(args.command || args.cmd || "");
  if (Array.isArray(args.args) && args.args.length) {
    command = `${command} ${args.args.join(" ")}`.trim();
  }
  const raw = String(command || args.path || args.pattern || args.query || args.input || "");
  return toolVerbAndTarget(String(call?.name || "tool"), raw, args).target;
}

/// Resolve what the run on `sessionId` is doing right now, most specific
/// first. Returns null when nothing is live (the strip then renders "").
/// `todos` (the caller's effectiveTodos) only decorates the goal branch with
/// its done/total count — the same numbers the goal overlay and HUD show.
/// `oxloop.verification.nudge` → "verification nudge",
/// `oxloop.context.exhausted` → "context exhausted" — the strip's held
/// label reads as the gate's name, not its taxonomy.
function humanizeOxloopNudge(name) {
  const nudge = name.endsWith(".nudge");
  const base = name
    .replace(/^oxloop\./, "")
    .replace(/\.nudge$/, "")
    .replace(/[_.]/g, " ");
  return nudge ? `${base} nudge` : base;
}

/// A live turn that has produced NOTHING yet: no folded rows, no reasoning,
/// no tool, no runner status line. This is the pre-first-frame window — the
/// wait the strip exists to explain, because one hardcoded word cannot
/// separate a provider answering in 300 ms, a provider taking 40 s to send its
/// first byte, and a stream that died without an error. Same shape the live
/// bubble's placeholder row requires, so the two surfaces enter and leave the
/// state together.
export function firstFrameWait(s) {
  if (!s) return false;
  return !(s.events || []).length
    && !(s.toolTimeline || []).length
    && !s.activeTool
    && !s.reasoning
    && !String(s.activity || "").trim();
}

/// Below this a fresh turn is honestly still "Thinking": a warm provider
/// answers inside it, and a shorter window would make the label flicker
/// between two words for the same fact.
export const FIRST_FRAME_GRACE_MS = 2_500;

/// Silence before the strip names it. Deliberately equal to the runner's own
/// `StreamWaitingPolicy::production().announce_after` (15 s) so the two clocks
/// agree: while provider heartbeats are arriving the runner's frame supersedes
/// with the stronger claim ("stream alive"), and while NOTHING arrives — a slow
/// connect, a provider that keeps its socket quiet, a stream that died — this
/// client clock is the only voice there is. That second case is precisely the
/// one the runner cannot speak to, an announcement being driven by arriving
/// chunks.
export const QUIET_AFTER_MS = 15_000;

/// Silence past which the strip stops looking busy: the pulse dot replaces the
/// lasso and the ink dims — the same "alive, waiting on something outside us"
/// idiom the approval and hold states use. Deliberately well inside
/// state/run-watch.js's 5-minute stalled banner, so escalation reads as a
/// gradient (waiting → suspicious → stalled) rather than one late alarm.
export const QUIET_SUSPECT_MS = 90_000;

/// The phase a live client stream is in right now — ONE definition, shared by
/// the activity strip and the live bubble's placeholder row so the two can
/// never name one instant differently. A single word would also leave the
/// operator unable to tell provider latency from a model thinking from a
/// frozen app.
///
/// Three client-side facts do that separating, so no server frame is needed to
/// be honest: whether anything has arrived at all (the label), how long since
/// the last frame of any kind (`lastEventAt`, the quiet clock), and whether the
/// runner has named what it is on (`s.activity`).
export function liveTurnPhase(s, now = Date.now()) {
  if (!s) return null;
  let phase;
  switch (s.status) {
    case "executing":
      phase = {
        spinning: true,
        label: "Running",
        target: runningToolTarget(s) || oxloopRunToolTarget(state.oxloop),
      };
      break;
    case "reasoning":
      phase = { spinning: true, label: "Thinking" };
      break;
    case "streaming":
      phase = { spinning: true, label: "Responding" };
      break;
    default: {
      // Between activities: the last tool settled and the next model call is
      // in flight — the window this strip exists for. The runner's own
      // iteration-boundary status line is the best label when it published
      // one, and server truth names a call still running.
      const activity = String(s.activity || "").trim();
      const target = runningToolTarget(s) || oxloopRunToolTarget(state.oxloop);
      if (activity) phase = { spinning: true, label: activity };
      else if (target) phase = { spinning: true, label: "Running", target };
      else if (firstFrameWait(s)) {
        // Nothing has come back yet. "Thinking" for the first moments, then
        // the wait names itself: the model has not started answering, which
        // is a provider-latency fact, not evidence of thought.
        phase = now - (s.lastEventAt ?? s.sentAt ?? now) < FIRST_FRAME_GRACE_MS
          ? { spinning: true, label: "Thinking" }
          : { spinning: true, label: "Waiting on the model" };
      } else {
        phase = { spinning: true, label: "Working" };
      }
    }
  }
  return withQuietDetail(phase, s, now);
}

/// Decorates a model-side phase with the silence it is sitting in. The
/// runner's own `stream_waiting` frame wins whenever it has arrived — it
/// proves the socket is warm, which this clock cannot know — and the client
/// clock speaks for the waits the runner is silent about. Skipped for a phase
/// with a tool running: a long command legitimately emits nothing for minutes
/// and its own row's elapsed counter is the proof of life, so flagging that
/// would cry wolf over healthy work.
function withQuietDetail(phase, s, now) {
  const waiting = s.streamWaiting;
  if (waiting) {
    const seconds = Math.max(0, Math.round((waiting.silentMs || 0) / 1000));
    phase.detail = `model silent ${seconds}s — stream alive`;
    return phase;
  }
  if (s.status === "executing") return phase;
  const since = s.lastEventAt ?? s.sentAt ?? null;
  if (since == null) return phase;
  const quietMs = now - since;
  if (quietMs < QUIET_AFTER_MS) return phase;
  // The stamp, not the millisecond count: the strip renders it as its own
  // per-second ticking span, so the number stays current through stretches
  // that schedule no renders at all.
  phase.quietSince = since;
  if (quietMs >= QUIET_SUSPECT_MS) phase.spinning = false;
  return phase;
}

export function activeRunActivity(sessionId, todos = null) {
  if (!sessionId) return null;
  const s = liveStream(sessionId);
  // Held on the operator: the approval floater owns the decision, the strip
  // keeps the bottom edge honest ("the run is alive, waiting on you") with a
  // pulsing dot instead of a working spinner.
  if (s?.resolvingApproval) {
    return { spinning: true, label: s.resolvingApproval.approved ? "Resuming" : "Continuing" };
  }
  const approvals = approvalsForSession(sessionId);
  if (approvals.length) {
    const a = approvals[approvals.length - 1];
    const detail = `${a.toolName || "tool"}${a.preview ? ` — ${a.preview}` : ""}`;
    return { spinning: false, label: "Waiting for approval", detail };
  }
  // Held by a gate: the loop asked the model to finish one more turn, so
  // the strip says so instead of reading as a working spinner (C2). The
  // reducer clears the label on the next content_delta — it lives exactly
  // while the hold does. Trusted runs never latch one, which is itself
  // honest signaling.
  if (s?.hold) {
    return {
      spinning: false,
      label: `held: ${humanizeOxloopNudge(s.hold.name)}`,
      detail: s.hold.message || null,
    };
  }
  // The client-side stream (own send, adopted gateway run, swarm planning
  // turn, Auto-routed brain) — the richest labels available. The phase itself
  // is `liveTurnPhase`'s single definition, shared with the live bubble's
  // placeholder row so the two can never name the same instant differently.
  if (s && activeStreamStatus(s.status)) {
    // A compaction outranks the run's own phase: it is the operator's own
    // command and it takes seconds, so a thread that looks busy and produces
    // nothing has to be explained by it. Two signals cover the four entry
    // points — the session-scoped store (the board's row, the Context window's
    // button, the thread menu, and the served truth from another client) and
    // the typed `/compact`, whose send IS the command and so never reaches
    // that store.
    if (compactionState(sessionId).in_flight || isCompacting(s)) {
      return { spinning: true, label: "Compacting", animated: true };
    }
    return liveTurnPhase(s);
  }
  // A compaction in flight for this thread, from the one session-scoped store
  // (state/context-usage.js) — so the strip names the work whichever surface
  // fired it: the board's row, the Context window, the thread menu, or a typed
  // `/compact`. Outside the live-stream gate because a board compaction has no
  // stream of its own; the gate above covers the case where one does.
  if (compactionState(sessionId).in_flight) {
    return { spinning: true, label: "Compacting", animated: true };
  }
  if (isSwarmActive(sessionId)) {
    return { spinning: true, label: "Swarm", detail: "Big Brain delegating" };
  }
  if (isRouterActive(sessionId)) {
    return { spinning: true, label: "Auto", detail: "routing" };
  }
  // A gateway run the desktop knows about but hasn't attached to (subscribe
  // failed / latched, or the window between adoption and the first event).
  if (state.oxloop) {
    return { spinning: true, label: "Working" };
  }
  // The goal loop between continuation runs: the objective is live even when
  // no single run is, and the drain will launch the next one — spin through
  // the gap, say what the loop is on. A blocked goal is held, not working.
  const goal = state.goal;
  if (goal && goal.sessionId === sessionId && String(goal.status || "") === "active") {
    // The server's own sentence when it has one: a `pending operator input`
    // block names the queued message, its age, and its failed launches.
    // "waiting on pending operator input" alone reads as the operator owing the
    // loop something — the wrong story when a message is simply not running.
    const blocked = goal.blocked_by
      ? `waiting on ${goal.blocked_detail || String(goal.blocked_by).replace(/_/g, " ")}`
      : "";
    const next = String(goal.next_action || "").trim();
    const counts = Array.isArray(todos) && todos.length ? todoCounts(todos) : null;
    const detail = blocked
      || (next ? truncateText(next, 90) : "")
      || (counts ? `${counts.done}/${todos.length} checklist` : "");
    return {
      spinning: !blocked,
      label: `Goal · window ${Number(goal.iteration ?? 0)}`,
      detail,
    };
  }
  return null;
}

/// The strip's children — shared by the template render and the targeted
/// refresh below so the two can never drift. The trailing elapsed counter
/// stamps its epoch into `data-start` so the 1s ticker (`tickElapsedSpans`)
/// can advance the text without re-resolving the activity or re-rendering.
function runActivityInner(sessionId, activity) {
  const glyph = activity.spinning
    ? loadingSpinner("working")
    : '<span class="run-activity__dot" aria-hidden="true"></span>';
  // Same target treatment as the tool rows' .tc-target: mono pill, full text
  // in the title, ellipsized on the line.
  const target = activity.target
    ? `<code class="tc-target run-activity__target" title="${esc(activity.target)}">${esc(truncateText(activity.target, 120))}</code>`
    : "";
  const detail = activity.detail
    ? `<span class="run-activity__detail" title="${esc(activity.detail)}">${esc(truncateText(activity.detail, 60))}</span>`
    : "";
  const elapsedMs = activityElapsedMs(sessionId, activity);
  // The silence, counted live. `activity.quietSince` is the epoch of the last
  // frame of any kind; the nested span carries it as `data-start` so the 1 Hz
  // ticker keeps the number honest through a stretch that schedules no
  // renders (which is the entire situation it describes). When it is present
  // the generic elapsed counter stands down: the phase's age and the silence
  // are the same fact there, and two numbers saying it reads as noise.
  const quiet = activity.quietSince
    ? `<span class="run-activity__quiet">no output for <span data-start="${activity.quietSince}">${formatElapsedMs(Date.now() - activity.quietSince)}</span></span>`
    : "";
  const elapsed = activity.quietSince
    ? ""
    : `<span class="run-activity__elapsed" data-start="${Date.now() - elapsedMs}">${formatElapsedMs(elapsedMs)}</span>`;
  // The word sweeps left-to-right under its own shimmer while the phase lasts
  // (`run-activity__label--sweep`) — the same loading idiom the thinking
  // preview uses, so a multi-second server-side compaction reads as working
  // rather than frozen. The lasso stays the only spinner.
  const label = `<span class="run-activity__label${activity.animated ? " run-activity__label--sweep" : ""}">${esc(activity.label)}</span>`;
  return `${glyph}${label}${target}${detail}${quiet}${elapsed}`;
}

/// The strip itself — "" when nothing is live. One markup shape for every run
/// kind and both densities; the chat template mounts it as the composer's
/// first row.
export function runActivityStrip(sessionId, todos = null) {
  const activity = activeRunActivity(sessionId, todos);
  if (!activity) {
    forgetActivityEpoch(sessionId);
    return "";
  }
  return `<div class="run-activity${activity.spinning ? "" : " run-activity--held"}">${runActivityInner(sessionId, activity)}</div>`;
}

/// Targeted label refresh, called from the streaming delta fast path: text
/// and reasoning deltas paint at TRANSCRIPT scope by design (the composer is
/// never re-diffed per token — that was the composer "twerk"), so a phase
/// flip mid-stream (thinking → responding) would otherwise sit stale in the
/// label until the next chat-scoped event. This re-diffs the one strip
/// element in place — patch() is children-only, and the spinner's markup is
/// byte-stable across phases (only the sibling elapsed text/attr move), so
/// morphdom keeps the node and the CSS animation runs on uninterrupted.
/// Mount and unmount stay with the chat template's own renders.
export function refreshRunActivityStrip(sessionId, todos = null) {
  const el = document.querySelector(".run-activity");
  if (!el) return;
  const activity = activeRunActivity(sessionId, todos);
  if (!activity) {
    forgetActivityEpoch(sessionId);
    return;
  }
  el.classList.toggle("run-activity--held", !activity.spinning);
  patch(el, runActivityInner(sessionId, activity));
}

// ── Elapsed counter ─────────────────────────────────────────────────────
//
// The strip's proof of life: a per-second counter next to the phase label
// ("Running scripts/xc · 43s"). Elapsed is
// keyed to the activity's identity (label + target/detail): a new tool or
// phase restarts the count, the same activity keeps counting across renders.
// The epoch prefers a TRUE start timestamp from the streaming state — the
// running tool row's `startedAt`, the reasoning phase's stats — so the count
// is honest even when the strip's first paint lands seconds into a long
// command; the first-seen fallback covers phases that carry no timestamp
// (goal gaps, adopted runs).

const activityEpochs = new Map();

function streamPhaseStartMs(stream) {
  if (!stream) return null;
  if (stream.status === "executing") {
    const rows = stream.events || [];
    for (let i = rows.length - 1; i >= 0; i--) {
      const row = rows[i];
      if (row.kind === "tool" && !row.done && row.startedAt) return row.startedAt;
    }
    return stream.activeTool?.startedAt ?? null;
  }
  if (stream.status === "reasoning") return stream.reasoningStats?.startedAt ?? null;
  return null;
}

/// Elapsed milliseconds for the session's current activity. Pure w.r.t. the
/// passed activity + `now` except for the per-session epoch memo, which is
/// the point: repeated calls with the same activity return a growing count.
export function activityElapsedMs(sessionId, activity, now = Date.now()) {
  const key = `${activity.label}|${activity.target || activity.detail || ""}`;
  const trueStart = streamPhaseStartMs(liveStream(sessionId));
  let entry = activityEpochs.get(sessionId);
  if (!entry || entry.key !== key) {
    entry = { key, startedAt: trueStart ?? now };
    activityEpochs.set(sessionId, entry);
  } else if (trueStart && trueStart < entry.startedAt) {
    // A true phase start arrived that predates our first-seen guess — adopt
    // it so the counter never over-reports a phase it joined late.
    entry.startedAt = trueStart;
  }
  return Math.max(0, now - entry.startedAt);
}

/// Drop the session's epoch when nothing is live, so a later run with the
/// same activity identity starts its count fresh instead of resuming a stale
/// one across runs.
export function forgetActivityEpoch(sessionId) {
  activityEpochs.delete(sessionId);
}

/// `43s` / `1m 05s` / `1h 04m` — compact, tabular, monotonic-friendly.
export function formatElapsedMs(ms) {
  const total = Math.max(0, Math.floor(ms / 1000));
  if (total < 60) return `${total}s`;
  const minutes = Math.floor(total / 60);
  if (minutes < 60) return `${minutes}m ${String(total % 60).padStart(2, "0")}s`;
  return `${Math.floor(minutes / 60)}h ${String(minutes % 60).padStart(2, "0")}m`;
}

/// Advance every mounted elapsed counter to `now`. Reads the epoch each span
/// stamped into `data-start` and rewrites ONLY the text node — no activity
/// resolution, no state reads, no render — so a long silent command (the
/// exact case the counter exists for) proves liveness at 1 Hz without waking
/// the render pipeline. Exported for tests; the interval itself is armed once
/// at boot by `ensureRunActivityTicker`.
export function tickElapsedSpans(now = Date.now()) {
  for (const span of document.querySelectorAll(".run-activity [data-start]")) {
    span.textContent = formatElapsedMs(now - Number(span.dataset.start));
  }
}

let elapsedTicker = null;

/// Arm the global 1 Hz elapsed ticker (idempotent, one interval for the app's
/// lifetime; a no-op query when no strip is mounted).
export function ensureRunActivityTicker() {
  if (elapsedTicker) return;
  elapsedTicker = setInterval(tickElapsedSpans, 1000);
}
