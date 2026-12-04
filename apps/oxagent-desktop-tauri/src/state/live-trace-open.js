// Which live-bubble reasoning traces the operator has expanded. The bubble
// renders a collapsed trace WITHOUT its parsed body (the body is the expensive
// part of a long thought stream and is invisible while collapsed), so
// expansion has to be observable outside the DOM: actions.js's expand handler
// records the trace key here, render/chat gates the body on it, and
// streaming's reparse cadence skips work while the trace is closed. A leaf
// module — imported by state/streaming.js and render/chat.js, imports nothing.

const openTraces = new Set();

export function markLiveTraceOpen(key) {
  if (key) openTraces.add(key);
}

export function isLiveTraceOpen(key) {
  return key ? openTraces.has(key) : false;
}

/// Clear one session's expansion records — called from freshStreamingState so
/// a new run's index-based trace keys (`reasoning:live:<session>:<index>`)
/// can never inherit the previous run's expansions. Scoped to the session:
/// with parallel streams, starting a run on thread B must never collapse the
/// traces the operator expanded on thread A.
export function resetLiveTraceOpen(sessionId) {
  if (!sessionId) {
    openTraces.clear();
    return;
  }
  const prefix = `reasoning:live:${sessionId}:`;
  const bareKey = `reasoning:live:${sessionId}`;
  for (const key of openTraces) {
    if (key.startsWith(prefix) || key === bareKey) openTraces.delete(key);
  }
}

/* ─── Live→persisted handoff carry ───
//
// At finalize the live bubble is replaced by the persisted message rows,
// whose trace keys differ (`reasoning:live:<session>:<index>` →
// `reasoning:msg:<id>`), so the intent book has no entry for the new key and
// the template's closed default snaps a thought the operator was reading
// shut at exactly the moment the run ends. armReasoningCarry records the
// user-opened live traces' texts at finalize time; the persisted renderer
// consumes the matching carry — message index at/after the finalize
// snapshot, text contained either way, since the runner may persist several
// phases joined into one message's reasoning_content — and renders that row
// template-open once. Consumption is one-shot per arm and entries age out,
// so a carry can never open a row minutes later or on a message the
// operator hadn't already opened on the live side. */

const CARRY_TTL_MS = 60_000;
const CARRY_MAX_TEXTS = 8;

const pendingCarries = new Map(); // session id -> { texts, fromIndex, at }

function normalizeTraceText(text) {
  return String(text ?? "").replace(/\s+/g, " ").trim();
}

export function armReasoningCarry(sessionId, texts, fromIndex) {
  if (!sessionId || !Array.isArray(texts)) return;
  const normalized = texts.map(normalizeTraceText).filter(Boolean).slice(0, CARRY_MAX_TEXTS);
  if (!normalized.length) return;
  pendingCarries.set(sessionId, {
    texts: normalized,
    fromIndex: Number.isInteger(fromIndex) ? fromIndex : 0,
    at: Date.now(),
  });
}

export function takeReasoningCarry(sessionId, reasoningText, messageIndex) {
  const carry = pendingCarries.get(sessionId);
  if (!carry) return false;
  if (Date.now() - carry.at > CARRY_TTL_MS) {
    pendingCarries.delete(sessionId);
    return false;
  }
  // Rows below the finalize snapshot predate the run — an old message whose
  // text happens to look alike must never inherit the carry.
  if (!Number.isInteger(messageIndex) || messageIndex < carry.fromIndex) return false;
  const text = normalizeTraceText(reasoningText);
  if (!text) return false;
  // Drain every armed head this message's reasoning contains: one render
  // must carry all the expanded phases a single persisted message absorbed.
  let matched = false;
  while (
    carry.texts.length &&
    (text.includes(carry.texts[0]) || carry.texts[0].includes(text))
  ) {
    carry.texts.shift();
    matched = true;
  }
  if (!carry.texts.length) pendingCarries.delete(sessionId);
  return matched;
}
