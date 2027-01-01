import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import { parseDeclarations } from "../../scripts/ui-metrics-census.mjs";

// Swarm child-card + post-completion summary spacing (DECK-19, swarm-ux lens).
//
// The child-card family and the summary card spelled gaps, margins and
// paddings as raw px values already on the --space-* ladder (2/4/6/8/10/12px).
// This pin anchors on the selector family, never on line numbers: a spacing
// declaration whose own px literals are all on-ladder must resolve through
// `var(--space-*)`. A declaration carrying an off-ladder inset (the documented
// 3/5/7/9px inset ladder, or a 1px hairline) stays whole, because converting
// only its ladder half would create a half-tokenized declaration.

const HERE = dirname(fileURLToPath(import.meta.url));
const STYLESHEET = resolve(HERE, "..", "styles.css");
const css = readFileSync(STYLESHEET, "utf8");
const declarations = parseDeclarations(css);

const SPACE_TOKEN = /--space-\d+\s*:\s*([\d.]+px)/g;
const LADDER_PX = new Set(
  Array.from(css.matchAll(SPACE_TOKEN), (match) => match[1]),
);

const FAMILY = /^\.swarm-(child|summary)/;
const SPACING_PROP = /^(padding|margin|gap)(-|$)/;

const inFamily = (declaration) =>
  declaration.selectorList.some((selector) => FAMILY.test(selector));

// A `var(--space-N, 12px)` fallback is not a literal: the token owns the value.
const literalsOf = (value) =>
  [...value.replace(/var\([^()]*\)/g, " ").matchAll(/(?<![\w.-])-?[\d.]+px\b/g)].map(
    (match) => match[0],
  );

const familySpacing = declarations.filter(
  (declaration) => SPACING_PROP.test(declaration.prop) && inFamily(declaration),
);

describe("swarm child-card and summary spacing rhythm", () => {
  it("reads the child-card and summary rules, not an empty slice", () => {
    expect(LADDER_PX.size).toBeGreaterThan(0);
    expect(familySpacing.length).toBeGreaterThan(20);
    const selectors = new Set(familySpacing.map((declaration) => declaration.selector));
    expect(selectors.has(".swarm-child")).toBe(true);
    expect(selectors.has(".swarm-summary-head")).toBe(true);
  });

  it("leaves no bare on-ladder spacing literal in the child / summary rules", () => {
    const bare = [];
    for (const declaration of familySpacing) {
      const literals = literalsOf(declaration.value);
      if (literals.length === 0) continue;
      // An off-ladder inset (3/5/7/9px) or hairline (1px) keeps the whole
      // declaration literal; only all-on-ladder declarations must tokenize.
      if (literals.some((literal) => !LADDER_PX.has(literal))) continue;
      bare.push(
        `${declaration.selector} \u2192 ${declaration.prop}: ${declaration.value} [${literals.join(", ")}] (line ${declaration.line})`,
      );
    }
    expect(bare, `on-ladder spacing literals left: ${bare.join("; ")}`).toEqual([]);
  });

  it("resolves every converted declaration through the --space-* ladder", () => {
    const tokenized = familySpacing.filter((declaration) =>
      declaration.value.includes("var(--space-"),
    );
    expect(tokenized.length).toBeGreaterThan(20);
    const bySelector = new Map();
    for (const declaration of tokenized) {
      const list = bySelector.get(declaration.selector) ?? [];
      list.push(`${declaration.prop}: ${declaration.value}`);
      bySelector.set(declaration.selector, list);
    }
    const expected = {
      ".swarm-children": [
        "gap: var(--space-1)",
        "padding-left: var(--space-5)",
        "margin-top: var(--space-2)",
      ],
      ".swarm-child-notes": [
        "margin-left: var(--space-3)",
        "padding: 0 var(--space-3)",
      ],
      ".swarm-child-task": ["margin: var(--space-1) 0 0"],
      ".swarm-child-now": ["margin: var(--space-1) 0 0"],
      ".swarm-child-expand": [
        "gap: var(--space-4)",
        "margin-top: var(--space-4)",
        "padding-top: var(--space-4)",
      ],
      ".swarm-child-expand--loaded": ["gap: var(--space-1)"],
      ".swarm-child-meta": ["margin: var(--space-2) 0 var(--space-3)"],
      ".swarm-child-output": [
        "margin-top: var(--space-2)",
        "padding: var(--space-4) var(--space-5)",
      ],
      ".swarm-child-timeline": [
        "gap: var(--space-1)",
        "margin-top: var(--space-2)",
      ],
      ".swarm-child-approval": [
        "margin-top: var(--space-3)",
        "padding: var(--space-4) var(--space-5)",
      ],
      ".swarm-child-approval-head": ["margin-bottom: var(--space-1)"],
      ".swarm-child-approval-preview": ["margin: var(--space-1) 0 var(--space-3)"],
      ".swarm-child-approval .approval-actions": ["gap: var(--space-3)"],
      ".swarm-child-review": ["margin-top: var(--space-3)"],
      ".swarm-child-open": ["margin-top: var(--space-3)"],
      ".swarm-child-stop": ["padding: var(--space-1) var(--space-4)"],
      ".swarm-summary-head": ["gap: var(--space-4)"],
      ".swarm-summary-title": ["gap: var(--space-4)"],
      ".swarm-summary-goal": ["margin: var(--space-3) 0 0"],
      ".swarm-summary-actions": ["gap: var(--space-4)"],
    };
    for (const [selector, values] of Object.entries(expected)) {
      for (const value of values) {
        expect(bySelector.get(selector) ?? [], selector).toContain(value);
      }
    }
  });

  it("keeps off-ladder insets and hairlines literal", () => {
    const literal = (selector, prop) =>
      familySpacing.find(
        (declaration) =>
          declaration.selector === selector && declaration.prop === prop,
      )?.value;
    expect(literal(".swarm-child", "padding")).toBe("9px var(--space-5)");
    expect(literal(".swarm-child-status", "padding-top")).toBe("1px");
    expect(literal(".swarm-child-review", "padding")).toBe("3px 10px");
    expect(literal(".swarm-child-open", "padding")).toBe("3px 10px");
    expect(literal(".swarm-summary-actions button", "padding")).toBe("5px 10px");
  });
});
