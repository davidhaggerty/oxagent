// Density is the chat-layout axis, orthogonal to the dark/light color theme.
// "terminal" = flat blocks; "classic" = rounded bubbles + avatars.
// Mirrors the theme.test.js contract (data-attribute on <html>, localStorage
// persistence, state slice) so the two stay symmetrical.

import { describe, it, expect, beforeEach } from "vitest";

const { state, applyDensity } = await import("../state.js");

describe("applyDensity", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("sets the data-density attribute on the document root", () => {
    applyDensity("classic");
    expect(document.documentElement.dataset.density).toBe("classic");
    applyDensity("terminal");
    expect(document.documentElement.dataset.density).toBe("terminal");
  });

  it("persists the density to localStorage", () => {
    applyDensity("classic");
    expect(localStorage.getItem("oxagent.density")).toBe("classic");
  });

  it("updates state.density", () => {
    applyDensity("classic");
    expect(state.density).toBe("classic");
    applyDensity("terminal");
    expect(state.density).toBe("terminal");
  });

  it("normalizes unknown values to terminal (the safe default)", () => {
    applyDensity("something-bogus");
    expect(state.density).toBe("terminal");
    expect(document.documentElement.dataset.density).toBe("terminal");
  });

  it("falls back to current state.density when called with no argument", () => {
    state.density = "terminal";
    applyDensity();
    expect(state.density).toBe("terminal");
    expect(localStorage.getItem("oxagent.density")).toBe("terminal");
    expect(document.documentElement.dataset.density).toBe("terminal");
  });
});

describe("density × theme orthogonality", () => {
  it("density and theme vary independently without one clobbering the other", async () => {
    const { applyTheme } = await import("../state.js");
    localStorage.clear();
    applyTheme("light");
    applyDensity("classic");
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(document.documentElement.dataset.density).toBe("classic");
    // Flipping theme must not reset density, and vice versa.
    applyTheme("dark");
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(document.documentElement.dataset.density).toBe("classic");
    applyDensity("terminal");
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(document.documentElement.dataset.density).toBe("terminal");
  });
});

describe("set-density action", () => {
  it("dispatches applyDensity from the data-density attribute", async () => {
    // The handler lives in the shell-domain clicks map; invoke it directly to
    // avoid wiring a synthetic DOM event through the global dispatcher.
    const { clicks } = await import("../actions/shell.js");
    expect(typeof clicks["set-density"]).toBe("function");
    clicks["set-density"]({ target: { dataset: { density: "classic" } } });
    expect(state.density).toBe("classic");
    expect(localStorage.getItem("oxagent.density")).toBe("classic");
  });
});
