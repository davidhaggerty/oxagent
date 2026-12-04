// Reading-position carry for a RELEASED transcript pin — the other half of
// the contract in state/scroll-pin.js.
//
// The pin answers "should the view follow the newest content?". While the
// operator reads (pin released) the answer is no, and that is exactly where
// the pin's authority ends: nothing else holds the pixels, so any change
// ABOVE the viewport moves the block under their eyes. The sources are
// ordinary UI events — an alert banner mounting in the workspace grid, the
// chat header re-wrapping, a content-visibility size estimate resolving into a
// real row, an image finishing its load — and each one lands as a shove the
// operator neither caused nor asked for.
//
// The carry is by IDENTITY, not pixels: the anchored block is named by its
// `data-tkey` (the persisted message id / tool-call id the transcript's keyed
// diff already keys on) plus the viewport top it held when it was captured. A
// paint that moves that block moves the scroll offset by the same delta, so
// the content being read ends the frame exactly where it started — whether
// the shift came from content above, from the transcript's own box moving, or
// from the tail growing far below.

/// The keyed block named `key`, or null. An attribute scan rather than a
/// selector: keys carry a collision suffix (`…-#2`) that would need escaping,
/// and a scan forces no layout.
function findBlock(listEl, key) {
  for (const child of listEl.children) {
    if (child.getAttribute?.("data-tkey") === key) return child;
  }
  return null;
}

export function createReadingAnchor() {
  return {
    /** Identity + viewport top of the block the operator is reading. */
    blockKey: null,
    blockTop: 0,

    hasAnchor() {
      return this.blockKey !== null;
    },

    clear() {
      this.blockKey = null;
    },

    /// Name the topmost block the viewport shows, as it stands right now.
    /// Partially-scrolled counts: the block crossing the top edge is the one
    /// being read, and it is the one whose position the operator can see move.
    ///
    /// A list with no measurable box (detached, hidden behind the run view,
    /// or a stubbed test element) clears the anchor rather than recording a
    /// zero-height one — a bogus anchor would hold the view to a stale pixel
    /// offset on the next paint.
    capture(listEl) {
      const listRect = listEl.getBoundingClientRect?.();
      if (!listRect || listRect.height <= 0) {
        this.clear();
        return null;
      }
      for (const child of listEl.children) {
        const key = child.getAttribute?.("data-tkey");
        if (!key) continue;
        const rect = child.getBoundingClientRect();
        // Entirely above the viewport — the reader is past it.
        if (rect.bottom <= listRect.top) continue;
        this.blockKey = key;
        this.blockTop = rect.top;
        return this;
      }
      // Nothing keyed is on screen (an empty transcript — only the jump pill).
      this.clear();
      return null;
    },

    /// Put the anchored block back where it was, by moving the scroll offset
    /// by however far it drifted. Returns whether a correction was applied.
    hold(listEl) {
      if (this.blockKey === null) return false;
      const block = findBlock(listEl, this.blockKey);
      // The block is gone: the tail window slid past it, history was trimmed,
      // or the finalize reload has not painted its replacement yet. Keep the
      // anchor — identity is stable across that reload (a persisted message
      // keeps its id), so the next paint may bring the same block back and the
      // hold resumes. Nothing moves meanwhile.
      if (!block) return false;
      const drift = block.getBoundingClientRect().top - this.blockTop;
      // Sub-pixel drift is layout re-rounding, not a reading shift: correcting
      // it writes a fractional scrollTop the engine re-rounds on paint, and
      // the two roundings trade fractions of a pixel back and forth — a
      // released view idling off by a pixel with nothing streaming. The
      // captured baseline is kept (not resynced) so real shifts accumulate
      // against it until they cross the epsilon and correct.
      if (Math.abs(drift) < ANCHOR_DRIFT_EPSILON_PX) return false;
      listEl.scrollTop += drift;
      // Resync from the DOM: the write clamps at the ends of the list, and an
      // anchor left pointing at a position the browser refused would fight
      // every later paint.
      this.blockTop = block.getBoundingClientRect().top;
      return true;
    },
  };
}

/// Drift below this many pixels is treated as re-rounding noise, not reading
/// movement. Exported for the anchor tests.
export const ANCHOR_DRIFT_EPSILON_PX = 1;