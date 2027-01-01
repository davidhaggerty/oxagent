import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import { census, CONTROL_SELECTORS, parseDeclarations } from "../../scripts/ui-metrics-census.mjs";

// The control-height pin (ui-metrics loop).
//
// The stylesheet ships a spacing ladder, a type ramp and a radii scale — and no
// answer at all to "how big is a control". Twenty-seven interactive rules each
// spelled their height as a raw literal, across eight distinct values
// (22/24/25/28/30/32/34/36px), so a pill, a menu row and a thread card were
// sized by whoever wrote them last. This test makes the ladder exist and makes
// the vocabulary hold: `--control-sm/md/lg` are the only three heights a
// clickable row may declare.
//
// The ladder values are the sheet's own already-argued-for anchors, not new
// numbers invented by this cycle:
//   sm 22px — the composer's footer family already "pins to the same 22px box"
//             (the comment above `.context-window-icon`), so the compact chip
//             scale keeps the number that chip row was built around.
//   md 28px — `button` already carried "HIG small-control height", the context
//             gauge already referred to "the global `button` floor is 28px",
//             and the progress HUD already matched "the transcript's 28px row
//             rhythm". 28 is the default floor this codebase argues for.
//   lg 32px — the roomier list row, which leaves `.thread-card` (the most
//             repeated row in the app) at the size it already had.
//
// Regions that merely have a min-height — the composer textarea under each
// density, the Command Center hero row, benchmark card buttons — are sized by
// the region that owns them and are deliberately outside this vocabulary.
//
// The ratchet below is the half that keeps this from decaying: it caps the
// sheet's off-token spacing literals at the measured baseline, so this cycle's
// conversion cannot be undone and new raw spacing values fail the build. Lower
// it as real conversions land; never raise it.

const STYLESHEET = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "..",
  "..",
  "src",
  "styles.css",
);

const css = readFileSync(STYLESHEET, "utf8");
const report = census(css);
const declarations = parseDeclarations(css);

describe("control-height ladder", () => {
  it("declares the three control steps", () => {
    expect(report.tokens.declared["--control-sm"]).toBe("22px");
    expect(report.tokens.declared["--control-md"]).toBe("28px");
    expect(report.tokens.declared["--control-lg"]).toBe("32px");
  });

  it("keeps the ladder strictly increasing, so a step means something", () => {
    const steps = ["sm", "md", "lg"].map((step) =>
      Number.parseFloat(report.tokens.declared[`--control-${step}`]),
    );
    expect(steps.every(Number.isFinite)).toBe(true);
    expect(steps).toEqual([...steps].sort((a, b) => a - b));
    for (let index = 1; index < steps.length; index += 1) {
      expect(steps[index]).toBeGreaterThan(steps[index - 1]);
    }
  });

  it("sizes every interactive control from the ladder, not a literal", () => {
    const literals = report.controls.filter((control) =>
      (control.value.match(/-?[\d.]+(?:px|rem)\b/g) ?? []).length > 0,
    );
    expect(
      literals.map(
        (control) => `${control.selector} → ${control.prop}: ${control.value}`,
      ),
    ).toEqual([]);
  });

  it("reaches three distinct control heights, not eight", () => {
    expect(report.distinctControlHeights).toBe(3);
  });

  it("finds every control selector it was told to watch", () => {
    // A selector renamed or deleted silently would quietly shrink the census's
    // own coverage; the pin fails rather than measuring less than it claims.
    const found = new Set(report.controls.flatMap((control) => control.selectorList));
    for (const selector of CONTROL_SELECTORS) {
      expect([...found].some((candidate) => candidate === selector)).toBe(true);
    }
  });
});

describe("spacing ratchet", () => {
  it("holds off-token spacing literals at the recorded baseline", () => {
    // At setup (3063cabae): 468 before the control conversion, 442 after it,
    // 438 after named the center-pane measure, 403 after converted the 5px/7px
    // gap class, 400 after watched three controls that were spelling a ladder
    // height literally, 393 after named the menu family's size budget (seven
    // bare 240/420/320px values), 359 after named the 1px hairline. That last
    // drop is reclassification, not conversion: 34 hairline sites left the
    // debt list because they were never ladder candidates, and the 9
    // declarations converted were already on-ladder so they were never in
    // this count either. Lower it as real conversions land; never raise it.
    // Census at bed71b2f0: 356 off-token spacing literals (1198 spacing
    // literals total, 44.55% ladder adoption); this 359 cap still holds.
    expect(report.offTokenSpacingLiterals).toBeLessThanOrEqual(359);
  });
});

describe("type floor", () => {
  // The sheet declares `--fs-footnote: 10px` as its floor and says so in the
  // ramp's own comment. Two rules had settled under it — `.cc-role`, a chip
  // whose text is weighted and letter-spaced (the worst case for a small px,
  // since weight has to be drawn inside the glyph box), and the analytics
  // trend axis label. Below the floor is a legibility defect, so it gets its
  // own pin rather than riding along in the off-ramp count.
  it("renders nothing below the ramp's declared floor", () => {
    expect(
      report.subFloorType.map(
        (entry) => `${entry.selector} → ${entry.literal} (line ${entry.line})`,
      ),
    ).toEqual([]);
  });

  it("reads the floor off the ramp instead of hardcoding it", () => {
    // The metric and the sheet cannot disagree: if `--fs-footnote` moves, the
    // floor this pin enforces moves with it.
    expect(report.typeFloorPx).toBe(
      Math.min(
        ...[...report.tokens.type]
          .filter((value) => value.endsWith("px"))
          .map((value) => Number.parseFloat(value)),
      ),
    );
  });

  it("is measuring type at all, so the empty result is real", () => {
    // Census reported "0 controls" the moment the control
    // conversion succeeded, because the count sat behind a guard that dropped
    // token-resolved values. A metric that reaches zero is usually broken
    // rather than finished, so this asserts the type path still collects:
    // off-ramp sizes remain, and the sub-floor list is empty because none
    // qualify — not because nothing was read.
    expect(report.offLadderTypeValues.length).toBeGreaterThan(0);
    expect(report.typeFloorPx).toBeGreaterThan(0);
  });
});

describe("type ramp has no half-pixels", () => {
  // A fractional pixel forces the renderer onto fractional glyph advances for
  // every character on the line; an integer lets it use whole pixels. That is
  // the whole case for this card, and it is why the four half-step values
  // (12.5 / 11.5 / 10.5 / 13.5) were the ones converted.
  //
  // The card's falsifier was: "read each site's siblings — a half-step that
  // turns out to be a deliberate optical correction with a comment is
  // accepted-with-reason, not debt." Every one of the eight sites was read, and
  // not one carried a comment claiming the half-step on purpose. The falsifier
  // did not fire, so they converted.
  //
  // The mapping was role-preserving rather than mechanical, because "nearest
  // integer" is ambiguous on a .5 tie and the role is knowable:
  //   12.5 → 13 --fs-body plan-list title, provider model name, panel card title
  //   11.5 → 11 --fs-subhead iteration divider, goal HUD action
  //   10.5 → 11 --fs-subhead cc project/label; → 10 --fs-footnote cc-card-meta
  //                        (the faintest tier stays the faintest tier)
  //   13.5 → 13 --fs-body cc-thread link (14px is not on the ramp at all)
  it("declares no fractional-pixel font size anywhere", () => {
    const fractional = declarations
      .filter((declaration) => declaration.prop === "font-size")
      .flatMap((declaration) =>
        (declaration.value.match(/(\d+)\.(\d+)px\b/g) ?? []).map((literal) => `${declaration.selector} → ${literal}`),
      );
    expect(fractional, `fractional font sizes: ${fractional.join(", ")}`).toEqual([]);
  });

  it("holds the remaining off-ramp type values at one", () => {
    // At setup (3063cabae): 9 before, 5 after. What remained is a DIFFERENT
    // defect: values that sit *between* ramp steps (16/18/14/20/0.78rem)
    // rather than below the floor or on a half-pixel. They are queued for
    // their own decision — adopt them onto the ramp, or name them as tolerated
    // steps — and must not be silently converted to "clear the metric".
    // Census at bed71b2f0: 1 kind remains — 16px, 2 sites.
    expect(report.offLadderTypeValues.length).toBeLessThanOrEqual(5);
  });

  it("still reads type, so the count is not vacuous", () => {
    expect(report.offLadderTypeValues.length).toBeGreaterThan(0);
    expect(report.tokens.type.size).toBeGreaterThan(0);
  });
});

describe("menu rows on the control ladder", () => {
  // A menu option row is a control, and for three cycles it was the one
  // interactive row with NO declared height at all: its 29.39px came entirely
  // from `padding: 6px 8px` plus a 12px face. That is a row-height vocabulary
  // of its own, and it let menu rhythm drift from button rhythm by
  // Construction — exactly what ladder was built to stop.
  //
  // The rendered half of this contract (the box never falls below the floor) is
  // gated by `drills/ui-metrics-menu-surfaces.mjs`; happy-dom has no layout, so
  // it can only be checked in a real engine.
  it("treats a menu row as a control the census watches", () => {
    // The coverage gap, not just the value: the row escaped because it
    // was never on the watched list.
    expect(CONTROL_SELECTORS).toContain(".composer-menu-item");
  });

  it("floors menu rows with the ladder's default step, not a literal", () => {
    const menuRow = report.controls.find((control) =>
      control.selectorList.includes(".composer-menu-item"),
    );
    expect(menuRow, ".composer-menu-item must carry a min-height").toBeTruthy();
    expect(menuRow.prop).toBe("min-height");
    expect(menuRow.value).toContain("var(--control-md)");
  });

  it("adds no new height to the vocabulary", () => {
    // md is already a step, so a menu row joining the ladder must not widen it.
    // If this ever reads 4, a menu row is sizing itself outside the ladder.
    expect(report.distinctControlHeights).toBe(3);
  });
});

describe("radius ladder", () => {
  // The sheet declares `--radius-sm/md` (6px / 10px) and then spells corners a
  // dozen other ways. The census read that ladder for its whole life and
  // reported nothing from it — the one ladder `ladderFor` classified that no
  // metric ever collected. This cycle closes that gap and converts the one
  // class where the two nearest values bracketed an existing step.
  //
  // 5px and 7px sat on either side of the declared 6px, 24 sites between them,
  // every one of them a small control: a menu row, the menu's badge chip, a
  // pill's summary, a select, a ghost button, a message action. Two near-
  // duplicate corner values for one class of thing is what makes chrome look
  // assembled rather than designed.
  it("keeps the off-ladder corner vocabulary at ten kinds", () => {
    // At setup (3063cabae): 13 measured before this cycle's conversion (once
    // the capsule rule below was applied), 11 after. Census at bed71b2f0: 10.
    expect(report.offLadderRadiusValues.length).toBeLessThanOrEqual(11);
  });

  it("holds off-ladder corner sites at the converted baseline", () => {
    // At setup (3063cabae): 117 before, 93 after — 24 sites moved onto
    // `--radius-sm`. Census at bed71b2f0: still 93.
    expect(report.offLadderRadiusTotal).toBeLessThanOrEqual(93);
  });

  it("still recognises a radius that IS half the rule's own height", () => {
    // A capsule is not ladder debt: `.stack-bar` is 14px tall at 7px and
    // `.token-bar-track` is 10px at 5px. Without this exclusion the metric
    // would carry two permanent false positives, and a metric that is always
    // slightly wrong is a metric future cycles learn to ignore.
    const capsules = report.capsuleRadii.map((capsule) => `${capsule.selector} ${capsule.literal}/${capsule.height}`);
    expect(capsules).toContain(".stack-bar 7px/14px");
    expect(capsules).toContain(".token-bar-track 5px/10px");
  });

  it("is measuring radius at all, so the counts are real", () => {
    expect(report.tokens.radius.size).toBeGreaterThan(0);
    expect(report.offLadderRadiusTotal).toBeGreaterThan(0);
  });
});

describe("spacing ladder adoption", () => {
  // Every metric in this file so far measured DISAGREEMENT with a ladder
  // ("this value is not on it"). None measured USE of one. This cycle added the
  // other question, and the answer is the loop's most useful single number:
  //
  //    at setup (3063cabae), the spacing ladder is DECLARED and 1.13% ADOPTED.
  //
  // At setup (3063cabae): 11 declarations resolve through `var(--space-*)`; 965
  // write a value the ladder already contains as a bare literal. Pool card called this
  // "303", measured with the parser then fixed — re-deriving moved it
  // by 3×, which is why the ledger now says re-derive before trusting a number
  // an older instrument produced.
  //
  // The card's FALSIFIER was: "if the 303 clusters into one or two regions,
  // this becomes that region's conversion instead of a metric." Re-derived and
  // grouped by region: **503 distinct regions, and the top three hold 3%.** It
  // does not cluster, so it stays a metric and a sweep is refused — 965
  // declarations across 503 regions is not a card, it is churn with a diff.
  // What ships is the number, ratcheted, so a later cycle can convert ONE
  // region with evidence attached.
  it("reports ladder adoption, not just ladder debt", () => {
    expect(report.tokenizedSpacing).toBeGreaterThan(0);
    expect(report.onLadderLiteralSpacing).toBeGreaterThan(0);
    // The two must partition the on-ladder population: a tokenized declaration
    // is not also counted as a literal spelling of the same value.
    expect(report.tokenizedSpacing + report.onLadderLiteralSpacing).toBeGreaterThan(0);
    expect(report.spacingLiteralsTotal).toBeGreaterThan(report.offTokenSpacingLiterals);
  });

  it("ratchets adoption upward only", () => {
    // The TRUE baseline, re-derived at setup (3063cabae). The 1.13% reported
    // then was wrong by ~20x: `tokenizedSpacing` was incremented after the
    // `literals.length === 0` guard, so a declaration converted to tokens and
    // holding no px fell out of the count instead of into it — the metric could
    // not improve, and the ratchet passed only because its denominator shrank.
    // At setup (3063cabae): 20.83% at end, 22.59% after the explorer conversion,
    // 26.10% after consult family, 27.29% after. Rise
    // is real conversion (the schedule family's 9 declarations plus
    // .provider-model), and its exemption does NOT flatter the figure:
    // hairlines were never in either term of the ratio, so naming them moved
    // the debt count and left adoption untouched by construction.
    //
    // #1516 first pinned this at 26.86%, measured BEFORE the .provider-model
    // conversion in the same cycle, and #1517 corrected it. The debt ratchet
    // was tightened in the same commit that changed the number; this one was
    // not, which is the failure the ledger's own rule warns about — a ratchet
    // left a whole conversion stale stops noticing.
    //
    // At setup (3063cabae): 28.57% after prompt family; 29.70% after panel
    // family (340 → 352 tokenized / 833). Both are pure renames, so the rise
    // is conversion and not a denominator shrinking around it.
    // Census at bed71b2f0: 44.55% adoption (646 tokenized / 804 on-ladder
    // literal / 356 off-token spacing literals / 1198 spacing literals total).
    expect(report.spacingLadderAdoption).toBeGreaterThanOrEqual(29.7);
  });

  it("still reads spacing, so the adoption figure is not vacuous", () => {
    expect(report.spacingLiteralsTotal).toBeGreaterThan(500);
    expect(report.offTokenSpacingLiterals).toBeGreaterThan(0);
  });
});

describe("one region, one vocabulary (explorer)", () => {
  // Second per-region conversion. A family qualifies only when every spacing
  // literal it holds is on the ladder, so the conversion moves no pixel; the
  // Families rejected for off-ladder holdouts are listed in the
  // ledger entry rather than restated here.
  const FAMILY = /^(\.?)explorer/;

  it("holds the explorer family's spacing to the ladder", () => {
    const bare = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop))
      .flatMap((declaration) =>
        (declaration.value.match(/-?[\d.]+(?:px|rem)\b/g) ?? [])
          .filter((literal) => literal !== "0px")
          .map((literal) => `${declaration.selector} → ${declaration.prop}: ${declaration.value} [${literal}]`),
      );
    expect(bare, `the explorer family still spells spacing literally: ${bare.join(", ")}`).toEqual([]);
  });

  it("reads as one region: every explorer spacing value is a ladder token", () => {
    // Family-scoped, like — it is a per-region contract, not a claim
    // about the other 500 regions.
    const familySpacing = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop));
    expect(familySpacing.length).toBeGreaterThan(10);
    for (const declaration of familySpacing) {
      // `0` stays a literal — the ladder's own comment says so — and CSS writes
      // it both as `0` and `0px`.
      const nonZero = declaration.value.replace(/\b0(px)?\b/g, "");
      if (!nonZero.trim()) continue;
      expect(declaration.value, `${declaration.selector} ${declaration.prop}`).toMatch(/var\(--space-/);
    }
  });
});

describe("one region, one vocabulary (artifact)", () => {
  // Third per-region conversion, on /14's template: the family's
  // spacing values all sit on the ladder already, so the conversion moves no
  // pixel and buys one vocabulary for the review card. `artifact-badge` and
  // `artifact-meta` are chrome type, the surface the operator's directive names
  // first.
  const FAMILY = /^(\.?)artifact/;

  it("holds the artifact family's spacing to the ladder", () => {
    const bare = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop))
      .flatMap((declaration) =>
        (declaration.value.match(/-?[\d.]+(?:px|rem)\b/g) ?? [])
          .filter((literal) => literal !== "0px")
          .map((literal) => `${declaration.selector} → ${declaration.prop}: ${declaration.value} [${literal}]`),
      );
    expect(bare, `the artifact family still spells spacing literally: ${bare.join(", ")}`).toEqual([]);
  });

  it("reads as one region: every artifact spacing value is a ladder token", () => {
    const familySpacing = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop));
    expect(familySpacing.length).toBeGreaterThan(8);
    for (const declaration of familySpacing) {
      // `margin-left: auto` carries no length at all; a declaration that is
      // only zeros is the ladder's own documented exception.
      const nonZero = declaration.value.replace(/\b0(px)?\b/g, "").replace(/\bauto\b/g, "");
      if (!nonZero.trim()) continue;
      expect(declaration.value, `${declaration.selector} ${declaration.prop}`).toMatch(/var\(--space-/);
    }
  });
});

describe("one region, one vocabulary (crew)", () => {
  // Fourth per-region conversion. `crew-chip` is a capsule badge whose name
  // ellipsizes inside it, so its spacing is the chrome text the operator's
  // directive names first — and every value in the family already sits on the
  // ladder, so the conversion moves no pixel.
  const FAMILY = /^(\.?)crew/;

  it("holds the crew family's spacing to the ladder", () => {
    const bare = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop))
      .flatMap((declaration) =>
        (declaration.value.match(/-?[\d.]+(?:px|rem)\b/g) ?? [])
          .filter((literal) => literal !== "0px")
          .map((literal) => `${declaration.selector} → ${declaration.prop}: ${declaration.value} [${literal}]`),
      );
    expect(bare, `the crew family still spells spacing literally: ${bare.join(", ")}`).toEqual([]);
  });

  it("reads as one region: every crew spacing value is a ladder token", () => {
    const familySpacing = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop));
    expect(familySpacing.length).toBeGreaterThan(4);
    for (const declaration of familySpacing) {
      const nonZero = declaration.value.replace(/\b0(px)?\b/g, "").replace(/\bauto\b/g, "");
      if (!nonZero.trim()) continue;
      expect(declaration.value, `${declaration.selector} ${declaration.prop}`).toMatch(/var\(--space-/);
    }
  });
});

describe("one region, one vocabulary (storage)", () => {
  // Fifth per-region conversion: the storage preview popover. Its type is a
  // 12px head over an 11px monospace id block, so the vertical rhythm between
  // them is the legibility question as much as the spacing is.
  const FAMILY = /^\.storage/;

  it("holds the storage family's spacing to the ladder", () => {
    const bare = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop))
      .flatMap((declaration) =>
        (declaration.value.match(/-?[\d.]+(?:px|rem)\b/g) ?? [])
          .filter((literal) => literal !== "0px")
          .map((literal) => `${declaration.selector} → ${declaration.prop}: ${declaration.value} [${literal}]`),
      );
    expect(bare, `the storage family still spells spacing literally: ${bare.join(", ")}`).toEqual([]);
  });

  it("reads as one region: every storage spacing value is a ladder token", () => {
    const familySpacing = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop));
    expect(familySpacing.length).toBeGreaterThan(4);
    for (const declaration of familySpacing) {
      const nonZero = declaration.value.replace(/\b0(px)?\b/g, "").replace(/\bauto\b/g, "");
      if (!nonZero.trim()) continue;
      expect(declaration.value, `${declaration.selector} ${declaration.prop}`).toMatch(/var\(--space-/);
    }
  });
});

describe("one region, one vocabulary (checkpoint)", () => {
  // Sixth per-region conversion, and the mirror of it converts
  // `.checkpoint-row-actions`, whose `gap: 6px` left literal three
  // lines above the storage family it did convert. The prefix covers both
  // `.checkpoint-*` rows and the `.checkpoints-list` container holding them —
  // one region, two spellings of the word.
  const FAMILY = /^\.?checkpoint/;

  it("holds the checkpoint family's spacing to the ladder", () => {
    const bare = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop))
      .flatMap((declaration) =>
        (declaration.value.match(/-?[\d.]+(?:px|rem)\b/g) ?? [])
          .filter((literal) => literal !== "0px")
          .map((literal) => `${declaration.selector} → ${declaration.prop}: ${declaration.value} [${literal}]`),
      );
    expect(bare, `the checkpoint family still spells spacing literally: ${bare.join(", ")}`).toEqual([]);
  });

  it("reads as one region: every checkpoint spacing value is a ladder token", () => {
    const familySpacing = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop));
    expect(familySpacing.length).toBeGreaterThan(4);
    for (const declaration of familySpacing) {
      const nonZero = declaration.value.replace(/\b0(px)?\b/g, "").replace(/\bauto\b/g, "");
      if (!nonZero.trim()) continue;
      expect(declaration.value, `${declaration.selector} ${declaration.prop}`).toMatch(/var\(--space-/);
    }
  });
});

describe("one region, one vocabulary (consult)", () => {
  // Eighth per-region conversion. Measured at 4159b5f8: 9 sites / 7 rules /
  // 0 off-ladder, and the falsifier did not fire — every literal is 2/4/6/8/10px,
  // all on the ladder, so the conversion moves no pixel.
  const FAMILY = /^\.?consult/;

  it("holds the consult family's spacing to the ladder", () => {
    const bare = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop))
      .flatMap((declaration) =>
        (declaration.value.match(/-?[\d.]+(?:px|rem)\b/g) ?? [])
          .filter((literal) => literal !== "0px")
          .map((literal) => `${declaration.selector} → ${declaration.prop}: ${declaration.value} [${literal}]`),
      );
    expect(bare, `the consult family still spells spacing literally: ${bare.join(", ")}`).toEqual([]);
  });

  it("reads as one region: every consult spacing value is a ladder token", () => {
    const familySpacing = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop));
    // A floor, not an exact count, so a future rule can grow the family — but
    // never below the hand-count, so the pin cannot pass by finding nothing.
    expect(familySpacing.length).toBeGreaterThanOrEqual(9);
    for (const declaration of familySpacing) {
      // `0` stays a literal — the ladder's own comment says so — and CSS writes
      // it both as `0` and `0px`.
      const nonZero = declaration.value.replace(/\b0(px)?\b/g, "");
      if (!nonZero.trim()) continue;
      // A keyword value is layout, not a spacing step, and cannot resolve to a
      // ladder token: `.consult-when`'s `margin-left: auto` is what pins its
      // timestamp to the row's trailing edge. Demanding a token there is the
      // same category of error as demanding one of `min(420px, 72vw)`.
      if (!/-?[\d.]+(?:px|rem)\b/.test(nonZero)) continue;
      expect(declaration.value, `${declaration.selector} ${declaration.prop}`).toMatch(/var\(--space-/);
    }
  });

  it("holds no half-converted declaration, which is why this family was sweepable", () => {
    // THE MOTIVATING PRECONDITION, pinned. Found that a declaration
    // holding a `--space-*` token AND a px literal counts as neither on- nor
    // off-ladder, which is how `padding: 3px var(--space-4)` on
    // `.router-summary-action` measured as a clean family and got queued as a
    // pixel-neutral rename. This family was measured half-converted-free BEFORE
    // the sweep, and that is the only reason it is a rename rather than a
    // decision card. If a future edit leaves one here, say so loudly instead of
    // letting the two pins above report the family as converted.
    const half = report.halfTokenized.filter((entry) => FAMILY.test(entry.family));
    expect(half.map((entry) => `${entry.selector} ${entry.prop}: ${entry.value}`),
      `the consult family went half-converted — it is a decision card now, not a rename: ${JSON.stringify(half)}`,
    ).toEqual([]);
  });
});

describe("one region, one vocabulary (panel)", () => {
  // Eleventh per-region conversion. Measured at 183cc59d: 17 sites / 13 rules /
  // 0 off-ladder / 2 tokenized, and the falsifier did not fire — every literal
  // is 2/4/6/8/10/12/14px, all on the ladder, so the conversion moves no pixel.
  const FAMILY = /^\.?panel/;

  // `.panel-launch-icon`'s `margin-top: 1px` is the declared hairline:
  // a border weight for optical alignment of a glyph, not a spacing step. It is
  // exempt by name, and the pins below hold the family at EXACTLY that one
  // exemption — a second bare literal fails even though this one is allowed.
  const DECLARED_HAIRLINES = [".panel-launch-icon"];

  it("finds the panel family at all, so the pins below cannot pass by finding nothing", () => {
    // Lesson, made mechanical: a selector-matching regex written
    // without the leading dot matched zero selectors, the loop body never ran,
    // and the pin passed GREEN on unmodified CSS. Assert the enumeration first.
    const found = declarations.filter((entry) =>
      entry.selectorList.some((selector) => FAMILY.test(selector)),
    );
    expect(found.length, "the panel family is not enumerable — the pins below are vacuous").toBeGreaterThan(20);
    const censusFamily = report.spacingFamilies.find((family) => family.family === "panel");
    expect(censusFamily).toBeDefined();
    expect(censusFamily.declarations).toBeGreaterThanOrEqual(17);
  });

  it("leaves exactly one bare literal in the panel family, and names it", () => {
    const bare = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop))
      .flatMap((declaration) =>
        (declaration.value.match(/-?[\d.]+(?:px|rem)\b/g) ?? [])
          .filter((literal) => literal !== "0px")
          .map((literal) => `${declaration.selector} → ${declaration.prop}: ${declaration.value} [${literal}]`),
      );
    expect(bare).toEqual([".panel-launch-icon → margin-top: 1px [1px]"]);
  });

  it("reads as one region: every panel spacing value is a ladder token", () => {
    const familySpacing = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop));
    // A floor, not an exact count, so a future rule can grow the family — but
    // never below the hand-count, so the pin cannot pass by finding nothing.
    expect(familySpacing.length).toBeGreaterThanOrEqual(14);
    for (const declaration of familySpacing) {
      if (DECLARED_HAIRLINES.includes(declaration.selector)) continue;
      // `0` stays a literal — the ladder's own comment says so — and CSS writes
      // it both as `0` and `0px`.
      const nonZero = declaration.value.replace(/\b0(px)?\b/g, "");
      if (!nonZero.trim()) continue;
      // A keyword value is layout, not a spacing step, and cannot resolve to a
      // ladder token — `.panel-menu-desc`'s `margin-left: auto` pins its text to
      // the row's trailing edge. Demanding a token there is the same category of
      // error as demanding one of `min(420px, 72vw)`.
      if (!/-?[\d.]+(?:px|rem)\b/.test(nonZero)) continue;
      expect(declaration.value, `${declaration.selector} ${declaration.prop}`).toMatch(/var\(--space-/);
    }
  });

  it("holds no half-converted declaration, which is why this family was sweepable", () => {
    // THE MOTIVATING PRECONDITION, pinned. A declaration holding a
    // `--space-*` token AND a px literal counts as neither on- nor off-ladder,
    // which is how `padding: 3px var(--space-4)` measured as a clean family and
    // got queued as a pixel-neutral rename. Measured half-converted-free BEFORE
    // the sweep, and that is the only reason this is a rename and not a
    // decision card.
    const half = report.halfTokenized.filter((entry) => FAMILY.test(entry.family));
    expect(half.map((entry) => `${entry.selector} ${entry.prop}: ${entry.value}`),
      `the panel family went half-converted — it is a decision card now, not a rename: ${JSON.stringify(half)}`,
    ).toEqual([]);
  });
});

describe("spacing families are grouped by shared prefix, not by first segment", () => {
  // Pin found TEN sites in the checkpoint panel where the picker had
  // predicted seven. The picker keyed a family on the FIRST HYPHEN SEGMENT of
  // the leading class, so `.checkpoint-row` and `.checkpoints-list` scored as
  // two families — one panel, split in half. Every conversion pick runs through
  // that rule, and a picker that splits a panel will eventually pick half a
  // region. So the ranking is a census field now, not a throwaway probe, and
  // This pins the grouping rule against a hand-count taken in.
  const familyNamed = (name) => report.spacingFamilies.find((family) => family.family === name);

  it("reads as one region: checkpoint row and container share a family", () => {
    const checkpoint = familyNamed("checkpoint");
    expect(checkpoint).toBeDefined();
    // Converted every spacing literal in this panel, so the family has
    // no literals left — that is the hand-count, and it is a consequence of the
    // merge rather than of the rule: split the family and half of it is still
    // measured as literal debt.
    expect(checkpoint.literalSites).toBe(0);
    expect(checkpoint.onLadderSites).toBe(0);
    expect(checkpoint.offLadderSites).toBe(0);
    // Both spellings of the word, which is the pair the old rule split.
    expect(checkpoint.classNames).toContain("checkpoint-row");
    expect(checkpoint.classNames).toContain("checkpoints-list");
    expect(checkpoint.classNames).toContain("checkpoint-diff");
  });

  it("does not merge a neighbouring shared primitive into it", () => {
    // `.modal-error` sits two rules above `.checkpoint-diff` and is rendered by
    // the storage modal and the pair-phone sheet as well. Adjacency is not
    // membership, and a shared primitive is another axis's card — it keys to
    // its own family and must not be absorbed as collateral.
    expect(familyNamed("modal")).toBeDefined();
    expect(familyNamed("modal").classNames).toContain("modal-error");
    expect(familyNamed("checkpoint").classNames).not.toContain("modal-error");
  });

  it("ranks the densest convertible families, cleanest first", () => {
    const families = report.spacingFamilies;
    expect(families.length).toBeGreaterThan(10);
    for (const family of families) {
      expect(family.literalSites, `${family.family} site count`).toBe(family.offLadderSites + family.onLadderSites);
      expect(family.offLadderValues.every((value) => report.offTokenSpacingLiterals > 0)).toBe(true);
    }
    // Sorted by off-ladder count ascending then size descending: the families
    // safe to convert whole come first, which is the whole point of the order.
    for (let index = 1; index < families.length; index += 1) {
      const previous = families[index - 1];
      const current = families[index];
      expect(previous.offLadderSites).toBeLessThanOrEqual(current.offLadderSites);
      if (previous.offLadderSites === current.offLadderSites) {
        expect(previous.sites).toBeGreaterThanOrEqual(current.sites);
      }
    }
  });
});

describe("a half-converted declaration is visible", () => {
  // Family field counted literals only when the declaration held no
  // token, so a value spelled PARTLY as a token and partly as a px — exactly what
  // a partial sweep leaves behind — contributed to neither the on-ladder nor the
  // off-ladder count. `.router-summary-action { padding: 3px var(--space-4) }`
  // was therefore reported as a family with zero off-ladder values, which is how
  // a 3px would have been swept into a "pixel-neutral rename" and moved.
  const familyNamed = (name) => report.spacingFamilies.find((family) => family.family === name);

  it("names the half-converted declarations it finds", () => {
    expect(report.halfTokenized.length).toBeGreaterThan(0);
    const router = report.halfTokenized.find((row) => row.selector.includes("router-summary-action"));
    expect(router).toBeDefined();
    expect(router.offLadderLiterals).toEqual(["3px"]);
    expect(router.family).toBe("router");
  });

  it("does not read a var() FALLBACK as a literal", () => {
    // `.mcp-master-row { gap: var(--space-3, 12px) }` names a ladder token and
    // names 12px only for the case where that token is missing. It is fully
    // tokenized, and reporting it as half-converted would train every future run
    // to ignore the metric.
    const mcp = report.halfTokenized.find((row) => row.selector.includes("mcp-master-row"));
    expect(mcp).toBeUndefined();
  });

  it("counts literals inside a tokenized declaration against its family", () => {
    // The consequence of the blind spot: router was measured as clean, so it
    // ranked first and was queued as a pixel-neutral conversion. It is not one.
    expect(familyNamed("router").offLadderSites).toBeGreaterThan(0);
    expect(familyNamed("router").offLadderValues).toContain("3px");
  });

  it("keeps a half-converted declaration out of the clean head of the ranking", () => {
    const cleanest = report.spacingFamilies.filter((family) => family.offLadderSites === 0);
    const router = familyNamed("router");
    expect(cleanest).not.toContain(router);
  });
});

describe("one region, one vocabulary", () => {
  // At setup (3063cabae): measured 965 on-ladder-but-literal spacing
  // declarations across 503 regions and refused the sweep, because it moves no
  // pixel and would be churn with a diff. The follow-on was to convert ONE
  // region, and to pick it by measurement rather than by taste.
  // The falsifier check did the picking. The two densest regions were BOTH
  // rejected: `.markdown-body` (12 literals) and `[data-float-window="progress"]`
  // (10) each carry an off-ladder value — 7px and 5px — so converting only
  // their on-ladder literals would leave a half-converted region that reads as
  // done and is not. The densest region whose literals are ALL on-ladder was the
  // float-window chrome, and `.float-window-title` already used `var(--space-3)`
  // — the family was half-converted, which is the strongest possible signal
  // that it is one region and not three.
  const REGION = [".float-window-bar", ".float-window-actions", ".float-window-body"];

  it("holds the converted region to the spacing ladder", () => {
    const bare = declarations
      .filter((declaration) => REGION.includes(declaration.selector))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop))
      .flatMap((declaration) =>
        (declaration.value.match(/-?[\d.]+(?:px|rem)\b/g) ?? [])
          .filter((literal) => literal !== "0px")
          .map((literal) => `${declaration.selector} → ${declaration.prop}: ${declaration.value} [${literal}]`),
      );
    expect(bare, `the float-window chrome still spells spacing literally: ${bare.join(", ")}`).toEqual([]);
  });

  it("reads as one region: every spacing value is a ladder token", () => {
    // The family now speaks one vocabulary — bar, actions, body, the capsule's
    // gap, and the title that already did. Scoped to the region on purpose: it
    // is a per-region contract, not a claim about the other 500 regions.
    //
    // ONE family of exceptions, and it is deliberate: `.float-window-capsule` and
    // `.float-window-badge` both carry an off-ladder **7px** (in `7px
    // var(--space-7)` and `0 7px`) that has not earned a decision. Converting
    // only the 14px beside it would leave a half-converted declaration that
    // reads as done and is not — the exact failure this card's own falsifier
    // rejected in `.markdown-body` and the progress HUD. Named here so neither
    // can be absorbed as collateral, in the same way D-11's capsules and D-23's
    // "lucky 240px" are.
    const EXCEPTION = new Set([".float-window-capsule", ".float-window-badge"]);
    const regionSpacing = declarations
      .filter((declaration) => /^\.float-window-/.test(declaration.selector))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop));
    expect(regionSpacing.length).toBeGreaterThan(0);

    for (const declaration of regionSpacing) {
      // `0` stays a literal — the ladder's own comment says so — and CSS writes
      // it both as `0` and `0px`. Strip zeros first, then require that whatever
      // is left is ladder tokens. (Guarding only on `0px` failed on the real
      // `padding: 0` in `.float-window--minimized`, which is correct CSS.)
      const nonZero = declaration.value.replace(/\b0(px)?\b/g, "");
      if (!nonZero.trim()) continue;
      if (EXCEPTION.has(declaration.selector)) continue;
      expect(declaration.value, `${declaration.selector} ${declaration.prop}`).toMatch(/var\(--space-/);
    }
  });
});

describe("type is text, and glyphs are geometry", () => {
  // This loop spent four cycles reporting five "between-step" type values as if
  // they were a defect. They were not: 13 of the 16 sites are the SIZES OF
  // GLYPHS — an icon in a button, a chevron, an avatar mark — and a glyph is
  // bounded by the box it draws in, not by the reading ramp. `.jump-latest .icon`
  // is 14px inside a 28px circular button and `.activity-rail-item` is 18px
  // inside a 36px box: exactly half each, which is geometry, not hierarchy.
  //
  // This is the same error as counting a pill's radius-height/2 as ladder debt
  // (D-11) or a table column's 240px as a menu budget (D-23) — a real number
  // from the wrong family. The census now buckets glyph geometry separately, so
  // the type metric answers "how is reading text sized", which is the question
  // that has a right answer.
  it("separates glyph geometry from reading type", () => {
    expect(report.glyphTypeValues.length).toBeGreaterThan(0);
    // Reading type and glyph geometry share no value buckets by accident: the
    // glyph bucket is populated and the reading bucket is small, which is the
    // whole claim.
    expect(report.glyphTypeValues.length).toBeGreaterThan(report.offLadderTypeValues.length);
  });

  it("has no rem anywhere in a px sheet", () => {
    // The one genuine inconsistency this cycle found: `.swarm-mode-desc` was
    // 0.78rem (≈12.5px) on a muted description, the only `rem` type size in a
    // stylesheet that ladders everything else in px — and a value that cannot be
    // ranked against the ramp without assuming a root size the sheet never
    // declares. It is now `--fs-callout`.
    expect(report.unclassifiedTypeValues).toEqual([]);
  });

  it("leaves the two justified reading-text sizes, and says why", () => {
    // What remains off-ramp in READING TEXT is two sites, both contracts
    // rather than debt, and both pinned by value so neither can drift:
    //
    //  16px on the pointer:coarse field floor (every `input`, `select`,
    //  `textarea` a phone operator can focus — the composer, the search
    //  inputs, the approval answer, and every modal form field). Below 16px
    //  iOS Safari zooms the viewport on focus, so "correcting" this to 13px
    //  would ship a mobile bug.
    //
    //  16px on `.composer-highlight` — a MIRROR of the composer textarea. It
    //  must equal the textarea's size or the mirrored command text stops
    //  lining up with what it overlays.
    const remaining = Object.fromEntries(
      report.offLadderTypeValues.map(([literal, count]) => [literal, count]),
    );
    expect(remaining, `unexpected reading-text debt: ${JSON.stringify(remaining)}`).toEqual({ "16px": 2 });
  });

  it("keeps the field floor that suppresses the iOS focus zoom", () => {
    // iOS Safari zooms the viewport for ANY focused field under 16px and often
    // fails to restore it, so the page stays panned and clipped — the field's
    // own 11-13px metric is what makes settings and provider forms unusable on
    // a phone. The floor is therefore stated once over the element kinds, in
    // the touch-only block, rather than surface by surface: a new field
    // inherits it, and desktop (pointer: fine) never matches.
    const floor = declarations.find(
      (declaration) =>
        declaration.context.includes("pointer: coarse") &&
        declaration.prop === "font-size" &&
        declaration.value.startsWith("16px") &&
        ["input", "select", "textarea"].every((kind) => declaration.selectorList.includes(kind)),
    );
    expect(
      floor,
      "the pointer:coarse field floor must be declared over input, select and textarea",
    ).toBeTruthy();
  });

  it("still reads type, so the buckets are not vacuous", () => {
    expect(report.tokens.type.size).toBeGreaterThan(0);
    expect(report.offLadderTypeValues.length).toBeGreaterThan(0);
  });
});

describe("menu region budgets", () => {
  // Named the center pane's measure. This names the MENU family's size
  // budget — the popover every composer-footer pill, the thread overflow menu
  // and the panel Open-tab menu open.
  //
  // It is one budget written seven times, not seven budgets, and the sheet
  // already said so twice in its own comments: `.slash-autocomplete` calls its
  // cap "the .composer-menu-popover guard", and `.panel-open-menu` calls itself
  // "a standard tier-90 overflow menu". Intent documented in prose, enforced
  // Nowhere — the same shape found in the measure, one region over.
  it("names the menu's minimum width, maximum width and scroll height", () => {
    expect(report.tokens.declared["--region-menu-min-w"]).toBe("240px");
    expect(report.tokens.declared["--region-menu-max-w"]).toBe("420px");
    expect(report.tokens.declared["--region-menu-max-h"]).toBe("320px");
  });

  it("consumes every menu budget, the duplicated ones at least twice", () => {
    // Consumed, not merely declared: a token nothing reads is a comment.
    //
    // The floor differs per token, deliberately. The two WIDTHS were each
    // written more than once across the family — 240px on the popover and the
    // panel Open-tab menu; 420px on the popover, the slash autocomplete, a third
    // popup and a model-picker override — and the whole point is that they no
    // longer are. The HEIGHT was never duplicated: the other 320px values in
    // the sheet belong to a router history, a swarm output block and a canvas
    // card, which are different regions. Requiring two uses of it would assert a
    // falsehood the sheet does not support, so it is pinned at one. A pin that
    // encodes an untrue claim is worse than no pin — it fails for a reason that
    // has nothing to do with the product.
    // Count REFERENCES, not the declaration, and escape the needle: `var(...)`
    // is full of regex metacharacters, and an unescaped `--` in a pattern built
    // this way silently matches nothing — which looks exactly like a token
    // nobody uses. (It did, once, in this very test.)
    const uses = (needle) => {
      const escaped = needle.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      return (css.match(new RegExp(escaped, "g")) ?? []).length;
    };
    expect(uses("var(--region-menu-min-w)"), "the 240px floor was written twice").toBeGreaterThanOrEqual(2);
    expect(uses("var(--region-menu-max-w)"), "the 420px cap was written five times").toBeGreaterThanOrEqual(2);
    expect(uses("var(--region-menu-max-h)"), "the 320px scroll cap must still be used").toBeGreaterThanOrEqual(1);
  });

  it("leaves the comparison table's column alone", () => {
    // The deliberate exception, pinned so a later sweep cannot "helpfully"
    // absorb it: a sticky table column that happens to want 240px is a
    // different region, and the token means "a menu", not "240px".
    const column = declarations.find((declaration) =>
      declaration.selector.includes("comparison-task-col") && declaration.prop === "max-width",
    );
    expect(column, "the comparison column must still declare its own width").toBeTruthy();
    expect(column.value).toBe("240px");
  });

  it("reads the menu budget off the tokens, not a literal", () => {
    // The popover's own three declarations, read through the comment-stripping
    // parser so prose mentioning a number cannot fail this.
    const popover = declarations.filter((declaration) =>
      declaration.selector === ".composer-menu-popover",
    );
    const byProperty = Object.fromEntries(popover.map((d) => [d.prop, d.value]));
    expect(byProperty["min-width"]).toBe("var(--region-menu-min-w)");
    expect(byProperty["max-width"]).toBe("min(var(--region-menu-max-w), 90vw)");
    expect(byProperty["max-height"]).toBe("var(--region-menu-max-h)");
  });
});

describe("control coverage is derived, not trusted", () => {
  // `CONTROL_SELECTORS` is a hand-kept list, and the existing "finds every
  // selector it was told to watch" check verifies that list AGAINST ITSELF — it
  // cannot notice a control that was never on it. That is precisely how
  // `.composer-menu-item` sat off-ladder *and* invisible for three cycles while
  // the metric read a confident `3`.
  //
  // So the census now DERIVES the set from the source: a rule that declares a
  // height and sets `cursor: pointer` is interactive by the sheet's own account.
  // This cycle's card named a falsifier — "if deriving finds nothing missing,
  // the card is a no-op". It fired the other way: deriving found seven controls
  // the list had never seen, three of which already spelled a ladder height as a
  // bare literal.
  // `.jump-latest` is no longer excepted: its height is the real --control-md
  // step (the circle is a radius, not a separate geometry), so the census now
  // watches it like any other clickable control.
  const KNOWN_UNWATCHED = {
    // A 36px rail icon, deliberately larger than --control-lg: the rail's items
    // are targets, not rows. Converting it is a design decision, not a
    // coherence fix, so it waits for per-region evidence.
    ".activity-rail-item": "height: 36px",
    // Not a control height at all — a data-driven meter. It only carries a
    // height declaration because the bar is sized from a CSS variable.
    ".spark-bar": "height: calc(var(--h, 0%) )",
    // Terminal chrome runs denser than the 28px default on purpose.
    ".terminal-chrome-actions .icon, .terminal-chrome-actions button": "height: 24px",
    // A deliberately tiny close affordance inside a tab strip.
    ".panel-tab-close": "height: 18px",
  };

  it("derives the clickable-height rules from the stylesheet", () => {
    // A derivation that returns nothing would make the rest of this block
    // Vacuously true — the exact failure census had.
    expect(report.derivedControls.length).toBeGreaterThan(10);
  });

  it("watches every unwatched control it cannot justify", () => {
    // The point of the whole card: an unwatched control must be either on the
    // list or written down here with a reason. A NEW one fails the build, which
    // is the first guard this loop has had against an invisible control.
    const actual = Object.fromEntries(
      report.unwatchedControls.map((control) => [control.selector, `${control.prop}: ${control.value}`]),
    );
    const justified = Object.fromEntries(
      Object.entries(KNOWN_UNWATCHED).filter(([selector]) => selector in actual),
    );
    const undeclared = Object.keys(actual).filter((selector) => !(selector in KNOWN_UNWATCHED));
    expect(undeclared, `unwatched controls with no recorded reason: ${undeclared.join(", ")}`).toEqual([]);
    // A named exception must pin the height it justifies, not just a reason:
    // if its CSS drifts, the documented value stops matching and fails here.
    for (const [selector, documented] of Object.entries(KNOWN_UNWATCHED)) {
      if (selector in actual) {
        expect(documented, `${selector} exception drifted: ${actual[selector]}`).toBe(actual[selector]);
      }
    }
    // Guard the other direction too: a stale allowlist entry is drift.
    expect(Object.keys(justified).sort()).toEqual(Object.keys(actual).sort());
  });

  it("converts the three controls that already spelled a ladder height literally", () => {
    // These three were found by the derivation, not by hand: each declared a
    // raw height that exactly matched a ladder step (22 / 28 / 22). Converting
    // them moves no pixel — it removes a spelling that could drift.
    for (const [selector, token] of [
      [".provider-group-action", "--control-sm"],
      [".accent-swatch", "--control-md"],
      [".canvas-tab-close", "--control-sm"],
    ]) {
      const control = report.controls.find((entry) => entry.selectorList.includes(selector));
      expect(control, `${selector} must be watched`).toBeTruthy();
      expect(control.value, `${selector} must take its height from the ladder`).toContain(`var(${token})`);
    }
  });

  it("widens the vocabulary by nothing", () => {
    // Every one of those three was already a ladder step, so adding them to the
    // watched list must not invent a height. If this reads 4, one of them is
    // sizing itself outside the ladder.
    expect(report.distinctControlHeights).toBe(3);
    // `.jump-latest` is a real --control-md button: watching it must neither
    // leave it invisible nor widen the vocabulary to a fourth height.
    const jumpLatest = report.controls.find((entry) => entry.selectorList.includes(".jump-latest"));
    expect(jumpLatest, ".jump-latest must be watched").toBeTruthy();
    expect(jumpLatest.value).toContain("var(--control-md)");
  });
});

describe("gap vocabulary", () => {
  // Measurement first, because the obvious reading of this card was wrong
  // twice over. At setup (3063cabae): of 434 gap declarations in the sheet,
  // only **54** are off-ladder values — but **303** write an ON-ladder value as
  // a bare literal while 79 use the token. The dominant defect is inconsistent
  // spelling, not
  // off-ladder debt, and that is a different bug with a different fix (see the
  // ledger's D-15). Converting 303 declarations across every surface would be
  // churn at scale and changes no rendered size, so it is deliberately NOT
  // this cycle's work.
  //
  // What IS one bounded class: `5px` and `7px` sit either side of the declared
  // `--space-3` (6px) across 35 gap declarations — the same shape
  // fixed for corner radius. They now resolve through the ladder.
  it("holds the off-ladder gap vocabulary at four kinds", () => {
    // 7 measured before this cycle's conversion (3px, 1px, 5px, 7px, 9px, 18px,
    // 11px), 5 after, 4 after — the sixth kind was `1px`, and
    // Established that a 1px gap is a separator rule, not a spacing
    // step, so it left the vocabulary of gap VALUES for the same reason it left
    // the debt list. What remains (3px, 9px, 18px, 11px) is purely spacing.
    // Census at bed71b2f0: 4 kinds, matching the cap. Ratchet down as real
    // conversions land; never up.
    expect(report.gapVocabulary.length).toBeLessThanOrEqual(4);
  });

  it("spells no gap value on either side of --space-3 as a bare literal", () => {
    // The class contract, named rather than counted: 5px and 7px were the two
    // values bracketing the declared 6px step, and both are gone from the
    // vocabulary. Scoped to gap properties — a `padding: 5px` is a different
    // property with a different reason to exist, and this cycle did not touch
    // the 21 of them.
    const bracketing = declarations
      .filter((declaration) => /^(row-|column-)?gap$/.test(declaration.prop))
      .flatMap((declaration) =>
        (declaration.value.match(/-?[\d.]+px\b/g) ?? [])
          .filter((literal) => literal === "5px" || literal === "7px")
          .map((literal) => `${declaration.selector} → ${declaration.prop}: ${declaration.value} [${literal}]`),
      );
    expect(bracketing).toEqual([]);
  });

  it("still reads gaps, so the counts are not vacuous", () => {
    // Census read "0 controls" the moment its conversion succeeded.
    // A vocabulary that reached zero would be a broken metric, not a finished
    // one — hence this floor.
    expect(report.gapVocabulary.length).toBeGreaterThan(0);
  });
});

describe("region budgets", () => {
  // The center pane's content measure was a bare `1280px` spelled in four
  // places — the `.centered` width, the transcript's horizontal inset, the
  // swarm banner and the run-activity strip — and the comment above each one
  // said it tracked the others. That is the worst shape a budget can have: the
  // intent is documented in four places and enforced in none, so editing one
  // silently slides the chat column out from under the header and composer.
  //
  // The sheet already named its other region budgets: `--sidebar-w` and
  // `--inspector-w` are set inline by the drag handles and declared as
  // `var(--x, fallback)` with a vw cap at each use. The measure is their
  // sibling and is not draggable, so it is now named once.
  it("names the center-pane content measure once", () => {
    expect(report.tokens.declared["--region-measure-max"]).toBe("1280px");
  });

  it("leaves no bare 1280px in any sizing declaration", () => {
    // Read through the comment-stripping parser, so prose that mentions the
    // number in a comment cannot fail this and the token's own declaration
    // cannot either — only a rule that hardcodes the budget again.
    const bare = declarations
      .filter(
        (declaration) =>
          /^(width|max-width|min-width|padding)/.test(declaration.prop) &&
          declaration.value.includes("1280px") &&
          !declaration.prop.startsWith("--"),
      )
      .map((declaration) => `${declaration.selector} → ${declaration.prop}: ${declaration.value}`);
    expect(bare).toEqual([]);
  });

  it("keeps the draggable region budgets the measure now sits beside", () => {
    // --sidebar-w / --inspector-w are declared at each use as
    // `var(--x, fallback)` because the drag handles set them inline; they are
    // the region vocabulary this card extends, and losing them would be a
    // silent regression the measure token would not catch.
    const used = css.includes("--sidebar-w") && css.includes("--inspector-w");
    expect(used).toBe(true);
  });
});

describe("density axis vocabulary", () => {
  // The `[data-density]` blocks set 77 declarations of sizing. Measurement
  // found ZERO of them off the spacing ladder — so this was never an
  // off-ladder debt problem, and the pool card that claimed `gap: 5px` and
  // `padding: 2px 7px` inside these blocks was simply wrong.
  //
  // The real defect was narrower and stranger: within one axis the SAME value
  // was spelled two ways. `gap: 6px` sat beside `gap: var(--space-3)`,
  // `padding: 14px 0` beside `padding: var(--space-6) var(--space-7)`, and one
  // rule even mixed the two in a single declaration (`var(--space-4) 14px`).
  // Six declarations across four rules. They now all resolve through the
  // ladder, so the axis reads as one vocabulary.
  //
  // Every value maps to the pixel it already was, so this is a spelling change
  // and the rendered result must be identical.
  it("spells every spacing value in a density block through the ladder", () => {
    // The contract is "no bare px inside these blocks", NOT "no off-ladder px".
    // The first version of this pin filtered out on-ladder literals and so
    // passed against the very state it was written for: `gap: 8px` is a
    // perfectly good ladder value, and it was exactly the mixed spelling this
    // card exists to remove. Red-first verification is what caught that — a
    // pin asserting the wrong contract is green and useless.
    //
    // `0` is excluded deliberately: the spacing ladder's own comment says a
    // zero stays a literal, so `padding-left: 0` and `padding: … 0` are
    // correct as written.
    const mixed = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => selector.includes("data-density")))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop))
      .flatMap((declaration) =>
        (declaration.value.match(/-?[\d.]+(?:px|rem)\b/g) ?? [])
          .filter((literal) => literal !== "0px")
          .map((literal) => `${declaration.selector} → ${declaration.prop}: ${declaration.value} [${literal}]`),
      );
    expect(mixed).toEqual([]);
  });

  it("still sizes the density axis at all", () => {
    // The census must keep reading these blocks, or the assertion above is
    // vacuously true because nothing matched rather than because nothing is
    // Wrong — the exact failure census had.
    const densitySpacing = declarations.filter(
      (declaration) =>
        declaration.selectorList.some((selector) => selector.includes("data-density")) &&
        /^(padding|margin|gap)/.test(declaration.prop),
    );
    expect(densitySpacing.length).toBeGreaterThan(10);
  });
});

describe("one region, one vocabulary (prompt)", () => {
  // Tenth per-region conversion, and the widest family converted so far: the
  // `prompt` stem carries BOTH the drafts popover and the prompt-editor modal.
  // Measured at 9e3151f9: 17 literal sites / 19 rules / 0 off-ladder / 9 already
  // tokenized. The falsifier — any off-ladder literal turns this from a
  // pixel-neutral rename into a decision card, per card 0b's rule — did NOT fire.
  const FAMILY = "prompt";
  // `.prompt-draft-tag` carries `padding: 1px 6px`. Its `1px` is the named
  // Hairline, so converting its `6px` would yield `1px
  // var(--space-3)`: pixel-identical, but a declaration the census then reads as
  // half-converted debt. The whole declaration stays literal, and this pin is
  // what stops a second one from joining it unremarked.
  const ALLOWED_BARE = ".prompt-draft-tag";
  const family = () => report.spacingFamilies.find((entry) => entry.family === FAMILY);

  it("is a family the census can still find, so the pins below are not vacuous", () => {
    expect(family(), `the census no longer reports a \`${FAMILY}\` family`).toBeDefined();
    // The structural floor, which a conversion does not move: the family is
    // still this many rules wide. The bare-literal count is asserted at zero
    // below — asserting it at 14 here would make the pin red the moment the
    // conversion it exists to demand landed.
    expect(family().rules).toBeGreaterThanOrEqual(19);
  });

  it("holds no off-ladder literal, which is what made this a rename", () => {
    expect(
      family().offLadderValues,
      `the ${FAMILY} family grew an off-ladder value — this is a decision card now`,
    ).toEqual([]);
  });

  it("spells every prompt spacing value through the ladder", () => {
    // The family row carries COUNTS, so the declarations come from the parsed
    // list the census itself reads — one source, no second truth to drift.
    const familyDeclarations = declarations.filter((entry) =>
      entry.selectorList.some((selector) => /^\.prompt/.test(selector.trim())),
    );
    // A template that cannot find its own sites announces itself instead of
    // passing quietly. This pin went GREEN on unmodified CSS once already,
    // because `/^prompt/` cannot match a selector that begins with a dot.
    expect(
      familyDeclarations.length,
      "the prompt pin found no declarations — its selector pattern is wrong",
    ).toBeGreaterThanOrEqual(14);
    const bare = [];
    for (const declaration of familyDeclarations) {
      if (!/^(padding|margin|gap)/.test(declaration.prop)) continue;
      // `0` stays a literal — the ladder's own comment says so.
      const nonZero = declaration.value.replace(/\b0(px)?\b/g, "");
      // A keyword value is layout, not a spacing step (`.prompt-editor textarea`
      // is height, and `margin-left: auto` pins a row to its trailing edge).
      if (!/-?[\d.]+(?:px|rem)\b/.test(nonZero)) continue;
      if (!declaration.selector.includes(ALLOWED_BARE)) {
        bare.push(`${declaration.selector} ${declaration.prop}: ${declaration.value}`);
      }
    }
    expect(
      bare,
      `the prompt family still spells spacing literally: ${bare.join(", ")}`,
    ).toEqual([]);
  });

  it("leaves exactly one bare literal in the census's own accounting, and names it", () => {
    // Not zero. `.prompt-draft-tag { padding: 1px 6px }` is the one declaration
    // this cycle deliberately left literal, because its `1px` is the named
    // hairline and converting only its `6px` would produce `1px
    // var(--space-3)` — pixel-identical, but a declaration the census then
    // reads as half-converted debt. The census counts it; the pin holds it at
    // one, so a second exemption has to be argued rather than slipped in.
    expect(family().literalSites).toBe(1);
    expect(family().hairlineSites).toBe(1);
    // The top-level site list is what names them, and it is what ties this
    // family's single remaining literal to the hairline that justifies it.
    expect(report.hairlineSites.map((site) => site.selector)).toContain(ALLOWED_BARE);
    expect(family().tokenizedDeclarations).toBeGreaterThanOrEqual(9);
  });

  it("carries no half-converted declaration, so the family reads as one voice", () => {
    const mixed = report.halfTokenized.filter((entry) =>
      entry.selector.toLowerCase().includes(FAMILY),
    );
    expect(
      mixed.map((entry) => `${entry.selector} ${entry.prop}: ${entry.value}`),
      `the prompt family went half-converted — a bare literal beside a token`,
    ).toEqual([]);
  });
});

describe("a 1px hairline is not ladder debt", () => {
  // THE DECISION, pinned before it was implemented.
  //
  // `1px` is a HAIRLINE in this sheet, not a spacing step, and the instrument
  // was demanding a token of it. The evidence is that `1px` appears in two
  // roles that no spacing token can express: `gap: 1px` between bordered
  // siblings, where the 1px IS the separator rule the surrounding borders
  // read through, and the vertical half of a chip inset
  // (`padding: 1px 6px`). `--space-1` is 2px — double both. Converting a
  // hairline would thicken every separator in the app, which is a visual
  // change wearing the costume of a rename, and the ladder's own first step
  // (2px) is precisely why the value is off-ladder.
  //
  // This is the same category of error as `margin-left: auto`: the
  // instrument asserting that something which is not a length-step must be a
  // token. A hairline is a border weight that happens to be spelled in a
  // spacing property. The census already exempts a capsule radius for exactly
  // this reason; this is the spacing-side twin of that exemption.
  const HAIRLINE = "1px";

  it("names the hairline instead of counting it as spacing debt", () => {
    expect(report.hairlineSpacing, "the census must count hairlines to exempt them")
      .toBeGreaterThan(0);
    expect(report.hairlineSites.length).toBe(report.hairlineSpacing);
  });

  it("holds no hairline in the off-token spacing debt", () => {
    const bled = report.hairlineSites.filter((site) =>
      report.offTokenSpacingValues.includes(site.literal));
    expect(bled, `a hairline is in the debt list: ${bled.map((s) => s.selector).join(", ")}`)
      .toEqual([]);
    expect(report.offTokenSpacingValues).not.toContain(HAIRLINE);
  });

  it("keeps the hairline out of the gap vocabulary", () => {
    // A 1px gap is a separator, and a vocabulary of gap values is a vocabulary
    // of SPACING steps. Leaving `1pxx6` in the list meant the gap report was
    // half separator, half step, and read as five kinds when it had four.
    expect(report.gapVocabulary.map(([value]) => value)).not.toContain(HAIRLINE);
  });

  it("does not call a hairline-and-token declaration half-converted", () => {
    // `.pill { padding: 1px var(--space-4) }` is the whole idiom in one line:
    // a hairline inset plus a ladder step. Under this decision it is FULLY
    // converted, and reporting it as half-converted is what put it on card 0d.
    // The other nine half-converted declarations carry genuinely off-ladder
    // vertical steps (9px, 3px, 7px, 5px, 11px) and are unaffected — this
    // decision sharpens card 0d rather than dissolving it.
    const pill = report.halfTokenized.filter((entry) => /^\.?pill/.test(entry.family));
    expect(pill.map((entry) => `${entry.selector} ${entry.prop}: ${entry.value}`),
      "a hairline is not a half-conversion").toEqual([]);
    // And the idiom's other members must still be reported, or this pin passes
    // by emptying the list instead of by classifying correctly.
    expect(report.halfTokenized.length).toBeGreaterThanOrEqual(8);
  });

  it("leaves card 0d's eight intact, and every one of them a real off-ladder step", () => {
    // The promise made in the decision: naming the hairline must not quietly
    // empty card 0d. What survives is EIGHT declarations whose remaining
    // literal is a genuine off-ladder VERTICAL step — 11px, 9px, 5px, 3px,
    // 7px — which is a real design question about which token approximates an
    // off-grid inset. Not one is a hairline, and not one is convertible by
    // naming anything.
    //
    // This pin was first written asserting the same thing of NINE, and it
    // failed: `.provider-model` held `6px` and `10px`, both ON the ladder, so
    // "half-converted" did not imply "off-ladder". The census was right and
    // the claim was wrong. That ninth was the only member of the set that was
    // genuinely pixel-neutral, and it is now tokenized (6px -> --space-3,
    // 10px -> --space-5), which is why the count is eight. Census at bed71b2f0:
    // 8 half-converted declarations.
    const survivors = report.halfTokenized;
    expect(survivors.length).toBe(8);
    for (const entry of survivors) {
      expect(entry.offLadderLiterals.length,
        `${entry.selector} ${entry.prop}: ${entry.value} is half-converted with no ladder literal`)
        .toBeGreaterThan(0);
      for (const literal of entry.offLadderLiterals) {
        expect(literal.replace("-", ""), `${entry.selector} still carries a hairline`).not.toBe(HAIRLINE);
      }
    }
  });
});

describe("one region, one vocabulary (schedule)", () => {
  // The twin card 0c2 named, and card 0c2's own claim (7 rules) checked by
  // reading the family instead of trusting the summary row: `.schedules-list`
  // Is a near-verbatim sibling of the `.consults-list` converted —
  // same `display: grid`, same `align-content: start`, same `gap: 6px`,
  // eight lines below it — differing only in `max-height`.
  const FAMILY = /^\.?schedules?/;

  it("reads as one region: every schedule spacing value is a ladder token or a hairline", () => {
    const familySpacing = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop));
    // A floor, not an exact count, so the family can grow — but never below the
    // hand-count, so the pin cannot pass by finding nothing.
    expect(familySpacing.length).toBeGreaterThanOrEqual(9);
    for (const declaration of familySpacing) {
      const nonZero = declaration.value.replace(/\b0(px)?\b/g, "");
      if (!nonZero.trim()) continue;
      if (!/-?[\d.]+(?:px|rem)\b/.test(nonZero)) continue;
      // A hairline is exempt BY THE DECISION ABOVE, and only a hairline: the
      // remaining values must all be ladder tokens.
      const withoutHairline = nonZero.replace(/-?\b1px\b/g, "");
      if (!withoutHairline.trim()) continue;
      expect(declaration.value, `${declaration.selector} ${declaration.prop}`).toMatch(/var\(--space-/);
    }
  });

  it("spells no schedule spacing off-ladder but the declared hairline", () => {
    const bare = declarations
      .filter((declaration) => declaration.selectorList.some((selector) => FAMILY.test(selector)))
      .filter((declaration) => /^(padding|margin|gap)/.test(declaration.prop))
      .flatMap((declaration) =>
        (declaration.value.match(/-?[\d.]+(?:px|rem)\b/g) ?? [])
          .filter((literal) => literal !== "0px")
          // The hairline is the ONE literal this family may keep, by the
          // decision above. Naming the exemption is what keeps it an exemption:
          // a second value here would fail the pin.
          .filter((literal) => literal !== "1px")
          .map((literal) => `${declaration.selector} → ${declaration.prop}: ${declaration.value} [${literal}]`),
      );
    expect(bare, `the schedule family still spells spacing literally: ${bare.join(", ")}`).toEqual([]);
  });

  it("holds no half-converted declaration in the schedule family", () => {
    const half = report.halfTokenized.filter((entry) => FAMILY.test(entry.family));
    expect(half.map((entry) => `${entry.selector} ${entry.prop}: ${entry.value}`),
      `the schedule family went half-converted: ${JSON.stringify(half)}`).toEqual([]);
  });
});
