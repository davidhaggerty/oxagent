// Run-status card offset — the floating retry/status card (`.run-banner`) is
// position:absolute against `.chat-workspace`, so it needs the chat header's
// measured height as its top offset. Without it the card covered the header's
// own row: a long session title clipped under it and the header's controls
// (the Canvas toggle, the overflow kebab) were click-blocked at narrow widths
// .
//
// Measured on every full render plus window resize — the header's height moves
// with the window width (title wrap, folded header) and with its content; a
// ResizeObserver on the header, re-bound whenever the painted header node is
// replaced, covers the rest.

import { state } from "./state.js";

const GAP = 8; // the workspace grid's `gap: var(--space-8)` between rows
let observed = null;
let observer = null;

export function syncRunBannerOffset() {
  if (typeof document === "undefined") return;
  const workspace = document.querySelector(".chat-workspace");
  if (!workspace) return;
  const header = workspace.querySelector(".chat-header");
  if (!header) {
    workspace.style.removeProperty("--run-banner-top");
    return;
  }
  // Offset from the workspace's own top edge (the card's containing block) to
  // the header's BOTTOM edge — the header is not the first grid row (the
  // banner/error row sits above it), so its height alone under-shoots.
  const workspaceTop = workspace.getBoundingClientRect().top;
  const headerBottom = header.getBoundingClientRect().bottom;
  const offset = Math.round(headerBottom - workspaceTop);
  // Round-trip through the variable so the CSS fallback stays authoritative
  // when the measurement is unusable (detached/hidden header → 0).
  workspace.style.setProperty("--run-banner-top", `${offset > 0 ? offset + GAP : GAP}px`);
  if (observer && observed !== header) {
    observer.disconnect();
    observer = null;
  }
  if (!observer && typeof ResizeObserver !== "undefined") {
    observer = new ResizeObserver(() => syncRunBannerOffset());
    observed = header;
    observer.observe(header);
  }
}

/// The card only exists for a session whose last run ended non-nominally; the
/// sync is cheap but pointless otherwise.
export function runBannerVisible(s) {
  const status = String(s?.lastRun?.status || "");
  return Boolean(status) && !["completed", "cancelled", "succeeded"].includes(status);
}

// Window resize moves the header's height (title wrap/fold) without a render.
if (typeof window !== "undefined") {
  window.addEventListener("resize", () => {
    if (runBannerVisible(state)) syncRunBannerOffset();
  });
}

// Test hook: drop the observer so a torn-down DOM can't leak it between suites.
export function resetRunBannerOffsetForTest() {
  observer?.disconnect();
  observer = null;
  observed = null;
}
