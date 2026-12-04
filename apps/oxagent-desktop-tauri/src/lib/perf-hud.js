// UI performance diagnostics: the always-collecting meters behind the
// operator-facing perf HUD (Alt+Shift+D). Answers "what is the UI actually
// spending time on" without a profiler attached: per-pane paint costs
// (safePaint wraps every render rung), the streaming bubble's last-row fast
// path, main-thread long tasks (PerformanceObserver), the live transcript's
// DOM node count, and the SSE event/IPC-fold accounting (the Rust shell's
// delta coalescing reports how many frames each merged event folded).
//
// The meters are write-only from the render paths (note* pushes) and read
// only by the HUD's 1s refresh — metric updates never schedule renders, so
// instrumentation itself can't amplify the work it measures. DOM node
// sampling walks the transcript tree and is therefore gated on the HUD being
// visible; everything else is O(1) per event.

const PAINT_RING = 240; // per-scope sample cap (~24s of transcript paints at 10Hz)
const WINDOW_MS = 60_000;

const metrics = {
  paints: new Map(), // scope -> newest-last [{ t, ms }]
  longtasks: [], // newest-last [{ t, ms }]
  events: { delivered: 0, folded: 0, firstAt: 0, lastAt: 0 },
  nodes: -1,
  fds: null,
};

/// Record one measured paint (a safePaint pane, the bubble fast path, …).
/// Unknown scopes are dropped so a typo'd label can't grow the map unbounded.
export function notePaint(scope, ms) {
  if (typeof scope !== "string" || !scope || !Number.isFinite(ms)) return;
  let ring = metrics.paints.get(scope);
  if (!ring) {
    ring = [];
    metrics.paints.set(scope, ring);
  }
  ring.push({ t: Date.now(), ms });
  if (ring.length > PAINT_RING) ring.splice(0, ring.length - PAINT_RING);
}

/// Record one activity payload crossing the reducer, plus how many frames
/// the Rust shell folded into it (`delta_coalesced`).
export function noteStreamActivity(folded = 0) {
  const now = Date.now();
  const e = metrics.events;
  if (!e.firstAt) e.firstAt = now;
  e.lastAt = now;
  e.delivered += 1;
  e.folded += Number.isFinite(folded) ? Math.max(0, folded) : 0;
}

/// Latest transcript node count (sampled by the HUD refresh while visible).
export function noteTranscriptNodes(count) {
  if (Number.isFinite(count) && count >= 0) metrics.nodes = count;
}

/// Latest shell fd reading (`{ open, soft, hard }` from the `fd_pressure`
/// command, or null). The shell samples the same reading to fd-telemetry.log
/// every 60s; this is the on-demand view for the HUD.
export function noteFdPressure(reading) {
  metrics.fds = reading && Number.isFinite(reading.open) ? reading : null;
}

/// rlim readings at/above 2^63 are the u64 RLIM_INFINITY (possibly nudged by
/// JSON round-trip loss) — a finite descriptor budget never reaches it.
const FD_LIMIT_UNBOUNDED = 2 ** 63;

function formatFds(reading) {
  if (!reading) return "fds —";
  const limit = (value) => (value >= FD_LIMIT_UNBOUNDED ? "unlimited" : String(value));
  return `fds ${reading.open} open · soft ${limit(reading.soft)} · hard ${limit(reading.hard)}`;
}

function windowSamples(ring, now) {
  return ring.filter((s) => now - s.t <= WINDOW_MS);
}

function percentile(sorted, p) {
  if (sorted.length === 0) return 0;
  const at = Math.min(sorted.length - 1, Math.ceil((p / 100) * sorted.length) - 1);
  return sorted[at].ms;
}

/// { count, p50, p95, max } for one paint scope over the report window.
export function summarizePaints(scope, now = Date.now()) {
  const samples = windowSamples(metrics.paints.get(scope) || [], now);
  if (samples.length === 0) return null;
  const sorted = [...samples].sort((a, b) => a.ms - b.ms);
  return {
    count: samples.length,
    p50: percentile(sorted, 50),
    p95: percentile(sorted, 95),
    max: sorted[sorted.length - 1].ms,
  };
}

/// { count, totalMs, maxMs } for main-thread long tasks over the window.
export function summarizeLongtasks(now = Date.now()) {
  const samples = windowSamples(metrics.longtasks, now);
  if (samples.length === 0) return null;
  let total = 0;
  let max = 0;
  for (const s of samples) {
    total += s.ms;
    if (s.ms > max) max = s.ms;
  }
  return { count: samples.length, totalMs: total, maxMs: max };
}

const round = (ms) => (ms >= 10 ? Math.round(ms) : Math.round(ms * 10) / 10);

/// The HUD's report text. Pure over the current metrics so tests can pin it.
export function perfHudReport(now = Date.now()) {
  const lines = ["UI perf · last 60s"];
  for (const scope of [...metrics.paints.keys()].sort()) {
    const s = summarizePaints(scope, now);
    if (!s) continue;
    lines.push(`paints  ${scope} ${s.count}× (p50 ${round(s.p50)}ms · p95 ${round(s.p95)}ms · max ${round(s.max)}ms)`);
  }
  const lt = summarizeLongtasks(now);
  lines.push(lt
    ? `longtasks ${lt.count} · ${Math.round(lt.totalMs)}ms total (max ${Math.round(lt.maxMs)}ms)`
    : "longtasks 0");
  lines.push(metrics.nodes >= 0 ? `#transcript nodes ${metrics.nodes.toLocaleString()}` : "#transcript nodes —");
  const e = metrics.events;
  if (e.delivered > 0) {
    const span = Math.max(1, (e.lastAt - e.firstAt) / 1000);
    const foldedPct = e.folded + e.delivered > 0
      ? Math.round((e.folded / (e.folded + e.delivered)) * 100)
      : 0;
    lines.push(`stream ${e.delivered} events · ${foldedPct}% IPC-folded · ${(e.delivered / span).toFixed(1)} ev/s`);
  } else {
    lines.push("stream — no events yet");
  }
  lines.push(formatFds(metrics.fds));
  return lines.join("\n");
}

/* ─── HUD surface ─── */

let hudEl = null;
let refreshTimer = null;
let keyHandler = null;

function ensureHud() {
  if (hudEl?.isConnected) return hudEl;
  hudEl = document.createElement("div");
  hudEl.id = "perfHud";
  hudEl.className = "perf-hud";
  hudEl.hidden = true;
  const pre = document.createElement("pre");
  hudEl.appendChild(pre);
  document.body.appendChild(hudEl);
  return hudEl;
}

function refreshHud() {
  if (!hudEl || hudEl.hidden) return;
  // The node walk is the one non-O(1) meter: only pay it while watching.
  const transcript = document.querySelector("#transcript");
  if (transcript) noteTranscriptNodes(transcript.querySelectorAll("*").length);
  hudEl.querySelector("pre").textContent = perfHudReport();
}

export function perfHudVisible() {
  return Boolean(hudEl && !hudEl.hidden);
}

export function togglePerfHud() {
  const hud = ensureHud();
  hud.hidden = !hud.hidden;
  if (!hud.hidden) refreshHud();
  return !hud.hidden;
}

/// Install the long-task observer and the HUD refresh tick. Idempotent;
/// safe in environments without PerformanceObserver (tests, old webviews).
export function initPerfHud() {
  if (refreshTimer) return;
  if (typeof PerformanceObserver === "function") {
    try {
      const observer = new PerformanceObserver((list) => {
        for (const entry of list.getEntries()) {
          metrics.longtasks.push({ t: Date.now(), ms: entry.duration });
          if (metrics.longtasks.length > PAINT_RING) metrics.longtasks.shift();
        }
      });
      observer.observe({ entryTypes: ["longtask"] });
    } catch {
      // No longtask support (or observer blocked) — the rest of the HUD works.
    }
  }
  keyHandler = (event) => {
    if (event.altKey && event.shiftKey && !event.metaKey && !event.ctrlKey
      && event.key.toLowerCase() === "d" && !event.repeat) {
      event.preventDefault();
      togglePerfHud();
    }
  };
  document.addEventListener("keydown", keyHandler);
  refreshTimer = setInterval(refreshHud, 1000);
}

export function resetPerfMetricsForTest() {
  metrics.paints.clear();
  metrics.longtasks.length = 0;
  metrics.events = { delivered: 0, folded: 0, firstAt: 0, lastAt: 0 };
  metrics.nodes = -1;
  metrics.fds = null;
  if (refreshTimer) {
    clearInterval(refreshTimer);
    refreshTimer = null;
  }
  if (keyHandler) {
    document.removeEventListener("keydown", keyHandler);
    keyHandler = null;
  }
  hudEl?.remove();
  hudEl = null;
}
