// Interface zoom (Settings → Appearance → Text size, ⌘+/⌘−/⌘0). The factor
// rides the same shape as the other appearance axes — a state slice, a
// localStorage key, an apply*() that owns both — so it is exercised against the
// same contract as theme/density, plus the clamp and the two key faces.
//
// The zoom itself is a native webview page zoom, which no unit test can
// observe: what is pinned here is everything the app owns — the stored factor,
// its range, and which key events reach the handler at all.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { readFileSync } from "node:fs";
import { state, modal } from "./_harness.js";
import { applyUiScale, stepUiScale, resetUiScale, UI_SCALE_MIN, UI_SCALE_MAX } from "../state.js";
import { closeModal } from "../render/_internal.js";
import "../actions.js";

// The scale bounds are read while the `state` literal initializes (the stored
// factor is clamped on read), so they must be declared ABOVE that literal. A
// const sitting below it is still in its temporal dead zone when the literal
// runs — the whole module graph dies at boot on every launch after the first
// (the first boot persists a factor; the second clamps a real value). The
// bundled build reorders declarations, so `web:build` and this suite's
// transform both mask the order — the source layout is the only unit-level
// place the contract can hold.
const coreSrc = readFileSync(import.meta.dirname + "/../state/core.js", "utf8");

function keydown(key, { meta = false, ctrl = false } = {}) {
  // Dispatched on <body> so the handler's "is the user typing?" check sees a
  // non-input target, exactly as a real keystroke outside the composer does.
  // `cancelable` is what makes preventDefault observable here — the handler's
  // claim on the key is part of the contract in the web build's test below.
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, metaKey: meta, ctrlKey: ctrl });
  document.body.dispatchEvent(event);
  return event;
}

describe("interface scale at boot", () => {
  it("declares the scale bounds above the state literal that clamps against them", () => {
    const bounds = coreSrc.indexOf("export const UI_SCALE_MIN");
    const literal = coreSrc.indexOf("export const state = {");
    expect(bounds).toBeGreaterThanOrEqual(0);
    expect(literal).toBeGreaterThanOrEqual(0);
    expect(bounds).toBeLessThan(literal);
  });

  it("resolves to a factor in range and writes it back", () => {
    // core.js applies the stored scale at module init, like the theme, so the
    // first paint after a relaunch is already the right size. The setup
    // polyfill installs an empty store before this module loads, so the value
    // on show is the resolved default — and it must be persisted, not implied.
    expect(typeof state.uiScale).toBe("number");
    expect(state.uiScale).toBeGreaterThanOrEqual(UI_SCALE_MIN);
    expect(state.uiScale).toBeLessThanOrEqual(UI_SCALE_MAX);
    expect(localStorage.getItem("oxagent.uiScale")).toBe(String(state.uiScale));
  });
});

describe("applyUiScale", () => {
  beforeEach(() => localStorage.clear());

  it("writes the factor to state and localStorage", () => {
    applyUiScale(1.25);
    expect(state.uiScale).toBe(1.25);
    expect(localStorage.getItem("oxagent.uiScale")).toBe("1.25");
  });

  it("clamps to the range the stepper can leave", () => {
    applyUiScale(9);
    expect(state.uiScale).toBe(UI_SCALE_MAX);
    applyUiScale(0.01);
    expect(state.uiScale).toBe(UI_SCALE_MIN);
  });

  it("falls back to 100% for a junk factor", () => {
    applyUiScale("wide");
    expect(state.uiScale).toBe(1);
  });

  it("falls back to the current factor when called with no argument", () => {
    applyUiScale(1.4);
    applyUiScale();
    expect(state.uiScale).toBe(1.4);
  });
});

describe("stepping", () => {
  beforeEach(() => localStorage.clear());

  it("moves one notch in the given direction", () => {
    applyUiScale(1);
    stepUiScale(1);
    expect(state.uiScale).toBeCloseTo(1.1, 10);
    stepUiScale(-1);
    expect(state.uiScale).toBe(1);
  });

  it("does not drift across repeated steps", () => {
    // 1 + 0.1 × 3 is 1.3000000000000003 in binary floating point. Left
    // unrounded that still PAINTS 130%, but it would not compare equal to a
    // stored 1.3 — so a stepped-then-reset factor and a clicked one would land
    // in different states that look identical on screen.
    applyUiScale(1);
    for (let i = 0; i < 3; i += 1) stepUiScale(1);
    expect(state.uiScale).toBe(1.3);
    expect(localStorage.getItem("oxagent.uiScale")).toBe("1.3");
  });

  it("stops at the floor and at the ceiling", () => {
    applyUiScale(UI_SCALE_MIN);
    stepUiScale(-1);
    expect(state.uiScale).toBe(UI_SCALE_MIN);
    applyUiScale(UI_SCALE_MAX);
    stepUiScale(1);
    expect(state.uiScale).toBe(UI_SCALE_MAX);
  });

  it("resets to 100%", () => {
    applyUiScale(1.6);
    resetUiScale();
    expect(state.uiScale).toBe(1);
  });
});

describe("zoom keys", () => {
  // The keys are bound only where the native zoom exists; the browser build's
  // case is pinned below. The harness loads with no Tauri internals, so the
  // desktop shape is asserted explicitly rather than inherited.
  beforeEach(() => {
    localStorage.clear();
    applyUiScale(1);
    state.webMode = false;
  });

  it("steps in and out, and ⌘0 resets", () => {
    keydown("=", { meta: true });
    expect(state.uiScale).toBeCloseTo(1.1, 10);
    keydown("=", { meta: true });
    expect(state.uiScale).toBeCloseTo(1.2, 10);
    keydown("-", { meta: true });
    expect(state.uiScale).toBeCloseTo(1.1, 10);
    keydown("0", { meta: true });
    expect(state.uiScale).toBe(1);
  });

  it("accepts the shifted and numpad faces of the same gesture", () => {
    // A US layout needs Shift for "+" and "_"; the numpad reports Add/Subtract.
    // All of them are the operator reaching for the same two gestures.
    keydown("+", { meta: true });
    expect(state.uiScale).toBeCloseTo(1.1, 10);
    keydown("_", { ctrl: true });
    expect(state.uiScale).toBe(1);
    keydown("Add", { meta: true });
    expect(state.uiScale).toBeCloseTo(1.1, 10);
    keydown("Subtract", { meta: true });
    expect(state.uiScale).toBe(1);
  });

  it("claims the keystroke, so nothing downstream sees it", () => {
    expect(keydown("=", { meta: true }).defaultPrevented).toBe(true);
    expect(keydown("0", { meta: true }).defaultPrevented).toBe(true);
  });

  it("leaves the keys to the host browser in the web build", () => {
    // There the browser's own zoom already scales the page; eating the keys
    // would break the one zoom the operator actually has.
    state.webMode = true;
    const event = keydown("=", { meta: true });
    expect(event.defaultPrevented).toBe(false);
    expect(state.uiScale).toBe(1);
  });

  it("ignores the bare keys, so a typed minus stays a typed minus", () => {
    keydown("-");
    expect(state.uiScale).toBe(1);
  });
});

describe("set-ui-scale action", () => {
  it("steps, resets, and persists from the data-scale attribute", async () => {
    // The handler lives in the shell-domain clicks map; invoke it directly to
    // avoid wiring a synthetic DOM event through the global dispatcher.
    const { clicks } = await import("../actions/shell.js");
    expect(typeof clicks["set-ui-scale"]).toBe("function");
    applyUiScale(1);
    clicks["set-ui-scale"]({ target: { dataset: { scale: "up" } } });
    expect(state.uiScale).toBeCloseTo(1.1, 10);
    clicks["set-ui-scale"]({ target: { dataset: { scale: "down" } } });
    expect(state.uiScale).toBe(1);
    applyUiScale(1.5);
    clicks["set-ui-scale"]({ target: { dataset: { scale: "reset" } } });
    expect(state.uiScale).toBe(1);
    expect(localStorage.getItem("oxagent.uiScale")).toBe("1");
  });
});

describe("the Settings → Appearance stepper", () => {
  beforeEach(() => {
    if (modal.open) closeModal();
    document.querySelector("#modalContent").innerHTML = "";
  });

  it("renders the live percent and the three controls", async () => {
    const { settingsModal } = await import("../render/providers.js");
    applyUiScale(1.2);
    settingsModal();
    const control = document.querySelector("#modalContent .ui-scale-control");
    expect(control).toBeTruthy();
    expect(control.querySelector(".ui-scale-value").textContent).toBe("120%");
    expect([...control.querySelectorAll("[data-scale]")].map((b) => b.dataset.scale))
      .toEqual(["down", "up", "reset"]);
    closeModal();
  });

  it("greys out the control that would step past an end", async () => {
    // Two independent paths have to agree about where the ends are: the fresh
    // paint below, and the in-place sync after a step. Teaching only the sync
    // left a modal re-opened at 200% offering a dead "larger" button.
    const { clicks } = await import("../actions/shell.js");
    const { settingsModal } = await import("../render/providers.js");
    applyUiScale(UI_SCALE_MAX);
    settingsModal();
    const atCeiling = () => Object.fromEntries(
      [...document.querySelectorAll("#modalContent [data-scale]")].map((b) => [b.dataset.scale, b.disabled]),
    );
    expect(atCeiling()).toEqual({ down: false, up: true, reset: false });
    // The readout follows a step taken through the key path too, not just a
    // click on the stepper — the modal is not re-rendered on a zoom change.
    clicks["set-ui-scale"]({ target: { dataset: { scale: "reset" } } });
    expect(document.querySelector("#modalContent .ui-scale-value").textContent).toBe("100%");
    expect(atCeiling()).toEqual({ down: false, up: false, reset: true });
    applyUiScale(UI_SCALE_MIN);
    settingsModal();
    expect(atCeiling()).toEqual({ down: true, up: false, reset: false });
    closeModal();
  });
});
