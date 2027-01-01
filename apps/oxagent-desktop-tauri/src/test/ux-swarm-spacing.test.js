import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const STYLESHEET = resolve(HERE, "..", "styles.css");
const css = readFileSync(STYLESHEET, "utf8");

// DECK-06's lane: the swarm hint / launch-bar / banner / board block, from
// `.swarm-hint {` up to (not including) the `.swarm-board-composer button`
// rule — the original slice ended there, and the child-card family after it
// is not ours. Anchored on selectors, not line numbers, so a shift elsewhere
// in the stylesheet cannot move the slice.
const laneStart = css.indexOf("\n.swarm-hint {");
const laneEnd = css.indexOf("\n.swarm-board-composer button {");
if (laneStart < 0 || laneEnd < 0 || laneEnd <= laneStart) {
  throw new Error("swarm spacing lane anchors moved");
}
const lane = css.slice(laneStart + 1, laneEnd);
const rootStart = css.indexOf(":root");
const root = css.slice(rootStart, css.indexOf("}", rootStart));

// A substitution is legal only when :root declares the same length, so a
// token conversion cannot resize the bar, the banner, or the board.
const LADDER = {
  "--space-1": "2px",
  "--space-2": "4px",
  "--space-3": "6px",
  "--space-4": "8px",
  "--space-5": "10px",
  "--space-6": "12px",
  "--space-8": "16px",
};
const LADDER_PX = new Set(Object.values(LADDER));
const SPACING_DECL =
  /\b(padding-block|padding-top|padding|margin-left|margin-top|margin|gap)\s*:\s*([^;}]+)/g;

function ruleFor(selector) {
  const at = lane.indexOf(`${selector} {`);
  if (at < 0) return "";
  const open = lane.indexOf("{", at);
  let depth = 0;
  for (let index = open; index < lane.length; index += 1) {
    if (lane[index] === "{") depth += 1;
    if (lane[index] === "}") {
      depth -= 1;
      if (depth === 0) return lane.slice(open + 1, index);
    }
  }
  return "";
}

describe("swarm launch-bar / banner spacing rhythm", () => {
  it("reads exactly the swarm banner block, not the child-card family", () => {
    expect(lane).toContain(".swarm-launch-bar {");
    expect(lane).toContain(".swarm-board-composer {");
    expect(lane).not.toContain(".swarm-child {");
  });

  it("tokenizes every wholly on-ladder spacing declaration", () => {
    // A declaration holding 3px / 5px / 9px has no token for that value and
    // stays whole: converting only its ladder half would create a
    // half-converted declaration, and ui-metrics.test.js pins that count at 8.
    const bare = [];
    for (const match of lane.matchAll(SPACING_DECL)) {
      const literals = [...match[2].matchAll(/-?[\d.]+px\b/g)].map((raw) => raw[0]);
      if (literals.some((literal) => !LADDER_PX.has(literal))) continue;
      if (literals.length > 0) bare.push(`${match[1]}: ${match[2].trim()}`);
    }
    expect(bare).toEqual([]);
  });

  it("pins each converted declaration to the identical pixel length", () => {
    const expected = {
      ".swarm-hint--ready": ["gap: var(--space-2) var(--space-6)"],
      ".swarm-hint--warning": ["gap: var(--space-5)"],
      ".swarm-hint--warning button": ["padding: var(--space-2) var(--space-4)"],
      ".swarm-hint--danger button": ["padding: var(--space-1) var(--space-3)"],
      ".swarm-launch-bar": ["gap: var(--space-3)"],
      ".swarm-launch-bar-row": ["gap: var(--space-4)"],
      ".swarm-launch-bar-brains": ["gap: var(--space-1)"],
      ".swarm-launch-bar-controls": ["gap: var(--space-6)"],
      ".swarm-summary-actions": ["gap: var(--space-4)"],
      ".swarm-banner-head": ["gap: var(--space-5)"],
      ".swarm-banner-goal": ["gap: var(--space-1)"],
      ".swarm-banner-meta": ["gap: var(--space-4)"],
      ".swarm-pill": ["gap: var(--space-3)"],
      ".swarm-approval-wait": [
        "margin-left: var(--space-4)",
        "padding: var(--space-1) var(--space-4)",
      ],
      ".swarm-child-nochanges": [
        "margin-left: var(--space-3)",
        "padding: var(--space-1) var(--space-4)",
      ],
      ".swarm-planning": [
        "gap: var(--space-5)",
        "padding: var(--space-2) var(--space-1)",
      ],
      ".swarm-subscribe-error": ["margin: var(--space-3) 0 0"],
      ".swarm-activity-toggle": [
        "gap: var(--space-5)",
        "padding-top: var(--space-1)",
      ],
      ".swarm-waves": ["gap: var(--space-6)"],
      ".swarm-wave": ["gap: var(--space-3)"],
      ".swarm-wave-head": ["gap: var(--space-4)"],
      ".swarm-wave-grid": ["gap: var(--space-4)"],
      ".swarm-board": ["gap: var(--space-3)", "margin-top: var(--space-2)"],
      ".swarm-board-head": ["gap: var(--space-4)"],
      ".swarm-board-wave-label": ["margin-top: var(--space-1)"],
      ".swarm-board-note": ["gap: var(--space-4)"],
      ".swarm-board-composer": [
        "gap: var(--space-3)",
        "margin-top: var(--space-1)",
      ],
    };
    for (const [selector, declarations] of Object.entries(expected)) {
      const rule = ruleFor(selector);
      expect(rule, selector).not.toBe("");
      for (const declaration of declarations) {
        expect(rule, selector).toContain(declaration);
      }
    }
  });

  it("keeps the off-ladder 3px / 5px / 9px insets literal, as reported", () => {
    expect(ruleFor(".swarm-summary-actions button")).toContain("padding: 5px 10px");
    expect(ruleFor(".swarm-banner--compact")).toContain("padding-block: 9px");
    expect(ruleFor(".swarm-pill")).toContain("padding: 3px 9px");
    expect(ruleFor(".swarm-subscribe-error")).toContain("padding: 6px 9px");
    expect(ruleFor(".swarm-activity-toggle button")).toContain("padding: 3px 8px");
    expect(ruleFor(".swarm-board-note")).toContain("padding: 3px 8px");
    expect(ruleFor(".swarm-board-composer input")).toContain("padding: 5px 9px");
  });

  it("needs no !important: the bar follows the ready hint in source order", () => {
    expect(ruleFor(".swarm-launch-bar")).not.toContain("!important");
  });

  it("resolves every token to the literal it replaced", () => {
    for (const [token, px] of Object.entries(LADDER)) {
      expect(root, token).toContain(`${token}: ${px};`);
    }
  });
});
