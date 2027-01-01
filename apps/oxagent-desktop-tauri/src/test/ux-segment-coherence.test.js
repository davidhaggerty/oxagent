// Segmented-control grammar coherence (DECK-08, control-coherence lens).
//
// `.segment-control` (the On/Off toggles in settings modals) and `.composer-mode`
// (the always-on-screen composer switch and its capability pills) are the same
// control: a segmented On/Off toggle. Both spell their geometry with one
// grammar — the --space-1 ladder gap, the --space-1 container inset, the 8px/6px
// radius pair, and the --control-sm height tier. The composer family is the
// reference; the settings family follows it. This pin fails the moment either
// family drifts from the shared values (or is pinned against a line number).

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const STYLESHEET = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "..",
  "..",
  "src",
  "styles.css",
);
const css = readFileSync(STYLESHEET, "utf8");

const FAMILIES = [
  { name: "settings .segment-control", container: ".segment-control", option: ".segment-control button" },
  { name: "composer .composer-mode", container: ".composer-mode", option: ".composer-mode-option" },
];

/// The one standalone rule body for `selector`. Anchored at line start so a
/// descendant like `.pair-over .segment-control button` cannot stand in for it.
function ruleBody(selector) {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const matches = [
    ...css.matchAll(new RegExp(`^[ \t]*${escaped}[ \t]*\\{([^}]*)\\}`, "gm")),
  ];
  expect(matches.length, `${selector} has exactly one standalone rule`).toBe(1);
  return matches[0][1];
}

function declared(body, prop) {
  const match = body.match(new RegExp(`(?:^|[;{])\\s*${prop}\\s*:\\s*([^;]+);`));
  expect(match, `${prop} is declared`).not.toBeNull();
  return match[1].trim();
}

describe("segmented control grammar coherence", () => {
  it("shares the --space-1 ladder gap between both On/Off segments", () => {
    const gaps = FAMILIES.map(({ container }) => declared(ruleBody(container), "gap"));
    expect(gaps).toEqual(["var(--space-1)", "var(--space-1)"]);
    const step = css.match(/--space-1:\s*([^;]+);/);
    expect(step, "--space-1 is declared").not.toBeNull();
    expect(step[1].trim()).toBe("2px");
  });

  it("shares the container inset and the 8px/6px radius pair", () => {
    const inset = FAMILIES.map(({ container }) => declared(ruleBody(container), "padding"));
    expect(inset).toEqual(["var(--space-1)", "var(--space-1)"]);
    const containerRadius = FAMILIES.map(({ container }) =>
      declared(ruleBody(container), "border-radius"),
    );
    expect(containerRadius).toEqual(["8px", "8px"]);
    const optionRadius = FAMILIES.map(({ option }) => declared(ruleBody(option), "border-radius"));
    expect(optionRadius).toEqual(["6px", "6px"]);
  });

  it("shares the option padding and keeps the --control-sm height tier on both", () => {
    const padding = FAMILIES.map(({ option }) => declared(ruleBody(option), "padding"));
    expect(padding).toEqual(["3px 8px", "3px 8px"]);
    const heights = FAMILIES.map(({ option }) => declared(ruleBody(option), "min-height"));
    expect(heights).toEqual(["var(--control-sm)", "var(--control-sm)"]);
  });
});
