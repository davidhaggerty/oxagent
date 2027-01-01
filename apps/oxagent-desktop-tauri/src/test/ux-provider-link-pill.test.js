// The global `button` rule paints a capsule: 28px floor, 999px radius and a
// soft box-shadow. Borderless/text buttons must reset that chrome explicitly,
// or the transparent button still reads as an empty pill behind its label
// (`Add model`, `Archive`, provider connection names). In a narrow flex row the
// label then spills past the capsule's curved ends.
//
// Source-pinned like the other stylesheet geometry tests: happy-dom has no
// layout, so the reset contract is checked where it lives.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8");

function rule(selector) {
  const at = css.indexOf(selector);
  expect(at, `no rule for ${selector}`).toBeGreaterThan(-1);
  const open = css.indexOf("{", at);
  const close = css.indexOf("}", open);
  const body = css.slice(open + 1, close).replace(/\/\*[\s\S]*?\*\//g, "");
  return Object.fromEntries(
    body
      .split(";")
      .map((line) => line.trim())
      .filter((line) => line.includes(":"))
      .map((line) => {
        const at = line.indexOf(":");
        return [line.slice(0, at).trim(), line.slice(at + 1).trim()];
      }),
  );
}

describe("link-styled buttons drop the global capsule chrome", () => {
  const link = () => rule("button.link {");

  it("clears the pill shadow, radius and floor height", () => {
    expect(link()["box-shadow"]).toBe("none");
    expect(link()["border-radius"]).toBe("0");
    expect(link()["min-height"]).toBe("0");
    expect(link().border).toBe("none");
    expect(link().background).toBe("none");
    expect(link().padding).toBe("0");
  });

  it("keeps its label whole when a flex row squeezes it", () => {
    expect(link().flex).toBe("none");
    expect(link()["white-space"]).toBe("nowrap");
  });

  it("drops the same chrome from the provider connection name button", () => {
    const name = rule(".provider-connection-name {");
    expect(name["box-shadow"]).toBe("none");
    expect(name["min-height"]).toBe("0");
    expect(name.border).toBe("0");
    expect(name.background).toBe("transparent");
  });
});

describe("other text and flat buttons carry no ghost pill", () => {
  const selectors = [
    ".auto-roster-link {",
    ".story-bucket {",
    ".tc-bench-link {",
    ".tc-fail-copy {",
    ".markdown-body code .path-link {",
    ".artifact-open {",
    ".modal-back {",
    ".comparison-table .comparison-cell {",
    ".skill-toggle {",
    ".filter-chip-x {",
    ".provider-group-action {",
    ".panel-action {",
    ".settings-tabs button {",
    ".tool-list-btn {",
    ".recent-file {",
    ".message-copy-btn {",
    ".message-edit-btn {",
  ];

  it.each(selectors)("%s resets box-shadow", (selector) => {
    expect(rule(selector)["box-shadow"]).toBe("none");
  });
});
