import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import { census, parseDeclarations } from "../../scripts/ui-metrics-census.mjs";

// The analytics segmented family's two-step scale (DECK-07).
//
// `.analytics-tabs` (which data: Individual usage / Benchmarks) and
// `.analytics-segments` (which view WITHIN the Benchmarks data: Overview /
// Explore) both claimed in their comments to be one family, then shipped half
// a step apart in three properties: 3px vs 2px shell padding, 11px vs 10px
// shell corner, 8px vs 6px segment corner. A family reads as one family only
// when the second control is a stated step off the first, so the sheet now
// carries the table beside the rules and these pins hold it:
//
//   property          | .analytics-segments (base) | .analytics-tabs (step up)
//   container padding | var(--space-1) 2px         | var(--space-2) 4px
//   container radius  | var(--radius-md) 10px       | 12px (the 4/6/10/12 top)
//   segment padding   | var(--space-2) var(--space-6) 4px 12px
//                     | var(--space-3) var(--space-8) 6px 16px
//   segment radius    | var(--radius-sm) 6px       | 8px (12px shell - 4px pad)
//   segment type      | var(--fs-subhead) 11px/500 | var(--fs-callout) 12px/600
//
// Every value a token can spell is spelled as that token, so the ladder stays
// the only place those numbers live, and the step-independent declarations
// (shell, hover, active) are written once for both selectors. Pins anchor on
// the selectors and the scale comment, never on line numbers.

const STYLESHEET = resolve(dirname(fileURLToPath(import.meta.url)), "..", "styles.css");
const css = readFileSync(STYLESHEET, "utf8");
const declarations = parseDeclarations(css);
const report = census(css);

const TABS = ".analytics-tabs";
const SEGMENTS = ".analytics-segments";
const TABS_SEG = ".analytics-tabs .seg";
const SEGMENTS_SEG = ".analytics-segments .seg";
const TABS_HOVER = ".analytics-tabs .seg:hover";
const SEGMENTS_HOVER = ".analytics-segments .seg:hover";
const TABS_ACTIVE = ".analytics-tabs .seg.seg-active";
const SEGMENTS_ACTIVE = ".analytics-segments .seg.seg-active";

const owners = (selector) => declarations.filter((d) => d.selectorList.includes(selector));

// The effective value of `name` on `selector`: the last declaration in sheet
// order, whether it was written for that selector alone or shared with the
// sibling step.
const valueOf = (selector, name) => {
  const hits = owners(selector).filter((d) => d.prop === name);
  expect(hits.length, `${selector} { ${name} } is declared`).toBeGreaterThan(0);
  return hits[hits.length - 1].value;
};

// Resolve every `var(--token)` through the sheet's own declarations and read
// the result in pixels. CSS shorthand: one value is all four sides, two are
// vertical then horizontal.
const px = (value) => {
  const resolved = value.replace(/var\((--[\w-]+)\)/g, (_, name) => {
    const token = report.tokens.declared[name];
    expect(token, `${name} resolves in the sheet`).toBeTruthy();
    return token;
  });
  const parts = resolved.trim().split(/\s+/);
  for (const part of parts) {
    expect(part, `${value} resolves to ${resolved}`).toMatch(/^[\d.]+px$/);
  }
  return parts.map((part) => Number.parseFloat(part));
};
const top = (value) => px(value)[0];
const sideways = (value) => {
  const sides = px(value);
  return sides.length === 1 ? sides[0] : sides[sides.length - 1];
};
const shared = (selectors) =>
  declarations.filter((d) => selectors.every((selector) => d.selectorList.includes(selector)));
const declaredOnce = (rule, name) => rule.find((d) => d.prop === name)?.value;

describe("the analytics segmented family is one two-step scale", () => {
  it("states the scale beside the rules, so the numbers are not three coincidences", () => {
    expect(css).toContain(".analytics-segments (base)");
    expect(css).toContain(".analytics-tabs (step up)");
  });

  it("steps the shell's padding one spacing rung, token to token", () => {
    expect(valueOf(SEGMENTS, "padding")).toBe("var(--space-1)");
    expect(valueOf(TABS, "padding")).toBe("var(--space-2)");
    expect(top(valueOf(TABS, "padding"))).toBeGreaterThan(top(valueOf(SEGMENTS, "padding")));
  });

  it("steps the shell's corner one radius rung and keeps the inner corner concentric", () => {
    expect(valueOf(SEGMENTS, "border-radius")).toBe("var(--radius-md)");
    const outerBase = top(valueOf(SEGMENTS, "border-radius"));
    const outerStep = top(valueOf(TABS, "border-radius"));
    // One 2px rung over `--radius-md` — the 4/6/10/12 ladder's top, not 11px.
    expect(outerStep - outerBase).toBe(top("var(--space-1)"));
    // The step-up shell's own padding and inner corner stay concentric:
    // 12px shell - 4px padding = the 8px segment corner.
    expect(outerStep - top(valueOf(TABS, "padding"))).toBe(top(valueOf(TABS_SEG, "border-radius")));
  });

  it("steps the segment's padding and corner with the shell it sits in", () => {
    expect(valueOf(SEGMENTS_SEG, "padding")).toBe("var(--space-2) var(--space-6)");
    expect(valueOf(TABS_SEG, "padding")).toBe("var(--space-3) var(--space-8)");
    expect(top(valueOf(TABS_SEG, "padding"))).toBeGreaterThan(top(valueOf(SEGMENTS_SEG, "padding")));
    expect(sideways(valueOf(TABS_SEG, "padding"))).toBeGreaterThan(
      sideways(valueOf(SEGMENTS_SEG, "padding")),
    );
    expect(valueOf(SEGMENTS_SEG, "border-radius")).toBe("var(--radius-sm)");
    expect(top(valueOf(TABS_SEG, "border-radius"))).toBeGreaterThan(
      top(valueOf(SEGMENTS_SEG, "border-radius")),
    );
  });

  it("steps the segment's type with it, on the ramp", () => {
    expect(valueOf(SEGMENTS_SEG, "font-size")).toBe("var(--fs-subhead)");
    expect(valueOf(TABS_SEG, "font-size")).toBe("var(--fs-callout)");
    expect(top(valueOf(TABS_SEG, "font-size"))).toBeGreaterThan(
      top(valueOf(SEGMENTS_SEG, "font-size")),
    );
    expect(valueOf(SEGMENTS_SEG, "font-weight")).toBe("500");
    expect(valueOf(TABS_SEG, "font-weight")).toBe("600");
  });

  it("writes the step-independent shell of a segment once, for both controls", () => {
    const shell = shared([TABS_SEG, SEGMENTS_SEG]);
    expect(declaredOnce(shell, "border")).toBe("0");
    expect(declaredOnce(shell, "background")).toBe("transparent");
    expect(declaredOnce(shell, "color")).toBe("var(--muted)");
    expect(declaredOnce(shell, "cursor")).toBe("pointer");
    expect(declaredOnce(shell, "transition")).toContain("var(--dur-fast)");
  });

  it("pins the active ink and the hover ink once, shared by both steps", () => {
    const active = shared([TABS_ACTIVE, SEGMENTS_ACTIVE]);
    expect(declaredOnce(active, "color")).toBe("var(--accent-ink)");
    expect(declaredOnce(active, "background")).toBe("var(--accent-soft)");
    const hover = shared([TABS_HOVER, SEGMENTS_HOVER]);
    expect(declaredOnce(hover, "color")).toBe("var(--accent)");
  });

  it("sizes no segment itself, so both boxes stay inside the three control steps", () => {
    for (const selector of [TABS_SEG, SEGMENTS_SEG]) {
      const sized = owners(selector).filter((d) => d.prop === "height" || d.prop === "min-height");
      expect(sized, `${selector} declares no height of its own`).toEqual([]);
    }
    // The one height vocabulary stays three values; a segment sizing itself
    // into a fourth would fail here.
    expect(report.distinctControlHeights).toBe(3);
    // happy-dom has no layout, so the box is derived from the sheet's own
    // numbers: a `button` floors at `--control-md`, and a segment's content is
    // its type times `:root`'s 1.45 line-height plus its vertical padding.
    const LINE_HEIGHT = 1.45;
    const floor = top("var(--control-md)");
    const ceiling = top("var(--control-lg)");
    for (const selector of [TABS_SEG, SEGMENTS_SEG]) {
      const content =
        top(valueOf(selector, "font-size")) * LINE_HEIGHT +
        2 * top(valueOf(selector, "padding"));
      expect(Math.max(floor, content), `${selector} box height`).toBeLessThanOrEqual(ceiling);
    }
  });
});
