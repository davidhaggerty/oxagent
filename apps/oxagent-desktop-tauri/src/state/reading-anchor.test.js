// Tests for the reading-position carry (state/reading-anchor.js): the block the
// operator is on, held by identity while the pin is released. happy-dom has no
// layout engine, so each fake list renders its children's geometry THROUGH its
// own scroll offset — writing scrollTop moves the blocks, exactly as a browser
// would — and the assertions are the operator-visible ones: where the anchored
// block sits on screen, before and after a shift.

import { describe, it, expect } from "vitest";
import { createReadingAnchor } from "./reading-anchor.js";

/// A list whose blocks live in content coordinates (`top` is measured from the
/// list's own top edge) and are reported in viewport coordinates, so a
/// scrollTop write moves them. `listTop` and `blockShift` are handed back for
/// the test to push the list down (a banner mounting above) or grow content
/// above it (a row resolving from an estimate).
function layoutList({ listTop = 100, height = 500, blocks, scrollTop = 0 }) {
  const list = document.createElement("div");
  list.className = "message-list";
  const view = { listTop, blockShift: 0 };
  let scroll = scrollTop;
  // Clamped like a real scroller: a correction the ends of the list refuse
  // lands short, which is exactly what the resync below has to survive.
  const maxScroll = () => Math.max(0, list.scrollHeight - list.clientHeight);
  Object.defineProperty(list, "scrollTop", {
    get: () => scroll,
    set: (value) => { scroll = Math.min(Math.max(0, value), maxScroll()); },
    configurable: true,
  });
  Object.defineProperty(list, "clientHeight", { value: height, configurable: true });
  // Content growth raises scrollHeight the way a browser's does, so the clamp
  // below leaves room for the correction the hold is about to make.
  Object.defineProperty(list, "scrollHeight", {
    get: () => height + blocks.length * 200 + view.blockShift,
    configurable: true,
  });
  Object.defineProperty(list, "getBoundingClientRect", {
    configurable: true,
    value: () => ({ top: view.listTop, bottom: view.listTop + height, height }),
  });
  for (const block of blocks) {
    const el = document.createElement("article");
    if (block.key) el.setAttribute("data-tkey", block.key);
    const top = () => view.listTop + block.top + view.blockShift - scroll;
    Object.defineProperty(el, "getBoundingClientRect", {
      configurable: true,
      value: () => ({ top: top(), bottom: top() + block.height, height: block.height }),
    });
    list.append(el);
  }
  return { list, view };
}

/// Where the block named `key` sits on screen right now.
function blockTop(list, key) {
  for (const child of list.children) {
    if (child.getAttribute("data-tkey") === key) return child.getBoundingClientRect().top;
  }
  return null;
}

const FOUR_BLOCKS = [
  { key: "msg-1", top: 0, height: 200 },
  { key: "msg-2", top: 200, height: 200 },
  { key: "msg-3", top: 400, height: 200 },
  { key: "msg-4", top: 600, height: 200 },
];

describe("reading anchor", () => {
  it("names the topmost block the viewport shows, not the first in the list", () => {
    const { list } = layoutList({ blocks: FOUR_BLOCKS, scrollTop: 600 });
    const anchor = createReadingAnchor();
    // Parked at msg-4's top edge; msg-1..3 are above the viewport.
    anchor.capture(list);
    expect(anchor.blockKey).toBe("msg-4");
    expect(anchor.blockTop).toBe(100);
  });

  it("holds the reading position when a banner mounts above the transcript", () => {
    const { list, view } = layoutList({ blocks: FOUR_BLOCKS, scrollTop: 600 });
    const anchor = createReadingAnchor();
    anchor.capture(list);
    // An alert row appears in the workspace grid: the whole transcript box —
    // and everything in it — moves down 64px on screen.
    view.listTop += 64;
    expect(blockTop(list, "msg-4")).toBe(164);
    expect(anchor.hold(list)).toBe(true);
    // The block the operator was reading ends the frame where it started.
    expect(blockTop(list, "msg-4")).toBe(100);
    expect(list.scrollTop).toBe(664);
  });

  it("holds the reading position when content above the viewport grows", () => {
    const { list, view } = layoutList({ blocks: FOUR_BLOCKS, scrollTop: 600 });
    const anchor = createReadingAnchor();
    anchor.capture(list);
    // A row above the fold resolves from its 96px estimate into its real 340px
    // (content-visibility), pushing everything below it down.
    view.blockShift += 244;
    expect(anchor.hold(list)).toBe(true);
    expect(blockTop(list, "msg-4")).toBe(100);
  });

  it("leaves the view alone when only content below the viewport grows", () => {
    const { list } = layoutList({ blocks: FOUR_BLOCKS, scrollTop: 600 });
    const anchor = createReadingAnchor();
    anchor.capture(list);
    // A new turn lands under the fold. Nothing above moved, so the reading
    // position is untouched — the hold is a no-op, not a write.
    expect(anchor.hold(list)).toBe(false);
    expect(list.scrollTop).toBe(600);
    expect(blockTop(list, "msg-4")).toBe(100);
  });

  it("keeps the anchor across a vanished block and resumes when it returns", () => {
    const { list, view } = layoutList({ blocks: FOUR_BLOCKS, scrollTop: 600 });
    const anchor = createReadingAnchor();
    anchor.capture(list);
    // The finalize reload replaces history wholesale: the rows unmount for a
    // frame. Nothing may move while the anchored block is absent…
    const row = list.querySelector('[data-tkey="msg-4"]');
    row.remove();
    view.listTop += 40;
    expect(anchor.hold(list)).toBe(false);
    expect(list.scrollTop).toBe(600);
    // …and identity is stable across that reload, so the hold resumes the
    // moment the same block paints again.
    list.append(row);
    expect(anchor.hold(list)).toBe(true);
    expect(blockTop(list, "msg-4")).toBe(100);
  });

  it("clears rather than records an anchor against an unmeasurable list", () => {
    const { list } = layoutList({ blocks: FOUR_BLOCKS, scrollTop: 600 });
    const anchor = createReadingAnchor();
    anchor.capture(list);
    expect(anchor.hasAnchor()).toBe(true);
    // Hidden behind the run view, or detached: no box, so no reading position
    // to keep — a zero-height anchor would pin the next paint to a stale pixel.
    Object.defineProperty(list, "getBoundingClientRect", {
      configurable: true,
      value: () => ({ top: 0, bottom: 0, height: 0 }),
    });
    expect(anchor.capture(list)).toBe(null);
    expect(anchor.hasAnchor()).toBe(false);
    expect(anchor.hold(list)).toBe(false);
  });

  it("holds nothing without an anchor, and clear() drops a captured one", () => {
    const { list, view } = layoutList({ blocks: FOUR_BLOCKS, scrollTop: 600 });
    const anchor = createReadingAnchor();
    expect(anchor.hold(list)).toBe(false);
    anchor.capture(list);
    anchor.clear();
    view.listTop += 64;
    expect(anchor.hasAnchor()).toBe(false);
    expect(anchor.hold(list)).toBe(false);
    expect(list.scrollTop).toBe(600);
  });

  it("resyncs after a clamped write so a refused correction is not retried forever", () => {
    const { list, view } = layoutList({ blocks: FOUR_BLOCKS, scrollTop: 0 });
    const anchor = createReadingAnchor();
    anchor.capture(list);
    // The reader is at the very start of the thread and rows above are
    // trimmed, so the correction the hold asks for scrolls past the top of the
    // list — the browser takes what it can and refuses the rest.
    view.blockShift -= 200;
    expect(anchor.hold(list)).toBe(true);
    expect(blockTop(list, "msg-1")).toBe(-100);
    expect(list.scrollTop).toBe(0);
    // The anchor now names where the block actually is, so the next paint
    // measures from there instead of pushing the same refused delta again.
    expect(anchor.hold(list)).toBe(false);
    expect(list.scrollTop).toBe(0);
  });

  it("ignores sub-pixel drift instead of writing a fractional correction", () => {
    const { list, view } = layoutList({ blocks: FOUR_BLOCKS, scrollTop: 600 });
    const anchor = createReadingAnchor();
    anchor.capture(list);
    // Fractional line boxes re-round between paints: the anchored block
    // reports 0.4px of movement with nothing real having moved. Correcting it
    // writes a fractional scrollTop the engine re-rounds on paint, and the
    // roundings trade the fraction back and forth — the released view idling
    // off by a pixel. Sub-pixel drift is noise: no write, and the baseline is
    // kept so real shifts still accumulate against it.
    view.listTop += 0.4;
    expect(anchor.hold(list)).toBe(false);
    expect(list.scrollTop).toBe(600);
    // A real (whole-pixel) shift on top of the noise still corrects fully:
    // the 0.4 baseline plus 2px of real movement crosses the epsilon.
    view.listTop += 2;
    expect(anchor.hold(list)).toBe(true);
    expect(blockTop(list, "msg-4")).toBeCloseTo(100);
  });
});