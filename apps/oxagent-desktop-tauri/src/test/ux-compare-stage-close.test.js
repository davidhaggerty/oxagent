// Compare-stage Close button geometry on the shared ladders (DECK-09).
//
// `.compare-stage-close` spelled its icon gap as a raw `6px` — the exact value
// of `--space-3` — and animated with a literal `120ms ease` while the stage's
// other controls answer to the shared spacing and motion tokens. The capsule
// radius stays `999px` (the declared capsule literal, never debt).
//
// Source-pinned rather than rendered: happy-dom has no layout, so the ladder
// contract is checked where it lives — in the stylesheet.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8");

function rule(selector) {
  const at = css.indexOf(selector);
  expect(at, `no rule for ${selector}`).toBeGreaterThan(-1);
  const open = css.indexOf("{", at);
  const close = css.indexOf("}", open);
  return css.slice(open + 1, close);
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

function closeDeclarations() {
  return declarations(rule(".compare-stage-close {"));
}

describe("the compare-stage Close button rides the shared ladders", () => {
  it("spaces its icon gap with the spacing ladder, not a raw literal", () => {
    const gap = closeDeclarations().gap;
    expect(gap, "--space-3 is exactly the 6px it spelled").toBe("var(--space-3)");
  });

  it("keeps its padding on the spacing ladder", () => {
    const padding = closeDeclarations().padding;
    expect(padding).toMatch(/^var\(--space-\d+\)\s+var\(--space-\d+\)$/);
    expect(padding, "no raw px padding").not.toMatch(/\d+px/);
  });

  it("stays a capsule, never a ladder radius", () => {
    expect(closeDeclarations()["border-radius"]).toBe("999px");
  });

  it("animates on the motion tokens, not a literal duration or curve", () => {
    const transition = closeDeclarations().transition;
    expect(transition).toBeDefined();
    const layers = transition.split(",").map((layer) => layer.trim());
    expect(layers.length).toBeGreaterThan(0);
    for (const layer of layers) {
      expect(layer, `${layer} → duration token`).toMatch(/var\(--dur-(fast|std|slow)\)/);
      expect(layer, `${layer} → easing token`).toMatch(/var\(--ease-(std|out)\)/);
      expect(layer, `${layer} → raw time literal`).not.toMatch(/\d+m?s\b/);
    }
  });

  it("names motion tokens that the stylesheet actually declares", () => {
    expect(css).toMatch(/--dur-fast:\s*\d+ms;/);
    expect(css).toMatch(/--ease-std:\s*cubic-bezier\(/);
    expect(css).toMatch(/--space-3:\s*6px;/);
  });

  it("keeps its height on the three control steps", () => {
    const close = closeDeclarations();
    for (const prop of ["height", "min-height"]) {
      if (close[prop] === undefined) continue;
      expect(close[prop], `${prop} must come from the control ladder`).toMatch(
        /^var\(--control-(sm|md|lg)\)$/,
      );
    }
    // It declares no height of its own; the base `button` floor (--control-md)
    // and the padding keep the rendered pill between md (28px) and lg (32px).
    expect(close.height).toBeUndefined();
    expect(close["min-height"]).toBeUndefined();
  });
});
