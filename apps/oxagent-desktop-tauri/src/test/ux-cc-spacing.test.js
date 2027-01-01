// DECK-03 — the Command Center panel's spacing/radius rhythm.
//
// The panel's own section comment promises deliberate density: one rung
// below the app's card rhythm, no accidental extra height. That promise only
// holds while the numeric steps on spacing properties come from the space
// ladder and radii come from the radius ladder. This pin keeps the converted
// sites tokenized and names every literal left behind, so a future edit can
// tell "documented exception" from "new debt" without re-deriving the sweep.
//
// Scope: the panel block only, from its section comment up to the separate
// phone-sheet section. The phone-sheet rules and every other CSS family are
// owned elsewhere.

import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const stylePath = resolve(dirname(fileURLToPath(import.meta.url)), "../styles.css");
const css = readFileSync(stylePath, "utf8");
const PANEL_START = "/* ─── Command Center panel";
const PANEL_END = "/* ─── Command Center on a phone";

function commandCenterPanelCss() {
  const start = css.indexOf(PANEL_START);
  const end = css.indexOf(PANEL_END, start);
  expect(start).toBeGreaterThanOrEqual(0);
  expect(end).toBeGreaterThan(start);
  return css.slice(start, end);
}

// (raw literal, pixel-identical token) — every pair is a conversion this card
// made with NO computed-value change: 8 -> space-4, 6 -> space-3,
// 10 -> space-5 / radius-md, 12 -> space-6, 20 -> space-10, 2 -> space-1.
const CONVERTED = [
  ["gap: 8px", "gap: var(--space-4)"],
  ["padding: 2px 8px", "padding: var(--space-1) var(--space-4)"],
  ["width: 12px", "width: var(--space-6)"],
  ["height: 12px", "height: var(--space-6)"],
  ["padding: 0 6px", "padding: 0 var(--space-3)"],
  ["border-radius: 10px", "border-radius: var(--radius-md)"],
  ["top: 6px", "top: var(--space-3)"],
  ["bottom: 6px", "bottom: var(--space-3)"],
  ["margin-left: 20px", "margin-left: var(--space-10)"],
  ["gap: 6px", "gap: var(--space-3)"],
  ["padding: 2px 6px", "padding: var(--space-1) var(--space-3)"],
  ["gap: 10px", "gap: var(--space-5)"],
];

// Properties measured against a ladder by the census. `font-size` is absent
// on purpose: it answers to --fs-*, not --space-*, and is out of this lane.
const SPACING_OR_RADIUS = new Set([
  "padding", "padding-top", "padding-right", "padding-bottom", "padding-left",
  "margin", "margin-top", "margin-right", "margin-bottom", "margin-left",
  "gap", "row-gap", "column-gap",
  "width", "height", "min-width", "min-height", "max-width", "max-height",
  "top", "bottom", "left", "right", "inset", "border-radius",
]);

// Every px-bearing declaration that survives the sweep, with its site count.
// No exact token exists for any of these: 1px is the documented hairline, 999px
// the declared capsule radius, 3/4/5/7/9/11/12/13/18/76px are off both
// ladders (and 4/8/12px RADIUS has no --radius-* step — the space ladder is
// not a radius ladder). New entries must justify a missing exact token.
const ALLOWED_LITERALS = new Map([
  ["min-height: 18px", 1],
  ["min-width: 76px", 1],
  ["border-radius: 8px", 1],
  ["border-radius: 999px", 5],
  ["border-radius: 0 3px 3px 0", 1],
  ["width: 3px", 1],
  ["border-radius: 4px", 2],
  ["padding: 0 5px", 1],
  ["padding: 1px 7px", 1],
  ["border-radius: 9px", 1],
  ["padding: 11px 13px", 1],
  ["border-radius: 12px", 1],
]);

function pxDeclarations(block) {
  const withoutComments = block.replace(/\/\*[\s\S]*?\*\//g, "");
  const found = new Map();
  for (const declaration of withoutComments.split(/[;{}]/)) {
    const colon = declaration.indexOf(":");
    if (colon < 0) continue;
    const prop = declaration.slice(0, colon).trim();
    const value = declaration.slice(colon + 1).trim();
    if (!SPACING_OR_RADIUS.has(prop) || !/\d+px/.test(value)) continue;
    const key = `${prop}: ${value}`;
    found.set(key, (found.get(key) ?? 0) + 1);
  }
  return found;
}

describe("Command Center spacing tokens", () => {
  it("spends the token ladder wherever an exact pixel value exists", () => {
    const block = commandCenterPanelCss();
    for (const [literal, token] of CONVERTED) {
      expect(block, `${literal} must now be ${token}`).not.toContain(literal);
      expect(block, `${token} must be present`).toContain(token);
    }
  });

  it("leaves only documented, non-convertible literals on ladder properties", () => {
    const found = pxDeclarations(commandCenterPanelCss());
    const expected = [...ALLOWED_LITERALS.entries()]
      .map(([key, count]) => Array(count).fill(key))
      .flat()
      .sort();
    const actual = [...found.entries()]
      .map(([key, count]) => Array(count).fill(key))
      .flat()
      .sort();
    expect(actual).toEqual(expected);
  });
});
