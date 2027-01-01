import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import { parseDeclarations } from "../../scripts/ui-metrics-census.mjs";

// Analytics grid / KPI / card spacing rhythm (DECK-02, spacing-rhythm lens).
//
// These six rules spelled ladder steps as bare px: `.analytics-grid` gap 12px
// and margin-bottom 16px, `.analytics-kpis` gap 8px, `.analytics-kpis > div`
// padding 10px 12px, `.analytics-card` padding 14px, `.analytics-lists li`
// gap 8px and padding 6px 0. Every one resolves through --space-* to the same
// pixel, so the conversion is a spelling change and the rendered geometry must
// be identical. Rules are found by SELECTOR (and only top-level rules), never
// by line number, so a shift anywhere in the stylesheet cannot move this pin.

const HERE = dirname(fileURLToPath(import.meta.url));
const STYLESHEET = resolve(HERE, "..", "styles.css");
const css = readFileSync(STYLESHEET, "utf8");
const declarations = parseDeclarations(css);

// The ladder is read from the sheet itself, so a token that stops meaning what
// it means here fails the identity pin instead of hiding.
const LADDER = {};
for (const match of css.matchAll(/(--space-\d+)\s*:\s*(\d+(?:\.\d+)?)px/g)) {
  LADDER[match[1]] = Number.parseFloat(match[2]);
}

// The card's lane: exactly the six named selectors. `.analytics-grid .span-full`
// carries no spacing and is pinned only so the lane is proven to be read.
const LANE = [
  ".analytics-grid",
  ".analytics-grid .span-full",
  ".analytics-card",
  ".analytics-kpis",
  ".analytics-kpis > div",
  ".analytics-lists li",
];

const SPACING_PROP = /^(padding|margin|gap)/;

const laneDeclarations = declarations
  .filter((declaration) => declaration.context === "")
  .filter((declaration) => declaration.selectorList.some((selector) => LANE.includes(selector)));

const spacingDeclarations = laneDeclarations.filter((declaration) =>
  SPACING_PROP.test(declaration.prop),
);

const valueOf = (selector, prop) => {
  const hit = laneDeclarations
    .filter((declaration) => declaration.selectorList.includes(selector))
    .filter((declaration) => declaration.prop === prop);
  expect(hit.length, `${selector} ${prop}`).toBeGreaterThan(0);
  return hit[hit.length - 1].value;
};

// Resolves `var(--space-N)` and bare px to a number; `0` is the ladder's own
// documented literal zero.
const resolvePx = (part) => {
  if (part === "0" || part === "0px") return 0;
  const token = part.match(/^var\((--space-\d+)\)$/);
  if (token) {
    expect(LADDER[token[1]], `${token[1]} declared`).toBeDefined();
    return LADDER[token[1]];
  }
  const literal = part.match(/^(\d+(?:\.\d+)?)px$/);
  if (literal) return Number.parseFloat(literal[1]);
  throw new Error(`unresolvable spacing part: ${part}`);
};

const resolveValue = (value) => value.trim().split(/\s+/).map(resolvePx);

// The pre-conversion pixel geometry, recorded so the token spelling cannot drift
// a single pixel.
const ORIGINAL_PX = {
  ".analytics-grid": { gap: [12], "margin-bottom": [16] },
  ".analytics-card": { padding: [14] },
  ".analytics-kpis": { gap: [8] },
  ".analytics-kpis > div": { padding: [10, 12] },
  ".analytics-lists li": { gap: [8], padding: [6, 0] },
};

describe("analytics grid / KPI / card spacing rhythm", () => {
  it("reads the six named rules, with no spacing declaration unaccounted for", () => {
    for (const selector of LANE) {
      expect(
        laneDeclarations.some((declaration) => declaration.selectorList.includes(selector)),
        selector,
      ).toBe(true);
    }
    expect(spacingDeclarations.length).toBeGreaterThanOrEqual(7);
  });

  it("leaves no bare px literal in the lane's spacing declarations", () => {
    const bare = spacingDeclarations.flatMap((declaration) =>
      (declaration.value.replace(/\b0(px)?\b/g, "").match(/-?[\d.]+px\b/g) ?? []).map(
        (literal) => `${declaration.selector} ${declaration.prop}: ${declaration.value} [${literal}]`,
      ),
    );
    expect(bare).toEqual([]);
  });

  it("resolves every spacing value to the pixel it was before", () => {
    for (const [selector, props] of Object.entries(ORIGINAL_PX)) {
      for (const [prop, expected] of Object.entries(props)) {
        const value = valueOf(selector, prop);
        expect(resolveValue(value), `${selector} ${prop}: ${value}`).toEqual(expected);
      }
    }
  });

  it("spells the converted declarations through the ladder", () => {
    expect(valueOf(".analytics-grid", "gap")).toBe("var(--space-6)");
    expect(valueOf(".analytics-grid", "margin-bottom")).toBe("var(--space-8)");
    expect(valueOf(".analytics-card", "padding")).toBe("var(--space-7)");
    expect(valueOf(".analytics-kpis", "gap")).toBe("var(--space-4)");
    expect(valueOf(".analytics-kpis > div", "padding")).toBe(
      "var(--space-5) var(--space-6)",
    );
    expect(valueOf(".analytics-lists li", "gap")).toBe("var(--space-4)");
    expect(valueOf(".analytics-lists li", "padding")).toBe("var(--space-3) 0");
  });

  it("pins each token to the px value the sheet declares for it", () => {
    expect(LADDER["--space-3"]).toBe(6);
    expect(LADDER["--space-4"]).toBe(8);
    expect(LADDER["--space-5"]).toBe(10);
    expect(LADDER["--space-6"]).toBe(12);
    expect(LADDER["--space-7"]).toBe(14);
    expect(LADDER["--space-8"]).toBe(16);
  });

  it("leaves the non-spacing declarations in the lane alone", () => {
    expect(valueOf(".analytics-grid .span-full", "grid-column")).toBe("1 / -1");
    // Radius answers to the radius ladder, not spacing; this card does not
    // touch it.
    expect(valueOf(".analytics-card", "border-radius")).toBe("12px");
  });
});
