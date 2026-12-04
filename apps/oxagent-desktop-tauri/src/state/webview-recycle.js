//! Webview memory guardian — bounds the renderer's IOSurface-pool growth.
//!
//! WHY: sustained streaming repaints (per-delta autoscroll re-tiles the
//! transcript) feed macOS WebKit's per-process IOSurface recycle pool, which
//! retains up to 512 surfaces (~2-3.5 GB of footprint for chat-sized tiles)
//! and never drains without system memory pressure. A page reload does NOT
//! drain it — same-origin navigation reuses the same WebProcess. The only
//! reliable drain is replacing the WebContent process: the shell's
//! `recycle_web_content_process` kills and resets it, WebKit relaunches a
//! fresh one, and the page reloads through the ordinary boot path.
//!
//! POLICY: two signals arm a pending recycle, and either can fire it. Streaming
//! wall-clock time is the churn proxy (deltas, tool rows, and the run banner
//! all repaint while a run is live). The renderer's own footprint is the direct
//! signal: the shell reports the largest WebContent process spawned since this
//! boot, and 2026-09-23 showed why the direct signal matters — with the app
//! visible for hours in a single session (so never hidden, never switching
//! threads), churn arming alone waited through 4 GB of growth. The footprint
//! hard cap fires even while the window is visible, because at that size the
//! one-shot visible reload is cheaper than the memory pressure the composer
//! pays every frame. A pending recycle otherwise fires at the next moment the
//! reload is invisible or cheap — the app going hidden (preferred), or a
//! thread switch after PENDING_MAX_AGE_MS. A non-empty composer draft anywhere
//! vetoes the fire so a typed-but-unsent message can never be lost, and a live
//! stream vetoes it so a recycle can never tear down a run's own bubble.
//! Plain-browser builds (no Tauri internals) never arm; a platform that
//! cannot recycle disarms for the session instead of retrying; a platform
//! that cannot measure footprint simply never crosses the footprint thresholds
//! and the churn policy carries on alone.

import { invoke } from "@tauri-apps/api/core";
import { isLiveStreamStatus, state } from "./core.js";

// Cumulative streaming seconds between recycles. A 25-fps stream re-tiles the
// transcript continuously; the pool hits its 512-surface cap within ~10
// minutes of that churn, so this threshold fires before the footprint climbs
// into gigabytes.
const RECYCLE_AFTER_STREAM_SECONDS = 600;
// The renderer footprint that arms a pending recycle (1.5 GiB): past this,
// growth is the IOSurface pool filling, and the next hidden/cheap moment
// should take the drain.
export const FOOTPRINT_ARM_BYTES = 1.5 * 1024 ** 3;
// The footprint that fires the recycle even with the window visible
// (2.5 GiB). The 2026-09-23 curve (7 MB → 4.3 GB in 2.5 hours, ~700 MB in
// ten minutes of active streaming) sat well past this when the operator
// finally noticed; at this size the memory pressure taxes every repaint, so
// waiting for a hidden moment costs more than the visible reload.
export const FOOTPRINT_HARD_FIRE_BYTES = 2.5 * 1024 ** 3;
// How often the renderer asks the shell for its WebContent footprint. The
// footprint moves on the order of tens of MB per minute while streaming; a
// minute of granularity is far inside any threshold's decision margin.
const FOOTPRINT_POLL_MS = 60_000;
// A thread switch reloads the whole view anyway — acceptable recycle moment
// once the armed request has sat this long without a hidden window to fire in.
const PENDING_MAX_AGE_MS = 30 * 60 * 1000;
const ARMED_KEY = "oxagent.webviewRecycleArmedAt";

const tauriAvailable = () => typeof window !== "undefined" && !!window.__TAURI_INTERNALS__;

// Test seam: tests pin this to a controllable clock so churn thresholds and
// the pending-age floor are exercisable without real waits.
let now = () => Date.now();

let liveStreamCount = 0;
// Timestamp of the moment the FIRST live stream started — the churn window
// spans first-start to last-end across overlapping parallel streams.
let streamStartedAt = null;
let churnSeconds = 0;
let unsupported = false;
let footprintPollTimer = null;

function readArmedAt() {
  const raw = Number(localStorage.getItem(ARMED_KEY));
  return Number.isFinite(raw) && raw > 0 ? raw : null;
}

function armPending() {
  localStorage.setItem(ARMED_KEY, String(now()));
}

function disarmPending() {
  localStorage.removeItem(ARMED_KEY);
}

/// Called whenever a streaming state object is created (send, re-attach,
/// queued follow-up — on any thread; streams run in parallel). Each run's
/// wall time closes into the cumulative churn at its finalize, so a sequence
/// of short turns counts up across the sequence.
export function noteStreamStarted() {
  if (!tauriAvailable() || unsupported) return;
  liveStreamCount += 1;
  if (liveStreamCount === 1) streamStartedAt = now();
}

/// Called from finalizeStream (every teardown funnels through it). Closes the
/// episode into the churn accumulator and arms when the threshold is crossed.
export function noteStreamEnded() {
  if (!tauriAvailable() || unsupported) return;
  liveStreamCount = Math.max(0, liveStreamCount - 1);
  if (liveStreamCount === 0 && streamStartedAt != null) {
    churnSeconds += Math.max(0, (now() - streamStartedAt) / 1000);
    streamStartedAt = null;
  }
  if (churnSeconds >= RECYCLE_AFTER_STREAM_SECONDS && !readArmedAt()) {
    churnSeconds = 0;
    armPending();
  }
}

function anyDraftNonEmpty() {
  return Object.values(state.drafts || {}).some((draft) => String(draft || "").trim().length > 0);
}

/// Attempt the recycle if the moment is right. `footprintBytes` is the
/// shell's reading of this app's WebContent footprint (null when the platform
/// cannot measure or attribute): at or above FOOTPRINT_HARD_FIRE_BYTES it
/// fires even while visible — at that size memory pressure taxes every
/// repaint more than the one-shot reload — and at or above
/// FOOTPRINT_ARM_BYTES it arms the same pending a churn crossing arms.
/// Otherwise an armed pending fires at the next invisible or cheap moment:
/// `hidden` (window hidden) immediately; a session switch once the armed
/// request is older than PENDING_MAX_AGE_MS. Returns
/// "fired" | "vetoed" | "armed" | "idle".
export function maybeFireRecycle({
  hidden = false,
  sessionSwitched = false,
  footprintBytes = null,
} = {}) {
  if (!tauriAvailable() || unsupported) return "idle";
  // Never tear down the page under a live run (ANY thread's — a reload kills
  // every parallel stream) or an unsent draft.
  if (Object.values(state.streams || {}).some((s) => isLiveStreamStatus(s.status)) || anyDraftNonEmpty()) {
    // A hard-cap breach stays breached (footprint only grows while the
    // vetoes hold), so nothing needs persisting here — the next poll or
    // finalize re-reads it.
    return "vetoed";
  }
  const hardBreach = footprintBytes != null && footprintBytes >= FOOTPRINT_HARD_FIRE_BYTES;
  const armedAt = readArmedAt();
  if (!hardBreach && !armedAt) {
    if (footprintBytes != null && footprintBytes >= FOOTPRINT_ARM_BYTES) {
      armPending();
      return "armed";
    }
    return "idle";
  }
  if (!hardBreach && !hidden) {
    const staleEnough = sessionSwitched && now() - armedAt >= PENDING_MAX_AGE_MS;
    if (!staleEnough) return "idle";
  }
  // Clear before invoking: the recycle reloads the page, and a flag that
  // survived into the fresh boot would immediately recycle again.
  disarmPending();
  invoke("recycle_web_content_process").catch(() => {
    // Only this platform can't recycle — stop asking rather than retrying
    // (and re-arming) forever.
    unsupported = true;
  });
  return "fired";
}

/// Boot wiring: listen for the window going hidden — the preferred fire
/// moment, since the reload is invisible while the app is not on screen — and
/// poll the shell for the renderer footprint, the arm/fire signal that works
/// when the operator never hides the window and never switches threads.
export function initWebviewRecycle() {
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") maybeFireRecycle({ hidden: true });
  });
  if (!tauriAvailable() || footprintPollTimer != null) return;
  footprintPollTimer = window.setInterval(() => {
    invoke("webcontent_footprint_bytes")
      .then((footprintBytes) => {
        maybeFireRecycle({
          footprintBytes: footprintBytes ?? null,
          hidden: document.visibilityState === "hidden",
        });
      })
      .catch(() => {
        // Measurement unavailable on this platform: the churn policy carries
        // on alone. Not the recycle-unavailable state — only a failed
        // recycle proves that.
      });
  }, FOOTPRINT_POLL_MS);
}

/// Test seams: reset module state and the persisted arm flag, and pin the
/// module clock so thresholds are exercisable without real waits.
export function __resetWebviewRecycleForTests() {
  liveStreamCount = 0;
  streamStartedAt = null;
  churnSeconds = 0;
  unsupported = false;
  if (footprintPollTimer != null) {
    window.clearInterval(footprintPollTimer);
    footprintPollTimer = null;
  }
  now = () => Date.now();
  disarmPending();
}

export function __setClockForTests(fn) {
  now = fn;
}
