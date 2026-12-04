// placeFloatingDropdown's inline maxWidth beats any stylesheet cap, so the
// placement must re-apply the container's CSS max-width itself — the slash and
// file-mention listboxes carry per-surface caps there (one long skill
// description or file path must not stretch the menu to the viewport edge).

import { describe, it, expect, beforeEach } from "vitest";
import { placeFloatingDropdown } from "../render/_internal.js";

const viewportBound = (left) => Math.max(120, window.innerWidth - left - 8);

function mount(css) {
  if (css) {
    const style = document.createElement("style");
    style.dataset.testCap = "1";
    style.textContent = css;
    document.head.appendChild(style);
  }
  const dd = document.createElement("div");
  dd.id = "dd";
  document.body.appendChild(dd);
  return dd;
}

beforeEach(() => {
  document.getElementById("dd")?.remove();
  document.querySelectorAll("style[data-test-cap]").forEach((s) => s.remove());
});

describe("placeFloatingDropdown — CSS width cap", () => {
  it("honors the container's max-width cap over the viewport bound", () => {
    // Authored inline because happy-dom's style/computed layers don't resolve
    // min() expressions; in the browser the same cap resolves from the
    // stylesheet rule the listboxes carry.
    const dd = mount();
    dd.style.maxWidth = "420px";
    placeFloatingDropdown(dd, { left: 100, anchorTop: 300, anchorBottom: 340 });
    expect(Number.parseFloat(dd.style.maxWidth)).toBe(Math.min(420, viewportBound(100)));
  });

  it("stays viewport-bounded when no CSS cap is set", () => {
    const dd = mount();
    placeFloatingDropdown(dd, { left: 100, anchorTop: 300, anchorBottom: 340 });
    expect(Number.parseFloat(dd.style.maxWidth)).toBe(viewportBound(100));
  });

  it("never lets the cap exceed the viewport bound", () => {
    const dd = mount("#dd { max-width: 5000px; }");
    placeFloatingDropdown(dd, { left: 100, anchorTop: 300, anchorBottom: 340 });
    expect(Number.parseFloat(dd.style.maxWidth)).toBe(viewportBound(100));
  });
});
