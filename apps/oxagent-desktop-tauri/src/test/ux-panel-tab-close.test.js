// Panel-tab Close affordance (DECK-38, a11y-focus): the × stays an 18px
// glyph, but its pointer/touch target is 24px and keyboard focus is pinned.
// Source-pinned rather than rendered: happy-dom has no layout, so the geometry
// contract is checked where it lives — in the stylesheet.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { census } from "../../scripts/ui-metrics-census.mjs";

const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8");

function rule(selector) {
  const at = css.indexOf(selector);
  expect(at, `no rule for ${selector}`).toBeGreaterThan(-1);
  const open = css.indexOf("{", at);
  const close = css.indexOf("}", open);
  return css.slice(open + 1, close);
}

function declarations(selector) {
  return Object.fromEntries(
    rule(selector)
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .split(";")
      .map((line) => line.trim())
      .filter((line) => line.includes(":"))
      .map((line) => {
        const at = line.indexOf(":");
        return [line.slice(0, at).trim(), line.slice(at + 1).trim()];
      }),
  );
}

const CLOSE = ".panel-tab-close {";
const FOCUS = ".panel-tab-close:focus-visible {";

describe("panel-tab Close is a 24px hit target around an 18px glyph", () => {
  it("keeps the glyph square at the 18px the census documents", () => {
    const close = declarations(CLOSE);
    expect(close.width).toBe("18px");
    expect(close.height).toBe("18px");
  });

  it("grows the hit box past 24px with token padding, not a larger glyph", () => {
    const close = declarations(CLOSE);
    // content-box puts the padding OUTSIDE the 18px glyph box.
    expect(close["box-sizing"]).toBe("content-box");
    expect(close.padding).toBe("var(--space-3)");
    const space3 = css.match(/--space-3:\s*(\d+)px/);
    expect(space3, "--space-3 token missing").not.toBeNull();
    const pad = Number.parseInt(space3[1], 10);
    const target = Number.parseInt(close.height, 10) + 2 * pad;
    expect(target).toBeGreaterThanOrEqual(24);
    expect(target).toBe(30);
  });

  it("keeps the tab-strip footprint at 18px so its height does not grow", () => {
    const close = declarations(CLOSE);
    expect(close.margin).toBe("calc(var(--space-3) * -1)");
    expect(close.margin).toContain("var(--space-3)");
  });

  it("pins a visible focus ring with the accent and a 2px offset", () => {
    const focus = declarations(FOCUS);
    expect(focus.outline).toBe("2px solid var(--accent)");
    expect(focus["outline-offset"]).toBe("2px");
  });

  it("leaves the census on three control heights", () => {
    expect(census(css).distinctControlHeights).toBe(3);
  });
});
