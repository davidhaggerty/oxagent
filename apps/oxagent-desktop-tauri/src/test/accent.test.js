import { describe, expect, it, beforeEach } from "vitest";
import { parse, state } from "../test/_harness.js";

const { applyAccent } = await import("../state.js");

beforeEach(() => {
  localStorage.clear();
});

describe("applyAccent", () => {
  it("defaults to the ox orange and stamps data-accent at init", () => {
    // state.js resolved the default at module init; the beforeEach cleared
    // the store, so re-run the no-arg apply to assert persistence too.
    expect(state.accent).toBe("orange");
    applyAccent();
    expect(localStorage.getItem("oxagent.accent")).toBe("orange");
    expect(document.documentElement.dataset.accent).toBe("orange");
  });

  it("stamps and persists a chosen family", () => {
    applyAccent("blue");
    expect(state.accent).toBe("blue");
    expect(localStorage.getItem("oxagent.accent")).toBe("blue");
    expect(document.documentElement.dataset.accent).toBe("blue");
  });

  it("falls back to orange for unknown ids", () => {
    applyAccent("neon");
    expect(state.accent).toBe("orange");
    expect(document.documentElement.dataset.accent).toBe("orange");
  });
});

describe("applyAccent — the custom family", () => {
  it("derives the picked color into inline tokens and persists both keys", () => {
    applyAccent("custom", "#3b82f6");
    expect(state.accent).toBe("custom");
    expect(localStorage.getItem("oxagent.accent")).toBe("custom");
    expect(localStorage.getItem("oxagent.accentCustom")).toBe("#3b82f6");
    expect(state.accentCustom).toBe("#3b82f6");
    expect(document.documentElement.dataset.accent).toBe("custom");
    // The generated family rides as inline properties the sheet's
    // [data-accent="custom"] blocks bind to the shared token names.
    const style = document.documentElement.style;
    for (const name of ["--accent-custom", "--bad-custom", "--good-custom", "--accent-custom-light"]) {
      expect(style.getPropertyValue(name), `${name} stamped`).toMatch(/^#[0-9a-f]{6}$/);
    }
  });

  it("clears the derived tokens when a preset family takes over", () => {
    // An inline property outranks the sheet, so a leftover would silently
    // override the next family's own block.
    applyAccent("custom", "#3b82f6");
    expect(document.documentElement.style.getPropertyValue("--accent-custom")).not.toBe("");
    applyAccent("blue");
    expect(document.documentElement.dataset.accent).toBe("blue");
    expect(document.documentElement.style.getPropertyValue("--accent-custom")).toBe("");
    expect(document.documentElement.style.getPropertyValue("--bad-custom")).toBe("");
  });

  it("falls back to the default when custom carries no usable color", () => {
    applyAccent("custom", "not-a-color");
    expect(state.accent).toBe("orange");
    expect(document.documentElement.dataset.accent).toBe("orange");
    expect(document.documentElement.style.getPropertyValue("--accent-custom")).toBe("");
  });
});

describe("accent picker surface", () => {
  it("renders every family as a swatch with the current one pressed", async () => {
    const { settingsModal } = await import("../render/providers.js");
    state.accent = "purple";
    settingsModal();
    const row = document.querySelector(".accent-swatches");
    expect(row).not.toBeNull();
    const swatches = [...row.querySelectorAll(".accent-swatch")];
    expect(swatches.map((b) => b.dataset.accent)).toEqual([
      "orange", "blue", "purple", "pink", "red", "green", "graphite",
    ]);
    const pressed = swatches.filter((b) => b.getAttribute("aria-pressed") === "true");
    expect(pressed.map((b) => b.dataset.accent)).toEqual(["purple"]);
    // Icon-less color dots still need names for assistive tech.
    for (const b of swatches) expect(b.getAttribute("aria-label")).toMatch(/accent$/);
  });

  it("keys every swatch to the shared set-accent action", async () => {
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    const swatches = [...document.querySelectorAll(".accent-swatch")];
    expect(swatches.length).toBe(7);
    for (const b of swatches) {
      expect(b.dataset.action).toBe("set-accent");
      expect(b.tagName).toBe("BUTTON");
      expect(b.getAttribute("type")).toBe("button");
    }
  });

  it("offers a custom color well beside the presets, wearing its own action", async () => {
    const { settingsModal } = await import("../render/providers.js");
    state.accent = "custom";
    state.accentCustom = "#3b82f6";
    settingsModal();
    const well = document.querySelector(".accent-custom-input");
    expect(well).not.toBeNull();
    // The preset row is not the well: it is a native color input, so it can
    // never be mistaken for one of the seven pressed swatch buttons.
    expect(well.tagName).toBe("INPUT");
    expect(well.getAttribute("type")).toBe("color");
    expect(well.dataset.action).toBe("set-accent-custom");
    expect(well.getAttribute("aria-label")).toBe("Custom accent color");
    // It shows the operator's stored pick and lights up while custom is active.
    expect(well.value).toBe("#3b82f6");
    expect(well.hasAttribute("data-active")).toBe(true);
  });

  it("leaves the preset swatch row at seven when the well is present", async () => {
    const { settingsModal } = await import("../render/providers.js");
    state.accent = "custom";
    settingsModal();
    expect(document.querySelectorAll(".accent-swatch").length).toBe(7);
    expect(document.querySelectorAll(".accent-swatches .accent-custom-input").length).toBe(1);
  });
});
