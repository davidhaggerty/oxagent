// Stray horizontal-scroll guard for the clipped shells.
//
// iOS Safari scrolls overflow-clipped ancestors as a side effect of focus and
// keyboard layout: its scroll-into-view walk does not skip overflow:hidden
// boxes, so focusing the composer on a phone can leave `.chat-workspace`
// holding a scrollLeft it never earned — every pane then paints shifted left
// with controls clipped mid-glyph, and nothing restores it (read as a frozen
// app). None of the guarded surfaces is ever legitimately scrolled
// horizontally — message text wraps (overflow-wrap: anywhere), code blocks
// scroll inside their own `pre`, the shell is a fixed grid — so any non-zero
// scrollLeft on them is that corruption, and zeroing it on sight is always
// correct. Vertical positions (the transcript's reading offset) are never
// touched.
//
// One capture-phase document listener covers surfaces re-created by morphdom
// patches without rebinding: scroll doesn't bubble, but the capture phase
// still walks window → target, so the document-level listener sees each
// element's scroll event first.

const GUARDED = ".app-shell, .chat-workspace, .transcript-chat, .message-list";
let wired = false;

export function initClippedScrollGuard() {
  if (wired || typeof document === "undefined") return;
  wired = true;
  document.addEventListener("scroll", (event) => {
    const target = event.target;
    const documentScroller = document.scrollingElement ?? document.documentElement;
    if (target === document || target === document.documentElement
      || target === document.scrollingElement) {
      if (documentScroller && documentScroller.scrollLeft !== 0) documentScroller.scrollLeft = 0;
      return;
    }
    if (!(target instanceof Element) || !target.matches(GUARDED)) return;
    if (target.scrollLeft !== 0) target.scrollLeft = 0;
  }, { capture: true, passive: true });
}

// Test hook: let a suite re-wire against a fresh document.
export function resetClippedScrollGuardForTest() {
  wired = false;
}
