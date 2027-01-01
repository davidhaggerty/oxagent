// Shared run-snapshot polling with the silence lease (originally the swarm
// banner's poll from the wave-channel read surface; now the one poller shape
// both swarm and router run snapshots use).
//
// Each session has its own silence lease. A replacement run supersedes
// only its predecessor; an in-flight tick cannot retire its replacement.
const polls = new Map();

/// Arm (or keep) one run-snapshot poll. Idempotent for the same
/// (session, run) while its interval is live.
export function armRunSnapshotPoll({
  sessionId,
  runId,
  intervalMs = 3000,
  idleSilenceMs,
  isActive,
  fingerprint,
  onTick,
}) {
  const previous = polls.get(sessionId);
  if (previous?.runId === runId) return;
  if (previous) clearInterval(previous.interval);
  const poll = { runId, lastChangeAt: Date.now() };
  polls.set(sessionId, poll);
  function retire() {
    clearInterval(poll.interval);
    if (polls.get(sessionId) === poll) polls.delete(sessionId);
  }
  poll.interval = setInterval(async () => {
    if (!isActive()) {
      retire();
      return;
    }
    // The fingerprint covers everything the tick refreshes EXCEPT heartbeat
    // fields (e.g. `s.seq`) — time passing is not run activity, and counting
    // it would make the lease never expire.
    const before = fingerprint();
    let stop = false;
    try {
      stop = (await onTick()) === true;
    } catch {
      // Network blip — keep polling. A dead gateway renews nothing, so the
      // silence lease below retires the poll on the same clock.
    }
    if (stop || polls.get(sessionId) !== poll || !isActive()) {
      retire();
      return;
    }
    const after = fingerprint();
    if (after !== before) {
      poll.lastChangeAt = Date.now();
    } else if (Date.now() - poll.lastChangeAt > idleSilenceMs) {
      // Silent past the lease: nothing observable changed for the whole
      // window — retire the poll. On the caller's side the SSE stream stays
      // connected and a later event re-arms via the probe below.
      retire();
    }
  }, intervalMs);
}

/// Whether the CURRENT (session, run) still has a live poll. Callers use this
/// to re-arm a retired poll when fresh activity (e.g. an SSE progress
/// transition) arrives.
export function isRunSnapshotPollArmed(sessionId, runId) {
  return polls.get(sessionId)?.runId === runId;
}
