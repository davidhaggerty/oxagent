// Comparison bar / table spacing (DECK-04, spacing-rhythm).
//
// `.comparison-bar` and the comparison table cells carried raw px values that
// were pixel-identical to the spacing/radius ladder. This pin holds the
// tokenised declarations and checks the tokens still resolve to the values the
// literals used to carry. Source-pinned, selector-anchored (no line numbers).

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const STYLESHEET = resolve(dirname(fileURLToPath(import.meta.url)), "..", "styles.css");
const css = readFileSync(STYLESHEET, "utf8");

function ruleBody(selector) {
  const at = css.indexOf(`\n${selector} {`);
  expect(at, `no rule for ${selector}`).toBeGreaterThan(-1);
  const open = css.indexOf("{", at);
  const close = css.indexOf("}", open);
  return css.slice(open + 1, close);
}

const tokenValue = (name) => {
  const match = css.match(new RegExp(`${name}:\\s*([^;]+);`));
  return match ? match[1].trim() : null;
};

const RAW_SPACING = /\b(gap|padding|margin(-[a-z]+)?|border-radius)\s*:\s*[^;]*\d+px/;

describe("comparison bar / table spacing tokens", () => {
  it("the comparison bar uses ladder tokens for gap, padding, margin and radius", () => {
    const body = ruleBody(".comparison-bar");
    expect(body).toContain("gap: var(--space-4)");
    expect(body).toContain("padding: var(--space-4) var(--space-6)");
    expect(body).toContain("margin-bottom: var(--space-4)");
    expect(body).toContain("border-radius: var(--radius-md)");
    expect(body).not.toMatch(RAW_SPACING);
  });

  it("comparison table cells pad with ladder tokens", () => {
    const body = ruleBody(".comparison-table th, .comparison-table td");
    expect(body).toContain("padding: var(--space-3) var(--space-5)");
    expect(body).not.toMatch(/padding:\s*[^;]*\d+px/);
  });

  it("tokens resolve to the values the literals used to carry", () => {
    expect(tokenValue("--space-3")).toBe("6px");
    expect(tokenValue("--space-4")).toBe("8px");
    expect(tokenValue("--space-5")).toBe("10px");
    expect(tokenValue("--space-6")).toBe("12px");
    expect(tokenValue("--radius-md")).toBe("10px");
  });
});
