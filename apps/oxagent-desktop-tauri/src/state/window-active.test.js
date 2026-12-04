// Window active↔inactive citizenship (HIG macOS app-interactions): the
// `<html data-window-inactive>` presentation flag flips on window blur/focus
// so chrome CSS can de-emphasize. Pure presentation state — the contract is
// just the attribute round-trip; the dimming itself is CSS (styles.css).

import { describe, it, expect } from "vitest";
import "../test/_harness.js";
import "../state.js";

describe("window inactive state", () => {
  it("marks <html> inactive on window blur and restores on focus", () => {
    const html = document.documentElement;
    expect(html.hasAttribute("data-window-inactive")).toBe(false);
    window.dispatchEvent(new Event("blur"));
    expect(html.hasAttribute("data-window-inactive")).toBe(true);
    window.dispatchEvent(new Event("focus"));
    expect(html.hasAttribute("data-window-inactive")).toBe(false);
  });

  it("survives repeated blur events without toggling off", () => {
    const html = document.documentElement;
    window.dispatchEvent(new Event("blur"));
    window.dispatchEvent(new Event("blur"));
    expect(html.hasAttribute("data-window-inactive")).toBe(true);
    window.dispatchEvent(new Event("focus"));
    expect(html.hasAttribute("data-window-inactive")).toBe(false);
  });
});
