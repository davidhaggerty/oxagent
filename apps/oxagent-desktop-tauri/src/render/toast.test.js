// Tests for the toast surface (render/_internal.js): identical message+type
// coalesces into one toast with a ×N badge instead of stacking pixel-identical
// entries; distinct messages still stack; dismissal and the bad/good TTL
// distinction survive a coalesced refresh.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state } from "../test/_harness.js";
import { showToast } from "./_internal.js";

beforeEach(() => {
  state.toasts = [];
  document.getElementById("toastContainer")?.remove();
});

afterEach(() => {
  vi.useRealTimers();
});

function renderedToasts() {
  return [...document.querySelectorAll("#toastContainer .toast")];
}

describe("toast coalescing", () => {
  it("a repeat of a visible toast coalesces into one entry with a ×N badge", () => {
    showToast("Feedback note saved.", "good");
    showToast("Feedback note saved.", "good");
    showToast("Feedback note saved.", "good");
    expect(state.toasts.length).toBe(1);
    const toasts = renderedToasts();
    expect(toasts.length).toBe(1);
    expect(toasts[0].querySelector(".toast-count")?.textContent).toBe("×3");
  });

  it("different messages (or types) still stack as separate toasts", () => {
    showToast("Saved.", "good");
    showToast("Saved.", "bad");
    showToast("Something else.", "good");
    expect(state.toasts.length).toBe(3);
    expect(renderedToasts().length).toBe(3);
    // No badge when nothing coalesced.
    renderedToasts().forEach((t) => expect(t.querySelector(".toast-count")).toBeNull());
  });

  it("a coalesced toast moves to the top of the stack", () => {
    showToast("First.", "info");
    showToast("Second.", "info");
    showToast("First.", "info");
    expect(state.toasts.map((t) => t.message)).toEqual(["Second.", "First."]);
  });

  it("the stack cap still backstops distinct-message bursts", () => {
    for (let i = 0; i < 6; i += 1) showToast(`Distinct ${i}.`, "info");
    expect(state.toasts.length).toBe(3);
  });

  it("a coalesced refresh re-arms the dismiss timer (bad outlives a 3s info TTL)", () => {
    vi.useFakeTimers();
    showToast("Gateway down.", "bad");
    vi.advanceTimersByTime(3000);
    // Still alive at 3s — bad toasts dismiss at 5s, not 3s…
    expect(state.toasts.length).toBe(1);
    // …and the repeat at 3s refreshes the timer, so it survives to 7.9s.
    showToast("Gateway down.", "bad");
    vi.advanceTimersByTime(3900);
    expect(state.toasts.length).toBe(1);
    expect(state.toasts[0].count).toBe(2);
    vi.advanceTimersByTime(1100);
    expect(state.toasts.length).toBe(0);
  });

  it("an un-refreshed info toast still dismisses after 3s", () => {
    vi.useFakeTimers();
    showToast("Saved.", "good");
    vi.advanceTimersByTime(2999);
    expect(state.toasts.length).toBe(1);
    vi.advanceTimersByTime(1);
    expect(state.toasts.length).toBe(0);
  });

  it("dismissing a coalesced toast removes it entirely (no zombie count)", () => {
    showToast("Saved.", "good");
    showToast("Saved.", "good");
    const dismiss = renderedToasts()[0].querySelector("[data-dismiss-toast]");
    dismiss.click();
    expect(state.toasts.length).toBe(0);
    expect(renderedToasts().length).toBe(0);
  });

  it("the legacy error type still normalizes to bad and coalesces with bad repeats", () => {
    showToast("Couldn't save.", "error");
    showToast("Couldn't save.", "bad");
    expect(state.toasts.length).toBe(1);
    expect(state.toasts[0].type).toBe("bad");
    expect(state.toasts[0].count).toBe(2);
  });
});
