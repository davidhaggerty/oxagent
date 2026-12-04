// The transcript bottom-pinning state machine, extracted from render/chat.js
// so it is unit-testable without that module's DOM (render/scroll-pin.test.js
// drives it directly; happy-dom has no layout engine, so geometry is stubbed
// per element).
//
// The pin releases and re-arms ONLY on genuine user intent. A scroll event on
// the message list is not intent by itself: layout shifts (a reasoning trace
// folding, an image loading, the finalize swap) and the browser's own scroll
// clamps fire the same event the user's flick does, and one clamp landing
// >120px from the bottom would release the pin for the rest of a run —
// indistinguishable from "auto-scroll is broken" (the reported symptom).
// Symmetrically, a layout shift walking a released reader into the near-
// bottom zone would re-arm the pin with no input — the mid-read yank to the
// bottom. Real intent arrives through the companion input events (wheel /
// touch / scrollbar drag / scroll keys), which arm a short LATCH;
// handleScroll honors the latch before trusting a scroll's direction.

export const DEFAULT_NEAR_BOTTOM_PX = 120;
export const DEFAULT_INTENT_LATCH_MS = 200;

// Keys that scroll a focused/anchored scroll container. Every other key
// (typing in the composer, shortcuts) must never arm the latch.
const SCROLL_KEYS = new Set([
  " ",
  "Spacebar",
  "PageUp",
  "PageDown",
  "End",
  "Home",
  "ArrowUp",
  "ArrowDown",
]);

export function isScrollIntentKey(key) {
  return SCROLL_KEYS.has(key);
}

export function createScrollPin({ nearBottomPx = DEFAULT_NEAR_BOTTOM_PX, intentLatchMs = DEFAULT_INTENT_LATCH_MS } = {}) {
  const pin = {
    /** Pinned = the view snaps to the newest content on every paint. */
    enabled: true,
    /** Diagnostic for instrumentation: why the pin last changed. */
    lastCause: "init",
    _viewKey: null,
    _intentUntil: 0,
    _scrollbarDrag: false,

    isNearBottom(listEl) {
      return listEl.scrollHeight - listEl.scrollTop - listEl.clientHeight < nearBottomPx;
    },

    /** A user scrolling gesture is live — wheel/touch/key events call this
     * repeatedly; each call extends the latch past the gesture's tail. */
    armIntent(now = Date.now()) {
      this._intentUntil = now + intentLatchMs;
    },

    /** Scrollbar pointerdown → intent holds until pointerup (a drag is long
     * and emits no wheel events). */
    beginScrollbarDrag() {
      this._scrollbarDrag = true;
    },

    endScrollbarDrag() {
      this._scrollbarDrag = false;
    },

    intentActive(now = Date.now()) {
      return this._scrollbarDrag || now < this._intentUntil;
    },

    /** A session/tab/view switch re-pins: a fresh view shows the newest
     * content, never the previous view's scroll offset. */
    viewChanged(key) {
      const changed = this._viewKey !== key;
      if (changed) {
        this._viewKey = key;
        this.enabled = true;
        this.lastCause = "view-change";
      }
      return changed;
    },

    /** Re-arm unconditionally and report the view key (window blur, the
     * jump-to-latest pill). */
    rePin(key) {
      this._viewKey = key;
      this.enabled = true;
      this.lastCause = "repin";
    },

    /** Evaluate one scroll of the message list. The contract — intent-gated
     *  in BOTH directions:
     *  - near the bottom WITH intent → re-arm (the user scrolled back down;
     *    our own snaps ride an already-enabled pin);
     *  - near the bottom WITHOUT intent → hold state (a layout shift or
     *    scroll-anchoring adjustment walking a released reader into the
     *    zone must never re-arm by itself — that silent re-arm is the
     *    mid-read yank);
     *  - away from the bottom WITH intent → release (the user scrolled up
     *    to read — their reading position survives incoming tokens);
     *  - away from the bottom WITHOUT intent → hold (a programmatic or
     *    layout-shift scroll — clamp on content shrink, image growth — must
     *    never kill autoscroll). */
    handleScroll(listEl, now = Date.now()) {
      if (this.isNearBottom(listEl)) {
        if (this.intentActive(now)) {
          if (!this.enabled) this.lastCause = "rearmed";
          this.enabled = true;
          return "armed";
        }
        return this.enabled ? "held" : "stayed-released";
      }
      if (this.intentActive(now)) {
        if (this.enabled) this.lastCause = "user-scroll";
        this.enabled = false;
        return "released";
      }
      return this.enabled ? "held" : "stayed-released";
    },
  };
  return pin;
}
