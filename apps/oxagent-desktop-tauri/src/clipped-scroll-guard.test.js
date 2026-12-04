// The clipped-shell scroll guard: iOS's focus/keyboard scroll walk leaves
// non-zero scrollLeft on overflow:hidden ancestors (the workspace paints
// shifted with controls clipped mid-glyph and nothing restores it). The guard
// zeros the guarded shells on sight — and ONLY them, so intentional
// horizontal scrolling (a wide code block inside its own `pre`) survives.

import { describe, it, expect, afterEach } from "vitest";
import { initClippedScrollGuard, resetClippedScrollGuardForTest } from "./clipped-scroll-guard.js";

function scrolled(element, left) {
  element.scrollLeft = left;
  element.dispatchEvent(new Event("scroll"));
  return element.scrollLeft;
}

afterEach(() => {
  document.body.innerHTML = "";
  resetClippedScrollGuardForTest();
});

describe("clipped-scroll-guard", () => {
  it("zeros a stray scrollLeft on each guarded shell", () => {
    initClippedScrollGuard();
    for (const className of ["app-shell", "chat-workspace", "transcript-chat", "message-list"]) {
      const shell = document.createElement("div");
      shell.className = className;
      document.body.append(shell);
      expect(scrolled(shell, 90), className).toBe(0);
    }
  });

  it("leaves intentional horizontal scroll on ordinary elements alone", () => {
    initClippedScrollGuard();
    const codeBlock = document.createElement("pre");
    document.body.append(codeBlock);
    expect(scrolled(codeBlock, 120)).toBe(120);
  });

  it("zeros the document scroller without touching its scrollTop", () => {
    initClippedScrollGuard();
    const scroller = document.scrollingElement ?? document.documentElement;
    scroller.scrollLeft = 40;
    scroller.scrollTop = 200;
    document.dispatchEvent(new Event("scroll"));
    expect(scroller.scrollLeft).toBe(0);
    expect(scroller.scrollTop).toBe(200);
  });
});
