import { describe, it, expect } from "vitest";

// CSS cascade-order census. Two rules with the SAME specificity
// and the SAME media context resolve by source order — so a media-query
// override placed BEFORE its base rule is dead code, and two top-level
// declarations of one selector silently let the later win. Two shipped
// defects of exactly that shape (F-UI-73): the ≤1180px .thread-sidebar-inner
// shrink and the ≤880px activity-rail show-override never applied, because
// their same-specificity base rules were declared later in the file.
//
// This census parses styles.css with brace-depth tracking, groups rules by
// (media context, selector), and fails when one group declares the same
// property with two different values. Overrides in DIFFERENT media contexts
// (the normal responsive ladder) are the intended pattern and never flag.

describe("CSS cascade-order census", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");

  const parseRules = (css) => {
    css = css.replace(/\/\*[\s\S]*?\*\//g, "");
    const rules = [];
    const stack = []; // @media heads and other at-rules (keyframes etc.)
    const re = /([^{}]+)\{|\}/g;
    let m;
    while ((m = re.exec(css)) !== null) {
      if (m[1] === undefined) {
        stack.pop();
        continue;
      }
      const head = m[1].trim();
      if (head.startsWith("@")) {
        stack.push(head);
        continue;
      }
      const start = re.lastIndex;
      const end = css.indexOf("}", start);
      const body = css.slice(start, end);
      re.lastIndex = end + 1;
      if (!head || stack.some((h) => /keyframes/.test(h))) continue;
      const media = stack.filter((h) => h.startsWith("@media")).join(" && ") || "top";
      const props = {};
      for (const decl of body.split(";")) {
        const idx = decl.indexOf(":");
        if (idx === -1) continue;
        props[decl.slice(0, idx).trim().toLowerCase()] =
          decl.slice(idx + 1).trim().replace(/\s+/g, " ");
      }
      rules.push({ media, selector: head, props });
    }
    return rules;
  };

  it("no selector re-declares a property with a different value in the same media context", () => {
    const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8");
    const groups = new Map();
    for (const rule of parseRules(css)) {
      const key = `${rule.media}\u0000${rule.selector}`;
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key).push(rule);
    }
    const offenders = [];
    for (const [key, entries] of groups) {
      if (entries.length < 2) continue;
      const base = entries[0].props;
      for (const later of entries.slice(1)) {
        for (const [prop, value] of Object.entries(later.props)) {
          if (prop in base && base[prop] !== value) {
            offenders.push(
              `[${key.split("\u0000")[0]}] ${key.split("\u0000")[1]}: ${prop}: ` +
              `${JSON.stringify(base[prop])} vs ${JSON.stringify(value)} (later wins)`,
            );
          }
        }
      }
    }
    expect(offenders).toEqual([]);
  });
});

// Animation/keyframes resolution census. An `animation:` name
// with no matching @keyframes block is a silent no-animation, and an
// unreferenced @keyframes block is dead weight that reads as live motion
// design. Two vestigial drafts (score-fill, hover-lift — both superseded
// by the transition-driven .hover-lift and scorecard.js's direct --score
// injection) shipped that way. The census is bidirectional and uses an
// explicit escape-hatch allowlist for intentionally-not-yet-wired motion.
describe("animation resolution census", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");

  const ANIMATION_KEYWORDS = new Set([
    "infinite", "linear", "ease", "ease-in", "ease-out", "ease-in-out",
    "forwards", "backwards", "both", "none", "running", "paused",
    "alternate", "normal", "reverse", "step-start", "step-end",
  ]);

  it("every animation name has keyframes and every keyframes block is referenced", () => {
    const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8")
      .replace(/\/\*[\s\S]*?\*\//g, "");
    const defined = new Set(
      [...css.matchAll(/@keyframes\s+([a-zA-Z0-9_-]+)/g)].map((m) => m[1]),
    );
    const used = new Set();
    for (const m of css.matchAll(/animation(?:-name)?\s*:\s*([^;]+);/g)) {
      for (const tok of m[1].trim().split(/\s+/)) {
        if (/^\d/.test(tok)) continue; // durations, delays
        if (tok.startsWith("--") || tok.includes("(")) continue; // var(), cubic-bezier()
        if (ANIMATION_KEYWORDS.has(tok)) continue;
        if (/^[a-zA-Z][a-zA-Z0-9_-]*$/.test(tok)) used.add(tok);
      }
    }
    const missing = [...used].filter((n) => !defined.has(n));
    const unreferenced = [...defined].filter((n) => !used.has(n));
    expect(missing, "animation names with no @keyframes").toEqual([]);
    expect(unreferenced, "@keyframes blocks nothing animates").toEqual([]);
  });
});

// Transition-scope census. `transition: all` animates every
// animatable property on every state flip — including properties a future
// edit changes incidentally, and layout properties (jank under morphdom's
// re-renders). The house pattern is explicit property lists
// (.hover-lift, the input rule). Six `transition: all` stragglers were
// converted to explicit background/color/border-color lists (their state
// rules change only those). The census also recorded, but deliberately
// does not pin, hover-transition coverage: 51 of 94 hover rules snap
// rather than animate, and snap-vs-animate for menus is design judgment,
// not a defect (human-gated).
describe("transition-scope census", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");

  it("no transition declares the all keyword", () => {
    const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8")
      .replace(/\/\*[\s\S]*?\*\//g, "");
    const offenders = [];
    for (const m of css.matchAll(/transition(?:-property)?\s*:\s*[^;]*\ball\b[^;]*;/g)) {
      const line = css.slice(0, m.index).split("\n").length;
      offenders.push(`line ${line}: ${m[0].trim().slice(0, 70)}`);
    }
    expect(offenders).toEqual([]);
  });
});

// Nav capsule contract. The sidebar capsule is a segmented control (HIG: one
// selected segment) except that "Command" is a window toggle living in it —
// an open Command Center window must read as accent ink without the selected
// pill, overriding the generic .sidebar-nav-item.active fill. The override is
// same-specificity attribute-selector territory, so it only works while it is
// declared AFTER the generic rule; and the labels sit at the app-wide 11px
// control floor with an ellipsis guard for the 220px sidebar minimum.
describe("nav capsule contract", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");

  const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");

  it("the Command window-toggle override follows the generic active rule and clears the fill", () => {
    const generic = css.indexOf(".sidebar-nav-item.active {");
    const override = css.indexOf('.sidebar-nav-item.active[data-tab="command"] {');
    expect(generic).toBeGreaterThan(-1);
    expect(override).toBeGreaterThan(generic);
    const body = css.slice(override, css.indexOf("}", override));
    expect(body).toContain("background: transparent");
    expect(body).toContain("color: var(--accent-bright)");
  });

  it("the collapsed rail carries the same Command override after its generic active rule", () => {
    const generic = css.indexOf(".activity-rail-item.active {");
    const override = css.indexOf('.activity-rail-item.active[data-action="command-window"] {');
    expect(generic).toBeGreaterThan(-1);
    expect(override).toBeGreaterThan(generic);
    const body = css.slice(override, css.indexOf("}", override));
    expect(body).toContain("background: transparent");
    expect(body).toContain("color: var(--accent-bright)");
  });

  it("nav labels sit at the 11px control floor with a truncation guard", () => {
    const start = css.indexOf(".sidebar-nav-item {");
    const body = css.slice(start, css.indexOf("}", start));
    expect(body).toContain("font-size: 11px");
    expect(body).toContain("text-overflow: ellipsis");
    expect(body).toContain("white-space: nowrap");
  });
});
