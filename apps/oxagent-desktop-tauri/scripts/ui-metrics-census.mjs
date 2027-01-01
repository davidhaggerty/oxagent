// ui-metrics census — the loop's measuring instrument for the desktop
// stylesheet's size-and-spacing coherence.
//
// Run: node scripts/ui-metrics-census.mjs [--json]
// Imported by src/test/ui-metrics.test.js, which pins what this reports.
//
// Three ladders, never one: a spacing property is measured against --space-*,
// `font-size` against --fs-*, `border-radius` against --radius-* (999px is the
// declared capsule literal and never counts as debt). Measuring a font-size
// against the spacing ladder would count every type size as off-token, so the
// three ladders stay separate.

import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const STYLESHEET = "../src/styles.css";

// Properties that carry spacing/size, grouped by the ladder that governs them.
const SPACING_PROPS = new Set([
  "padding", "padding-top", "padding-bottom", "padding-left", "padding-right",
  "padding-block", "padding-inline", "margin", "margin-top", "margin-bottom",
  "margin-left", "margin-right", "margin-block", "margin-inline",
  "gap", "row-gap", "column-gap",
  "width", "height", "min-width", "min-height", "max-width", "max-height",
  "top", "bottom", "left", "right", "inset",
]);
const TYPE_PROPS = new Set(["font-size"]);
const RADIUS_PROPS = new Set(["border-radius"]);

// The documented control family. Every one of these is a click/tap target, so
// its height is a control height and answers to --control-*. Regions that merely
// have a min-height (the composer textarea, benchmark card buttons, progress
// bars) are deliberately absent — they are sized by the region that owns them.
//
// Named exceptions: these DERIVED clickable-height rules are deliberately NOT
// watched, because each answers to a geometry other than a control row. Their
// exact heights are documented as `height: <value>` in
// src/test/ui-metrics.test.js, where an unwatched rule must be justified and
// any drift in its value fails the build:
//   .activity-rail-item — 36px rail hit target, above --control-lg.
//   .spark-bar — `calc(var(--h, 0%))` data-driven meter, not a control height.
//   .terminal-chrome-actions .icon / button — 24px dense terminal chrome.
//   .panel-tab-close — 18px tiny tab-strip close affordance.
// `.jump-latest` used to be excepted too, but it is a real --control-md
// button (circular only in radius), so it joins the watched family below.
export const CONTROL_SELECTORS = [
  "button",
  ".overflow-menu button",
  ".sidebar-nav-item",
  ".sidebar-tool",
  '#threadSidebar input[data-input="search"]',
  ".rail-section-label",
  ".thread-card",
  ".bench-rail-cell",
  ".provider-group-head",
  ".context-menu button",
  ".segment-control button",
  ".context-window-icon",
  '[data-float-window="progress"] .plan-list__item',
  ".progress-done > summary",
  ".pill",
  ".composer-ghost-btn",
  ".composer-attach",
  ".composer-voice",
  ".composer-overflow > summary",
  ".autonomous-pill > summary",
  ".provider-group-action",
  ".accent-swatch",
  ".accent-custom-input",
  ".canvas-tab-close",
  "label.swarm-worker-main",
  ".model-suggestion",
  ".provider-model",
  ".toast-action",
  ".composer-mode-option",
  ".composer-menu-item",
  ".composer-menu-fav",
  ".temp-pill > summary",
  ".composer-menu > summary",
  "label.swarm-worker-row",
  ".explorer-panel-tree-head",
  ".explorer-entry-btn",
  ".code-theme-chip",
  ".panel-tab-add",
  ".jump-latest",
  ".leaderboard-scope button",
  ".analytics-run-link",
];

const LITERAL = /-?[\d.]+(?:px|rem)\b/g;

// A HAIRLINE is a border weight spelled in a spacing property, and it is
// exempt from the spacing ladder for the same reason a capsule radius is:
// no ladder step expresses it. `gap: 1px` between bordered siblings IS the
// separator rule — the surrounding borders read through it — and the vertical
// half of a chip inset (`padding: 1px 6px`) is an inset, not a step.
// `--space-1` is 2px, so demanding a token would double every separator in the
// app: a visual change wearing the costume of a rename. The sign is stripped
// because `margin: -1px` is the same hairline pulling the other way.
const HAIRLINE_PX = "1px";
const isHairline = (literal) => literal.replace("-", "") === HAIRLINE_PX;

/** Strips CSS comments while preserving every character offset's line. */
const stripComments = (css) => css.replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, " "));

/**
 * Walks the sheet and returns every declaration with the selector block that
 * owns it. A flat `selector { … }` regex would silently drop every rule nested
 * in an @media block and every compound one-line rule, so this tracks the
 * brace stack and records at-rule context alongside the selector.
 */
export function parseDeclarations(css) {
  const source = stripComments(css);
  const stack = [];
  const declarations = [];
  let pending = "";
  let pendingLine = 0;
  let line = 1;

  const flush = () => {
    const text = pending.trim();
    const at = pendingLine;
    pending = "";
    const colon = text.indexOf(":");
    if (colon <= 0) return;
    const parts = stack.map((frame) => frame.prelude).filter(Boolean);
    // A rule may list several selectors (`.button,\nbutton { … }`); each one is
    // an independent owner, so they are compared individually.
    const selectorList = parts
      .filter((p) => !p.startsWith("@"))
      .join(",")
      .split(",")
      .map((part) => part.replace(/\s+/g, " ").trim())
      .filter(Boolean);
    declarations.push({
      selector: selectorList.join(", ") || "(root)",
      selectorList: selectorList.length > 0 ? selectorList : ["(root)"],
      context: parts.filter((p) => p.startsWith("@")).join(" > "),
      prop: text.slice(0, colon).trim(),
      value: text.slice(colon + 1).replace(/;$/, "").trim(),
      line: at,
    });
  };

  for (const char of source) {
    if (char === "\n") {
      line += 1;
      continue;
    }
    if (char === "{") {
      // Everything accumulated since the last `;` / `}` / `{` is the SELECTOR
      // for this block, at top level and inside an at-rule alike.
      //
      // It used to be taken from a separate `prelude` buffer that only filled at
      // top level, so a rule nested in an @media accumulated into `pending`
      // instead and was discarded as a malformed declaration — which silently
      // mis-attributed every declaration inside it to the @media prelude. That
      // is how a documented touch-only override (`.thread-sidebar
      // input[data-input="search"] { font-size: 16px }` under
      // `@media (pointer: coarse)`, whose comment says "Desktop keeps the 13px
      // metric") was reported for cycles as a base type-size defect.
      const selectorText = pending.trim();
      pending = "";
      stack.push({ prelude: selectorText });
      continue;
    }
    if (char === "}") {
      flush();
      stack.pop();
      continue;
    }
    if (char === ";") {
      flush();
      continue;
    }
    // Selector text and declaration text both accumulate here; the `{` / `;` /
    // `}` branches above decide which one `pending` currently holds. One path,
    // so a rule cannot be attributed differently depending on its nesting.
    if (pending === "") pendingLine = line;
    pending += char;
  }
  return declarations;
}

/** The token ladders as declared in the sheet, values in source order. */
export function ladders(css) {
  const declared = {};
  for (const match of css.matchAll(/(--[a-z0-9-]+)\s*:\s*([^;{}]+)[;}]/g)) {
    const value = match[2].trim();
    if (/^-?[\d.]+(?:px|rem)$/.test(value)) declared[match[1]] = value;
  }
  return {
    space: new Set(valuesOf(declared, "--space-")),
    type: new Set(valuesOf(declared, "--fs-")),
    radius: new Set(valuesOf(declared, "--radius-")),
    control: new Set(valuesOf(declared, "--control-")),
    declared,
  };
}

const valuesOf = (declared, prefix) =>
  Object.entries(declared).filter(([name]) => name.startsWith(prefix)).map(([, v]) => v);

/** Every raw literal on a property, with the ladder that should own it. */
const ladderFor = (prop) => {
  if (TYPE_PROPS.has(prop)) return "type";
  if (RADIUS_PROPS.has(prop)) return "radius";
  if (SPACING_PROPS.has(prop)) return "space";
  return null;
};

/**
 * Derives the clickable-height rules straight from the source: a rule that
 * declares `min-height`/`height` AND sets `cursor: pointer` is interactive by
 * the sheet's own account.
 *
 * This exists because CONTROL_SELECTORS is a hand-kept list, and the census's
 * existing "finds every selector it was told to watch" check verifies that list
 * AGAINST ITSELF — it can never notice a control that was never on it. That is
 * how `.composer-menu-item` sat off-ladder and invisible for three cycles while
 * the metric read a confident `3`. Reconcile the list against the source, or the
 * list is an assumption.
 *
 * `min-height: 0` is a flex reset rather than a control height, so it is
 * excluded: four rules use it and none of them is a click target by size.
 */
export function deriveControls(css) {
  const declarations = parseDeclarations(css);
  const blocks = new Map();

  for (const declaration of declarations) {
    const key = `${declaration.context}|${declaration.selector}`;
    if (!blocks.has(key)) {
      blocks.set(key, {
        selector: declaration.selector,
        selectorList: declaration.selectorList,
        cursor: "",
        height: null,
      });
    }
    const block = blocks.get(key);
    if (declaration.prop === "cursor") block.cursor = declaration.value;
    const isHeight = declaration.prop === "min-height" || declaration.prop === "height";
    if (isHeight && block.height === null) {
      block.height = { prop: declaration.prop, value: declaration.value, line: declaration.line };
    }
  }

  const watched = new Set(CONTROL_SELECTORS);
  const derived = [];
  for (const block of blocks.values()) {
    if (block.height === null) continue;
    if (!block.cursor.includes("pointer")) continue;
    if (/^(0|0px)$/.test(block.height.value.trim())) continue;
    derived.push({
      ...block.height,
      selector: block.selector,
      selectorList: block.selectorList,
      watched: block.selectorList.some((selector) => watched.has(selector)),
    });
  }
  return derived;
}

export const GLYPH_TYPE_SELECTORS = [
  "button.icon",
  ".error-avatar",
  ".confirm-icon",
  ".toast button[data-dismiss-toast]",
  ".older-runs summary::before",
  ".gateway-down-glyph",
  ".error-banner-icon",
  ".file-mention-icon",
  ".swarm-nudge .icon",
  ".explorer-panel-tree-head .icon",
  ".jump-latest .icon",
  // A rail item is a 36px box holding an 18px glyph — exactly half, the same
  // geometry as a glyph in any control box (`.jump-latest .icon` is 14px in a
  // 28px button). Its selector does not name itself as an icon, which is why
  // the list exists at all.
  ".activity-rail-item",
];

// The five "between-step" type values this loop kept reporting are almost all
// NOT reading type. `16px×6, 18px×4, 14px×3, 20px×1` are the sizes of glyphs —
// an icon in a button, a chevron, an avatar mark — and a glyph is bounded by the
// box it draws in, not by the reading ramp. `.jump-latest .icon` is 14px inside a
// 28px circular button: exactly half, which is geometry, not hierarchy.
//
// Counting them as type debt is the same error as counting a pill's
// radius-height/2 as ladder debt (D-11) or a table column's 240px as a menu
// budget (D-23): a real number from the wrong family. There is no CSS signal that
// says "this is a glyph", so the list is hand-verified — but the census still
// REPORTS what it did not classify, so a new one shows up rather than hiding.
// Kebab-case matters here: the character before "icon" in `.error-banner-icon`
// is a hyphen, and excluding `-` from the preceding class (the first attempt)
// missed every kebab-named glyph in the sheet. The trailing guard keeps
// `.cc-icons` from matching, so a plural class does not become a glyph by
// accident.
const GLYPH_LIKE = /(^|[^\w])(icon|glyph|avatar)([^a-z]|$)|::(before|after)/i;

/** Measures the whole sheet. `css` is the stylesheet text. */
export function census(css) {
  const tokens = ladders(css);
  const declarations = parseDeclarations(css);
  const derivedControls = deriveControls(css);
  // A rule's own declared `height`, keyed by the block that owns it. Read in a
  // pre-pass so the radius branch can tell a rounded control from a capsule:
  // `.stack-bar` is 14px tall with a 7px radius and `.token-bar-track` is 10px
  // with a 5px radius — both are pills by construction, and counting them as
  // ladder debt would train every future run to ignore the metric.
  const blockHeights = new Map();
  for (const declaration of declarations) {
    if (declaration.prop !== "height") continue;
    const literal = (declaration.value.match(/[\d.]+px\b/) ?? [])[0];
    if (literal !== undefined) {
      blockHeights.set(`${declaration.context}|${declaration.selector}`, literal);
    }
  }
  const spacingLiterals = [];
  const controls = [];
  const gapValues = new Map();
  const typeValues = new Map();
  const glyphTypeValues = new Map();
  const subFloorType = [];
  // Ladder ADOPTION, which is not the same question as ladder DEBT.
  // `offTokenSpacingLiterals` counts values the ladder does not contain.
  // This counts values the ladder DOES contain that are nevertheless written as
  // bare literals beside a token that holds the identical number — and, against
  // both, how many spacing declarations actually reach for the ladder at all.
  // Measured at of 1045 spacing literals, 12 resolve through
  // `var(--space-*)` and 881 are on-ladder literals. **The spacing ladder is
  // declared and ~1% adopted**, which no number in this file could previously
  // say, because every metric here measured disagreement rather than use.
  let spacingLiteralsTotal = 0;
  let tokenizedSpacing = 0;
  let onLadderLiteralSpacing = 0;
  // Per-family spacing state, so the family a conversion picks is
  // MEASURED rather than re-derived by a throwaway probe each cycle.
  const familySpacing = new Map();
  // Declarations that spell one value as a token and another as a px — the
  // half-converted shape, and the first census metric that can see it anywhere
  // in the sheet rather than only inside the family a conversion just touched.
  const halfTokenized = [];
  // Hairlines, named rather than ranked. Reported, never counted as
  // ladder debt — an unnamed exemption is indistinguishable from debt.
  const hairlineSites = [];

  // A family key is the first hyphen segment of the class, SINGULARIZED.
  //
  // The segment alone was not enough, and paid for it: `.checkpoint-row`
  // and `.checkpoints-list` are the row and the container that holds it — one
  // Panel — but the plain segment scored them as two families. Pin
  // found TEN sites in that panel where the ranking predicted seven, because
  // three of them sat under the plural spelling. Every conversion pick runs
  // through this rule, and a picker that splits a panel will eventually pick
  // half a region: the half-converted declaration this loop's per-region
  // template exists to prevent (D-25).
  //
  // The guards keep the singularization from over-merging. Only a trailing `s` is
  // ever stripped, never from a segment ending `ss`, `us` or `is` (so `class`
  // and `analysis` survive intact), and never from a segment under five
  // characters.
  function familyKeyFor(className) {
    const segment = className.split("-")[0];
    if (
      segment.length >= 5 &&
      segment.endsWith("s") &&
      !segment.endsWith("ss") &&
      !segment.endsWith("us") &&
      !segment.endsWith("is")
    ) {
      return segment.slice(0, -1);
    }
    return segment;
  }

  // One spacing declaration, attributed to the family of its leading class and
  // classified by what it currently spells.
  //
  // A `var(--space-N, <px>)` FALLBACK is not a literal: the declaration has a
  // ladder token and names a px only for the case where the token is missing.
  // Those are stripped before counting, so `gap: var(--space-3, 12px)` reads as
  // fully tokenized — which is what it is.
  function recordFamilySpacing(declaration) {
    if (!/^(padding|margin|gap)/.test(declaration.prop)) return;
    const classMatch = declaration.selector.match(/\.([A-Za-z0-9_-]+)/);
    if (!classMatch) return;
    const className = classMatch[1];
    const key = familyKeyFor(className);
    let family = familySpacing.get(key);
    if (!family) {
      family = {
        family: key,
        classNames: new Set(),
        selectors: new Set(),
        declarations: 0,
        tokenizedDeclarations: 0,
        onLadderSites: 0,
        offLadderSites: 0,
        hairlineSites: 0,
        offLadderValues: new Set(),
      };
      familySpacing.set(key, family);
    }
    family.classNames.add(className);
    family.selectors.add(declaration.selector);
    family.declarations += 1;
    const tokenized = /var\(--space-/.test(declaration.value);
    if (tokenized) family.tokenizedDeclarations += 1;

    // Literals are classified EVEN WHEN the declaration is tokenized. Returning
    // early on a token hid the half-converted declaration — a value spelled
    // partly as a token and partly as a px, which is exactly the shape a partial
    // sweep leaves behind, and therefore the one shape most worth counting.
    const withoutFallbacks = declaration.value.replace(/var\([^()]*\)/g, " ");
    const literals = withoutFallbacks.match(LITERAL) ?? [];
    const ladderLiterals = literals.filter((literal) => literal !== "0px" && !isHairline(literal));
    for (const literal of literals) {
      if (literal === "0px") continue;
      // A hairline is counted and named, never ranked: it is neither on-ladder
      // nor off-ladder, so a family holding one is convertible rather than a
      // decision card.
      if (isHairline(literal)) {
        family.hairlineSites += 1;
        continue;
      }
      family.onLadderSites += 1;
      if (!tokens.space.has(literal)) {
        family.offLadderSites += 1;
        family.offLadderValues.add(literal);
      }
    }
    // Half-conversion is a claim about the LADDER, so it is measured in ladder
    // literals: `padding: 1px var(--space-4)` is a hairline beside a
    // converted step, which is a fully converted declaration, not half of one.
    if (tokenized && ladderLiterals.length > 0) {
      halfTokenized.push({
        selector: declaration.selector,
        prop: declaration.prop,
        value: declaration.value,
        line: declaration.line,
        family: key,
        offLadderLiterals: ladderLiterals.filter((literal) => !tokens.space.has(literal)),
      });
    }
  }
  const offLadderRadius = new Map();
  const radiusSites = [];
  const capsuleRadii = [];

  // The ramp's own smallest step is the sheet's declared legibility floor.
  // Measured from the tokens rather than hardcoded, so moving `--fs-footnote`
  // moves the floor with it and this metric can never disagree with the sheet.
  const typeFloorPx = Math.min(
    ...[...tokens.type]
      .filter((value) => value.endsWith("px"))
      .map((value) => Number.parseFloat(value)),
  );

  for (const declaration of declarations) {
    // A control's height may be expressed as `min-height` OR `height`. Counting
    // only `min-height` made every control that states its size as `height`
    // invisible to the metric — which is how `.provider-group-action`,
    // `.accent-swatch` and `.canvas-tab-close` each spelled a ladder step as a
    // bare literal for cycles without ever being counted. Deriving the set from
    // the stylesheet (see `deriveControls`) found them; this is the other half
    // of the same gap.
    const isControl =
      (declaration.prop === "min-height" || declaration.prop === "height") &&
      declaration.selectorList.some((selector) => CONTROL_SELECTORS.includes(selector));
    const ladder = ladderFor(declaration.prop);
    if (ladder === null) continue;
    if (ladder === "space") recordFamilySpacing(declaration);
    const literals = declaration.value.match(LITERAL) ?? [];

    // Collected before the literal guard below: once a control resolves its
    // height through the ladder it holds no px at all, and dropping it here
    // would silently shrink the census's own coverage to zero.
    if (isControl) controls.push(declaration);

    // Ladder ADOPTION is counted BEFORE the literal guard, and that ordering is
    // the whole metric. A declaration that reaches for the ladder and holds no
    // px at all is the *most* adopted state there is — but it used to fall
    // through the `literals.length === 0` guard below and vanish, so converting
    // a rule to tokens made the count go DOWN instead of up. Adoption could
    // therefore never improve, and the ratchet passed only because its
    // Denominator shrank. Same failure shape as control census, which
    // was also collected after that guard.
    if (ladder === "space" && /var\(--space-/.test(declaration.value)) {
      tokenizedSpacing += 1;
    }

    if (literals.length === 0) continue;

    if (ladder === "space") {
      for (const literal of literals) {
        // `0` stays a literal — the spacing ladder's own comment says so.
        if (literal === "0px") continue;
        spacingLiteralsTotal += 1;
        if (isHairline(literal)) {
          hairlineSites.push({ ...declaration, literal, line: declaration.line });
          continue;
        }
        if (tokens.space.has(literal)) {
          if (!/var\(--space-/.test(declaration.value)) onLadderLiteralSpacing += 1;
          continue;
        }
        spacingLiterals.push({ ...declaration, literal });
        if (declaration.prop === "gap" || declaration.prop === "row-gap" || declaration.prop === "column-gap") {
          gapValues.set(literal, (gapValues.get(literal) ?? 0) + 1);
        }
      }
    }
    if (ladder === "radius") {
      // The radius ladder was the one ladder this census read but never
      // reported: `ladderFor` classified every `border-radius`, and nothing
      // collected them. The sheet declares 6px and 10px and then spells corners
      // a dozen other ways, which no metric ever counted.
      const height = blockHeights.get(`${declaration.context}|${declaration.selector}`);
      for (const literal of literals) {
        // 999px is the declared capsule literal, not debt.
        if (literal === "999px") continue;
        // A radius of half the rule's own height IS the pill: same exclusion
        // as 999px, derived rather than hardcoded.
        if (height !== undefined && Number.parseFloat(literal) * 2 === Number.parseFloat(height)) {
          capsuleRadii.push({ selector: declaration.selector, literal, height });
          continue;
        }
        if (tokens.radius.has(literal)) continue;
        offLadderRadius.set(literal, (offLadderRadius.get(literal) ?? 0) + 1);
        radiusSites.push({ selector: declaration.selector, literal, line: declaration.line });
      }
    }
    if (ladder === "type") {
      for (const literal of literals) {
        if (tokens.type.has(literal)) continue;
        // A glyph's size is geometry, not reading type: an icon's font-size is
        // the box it draws in. Route it to its own bucket so the type metric
        // answers "how is reading type sized", which is the question that has a
        // right answer.
        if (declaration.selectorList.some((selector) => GLYPH_LIKE.test(selector) || GLYPH_TYPE_SELECTORS.includes(selector))) {
          glyphTypeValues.set(literal, (glyphTypeValues.get(literal) ?? 0) + 1);
          continue;
        }
        typeValues.set(literal, (typeValues.get(literal) ?? 0) + 1);
        // Below the declared floor is a legibility bug, not a tidiness one, so
        // it is tracked apart from ordinary off-ramp type. `rem` is left out:
        // ranking it would assume a root size the sheet never declares.
        if (literal.endsWith("px") && Number.parseFloat(literal) < typeFloorPx) {
          subFloorType.push({ ...declaration, literal });
        }
      }
    }
  }

  const CONTROL_TOKEN = /var\(--control-([a-z0-9-]+)\)/g;

  // A control's height is the value it RESOLVES to, whether it spells it as a
  // raw px or reaches for a ladder step. Measuring only the literals would read
  // "0 distinct heights" the moment the conversion succeeds, which is the wrong
  // signal; the point of the metric is how many heights the controls come to.
  const controlHeights = new Map();
  let controlLiterals = 0;
  for (const control of controls) {
    for (const literal of control.value.match(LITERAL) ?? []) {
      if (literal.endsWith("px")) {
        controlLiterals += 1;
        controlHeights.set(literal, (controlHeights.get(literal) ?? 0) + 1);
      }
    }
    for (const token of control.value.matchAll(CONTROL_TOKEN)) {
      const value = tokens.declared[`--control-${token[1]}`];
      if (value === undefined) continue;
      controlHeights.set(value, (controlHeights.get(value) ?? 0) + 1);
    }
  }

  const spacingFamilies = [...familySpacing.values()]
    .map((family) => ({
      family: family.family,
      classNames: [...family.classNames].sort(),
      rules: family.selectors.size,
      declarations: family.declarations,
      tokenizedDeclarations: family.tokenizedDeclarations,
      onLadderSites: family.onLadderSites,
      offLadderSites: family.offLadderSites,
      literalSites: family.onLadderSites + family.offLadderSites,
      offLadderValues: [...family.offLadderValues].sort(),
      hairlineSites: family.hairlineSites,
      sites: family.onLadderSites + family.offLadderSites,
    }))
    // Cleanest first, then densest: the families whose literals are ALL on the
    // ladder are the ones a conversion can take whole without moving a pixel.
    .filter((family) => family.literalSites + family.tokenizedDeclarations > 0)
    .sort(
      (left, right) =>
        left.offLadderSites - right.offLadderSites || right.literalSites - left.literalSites,
    );

  return {
    tokens,
    typeFloorPx,
    spacingFamilies,
    halfTokenized,
    offTokenSpacingLiterals: spacingLiterals.length,
    offTokenSpacingValues: [...new Set(spacingLiterals.map((entry) => entry.literal))].sort(),
    hairlineSpacing: hairlineSites.length,
    hairlineSites,
    spacingLiteralsTotal,
    tokenizedSpacing,
    onLadderLiteralSpacing,
    spacingLadderAdoption:
      tokenizedSpacing + onLadderLiteralSpacing === 0
        ? 0
        : Number(
            ((tokenizedSpacing / (tokenizedSpacing + onLadderLiteralSpacing)) * 100).toFixed(2),
          ),
    offTokenSpacingByLadder: {
      spacing: spacingLiterals.filter((l) => !l.literal.endsWith("rem")).length,
    },
    distinctControlHeights: controlHeights.size,
    controlHeightValues: [...controlHeights.keys()].sort((a, b) => a.localeCompare(b, undefined, { numeric: true })),
    controlRawLiterals: controlLiterals,
    controls,
    gapVocabulary: [...gapValues.entries()].sort((a, b) => b[1] - a[1]),
    offLadderTypeValues: [...typeValues.entries()].sort((a, b) => b[1] - a[1]),
    glyphTypeValues: [...glyphTypeValues.entries()].sort((a, b) => b[1] - a[1]),
    unclassifiedTypeValues: [...typeValues.entries()].filter(
      ([literal]) => literal.endsWith("rem"),
    ),
    offLadderRadiusValues: [...offLadderRadius.entries()].sort((a, b) => b[1] - a[1]),
    offLadderRadiusTotal: [...offLadderRadius.values()].reduce((sum, n) => sum + n, 0),
    capsuleRadii,
    radiusSites,
    derivedControls,
    unwatchedControls: derivedControls.filter((control) => !control.watched),
    subFloorType: subFloorType.map(({ selector, line, literal }) => ({
      selector,
      line,
      literal,
    })),
    spacingLiterals,
  };
}

function main() {
  const css = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), STYLESHEET), "utf8");
  const report = census(css);
  if (process.argv.includes("--json")) {
    console.log(JSON.stringify({ ...report, spacingLiterals: undefined, controls: undefined }, null, 2));
    return;
  }
  console.log(`space ladder : ${[...report.tokens.space].join(" ")}`);
  console.log(`type ladder  : ${[...report.tokens.type].join(" ")}`);
  console.log(`radius       : ${[...report.tokens.radius].join(" ")}`);
  console.log(`off-ladder radii (${report.offLadderRadiusValues.length} kinds / ${report.offLadderRadiusTotal} sites) : ${report.offLadderRadiusValues.map(([v, n]) => `${v}x${n}`).join(" ")}`);
  console.log(`capsule radii (radius = height/2, excluded) : ${report.capsuleRadii.length ? report.capsuleRadii.map((c) => `${c.selector} ${c.literal}/${c.height}`).join(" ") : "none"}`);
  console.log(`derived clickable-height rules : ${report.derivedControls.length}  (watched ${report.derivedControls.length - report.unwatchedControls.length}, UNWATCHED ${report.unwatchedControls.length})`);
  if (report.unwatchedControls.length > 0) {
    for (const control of report.unwatchedControls) {
      console.log(`   unwatched: ${control.selector}  { ${control.prop}: ${control.value} }  L${control.line}`);
    }
  }
  console.log(`control      : ${[...report.tokens.control].join(" ") || "(none declared)"}`);
  console.log(`off-token spacing literals : ${report.offTokenSpacingLiterals}`);
  console.log(`HAIRLINES (1px, exempt — a border weight, not a step) : ${report.hairlineSpacing} sites   ${report.hairlineSites.map((site) => `${site.selector} ${site.prop} [${site.literal}]`).join("   ")}`);
  console.log(`HALF-CONVERTED declarations (a --space-* token AND a px literal) : ${report.halfTokenized.length ? report.halfTokenized.map((h) => `${h.selector} ${h.prop}: ${h.value} [${h.family}]`).join("\n   ") : "none"}`);
  console.log(`spacing ladder ADOPTION : ${report.tokenizedSpacing} tokenized / ${report.onLadderLiteralSpacing} on-ladder-but-literal  =  ${report.spacingLadderAdoption}%  (of ${report.spacingLiteralsTotal} spacing literals)`);
  console.log(`spacing families (${report.spacingFamilies.length}), cleanest first — the top rows are convertible whole without moving a pixel:`);
  for (const family of report.spacingFamilies.slice(0, 12)) {
    console.log(
      `   ${family.family.padEnd(14)} sites ${String(family.literalSites).padStart(3)}  off-ladder ${String(family.offLadderSites).padStart(3)}  rules ${String(family.rules).padStart(3)}  tokenized ${String(family.tokenizedDeclarations).padStart(3)}  ${family.offLadderValues.join(" ")}`,
    );
  }
  console.log(`distinct CONTROL heights   : ${report.distinctControlHeights}  [${report.controlHeightValues.join(" ")}]`);
  console.log(`gap vocabulary (${report.gapVocabulary.length}) : ${report.gapVocabulary.map(([v, n]) => `${v}x${n}`).join(" ")}`);
  console.log(`off-ladder type sizes (${report.offLadderTypeValues.length}) [READING TEXT] : ${report.offLadderTypeValues.map(([v, n]) => `${v}x${n}`).join(" ") || "none"}`);
  console.log(`off-ladder type sizes (${report.glyphTypeValues.length}) [GLYPH GEOMETRY, not type debt] : ${report.glyphTypeValues.map(([v, n]) => `${v}x${n}`).join(" ") || "none"}`);
  if (report.unclassifiedTypeValues.length > 0) {
    console.log(`rem in a px sheet (unrankable) : ${report.unclassifiedTypeValues.map(([v, n]) => `${v}x${n}`).join(" ") || "none"}`);
  }
  console.log(`type floor : ${report.typeFloorPx}px`);
  console.log(`BELOW the type floor : ${report.subFloorType.length ? report.subFloorType.map((t) => `${t.selector} (${t.literal}, line ${t.line})`).join(" ") : "none"}`);
}

// Only run the report when invoked directly; the test imports this module.
if (process.argv[1] && import.meta.url === new URL(`file://${process.argv[1]}`).href) main();
