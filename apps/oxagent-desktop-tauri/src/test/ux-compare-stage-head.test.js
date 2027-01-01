// Compare-stage head at narrow widths (DECK-11).
//
// `.compare-stage-head` was a single no-wrap flex row: the title block could
// shrink to zero (`min-width: 0`), the hint was `white-space: nowrap`, and the
// Close pill came last — so at a narrow viewport the nowrap hint plus the
// button claimed the width and squeezed (or clipped) the heading off the row.
// The head now wraps: the title keeps a full line, the hint and Close drop
// together onto the next line, and Close never shrinks away.
//
// Source-pinned rather than rendered: happy-dom has no layout, so the wrap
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
      .split(";")
      .map((line) => line.trim())
      .filter((line) => line.includes(":"))
      .map((line) => {
        const at = line.indexOf(":");
        return [line.slice(0, at).trim(), line.slice(at + 1).trim()];
      }),
  );
}

describe("the compare-stage head survives a narrow viewport", () => {
  it("wraps instead of squeezing the heading off one row", () => {
    const head = declarations(rule(".compare-stage-head {"));
    expect(head["flex-wrap"]).toBe("wrap");
  });

  it("gives the wrapped row a token gap, never a raw literal", () => {
    const rowGap = declarations(rule(".compare-stage-head {"))["row-gap"];
    expect(rowGap).toMatch(/^var\(--space-\d+\)$/);
  });

  it("no longer lets the hint force a single nowrap line", () => {
    const hint = declarations(rule(".compare-stage-hint {"));
    expect(hint["white-space"], "white-space: nowrap is what overflowed the row").not.toBe("nowrap");
    // Its own words break rather than spilling past the stage edge.
    expect(hint["white-space"]).toBe("normal");
    expect(hint["overflow-wrap"]).toBe("anywhere");
    // The auto margin is what keeps hint + Close right-aligned on a wrapped row.
    expect(hint["margin-left"]).toBe("auto");
  });

  it("never shrinks or hides the Close pill", () => {
    const close = declarations(rule(".compare-stage-close {"));
    expect(close.display, "Close must stay visible").not.toBe("none");
    const shrink = close["flex-shrink"] ?? close.flex ?? "";
    expect(shrink, "Close must not be squeezed by the heading or hint").toMatch(/(^|\s)(none|0(\s|$))/);
  });
});
