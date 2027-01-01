// Code-theme picker chip geometry: the pressed ring sits off the capsule via
// outline-offset instead of pinching the border, and the inner padding keeps
// the three-dot swatch clear of the capsule edge.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8");

function declarations(selector) {
  const at = css.indexOf("\n" + selector);
  expect(at, `no rule for ${selector}`).toBeGreaterThan(-1);
  const open = css.indexOf("{", at);
  const close = css.indexOf("}", open);
  return Object.fromEntries(
    css
      .slice(open + 1, close)
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .split(";")
      .map((line) => line.trim())
      .filter((line) => line.includes(":"))
      .map((line) => {
        const cut = line.indexOf(":");
        return [line.slice(0, cut).trim(), line.slice(cut + 1).trim()];
      }),
  );
}

describe("code-theme chip breathing room", () => {
  it("pads the chip on the spacing ladder", () => {
    expect(declarations(".code-theme-chip {").padding).toBe(
      "var(--space-2) var(--space-4)",
    );
  });

  it("spaces the dot stack on the spacing ladder", () => {
    expect(declarations(".code-theme-dots {").gap).toBe("var(--space-2)");
  });

  it("rings the pressed chip with an offset outline, not a tight border", () => {
    const pressed = declarations('.code-theme-chip[aria-pressed="true"] {');
    expect(pressed.outline).toBe("2px solid var(--accent-bright)");
    expect(pressed["outline-offset"]).toBe("2px");
    expect(pressed["border-color"]).toBeUndefined();
  });

  it("keeps the light-theme ring ink on the outline", () => {
    const light = declarations(
      '[data-theme="light"] .code-theme-chip[aria-pressed="true"] {',
    );
    expect(light["outline-color"]).toBe("var(--accent)");
  });
});
