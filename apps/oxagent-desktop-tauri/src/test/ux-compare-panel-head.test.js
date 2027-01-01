// Compare-panel head at narrow widths (DECK-12).
//
// `.compare-panel-head` was a single no-wrap flex row: name (nowrap + ellipsis),
// score pill, clock and a `margin-left: auto` pill row. At a narrow grid column
// the fixed-width pills claimed the line and the model name collapsed to
// nothing. Below the phone-sheet threshold the head now wraps with a token
// row-gap and the name gets a readable floor; at plate widths the original
// one-row head and 16:9 panel geometry stay exactly as they were.
//
// Source-pinned rather than rendered: happy-dom has no layout, so the rule
// shape is checked where it lives — in the stylesheet. Pins anchor on the
// selectors and the narrow-head comment marker, never on line numbers.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8");
const MARKER = "Narrow plates cannot fit name + score + clock + pill row on one line";

function rule(selector, source = css) {
  const at = source.indexOf(selector);
  expect(at, `no rule for ${selector}`).toBeGreaterThan(-1);
  const open = source.indexOf("{", at);
  const close = source.indexOf("}", open);
  return source.slice(open + 1, close);
}

function declarations(body) {
  return Object.fromEntries(
    body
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

function narrowBlock() {
  const marker = css.indexOf(MARKER);
  expect(marker, "narrow compare-panel-head marker missing").toBeGreaterThan(-1);
  const start = css.indexOf("@media (max-width: 720px) {", marker);
  expect(start, "the wrap must be scoped to <=720px").toBeGreaterThan(marker);
  const end = css.indexOf("\n}", start);
  expect(end, "unclosed narrow media query").toBeGreaterThan(start);
  return css.slice(start, end);
}

describe("the compare-panel head survives narrow grid columns", () => {
  it("keeps stacked artifact rows at full height and scrollable from the top", () => {
    const grid = declarations(rule(".compare-stage-grid {"));
    expect(grid["grid-auto-rows"]).toBe("max-content");
    expect(grid["align-content"]).toBe("safe center");
    expect(grid.overflow).toBe("auto");
  });

  it("keeps the wide plate head on one row with its 16:9 panel intact", () => {
    const head = declarations(rule(".compare-panel-head {"));
    expect(head.display).toBe("flex");
    expect(head["align-items"]).toBe("center");
    expect(head.gap).toBe("var(--space-5)");
    expect(head["flex-wrap"], "wrap is narrow-only, not a global change").toBeUndefined();
    expect(declarations(rule(".compare-panel {"))["aspect-ratio"]).toBe("16 / 9");
  });

  it("wraps with a token row-gap below 720px and touches no stage rule", () => {
    const narrow = narrowBlock();
    const head = declarations(rule(".compare-panel-head {", narrow));
    expect(head["flex-wrap"]).toBe("wrap");
    expect(head["row-gap"]).toMatch(/^var\(--space-\d+\)$/);
    expect(css.slice(0, css.indexOf(MARKER))).not.toMatch(
      /\.compare-panel-head\s*\{[^}]*flex-wrap\s*:/,
    );
    expect(narrow, "compare-stage and stacking stay out of this lane").not.toMatch(
      /compare-stage|z-index/,
    );
  });

  it("gives the model name a readable floor while keeping its ellipsis", () => {
    const name = declarations(rule(".compare-panel-name {", narrowBlock()));
    expect(name.flex).toBe("1 1 auto");
    expect(name["min-width"]).toBe("30%");
    const base = declarations(rule(".compare-panel-name {"));
    expect(base["white-space"]).toBe("nowrap");
    expect(base.overflow).toBe("hidden");
    expect(base["text-overflow"]).toBe("ellipsis");
  });

  it("keeps the action pills reachable, never hidden or squeezed away", () => {
    const actions = declarations(rule(".compare-panel-actions {"));
    expect(actions["margin-left"]).toBe("auto");
    expect(actions.display).toBe("flex");
    expect(narrowBlock()).not.toMatch(/display:\s*none|visibility:\s*hidden/);
    expect(css).toMatch(/\.compare-panel-btn\s*\{[^}]*white-space:\s*nowrap/);
  });
});
