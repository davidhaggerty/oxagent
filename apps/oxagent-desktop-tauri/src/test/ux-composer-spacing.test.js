// Composer footer spacing pin (DECK-05, spacing-rhythm lens).
//
// The composer footer is the most-used row in the app, so its rhythm belongs
// to the spacing ladder rather than a local literal: the base rule's gap is
// the 10px step (--space-5), and the ≤640 narrow-pane wrap block spells every
// padding and its spacer with the same tokens. Pixel parity is pinned against
// the declared ladder so a token swap can never resize the row.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8");

const PX = /(?<![\w-])\d*\.?\d+px\b/;

/// Brace-matched bodies of the `@media (max-width: 640px)` blocks.
function mediaBlocks(max) {
  const head = `@media (max-width: ${max}px)`;
  const bodies = [];
  let from = 0;
  for (;;) {
    const start = css.indexOf(head, from);
    if (start === -1) return bodies;
    const open = css.indexOf("{", start);
    let depth = 0;
    for (let i = open; i < css.length; i += 1) {
      if (css[i] === "{") depth += 1;
      else if (css[i] === "}") {
        depth -= 1;
        if (depth === 0) {
          bodies.push(css.slice(open + 1, i));
          from = i + 1;
          break;
        }
      }
    }
    if (!bodies.length) from = start + head.length;
  }
}

/// Every standalone rule body for `selector` in source order.
function standaloneRuleBodies(source, selector) {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return [...source.matchAll(new RegExp(`^${escaped} \\{([^}]*)\\}`, "gm"))].map(
    (match) => match[1],
  );
}

function declaredSpace(step) {
  const match = css.match(new RegExp(`--space-${step}:\\s*([^;]+);`));
  expect(match, `--space-${step} is declared`).not.toBeNull();
  return match[1].trim();
}

describe("composer footer spacing rhythm", () => {
  it("spells the base footer gap with the space ladder", () => {
    const bodies = standaloneRuleBodies(css, ".composer-footer");
    const base = bodies.find((body) => /align-items:\s*center/.test(body));
    expect(base, ".composer-footer base rule").toBeDefined();
    expect(base).toMatch(/gap:\s*var\(--space-5\);/);
    expect(base).not.toMatch(PX);
  });

  it("keeps every standalone composer-footer rule free of raw px spacing", () => {
    const bodies = standaloneRuleBodies(css, ".composer-footer");
    expect(bodies.length).toBeGreaterThan(0);
    expect(bodies.filter((body) => PX.test(body))).toEqual([]);
  });

  it("tokenizes the narrow-pane composer pill wrap block", () => {
    const block = mediaBlocks(640).find((body) =>
      body.includes(".composer-pills .composer-footer-spacer"),
    );
    expect(block, "≤640 composer pill spacing block").toBeDefined();
    const rules = [...block.matchAll(/\.composer-pills[^{]*\{([^}]*)\}/g)].map(
      (match) => match[1],
    );
    expect(rules.length).toBe(2);
    expect(rules.filter((body) => PX.test(body))).toEqual([]);
    const pillRule = rules.find((body) => body.includes("padding-block"));
    expect(pillRule).toMatch(/padding-block:\s*var\(--space-2\);/);
    expect(pillRule).toMatch(/padding-inline:\s*var\(--space-3\);/);
    const spacerRule = rules.find((body) => body.includes("flex:"));
    expect(spacerRule).toMatch(/flex:\s*0 0 var\(--space-5\);/);
  });

  it("keeps each substituted token pixel-identical to the literal it replaced", () => {
    expect(declaredSpace(2)).toBe("4px");
    expect(declaredSpace(3)).toBe("6px");
    expect(declaredSpace(5)).toBe("10px");
  });
});
