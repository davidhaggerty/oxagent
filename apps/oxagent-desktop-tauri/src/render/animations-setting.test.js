// The animations preference (Settings → Basic): ambient motion accents — the
// thinking spinner, the live thinking-preview shimmer — are optional and ON by
// default. The toggle persists, stamps data-animations on <html> for the CSS
// freeze block, and stays truthful in the open Settings modal after a click.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state } from "../test/_harness.js";
import { applyAnimations } from "../state.js";
import "../actions.js";

beforeEach(() => {
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

afterEach(() => {
  // Leave the world as the rest of the suite expects it: animations on.
  applyAnimations(true);
});

describe("animations preference", () => {
  it("defaults to on and stamps <html> at init", () => {
    expect(state.animations).toBe(true);
    expect(document.documentElement.dataset.animations).toBe("on");
  });

  it("turns off: persists, stamps <html>, and reflects in the Settings modal", async () => {
    const { settingsModal } = await import("./providers.js");
    state.settingsTab = "basic";
    settingsModal();
    const offBtn = document.querySelector('.animations-segment [data-enabled="off"]');
    expect(offBtn).not.toBeNull();
    offBtn.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    expect(state.animations).toBe(false);
    expect(localStorage.getItem("oxagent.animations")).toBe("off");
    expect(document.documentElement.dataset.animations).toBe("off");
    // The open modal's segment re-synced in place (no re-render steals focus).
    expect(offBtn.classList.contains("active")).toBe(true);
    expect(document.querySelector('.animations-segment [data-enabled="on"]').classList.contains("active")).toBe(false);
  });

  it("turns back on from the modal", async () => {
    applyAnimations(false);
    const { settingsModal } = await import("./providers.js");
    state.settingsTab = "basic";
    settingsModal();
    document.querySelector('.animations-segment [data-enabled="on"]')
      .dispatchEvent(new MouseEvent("click", { bubbles: true }));
    expect(state.animations).toBe(true);
    expect(localStorage.getItem("oxagent.animations")).toBe("on");
    expect(document.documentElement.dataset.animations).toBe("on");
  });

  it("coerces the on/off vocabulary (the segment's dataset strings)", () => {
    applyAnimations("off");
    expect(state.animations).toBe(false);
    expect(document.documentElement.dataset.animations).toBe("off");
    applyAnimations("on");
    expect(state.animations).toBe(true);
    expect(document.documentElement.dataset.animations).toBe("on");
  });
});

describe("the CSS freeze block keys off the stamp", () => {
  it("disables the compare panel lift, not just its transition", () => {
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    expect(css).toMatch(/\[data-animations="off"\] \.compare-panel:hover\s*\{[^}]*transform:\s*none;/);
  });

  it("ships an animations-off selector family in the stylesheet", () => {
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    expect(css).toContain('[data-animations="off"]');
  });
});
