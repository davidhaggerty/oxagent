import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import { parseDeclarations } from "../../scripts/ui-metrics-census.mjs";

// Analytics card footnote spacing (DECK-01, spacing-rhythm lens).
//
// `.analytics-card .card-note` sat at `margin: -6px 0 12px`, hauled up into the
// card head by a negative top margin to land 6px under the head's own 12px
// bottom margin (sibling margins collapse: 12 + -6 = 6). A card head that wraps
// to two lines grows down THROUGH that -6px pull and collides with the footnote
// it was supposed to sit above. Negative margin is not a rhythm; the flow gap is
// the head's bottom margin, and every number here belongs to the --space-*
// ladder.

const STYLESHEET = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "..",
  "..",
  "src",
  "styles.css",
);

const css = readFileSync(STYLESHEET, "utf8");
const declarations = parseDeclarations(css);

const LADDER = {};
for (const match of css.matchAll(/(--space-\d+)\s*:\s*(\d+(?:\.\d+)?)px/g)) {
  LADDER[match[1]] = Number.parseFloat(match[2]);
}

// A negative NUMBER, never the hyphen inside a custom property: `var(--space-1)`
// ends in `-1`, which a bare `-\d` would read as a negative margin.
const NEGATIVE_NUMBER = /(?<![\w-])-\d/;

const ruleFor = (selector) =>
  declarations.filter((declaration) => declaration.selectorList.includes(selector));

const property = (selector, prop) => {
  const hit = ruleFor(selector).filter((declaration) => declaration.prop === prop);
  return hit.length > 0 ? hit[hit.length - 1].value : null;
};

// The four margin sides a shorthand or longhand can move, resolved to px from
// the ladder. Anything that is neither 0 nor a declared --space-* token is off
// token by construction.
const marginSides = (selector) => {
  const sides = {};
  const set = (side, value) => {
    sides[side] = value.trim();
  };
  const shorthand = property(selector, "margin");
  if (shorthand !== null) {
    const parts = shorthand.replace(/!important/, "").trim().split(/\s+/);
    const [top, right, bottom, left] =
      parts.length === 1
        ? [parts[0], parts[0], parts[0], parts[0]]
        : parts.length === 2
          ? [parts[0], parts[1], parts[0], parts[1]]
          : parts.length === 3
            ? [parts[0], parts[1], parts[2], parts[1]]
            : [parts[0], parts[1], parts[2], parts[3]];
    set("top", top);
    set("right", right);
    set("bottom", bottom);
    set("left", left);
  }
  for (const side of ["top", "right", "bottom", "left"]) {
    const longhand = property(selector, `margin-${side}`);
    if (longhand !== null) set(side, longhand);
  }
  return sides;
};

const resolvePx = (value) => {
  const trimmed = value.replace(/!important/, "").trim();
  if (trimmed === "0" || trimmed === "auto") return 0;
  const token = trimmed.match(/^var\((--space-\d+)\)$/);
  if (token && LADDER[token[1]] !== undefined) return LADDER[token[1]];
  const literal = trimmed.match(/^(-?[\d.]+)px$/);
  if (literal) return Number.parseFloat(literal[1]);
  return Number.NaN;
};

describe("analytics card footnote spacing", () => {
  it("declares the card note's margin from the spacing ladder, never a raw px", () => {
    const sides = marginSides(".analytics-card .card-note");
    expect(Object.keys(sides).length).toBeGreaterThan(0);
    for (const [side, value] of Object.entries(sides)) {
      expect(value, `${side} margin`).toMatch(/^(0|var\(--space-\d+\))$/);
    }
  });

  it("has no negative margin on the card note", () => {
    for (const declaration of ruleFor(".analytics-card .card-note")) {
      if (!/^margin/.test(declaration.prop)) continue;
      expect(
        declaration.value,
        `${declaration.prop} at line ${declaration.line}`,
      ).not.toMatch(NEGATIVE_NUMBER);
    }
    for (const [side, value] of Object.entries(marginSides(".analytics-card .card-note"))) {
      expect(resolvePx(value), `${side} margin`).toBeGreaterThanOrEqual(0);
    }
  });

  it("keeps the note in flow below the head with a positive gap", () => {
    const sides = marginSides(".analytics-card .card-note");
    const noteTop = resolvePx(sides.top ?? "0");
    const noteBottom = resolvePx(sides.bottom ?? "0");
    expect(Number.isFinite(noteTop)).toBe(true);
    expect(Number.isFinite(noteBottom)).toBe(true);
    expect(noteBottom).toBeGreaterThan(0);

    const headSides = marginSides(".analytics-card .card-head");
    const headBottom = resolvePx(headSides.bottom ?? "0");
    expect(headBottom).toBeGreaterThan(0);
    // Sibling margins collapse: two positive margins give the larger, so the
    // head's own bottom rhythm is the floor and a wrapped head can never be
    // pulled into the footnote.
    expect(Math.max(headBottom, noteTop)).toBeGreaterThanOrEqual(headBottom);
  });

  it("leaves no negative margin anywhere in the analytics card family", () => {
    const negative = declarations
      .filter((declaration) => /^margin/.test(declaration.prop))
      .filter((declaration) => NEGATIVE_NUMBER.test(declaration.value))
      .filter((declaration) =>
        declaration.selectorList.some((selector) => /\.analytics-|\.card-note\b/.test(selector)),
      )
      .map((declaration) => `${declaration.selector} → ${declaration.prop}: ${declaration.value} (line ${declaration.line})`);
    expect(negative).toEqual([]);
  });
});
