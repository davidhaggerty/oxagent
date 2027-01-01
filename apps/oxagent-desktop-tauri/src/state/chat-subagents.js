// Chat-run subagents (Grug Agents): the per-session mirror of delegation
// child activity arriving on the CHAT send stream. A chat run's children are
// wired with the parent run's activity sink, so every child envelope — the
// full AgentActivityEvent with its SwarmChildRef — rides the same SSE the
// live bubble consumes. This module folds those envelopes into a
// swarm-state-shaped mirror (`waves → children`) so the child-card renderer
// is shared verbatim, and the operator sees each subagent as a card OUTSIDE
// the swarm banner (the banner stays a swarm-launch surface; chat delegation
// gets its own strip + float window).
//
// Deliberately its own module (not state/swarm.js): swarm.js already imports
// streaming.js, and the fold hooks into the chat reducer — a third module
// keeps the dependency chain one-way.

import { state } from "./core.js";
import { requestRender } from "./render-scheduling.js";

/// The session's chat-subagents mirror, or null when this chat run has (yet)
/// delegated to no subagent. Shaped like the swarm state's live view:
/// { sessionId, status, waves, seq, startedAt }.
export function chatSubagentsFor(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return null;
  return state.chatSubagents?.[id] || null;
}

function ensureChatSubagentsState(sessionId) {
  const existing = state.chatSubagents?.[sessionId];
  if (existing) return existing;
  const fresh = {
    sessionId,
    cardSource: "chat",
    status: "launching",
    // Same shape freshSwarmState uses for the wave grid: waveIndex → { waveIndex, size, children }.
    waves: {},
    board: [],
    expanded: {},
    startedAt: Date.now(),
    // The operator hid the transcript strip. The mirror itself survives: the
    // delegation window stays reachable for the life of the thread, and a NEW
    // child (a fresh delegation) brings the strip back — hiding a strip is not
    // a request to forget the roster.
    stripDismissed: false,
    // Monotonic per-process instance id: the run-view's tab choice keys on
    // this (a wall-clock stamp can collide for back-to-back delegations in
    // the same millisecond, which would carry a sticky Transcript choice
    // into a fresh run).
    epoch: nextMirrorEpoch(),
    seq: 0,
  };
  state.chatSubagents = { ...(state.chatSubagents || {}), [sessionId]: fresh };
  return fresh;
}

let mirrorEpochCounter = 0;
function nextMirrorEpoch() {
  mirrorEpochCounter += 1;
  return mirrorEpochCounter;
}

/// Dismiss the strip (and empty the window) for a session. The children's
/// transcripts and receipts remain on their own sessions — this clears only
/// the local mirror.
export function clearChatSubagents(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id || !state.chatSubagents?.[id]) return;
  const next = { ...(state.chatSubagents || {}) };
  delete next[id];
  state.chatSubagents = next;
  requestRender();
}

/// Hide the transcript strip for a session WITHOUT dropping the mirror: the
/// delegation window keeps rendering the roster, and the children's own
/// transcripts stay on their sessions. A new child re-shows the strip.
export function dismissChatSubagentsStrip(sessionId) {
  const id = sessionId || state.selectedSessionId;
  const mirror = id ? state.chatSubagents?.[id] : null;
  if (!mirror) return;
  mirror.stripDismissed = true;
  requestRender();
}

export const CHILD_PHASE_LABELS = {
  completed: "Done", failed: "Failed", cancelled: "Stopped",
  max_iterations: "Out of turns", interrupted: "Interrupted", unknown: "No status",
};

export function childPhaseIsLive(phase) {
  return phase === "started" || phase === "running" || phase === "queued";
}

function phaseFromStatus(status) {
  switch (String(status || "").trim().toLowerCase()) {
    case "complete": case "completed": case "succeeded": return "completed";
    case "max_iterations": case "out_of_turns": return "max_iterations";
    case "interrupted": return "interrupted";
    case "cancelled": case "stopped": return "cancelled";
    case "failed": case "error": case "llm_error": case "timed_out": return "failed";
    default: return "unknown";
  }
}

/// Phases a persisted record alone can prove: the child's run ended. Every
/// other value (`unknown`, or a live phase a row still reads) is not evidence
/// that a spinning card stopped.
const SETTLED_PHASES = new Set(["completed", "failed", "cancelled", "max_iterations", "interrupted"]);

/// Merge persisted worker records by child session, not by seat number: seat
/// counters restart on each turn and Consults are a separate surface.
export function hydrateChatSubagents(sessionId, children) {
  const id = sessionId || state.selectedSessionId;
  if (!id || !Array.isArray(children)) return false;
  const workers = children.filter((row) => row?.session_id && row.channel === "swarm-task");
  const existing = chatSubagentsFor(id);
  if (!workers.length && !existing) return false;
  const mirror = existing || ensureChatSubagentsState(id);
  const known = new Map(Object.values(mirror.waves).flatMap((wave) =>
    wave.children.map((child) => [child.childSessionId, child])));
  const returned = new Set(workers.map((row) => row.session_id));
  let changed = false;
  for (const [key, wave] of Object.entries(mirror.waves)) {
    const retained = wave.children.filter((child) => !child.recorded || returned.has(child.childSessionId));
    if (retained.length !== wave.children.length) {
      changed = true;
      if (retained.length) wave.children = retained;
      else delete mirror.waves[key];
    }
  }
  for (const row of workers) {
    const old = known.get(row.session_id);
    const child = old || ensureChatChild(mirror, { wave_index: 1, profile_id: row.specialist }, row.session_id);
    if (!old) child.recorded = true;
    const title = row.title || "";
    const task = row.task_preview || title;
    const persisted = phaseFromStatus(row.status);
    // A record-created card takes the persisted status outright. A LIVE card
    // takes it only when the record proves the child finished: the chat stream
    // that carries a child's `run_completed` envelope closes with its parent
    // turn, while the child keeps working (child lifetime belongs to the wave)
    // — so a child that finishes after the turn ended has no live witness, and
    // this record is the only thing that can stop its card spinning and put
    // the wave counter right.
    const phase = child.recorded
      ? persisted
      : SETTLED_PHASES.has(persisted) && childPhaseIsLive(child.phase)
        ? persisted
        : child.phase;
    const specialist = row.specialist || child.specialist;
    if (!old || child.taskPreview !== task || child.phase !== phase || child.specialist !== specialist) {
      const settled = !childPhaseIsLive(phase);
      Object.assign(child, { taskPreview: task, phase, specialist });
      if (settled) {
        child.activeTool = null;
        child.pendingApproval = null;
      }
      changed = true;
    }
  }
  if (changed) {
    mirror.seq += 1;
    requestRender();
  }
  return changed;
}

function ensureChatChild(s, swarmRef, childSessionId) {
  const waveIndex = Number(swarmRef.wave_index);
  if (!Number.isInteger(waveIndex) || waveIndex < 1 || !childSessionId) return null;
  for (const wave of Object.values(s.waves)) {
    const existing = wave.children.find((child) => child.childSessionId === childSessionId);
    if (existing) return existing;
  }
  const key = String(waveIndex);
  const wave = s.waves[key] ||= { waveIndex, size: 0, children: [] };
  const child = {
    childIndex: (s.nextCardIndex || 0) + 1,
    specialist: swarmRef.profile_id || "Worker",
    taskPreview: "",
    phase: "started",
    childSessionId,
    runId: null,
  };
  s.nextCardIndex = child.childIndex;
  wave.children.push(child);
  return child;
}

// One beat for the whole visible wave, not one timer per child or per token.
// The reducer stays synchronous; only the card projection waits. Tool changes
// subsume previews and must survive a later text delta in the same beat.
// 32 ms — the same 30fps floor the transcript and swarm paints ride, so a
// Grug worker's thinking/writing preview advances at the app's frame floor.
const WORKER_CARD_BATCH_MS = 32;
const pendingCards = new WeakMap();
let paintCards = null;

export function setWorkerCardRenderCallback(callback) {
  paintCards = callback;
}

function scheduleWorkerCard(mirror, child, tools) {
  if (!paintCards) return;
  let dirty = pendingCards.get(mirror);
  if (!dirty) {
    dirty = new Map();
    pendingCards.set(mirror, dirty);
    setTimeout(() => {
      pendingCards.delete(mirror);
      if (chatSubagentsFor(state.selectedSessionId) === mirror) paintCards?.(dirty);
    }, WORKER_CARD_BATCH_MS);
  }
  const id = child.childSessionId;
  dirty.set(id, { child, tools: tools || dirty.get(id)?.tools });
}

/// Fold one swarm-ref activity envelope from the chat stream into the
/// session's mirror. The chat-stream sibling of swarm.js's ingestActivity:
/// same tool-timeline/approval folding, plus run_started/run_completed
/// mapping to the card phase (the swarm SSE carries phase transitions as
/// `swarm.progress` frames, which a chat stream never delivers — the
/// activity's run lifecycle IS the phase signal here). Envelopes WITHOUT a
/// swarm ref (the parent's own turn) never reach this — they keep feeding
/// the live bubble.
export function applyChatSubagentEnvelope(sessionId, payload) {
  const swarmRef = payload?.swarm;
  const activity = payload?.activity;
  if (!swarmRef || !activity) return;
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  const previous = chatSubagentsFor(id);
  const wasLive = previous && Object.values(previous.waves).some((wave) =>
    wave.children.some((child) => childPhaseIsLive(child.phase)));
  const s = ensureChatSubagentsState(id);
  const beforeIndex = s.nextCardIndex;
  const child = ensureChatChild(s, swarmRef, payload.session_id);
  if (!child) return;
  const newCard = s.nextCardIndex !== beforeIndex || child.recorded;
  const runId = typeof payload.run_id === "string" && payload.run_id ? payload.run_id : null;
  if (runId && child.runId !== runId) {
    if (child.retiredRuns?.has(runId) || (child.runId && activity.type !== "run_started")) return;
    if (child.runId) (child.retiredRuns ||= new Set()).add(child.runId);
    Object.assign(child, {
      runId, lastSequence: null, phase: "started", activeTool: null,
      toolTimeline: [], pendingApproval: null, thinkingTail: undefined,
      textTail: undefined, livePhase: undefined, statusNote: undefined,
    });
  }
  if (runId && Number.isInteger(payload.sequence)) {
    if (child.lastSequence != null && payload.sequence <= child.lastSequence) return;
    child.lastSequence = payload.sequence;
  }
  if (s.nextCardIndex !== beforeIndex || (child.recorded && activity.type === "run_started")) {
    s.stripDismissed = false;
  }
  if (child.recorded && activity.type !== "run_completed") child.phase = "started";
  if (!wasLive && activity.type !== "run_completed") s.epoch = nextMirrorEpoch();
  child.recorded = false;
  s.status = "running";
  if (!child.toolTimeline) child.toolTimeline = [];
  if (!child.pendingApproval) child.pendingApproval = null;

  switch (activity.type) {
    case "run_started":
      child.phase = "started";
      break;
    case "tool_started":
      child.activeTool = {
        toolCallId: activity.tool_call_id,
        name: activity.tool_name,
        summary: activity.summary,
        argumentsJson: activity.arguments_json || null,
      };
      break;
    case "tool_completed": {
      const started = child.activeTool && child.activeTool.toolCallId === activity.tool_call_id
        ? child.activeTool
        : null;
      child.toolTimeline = [...child.toolTimeline, {
        toolCallId: activity.tool_call_id,
        name: activity.tool_name,
        summary: activity.summary,
        success: activity.success,
        durationMs: activity.duration_ms,
        argumentsJson: activity.arguments_json || started?.argumentsJson || null,
        error: activity.error || null,
        outputPreview: activity.output_preview || null,
      }];
      if (started) child.activeTool = null;
      break;
    }
    case "approval_requested":
      child.pendingApproval = {
        approvalId: activity.approval_id,
        toolCallId: activity.tool_call_id,
        toolName: activity.tool_name,
        preview: activity.preview,
        argumentsJson: activity.arguments_json || null,
        childSessionId: child.childSessionId || null,
      };
      break;
    case "approval_resolved":
      child.pendingApproval = null;
      break;
    case "run_completed":
      child.phase = phaseFromStatus(activity.status);
      child.activeTool = null;
      child.pendingApproval = null;
      break;
    case "reasoning_delta":
    case "content_delta": {
      // Live "what is it doing now": fold the tail of the child's
      // thinking/writing into the card. The transcript owns the full text —
      // without this line a child that reasons for minutes between tool
      // calls renders as a dead card with a spinner (children produce very
      // few content rows; tools were the only visible signal).
      const incremental = Boolean(activity.accumulated_truncated || activity.delta_only);
      const field = activity.type === "reasoning_delta" ? "thinkingTail" : "textTail";
      if (incremental ? activity.delta : activity.accumulated) {
        const chunk = incremental ? activity.delta : activity.accumulated;
        child[field] = incremental
          ? `${child[field] || ""}${chunk}`.slice(-240)
          : String(chunk).slice(-240);
      }
      child.livePhase = activity.type === "reasoning_delta" ? "thinking" : "writing";
      break;
    }
    case "status":
      // The child loop's status notices (guard warnings, phase labels) —
      // keep the newest for the card's now-line.
      if (activity.message) child.statusNote = String(activity.message).slice(-160);
      break;
    default:
      break;
  }
  s.seq += 1;
  if (id !== state.selectedSessionId) return;
  const type = activity.type;
  if (newCard || type === "run_started" || type === "run_completed"
    || type === "approval_requested" || type === "approval_resolved") {
    // The tab layout, roster or available decisions changed, not just text.
    requestRender();
  } else if (type === "tool_started" || type === "tool_completed") {
    scheduleWorkerCard(s, child, true);
  } else if (type === "reasoning_delta" || type === "content_delta" || type === "status") {
    scheduleWorkerCard(s, child, false);
  }
}
