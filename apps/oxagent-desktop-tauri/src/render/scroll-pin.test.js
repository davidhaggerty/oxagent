// Tests for the transcript bottom-pinning state machine. The machine lives in
// state/scroll-pin.js (pinned by default; a scroll away releases ONLY with
// genuine user intent armed — wheel/touch/scrollbar/keys; a bare scroll
// event — layout clamp, programmatic snap — holds the pin; re-arming near
// the bottom is intent-gated the same way; the page HIDING re-pins, while a
// mere focus blur with the page visible changes nothing). The DOM geometry is
// stubbed per element (happy-dom has no layout engine), so the tests drive
// the exported handleTranscriptScroll / pinTranscriptToBottom /
// transcriptPin directly and verify render behavior through the mounted list.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat, renderTranscript, handleTranscriptScroll, pinTranscriptToBottom, transcriptPin, readingAnchor, resetPinnedFloorsForTest, resetTranscriptObserverForTest, pinnedSnapMode, SMOOTH_SNAP_MAX_PX } from "./chat.js";
import { createScrollPin, isScrollIntentKey } from "../state/scroll-pin.js";

// A fake .message-list with controllable geometry (all in px).
function fakeList({ scrollHeight, scrollTop, clientHeight }) {
  const el = document.createElement("div");
  el.className = "message-list";
  Object.defineProperty(el, "scrollHeight", { value: scrollHeight, configurable: true });
  Object.defineProperty(el, "scrollTop", { value: scrollTop, writable: true, configurable: true });
  Object.defineProperty(el, "clientHeight", { value: clientHeight, configurable: true });
  return el;
}

// happy-dom resolves visibilityState from the Document prototype; an own
// property shadows it per test (reset in beforeEach).
function setPageVisibility(value) {
  Object.defineProperty(document, "visibilityState", { value, configurable: true });
}

beforeEach(() => {
  setPageVisibility("visible");
  state.sessions = [{ session_id: "s1", title: "T", updated_at: "2026-06-20T01:00:00Z", message_count: 0 }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "local" };
  state.streaming = null;
  state.history = [];
  state.error = null;
  state.centerTab = "chat";
  state.viewMode = "chat";
  transcriptPin.rePin(null);
  transcriptPin._scrollbarDrag = false;
  transcriptPin._intentUntil = 0;
  readingAnchor.clear();
  resetPinnedFloorsForTest();
});

describe("transcript bottom-pinning", () => {
  it("starts pinned to the bottom", () => {
    expect(transcriptPin.enabled).toBe(true);
  });

  it("stays pinned while near the bottom", () => {
    handleTranscriptScroll(fakeList({ scrollHeight: 5000, scrollTop: 4600, clientHeight: 500 }));
    expect(transcriptPin.enabled).toBe(true);
  });

  it("releases the pin when the USER scrolls up away from the bottom", () => {
    // A wheel/touch/scroll gesture arms the intent latch first; the scroll
    // event that follows it is then user motion.
    transcriptPin.armIntent();
    handleTranscriptScroll(fakeList({ scrollHeight: 5000, scrollTop: 1000, clientHeight: 500 }));
    expect(transcriptPin.enabled).toBe(false);
  });

  it("holds the pin when a scroll fires with NO user-intent latch", () => {
    // Layout-shift/clamp scrolls (reasoning fold, image growth, the finalize
    // swap) fire the same scroll event with no input in the window — the fix
    // for the spurious-release class: the pin must hold.
    handleTranscriptScroll(fakeList({ scrollHeight: 9000, scrollTop: 1200, clientHeight: 500 }));
    expect(transcriptPin.enabled).toBe(true);
  });

  it("re-arms the pin when the user scrolls back to the bottom", () => {
    transcriptPin.armIntent();
    handleTranscriptScroll(fakeList({ scrollHeight: 5000, scrollTop: 1000, clientHeight: 500 }));
    expect(transcriptPin.enabled).toBe(false);
    handleTranscriptScroll(fakeList({ scrollHeight: 5000, scrollTop: 4500, clientHeight: 500 }));
    expect(transcriptPin.enabled).toBe(true);
  });

  it("a blur with the page still visible holds the reading position", () => {
    mountChat();
    transcriptPin.armIntent();
    handleTranscriptScroll(fakeList({ scrollHeight: 5000, scrollTop: 1000, clientHeight: 500 }));
    expect(transcriptPin.enabled).toBe(false);
    // The canvas pane is an in-document iframe, so clicking it blurs the
    // page — so do devtools, Spotlight, another app. Blur with the page
    // visible is not "walked away": the pin stays released.
    window.dispatchEvent(new Event("blur"));
    expect(transcriptPin.enabled).toBe(false);
  });

  it("a blur while the page is hidden re-pins (state only — nothing is painted)", () => {
    mountChat();
    transcriptPin.armIntent();
    handleTranscriptScroll(fakeList({ scrollHeight: 5000, scrollTop: 1000, clientHeight: 500 }));
    expect(transcriptPin.enabled).toBe(false);
    setPageVisibility("hidden");
    try {
      window.dispatchEvent(new Event("blur"));
    } finally {
      setPageVisibility("visible");
    }
    expect(transcriptPin.enabled).toBe(true);
  });

  it("a released pin holds across a streaming re-render; visible-blur holds, hidden-blur re-pins", () => {
    const root = mountChat();
    const list = root.querySelector(".message-list");
    // Simulate the operator scrolled up (intent armed): park the live list
    // away from the bottom and run the scroll handler.
    Object.defineProperty(list, "scrollHeight", { value: 9000, configurable: true });
    Object.defineProperty(list, "clientHeight", { value: 500, configurable: true });
    list.scrollTop = 1200;
    transcriptPin.armIntent();
    handleTranscriptScroll(list);
    expect(transcriptPin.enabled).toBe(false);
    // New tokens arrive → the transcript-scoped render runs; the pin being
    // released means autoscroll must not yank the view back down.
    renderTranscript();
    expect(list.scrollTop).toBe(1200);
    // A visible-window blur (canvas pane, devtools, Spotlight) changes
    // nothing — reading position survives focus churn.
    window.dispatchEvent(new Event("blur"));
    expect(transcriptPin.enabled).toBe(false);
    expect(list.scrollTop).toBe(1200);
    // A hidden-window blur re-pins so the next paint after the page returns
    // lands on the newest content — state only, no snap while hidden.
    setPageVisibility("hidden");
    try {
      window.dispatchEvent(new Event("blur"));
    } finally {
      setPageVisibility("visible");
    }
    expect(transcriptPin.enabled).toBe(true);
    restoreListGeometry(list);
  });

  it("a pointerdown anywhere on the list latches drag intent until pointerup", () => {
    mountChat();
    const list = document.querySelector(".message-list");
    // No gutter geometry guess: any pointerdown on the list itself (styled
    // scrollbar, padding) is drag intent, or a missed probe leaves the whole
    // drag intent-less and the next token yanks.
    list.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, cancelable: true }));
    handleTranscriptScroll(fakeList({ scrollHeight: 5000, scrollTop: 1000, clientHeight: 500 }));
    expect(transcriptPin.enabled).toBe(false);
    // The drag ended: with the pin re-armed, an intent-less scroll holds
    // again — proof the intent really was spent by the pointerup.
    document.dispatchEvent(new MouseEvent("pointerup", { bubbles: true }));
    transcriptPin.rePin(null);
    handleTranscriptScroll(fakeList({ scrollHeight: 5000, scrollTop: 1000, clientHeight: 500 }));
    expect(transcriptPin.enabled).toBe(true);
  });

  it("a released transcript shows the jump-to-latest pill, and using it re-pins", () => {
    const root = mountChat();
    const list = root.querySelector(".message-list");
    Object.defineProperty(list, "scrollHeight", { value: 9000, configurable: true });
    Object.defineProperty(list, "clientHeight", { value: 500, configurable: true });
    list.scrollTop = 1200;
    transcriptPin.armIntent();
    handleTranscriptScroll(list);
    renderTranscript();
    expect(transcriptPin.enabled).toBe(false);
    // The pill is constant markup; the release unhides it paint-side.
    const pill = root.querySelector('[data-action="jump-to-latest"]');
    expect(pill).not.toBeNull();
    expect(pill.closest("[data-jump-latest]").hidden).toBe(false);
    // Icon-only round button: an accessible name and the
    // arrow glyph instead of the old text pill — no "↓ Jump to latest" copy.
    expect(pill.getAttribute("aria-label")).toBe("Jump to latest");
    expect(pill.querySelector("svg.icon")).not.toBeNull();
    expect(pill.textContent.trim()).toBe("");
    // Using the pill re-pins (the action handler calls pinTranscriptToBottom).
    pinTranscriptToBottom();
    expect(transcriptPin.enabled).toBe(true);
    // …and ↓ retires on the next paint: back at the live edge the slot turns to
    // ↑, because the thread's first row is still above this view.
    renderTranscript();
    const rail = root.querySelector("[data-jump-latest]");
    expect(rail.querySelector('[data-action="jump-to-latest"]').hidden).toBe(true);
    expect(rail.querySelector('[data-action="jump-to-top"]').hidden).toBe(false);
    restoreListGeometry(list);
  });

  it("mounts the navigator on the transcript section, outside the scroller", () => {
    // The slot is the column's corner, so its markup must not travel with the
    // history: a rail inside .message-list scrolls away with the content and
    // sits over a different row on every scroll.
    const root = mountChat();
    const rail = root.querySelector("[data-jump-latest]");
    expect(rail).not.toBeNull();
    expect(rail.parentElement.classList.contains("transcript-scrollbox")).toBe(true);
    expect(rail.closest(".message-list")).toBeNull();
    // Both directions ride the same slot — one anchor, never two floats.
    expect(rail.querySelector('[data-action="jump-to-top"]')).not.toBeNull();
    expect(rail.querySelector('[data-action="jump-to-latest"]')).not.toBeNull();
  });

  it("shows ONE arrow in the slot: ↓ while reading up, ↑ at the live edge", async () => {
    // The corner is permanent and its arrow turns — never a pair that appears
    // at two ends, and never both directions at once.
    const root = mountChat();
    const list = root.querySelector(".message-list");
    state.historyOffset = 0;
    state.historyWindowSide = "tail";
    Object.defineProperty(list, "scrollHeight", { value: 9000, configurable: true });
    Object.defineProperty(list, "clientHeight", { value: 500, configurable: true });
    const rail = () => root.querySelector("[data-jump-latest]");
    const visibility = () => [
      rail().querySelector('[data-action="jump-to-top"]').hidden,
      rail().querySelector('[data-action="jump-to-latest"]').hidden,
    ];

    // Riding the bottom of a long thread: the first row is what is left to reach.
    list.scrollTop = 8500;
    pinTranscriptToBottom();
    renderTranscript();
    expect(rail().hidden).toBe(false);
    expect(visibility(), "[↑ visible, ↓ hidden]").toEqual([false, true]);

    // Reading up releases the pin: the same corner turns around, one arrow only.
    list.scrollTop = 1200;
    transcriptPin.armIntent();
    handleTranscriptScroll(list);
    renderTranscript();
    expect(rail().hidden).toBe(false);
    expect(visibility(), "[↑ hidden, ↓ visible]").toEqual([true, false]);

    // A thread that fits on screen has nothing above it: no overflow range, so
    // neither arrow applies and the slot retires.
    Object.defineProperty(list, "scrollHeight", { value: 500, configurable: true });
    await pinTranscriptToBottom();
    list.scrollTop = 0;
    renderTranscript();
    expect(rail().hidden).toBe(true);
    restoreListGeometry(list);
  });

  it("the scroll handler alone turns the cap: a list-rooted sync finds the rail", async () => {
    // A release lands mid-scroll with no paint scheduled behind it, and the
    // arrival back at the bottom retires the arrow the same way — both call the
    // sync with the SCROLLER, and the rail is the scroller's sibling.
    const root = mountChat();
    const list = root.querySelector(".message-list");
    Object.defineProperty(list, "scrollHeight", { value: 9000, configurable: true });
    Object.defineProperty(list, "clientHeight", { value: 500, configurable: true });
    list.scrollTop = 8500;
    await pinTranscriptToBottom();
    renderTranscript();
    const down = root.querySelector('[data-action="jump-to-latest"]');
    expect(down.hidden).toBe(true);

    list.scrollTop = 1200;
    transcriptPin.armIntent();
    handleTranscriptScroll(list);
    expect(transcriptPin.enabled).toBe(false);
    expect(down.hidden, "↓ rides the release, not the next paint").toBe(false);

    list.scrollTop = 8500;
    transcriptPin.armIntent();
    handleTranscriptScroll(list);
    expect(transcriptPin.enabled).toBe(true);
    expect(down.hidden, "↓ retires on the arrival, not the next paint").toBe(true);
    restoreListGeometry(list);
  });

  it("a rail outside the transcript is pruned, so no stale cap floats in the shell", () => {
    // The shell is patched one pane at a time, so a rail left at the workspace
    // or app level (an older bundle in a window that stayed open, an HMR swap)
    // outlives every later render: it hangs in the window's bottom-right
    // corner, over the footer, with an arrow frozen at its last synced state.
    const stray = document.createElement("div");
    stray.className = "transcript-rail";
    stray.setAttribute("data-jump-latest", "");
    stray.innerHTML = '<button type="button" class="jump-latest" data-action="jump-to-latest"></button>';
    document.getElementById("app").appendChild(stray);

    mountChat();

    expect(stray.isConnected).toBe(false);
    expect(document.querySelectorAll("[data-jump-latest]")).toHaveLength(1);
    expect(chat.querySelector("[data-jump-latest]").closest("#transcript")).not.toBeNull();
  });
});

// The transcript is a grid item: its automatic minimum is its CONTENT, so a
// tall thread could size the section past its track. Every symptom of that
// overflow showed up at once — the scroller's box (and the navigator's corner
// with it) reached the window's bottom edge under the composer and the footer,
// and the tail could not be scrolled above the composer because the scroll
// floor sat behind it. These declarations are the containment contract.
describe("transcript box containment (styles.css)", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");

  it("clamps the chat transcript and its scroller to the pane's grid row", () => {
    const section = css.match(/^\.transcript-chat \{([^}]*)\}/m)[1];
    expect(section).toMatch(/min-height:\s*0/);
    expect(section).toMatch(/max-height:\s*100%/);
    const box = css.match(/^\.transcript-scrollbox \{([^}]*)\}/m)[1];
    expect(box).toMatch(/position:\s*relative/);
    expect(box).toMatch(/max-height:\s*100%/);
  });
});

describe("scroll-pin state machine (state/scroll-pin.js)", () => {
  it("re-arm requires intent too: an intent-less arrival near the bottom holds state", () => {
    const pin = createScrollPin();
    const list = fakeList({ scrollHeight: 5000, scrollTop: 4500, clientHeight: 500 });
    // Released earlier (a user scroll up); a layout shift then walks the
    // view into the near-bottom zone with no input — the pin must stay
    // released (that silent re-arm was the mid-read yank to the bottom).
    pin.enabled = false;
    expect(pin.handleScroll(list)).toBe("stayed-released");
    expect(pin.enabled).toBe(false);
    // With a live latch the same geometry re-arms (the user scrolled back).
    pin.armIntent();
    expect(pin.handleScroll(list)).toBe("armed");
    expect(pin.enabled).toBe(true);
    // An own snap (pin enabled, no intent) is a no-op hold.
    pin._intentUntil = 0;
    expect(pin.handleScroll(list)).toBe("held");
    expect(pin.enabled).toBe(true);
  });

  it("the intent latch expires, so a late programmatic scroll cannot release", () => {
    const pin = createScrollPin({ intentLatchMs: 50 });
    const list = fakeList({ scrollHeight: 5000, scrollTop: 1000, clientHeight: 500 });
    const t0 = 1_000_000;
    pin.armIntent(t0);
    expect(pin.handleScroll(list, t0 + 10)).toBe("released");
    pin.enabled = true;
    // 200ms later the latch is spent — the same geometry now holds.
    expect(pin.handleScroll(list, t0 + 200)).toBe("held");
    expect(pin.enabled).toBe(true);
  });

  it("a scrollbar drag holds intent until pointerup regardless of duration", () => {
    const pin = createScrollPin();
    const list = fakeList({ scrollHeight: 5000, scrollTop: 1000, clientHeight: 500 });
    pin.beginScrollbarDrag();
    expect(pin.handleScroll(list, 0)).toBe("released");
    expect(pin.handleScroll(list, 10_000)).toBe("released"); // still dragging
    pin.endScrollbarDrag();
    // The pin stays released (the earlier user scroll did that) — the point
    // is the drag expiry returns to the hold semantics, never a spurious
    // new release.
    expect(pin.handleScroll(list, 10_001)).toBe("stayed-released");
  });

  it("a view change re-pins; isScrollIntentKey covers scroll keys only", () => {
    const pin = createScrollPin();
    pin.enabled = false;
    pin.viewChanged("chat|chat|s2");
    expect(pin.enabled).toBe(true);
    expect(pin.viewChanged("chat|chat|s2")).toBe(false);
    for (const key of [" ", "PageUp", "PageDown", "Home", "End", "ArrowUp", "ArrowDown"]) {
      expect(isScrollIntentKey(key)).toBe(true);
    }
    for (const key of ["a", "Enter", "Escape", "Shift"]) {
      expect(isScrollIntentKey(key)).toBe(false);
    }
  });
});

describe("pinned snap write discipline (the at-rest jitter contract)", () => {
  it("writes scrollTop only while the floor is new: at rest, paints never rewrite it", () => {
    const rafs = [];
    const originalRaf = global.requestAnimationFrame;
    global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
    let list;
    try {
      const root = mountChat();
      rafs.splice(0).forEach((frame) => frame());
      list = root.querySelector(".message-list");
      stubTranscriptLayout(list, { "msg-1": 0, "msg-2": 400 });
      renderTranscript();
      rafs.splice(0).forEach((frame) => frame());
      // First snap on the stubbed floor: the floor is new, so the write lands.
      expect(list.scrollTop).toBe(5000);
      // A view resting a hair short of the floor (fractional real floor vs
      // integer scrollHeight: the engine landed 1px under) must NOT be yanked
      // the remaining pixel by later at-rest paints — each redundant
      // re-clamp lands a hair differently, which reads as the transcript
      // jerking up a pixel while nothing streams. The memoized floor means
      // no write until content actually grows.
      list.scrollTop = 4999;
      for (let i = 0; i < 3; i++) {
        renderTranscript();
        rafs.splice(0).forEach((frame) => frame());
      }
      expect(list.scrollTop).toBe(4999);
      // Growth is still followed: the floor rises, the snap writes again.
      Object.defineProperty(list, "scrollHeight", { value: 5200, configurable: true });
      renderTranscript();
      rafs.splice(0).forEach((frame) => frame());
      expect(list.scrollTop).toBe(5200);
    } finally {
      if (list) restoreListGeometry(list);
      global.requestAnimationFrame = originalRaf;
    }
  });

  it("still snaps when content grows past the memoized floor", () => {
    const rafs = [];
    const originalRaf = global.requestAnimationFrame;
    global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
    let list;
    try {
      const root = mountChat();
      rafs.splice(0).forEach((frame) => frame());
      list = root.querySelector(".message-list");
      stubTranscriptLayout(list, { "msg-1": 0, "msg-2": 400 });
      renderTranscript();
      rafs.splice(0).forEach((frame) => frame());
      expect(list.scrollTop).toBe(5000);
      // Streaming growth: the floor rises, the snap follows it.
      Object.defineProperty(list, "scrollHeight", { value: 5200, configurable: true });
      renderTranscript();
      rafs.splice(0).forEach((frame) => frame());
      expect(list.scrollTop).toBe(5200);
    } finally {
      if (list) restoreListGeometry(list);
      global.requestAnimationFrame = originalRaf;
    }
  });

  it("follows a SHRUNK floor — the memo tracks the content, not our writes", () => {
    const rafs = [];
    const originalRaf = global.requestAnimationFrame;
    global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
    let list;
    try {
      const root = mountChat();
      rafs.splice(0).forEach((frame) => frame());
      list = root.querySelector(".message-list");
      stubTranscriptLayout(list, { "msg-1": 0, "msg-2": 400 });
      renderTranscript();
      rafs.splice(0).forEach((frame) => frame());
      expect(list.scrollTop).toBe(5000);
      // The content SHRINKS by a line (a trace folding, the streaming tail
      // settling into its parsed form, an image swapping in). A memo left at
      // the old high-water mark would then ignore every later growth until
      // the height re-exceeded 5000 — the pinned view sits short of the tail
      // and hops down to catch up. The memo follows the shrink, so the next
      // growth BELOW the old height still snaps in one write.
      Object.defineProperty(list, "scrollHeight", { value: 4960, configurable: true });
      renderTranscript();
      rafs.splice(0).forEach((frame) => frame());
      expect(list.scrollTop).toBe(4960);
      // Growth BELOW the old high-water still reaches the new floor — as an
      // eased follow now (a small rise is streaming growth): the target is
      // the new floor, so the memo's convergence survives the easing change.
      const eased = [];
      const originalScrollTo = list.scrollTo;
      list.scrollTo = (opts) => eased.push(opts);
      Object.defineProperty(list, "scrollHeight", { value: 4980, configurable: true });
      renderTranscript();
      rafs.splice(0).forEach((frame) => frame());
      expect(eased).toEqual([{ top: 4480, behavior: "smooth" }]);
      list.scrollTo = originalScrollTo;
    } finally {
      if (list) restoreListGeometry(list);
      global.requestAnimationFrame = originalRaf;
    }
  });

  it("an intent arrival back at the bottom re-spends the memo so the view converges", () => {
    const rafs = [];
    const originalRaf = global.requestAnimationFrame;
    global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
    let list;
    try {
      const root = mountChat();
      rafs.splice(0).forEach((frame) => frame());
      list = root.querySelector(".message-list");
      stubTranscriptLayout(list, { "msg-1": 0, "msg-2": 400 });
      renderTranscript();
      rafs.splice(0).forEach((frame) => frame());
      expect(list.scrollTop).toBe(5000);
      // The operator scrolls up to read (release)…
      list.scrollTop = 1000;
      transcriptPin.armIntent();
      expect(handleTranscriptScroll(list)).toBe("released");
      // …then wheels back down, their flick stopping inside the near-bottom
      // zone short of the exact floor: the pin re-arms mid-zone.
      list.scrollTop = 4450;
      transcriptPin.armIntent();
      expect(handleTranscriptScroll(list)).toBe("armed");
      // No growth happened, but the next paint must still land on the bottom —
      // the armed result spent the floor memo.
      renderTranscript();
      rafs.splice(0).forEach((frame) => frame());
      expect(list.scrollTop).toBe(5000);
    } finally {
      if (list) restoreListGeometry(list);
      global.requestAnimationFrame = originalRaf;
    }
  });
});

describe("transcript resize observation (the pin's growth sensor)", () => {
  class ResizeObserverStub {
    constructor(callback) { ResizeObserverStub.lastCallback = callback; }
    observe(target) { ResizeObserverStub.observed.add(target); }
    disconnect() { ResizeObserverStub.observed.clear(); }
  }
  ResizeObserverStub.observed = new Set();

  it("observes the last keyed content block, never the jump pill", () => {
    const original = global.ResizeObserver;
    resetTranscriptObserverForTest();
    global.ResizeObserver = ResizeObserverStub;
    try {
      const rafs = [];
      const originalRaf = global.requestAnimationFrame;
      global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
      try {
        const root = mountChat();
        rafs.splice(0).forEach((frame) => frame());
        const list = root.querySelector(".message-list");
        const pill = root.querySelector("[data-jump-latest]");
        const lastMessage = list.querySelector('[data-tkey="msg-2"]');
        expect(ResizeObserverStub.observed.has(list)).toBe(true);
        expect(ResizeObserverStub.observed.has(lastMessage)).toBe(true);
        // The rail frames the scroll column from outside it, so its box tracks
        // pin visibility, not content growth — observing it double-books every
        // pin flip and misses the real tail.
        expect(pill).not.toBeNull();
        expect(ResizeObserverStub.observed.has(pill)).toBe(false);
      } finally {
        global.requestAnimationFrame = originalRaf;
      }
    } finally {
      global.ResizeObserver = original;
      resetTranscriptObserverForTest();
    }
  });

  it("an observation whose height didn't move schedules no snap", () => {
    const original = global.ResizeObserver;
    resetTranscriptObserverForTest();
    global.ResizeObserver = ResizeObserverStub;
    try {
      const rafs = [];
      const originalRaf = global.requestAnimationFrame;
      global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
      try {
        const root = mountChat();
        rafs.splice(0).forEach((frame) => frame());
        const list = root.querySelector(".message-list");
        const tail = list.querySelector('[data-tkey="msg-2"]');
        // The tail grows for real: one snap frame is scheduled and lands.
        ResizeObserverStub.lastCallback([
          { target: tail, contentRect: { height: 300 }, borderBoxSize: [{ blockSize: 300 }] },
        ]);
        rafs.splice(0).forEach((frame) => frame());
        // A re-report of the same height (width churn, sub-pixel wobble) must
        // not re-run the snap pipeline — the observer exists for growth.
        let scheduled = 0;
        global.requestAnimationFrame = (cb) => { scheduled += 1; return 0; };
        ResizeObserverStub.lastCallback([
          { target: tail, contentRect: { height: 300 }, borderBoxSize: [{ blockSize: 300 }] },
        ]);
        expect(scheduled).toBe(0);
      } finally {
        global.requestAnimationFrame = originalRaf;
      }
    } finally {
      global.ResizeObserver = original;
      resetTranscriptObserverForTest();
    }
  });
});

describe("transcript reading position (state/reading-anchor.js)", () => {
  it("a released transcript holds its reading position when a banner mounts above it", () => {
    const rafs = [];
    const originalRaf = global.requestAnimationFrame;
    global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
    let list;
    try {
      const root = mountChat();
      // Settle the boot paint inside the collector: a frame that runs after
      // the stubbing would read the first view change of the run and re-pin.
      rafs.splice(0).forEach((frame) => frame());
      list = root.querySelector(".message-list");
      const view = stubTranscriptLayout(list, { "msg-1": 0, "msg-2": 400 });
      // The operator scrolls up to read: the pin releases and the block they
      // are on becomes the anchor.
      transcriptPin.armIntent();
      expect(handleTranscriptScroll(list)).toBe("released");
      expect(readingAnchor.blockKey).toBe("msg-1");
      expect(blockViewportTop(list, "msg-1")).toBe(100);
      // The reader has settled: the gesture's intent latch has expired, so the
      // view is theirs to hold rather than something a paint may steer.
      transcriptPin._intentUntil = 0;
      // An alert row mounts in the workspace grid above the transcript, which
      // moves the whole transcript box — and the text in it — 64px down the
      // screen. Nothing about that is the operator's doing, and the view
      // scrolling back up is the only thing that puts their sentence back.
      view.listTop += 64;
      renderChat();
      rafs.splice(0).forEach((frame) => frame());
      expect(blockViewportTop(list, "msg-1")).toBe(100);
      expect(list.scrollTop).toBe(64);
      // Still reading, not yanked: the pin is released and ↓ is the way down.
      expect(transcriptPin.enabled).toBe(false);
      expect(root.querySelector("[data-jump-latest]").hidden).toBe(false);
    } finally {
      if (list) restoreListGeometry(list);
      global.requestAnimationFrame = originalRaf;
    }
  });

  it("a pinned transcript still follows the tail through the same shift", () => {
    const rafs = [];
    const originalRaf = global.requestAnimationFrame;
    global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
    let list;
    try {
      const root = mountChat();
      rafs.splice(0).forEach((frame) => frame());
      list = root.querySelector(".message-list");
      const view = stubTranscriptLayout(list, { "msg-1": 0, "msg-2": 400 });
      view.listTop += 64;
      renderChat();
      rafs.splice(0).forEach((frame) => frame());
      // The reading anchor never competes with the pin: a pinned view has no
      // reading position to keep, so the newest content still wins.
      expect(transcriptPin.enabled).toBe(true);
      expect(list.scrollTop).toBe(5000);
      expect(readingAnchor.hasAnchor()).toBe(false);
    } finally {
      if (list) restoreListGeometry(list);
      global.requestAnimationFrame = originalRaf;
    }
  });

  it("a released transcript is untouched while the operator's own gesture runs", () => {
    const rafs = [];
    const originalRaf = global.requestAnimationFrame;
    global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
    let list;
    try {
      const root = mountChat();
      rafs.splice(0).forEach((frame) => frame());
      list = root.querySelector(".message-list");
      const view = stubTranscriptLayout(list, { "msg-1": 0, "msg-2": 400 });
      transcriptPin.armIntent();
      handleTranscriptScroll(list);
      // Mid-wheel: the operator's scroll owns the view, so a paint landing
      // here must not steer it out from under them. The intent scroll that
      // follows recaptures the anchor at wherever they settle.
      view.listTop += 64;
      renderChat();
      rafs.splice(0).forEach((frame) => frame());
      expect(list.scrollTop).toBe(0);
      expect(blockViewportTop(list, "msg-1")).toBe(164);
    } finally {
      if (list) restoreListGeometry(list);
      global.requestAnimationFrame = originalRaf;
    }
  });
});

// Stub geometry for a mounted list: each keyed block reports a viewport rect
// derived from the list's own scroll offset (a scrollTop write moves it, as in
// a browser), and `listTop` is handed back so a test can push the transcript
// down the way a banner mounting above it does. happy-dom has no layout
// engine, so these are the numbers the reading anchor actually measures.
function stubTranscriptLayout(list, blockTops) {
  const view = { listTop: 100 };
  Object.defineProperty(list, "clientHeight", { value: 500, configurable: true });
  Object.defineProperty(list, "scrollHeight", { value: 5000, configurable: true });
  list.scrollTop = 0;
  Object.defineProperty(list, "getBoundingClientRect", {
    configurable: true,
    value: () => ({ top: view.listTop, bottom: view.listTop + 500, height: 500 }),
  });
  for (const child of list.children) {
    const contentTop = blockTops[child.getAttribute("data-tkey")];
    if (contentTop === undefined) continue;
    const top = () => view.listTop + contentTop - list.scrollTop;
    Object.defineProperty(child, "getBoundingClientRect", {
      configurable: true,
      value: () => ({ top: top(), bottom: top() + 200, height: 200 }),
    });
  }
  return view;
}

// Where the block named `key` sits on screen right now.
function blockViewportTop(list, key) {
  const block = list.querySelector(`[data-tkey="${key}"]`);
  return block ? block.getBoundingClientRect().top : null;
}

// The mounted list element is shared across the file's tests (morphdom
// reuses it), so a stubbed scrollHeight/clientHeight must be dropped again —
// a later test's boot snap would otherwise memoize this test's leaked floor
// and skip its own first write.
function restoreListGeometry(list) {
  delete list.scrollHeight;
  delete list.clientHeight;
  list.scrollTop = 0;
}

function mountChat() {
  state.history = [
    { id: 1, role: "user", content: "hello", timestamp: "2026-06-20T01:00:00Z" },
    { id: 2, role: "assistant", content: "hi there", timestamp: "2026-06-20T01:00:01Z" },
  ];
  renderChat();
  return chat;
}

describe("pinned snap easing — small growth glides, everything else lands in one write", () => {
  it("never eases against a live gesture — the wheel owns the viewport", () => {
    expect(pinnedSnapMode({ delta: 20, smoothAllowed: true, gestureLive: true })).toBe("instant");
    expect(pinnedSnapMode({ delta: 20, smoothAllowed: true, gestureLive: false })).toBe("smooth");
  });

  it("eases only a small floor rise, and only when motion is allowed", () => {
    // Streaming growth is a line or two per paint: the follow eases instead
    // of teleporting, which is what "smooth scrolling" means on a transcript.
    expect(pinnedSnapMode({ delta: 24, smoothAllowed: true })).toBe("smooth");
    expect(pinnedSnapMode({ delta: SMOOTH_SNAP_MAX_PX, smoothAllowed: true })).toBe("smooth");
    // Big deltas (bulk paste, finalize swap, catch-up) must never visibly lag
    // the burst; shrinks are re-clamps, not motion; first placement (no memo)
    // and a no-move floor write nothing eased either.
    expect(pinnedSnapMode({ delta: SMOOTH_SNAP_MAX_PX + 1, smoothAllowed: true })).toBe("instant");
    expect(pinnedSnapMode({ delta: 900, smoothAllowed: true })).toBe("instant");
    expect(pinnedSnapMode({ delta: -60, smoothAllowed: true })).toBe("instant");
    expect(pinnedSnapMode({ delta: 0, smoothAllowed: true })).toBe("instant");
    // Either ambient motion gate (Reduce Motion, [data-animations="off"])
    // pins the follow instant — the scroll follow is motion.
    expect(pinnedSnapMode({ delta: 24, smoothAllowed: false })).toBe("instant");
  });

  it("writes an eased scrollTo on small growth, a direct scrollTop on placement", () => {
    const rafs = [];
    const originalRaf = global.requestAnimationFrame;
    global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
    let list;
    try {
      const root = mountChat();
      rafs.splice(0).forEach((frame) => frame());
      list = root.querySelector(".message-list");
      const eased = [];
      list.scrollTo = (opts) => eased.push(opts);
      Object.defineProperty(list, "scrollHeight", { value: 5000, configurable: true });
      Object.defineProperty(list, "clientHeight", { value: 500, configurable: true });
      Object.defineProperty(list, "scrollTop", { value: 0, writable: true, configurable: true });
      // First snap places the view (memo empty → delta 0): one instant write.
      renderTranscript();
      rafs.splice(0).forEach((frame) => frame());
      expect(list.scrollTop).toBe(5000);
      expect(eased).toEqual([]);
      // Streaming growth of 40px: the follow eases to the new floor and the
      // eased write owns the pixels — no competing direct write.
      Object.defineProperty(list, "scrollHeight", { value: 5040, configurable: true });
      renderTranscript();
      rafs.splice(0).forEach((frame) => frame());
      expect(eased).toEqual([{ top: 4540, behavior: "smooth" }]);
      // A shrink (a trace folding) is a re-clamp: instant again, memo follows down.
      Object.defineProperty(list, "scrollHeight", { value: 4600, configurable: true });
      renderTranscript();
      rafs.splice(0).forEach((frame) => frame());
      expect(list.scrollTop).toBe(4600);
      expect(eased).toEqual([{ top: 4540, behavior: "smooth" }]);
    } finally {
      if (list) restoreListGeometry(list);
      global.requestAnimationFrame = originalRaf;
    }
  });
});
