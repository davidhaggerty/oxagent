import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import { parseDeclarations } from "../../scripts/ui-metrics-census.mjs";

// Inset ladder documentation and pin (DECK-28, spacing-rhythm lens).
//
// The census reports sub-token insets (3/5/7/9px) as off-token spacing
// literals beside the --space-* ladder. They are not debt: they are the closed
// inset ladder for tight controls, documented beside the spacing tokens in
// styles.css under the INSET LADDER marker. This pin holds that closed set and
// fails when a new off-ladder px appears in the named control families. The
// composer family's exact insets are pinned per selector (DECK-36), because a
// ladder-membership check alone cannot catch a drift between two on-ladder
// steps (e.g. 7px → 5px).

const STYLESHEET = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "..",
  "..",
  "src",
  "styles.css",
);

const css = readFileSync(STYLESHEET, "utf8");
const declarations = parseDeclarations(css);

// Closed sub-token inset ladder — deliberate hairlines inside small controls.
const INSET_LADDER = new Set(["3px", "5px", "7px", "9px"]);

// The --space-* ladder owns outer rhythm; read it from the sheet so moving a
// token moves this pin with it. 0 and the 1px hairline border weight are never
// ladder debt.
const SPACE_LADDER = new Set([
  "0px",
  "1px",
  ...Array.from(css.matchAll(/--space-\d+\s*:\s*([\d.]+px)/g), (match) => match[1]),
]);

const NAMED_FAMILIES = [
  "swarm-pill",
  "swarm-summary-actions",
  "swarm-board-composer",
  "composer-highlight",
  "composer-menu-group-label",
  "composer-mode-option",
  "composer-ghost-btn",
  "cc-label",
  "cc-approval-badge",
];

const FAMILY_SELECTOR = new RegExp(`\\.(${NAMED_FAMILIES.join("|")})(?![\\w-])`);

// Exact-string pin for the composer family's inset selectors (DECK-36). The
// generic ladder check above only rejects values OUTSIDE the two ladders, so a
// shift from one documented inset step to another would pass undetected. These
// strings are unchanged: the {3,5,7,9}px values are the inset ladder's composer
// sites; the 8px horizontal step is --space-4 on the --space-* ladder.
const COMPOSER_INSET_PINS = {
  ".composer-highlight": "7px 9px",
  ".composer-menu-group-label": "5px 8px 3px",
  ".composer-mode-option": "3px 8px",
  ".composer-ghost-btn": "3px 8px",
};

const paddingOf = (selector) => {
  const found = declarations.filter(
    (declaration) =>
      declaration.prop === "padding" &&
      declaration.selectorList.includes(selector),
  );
  expect(found.length, `${selector} has exactly one padding declaration`).toBe(1);
  return found[0].value;
};

const SPACING_PROP =
  /^(padding|margin|gap|row-gap|column-gap|width|height|min-width|min-height|max-width|max-height|top|bottom|left|right|inset)(-|$)/;

const isNamedFamily = (declaration) =>
  declaration.selectorList.some((selector) => FAMILY_SELECTOR.test(selector));

// A fallback px inside `var(--space-3, 12px)` is not a literal: the token owns
// the value and the px only appears if the token is missing.
const literalsOf = (value) => {
  const withoutFallbacks = value.replace(/var\([^()]*\)/g, " ");
  return [...withoutFallbacks.matchAll(/(?<![\w.-])-?[\d.]+(?:px|rem)\b/g)].map(
    (match) => match[0],
  );
};

const namedSpacingDeclarations = declarations.filter(
  (declaration) => SPACING_PROP.test(declaration.prop) && isNamedFamily(declaration),
);

describe("inset ladder", () => {
  it("documents the closed 3/5/7/9px inset ladder beside the spacing tokens", () => {
    const marker = css.indexOf("INSET LADDER");
    expect(marker).toBeGreaterThan(-1);
    const block = css.slice(marker, css.indexOf("*/", marker));
    expect(block).toContain("3/5/7/9px");
    expect(block).toContain("--space-*");
  });

  it("keeps the named families on the inset ladder or the --space-* ladder", () => {
    expect(namedSpacingDeclarations.length).toBeGreaterThan(0);
    const offLadder = namedSpacingDeclarations.flatMap((declaration) =>
      literalsOf(declaration.value)
        .filter((literal) => !INSET_LADDER.has(literal) && !SPACE_LADDER.has(literal))
        .map(
          (literal) =>
            `${declaration.selector} → ${declaration.prop}: ${declaration.value} [${literal}] (line ${declaration.line})`,
        ),
    );
    expect(offLadder).toEqual([]);
  });

  it("pins each composer inset selector to its exact padding", () => {
    for (const [selector, expected] of Object.entries(COMPOSER_INSET_PINS)) {
      expect(paddingOf(selector), `${selector} padding`).toBe(expected);
    }
  });

  it("keeps the inset ladder closed at exactly 3, 5, 7 and 9px", () => {
    expect([...INSET_LADDER].sort()).toEqual(["3px", "5px", "7px", "9px"]);
  });

  it("still finds every documented inset value in the named families", () => {
    const used = new Set(
      namedSpacingDeclarations.flatMap((declaration) => literalsOf(declaration.value)),
    );
    for (const literal of INSET_LADDER) {
      expect(used.has(literal), `${literal} inset`).toBe(true);
    }
  });
});
