// Shared run-snapshot polling with the silence lease (originally the swarm
// banner's poll from the wave-channel read surface; now the one poller shape
// both swarm and router run snapshots use).
//
// One in-flight poll per caller (the module-level handle supersedes on
// re-arm). A poll ticks `onTick` every `intervalMs`; it self-clears when
// `isActive` turns false (terminal/navigate) or when `onTick` returns true
// (the caller observed a terminal snapshot), and it RETIRES when `fingerprint`
// shows no observable change for `idleSilenceMs` — the silence lease from
// #749, strictly dominating the old absolute caps (a dead gateway renews
// nothing, so the poll ends on the same clock). A later re-arm starts a fresh
// tick, which is how SSE phase transitions revive a retired poll.

/// The live poll handle. One per module — re-arming for a different
/// (session, run) supersedes the previous poll, matching each caller's
/// single-run lifecycle.
let active = null;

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
  if (
    active
    && active.sessionId === sessionId
    && active.runId === runId
    && active.interval !== null
  ) {
    return;
  }
  if (active?.interval !== null && active?.interval !== undefined) {
    clearInterval(active.interval);
  }
  const poll = { sessionId, runId, interval: null, fingerprint: "", lastChangeAt: Date.now() };
  active = poll;
  poll.interval = setInterval(async () => {
    if (!isActive()) {
      clearInterval(poll.interval);
      poll.interval = null;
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
    if (stop) {
      clearInterval(poll.interval);
      poll.interval = null;
      return;
    }
    const after = fingerprint();
    if (after !== before) {
      poll.lastChangeAt = Date.now();
      poll.fingerprint = after;
    } else if (Date.now() - poll.lastChangeAt > idleSilenceMs) {
      // Silent past the lease: nothing observable changed for the whole
      // window — retire the poll. On the caller's side the SSE stream stays
      // connected and a later event re-arms via the probe below.
      clearInterval(poll.interval);
      poll.interval = null;
    }
  }, intervalMs);
}

/// Whether the CURRENT (session, run) still has a live poll. Callers use this
/// to re-arm a retired poll when fresh activity (e.g. an SSE progress
/// transition) arrives.
export function isRunSnapshotPollArmed(sessionId, runId) {
  return !!(
    active
    && active.sessionId === sessionId
    && active.runId === runId
    && active.interval !== null
  );
}