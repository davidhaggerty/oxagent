// Rail project separation: an accent hairline between projects, and a nested
// accent rail + indent under each project head so a message row can never read
// as a project row. Asserted on the CSS rules because both are pure
// presentation — the DOM contract (groups are siblings, a collapsed group hides
// its thread list) already has its own tests.

import { describe, it, expect } from "vitest";

function css() {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  return readFileSync(join(__dirname, "../styles.css"), "utf8");
}

function rule(source, selector) {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = source.match(new RegExp(`\\n${escaped} \\{([^}]*)\\}`));
  return match ? match[1] : null;
}

describe("rail project separation", () => {
  it("separates sibling projects with a 1px accent hairline", () => {
    const separator = rule(css(), ".provider-group + .provider-group::before");
    expect(separator, "hairline rule exists").not.toBeNull();
    expect(separator).toMatch(/height:\s*1px/);
    expect(separator).toMatch(/var\(--rail-project-hairline\)/);
  });

  it("rides the group, so a collapsed project still separates from its neighbour", () => {
    // The thread list is display:none while collapsed — a divider living there
    // (or a border on it) would disappear exactly when the rail is at its
    // densest, which is the state that needs the line most.
    const source = css();
    expect(rule(source, ".provider-group + .provider-group"), "sibling spacing rule exists").not.toBeNull();
    expect(rule(source, ".provider-group.collapsed .provider-group-list")).toMatch(/display:\s*none/);
    expect(rule(source, ".provider-group + .provider-group")).toMatch(/margin-top:\s*[1-9]/);
  });

  it("fades the hairline at both ends — a separation, not a box", () => {
    const separator = rule(css(), ".provider-group + .provider-group::before");
    expect(separator).toMatch(/linear-gradient\(90deg, transparent,/);
    expect(separator).toMatch(/transparent\);\s*$/);
    expect(separator).toMatch(/pointer-events:\s*none/);
  });

  it("keeps both separation tokens accent-derived and nearly transparent", () => {
    const group = rule(css(), ".provider-group");
    for (const token of ["--rail-project-hairline", "--rail-thread-rail"]) {
      const declaration = group.match(new RegExp(`${token}:\\s*([^;]+);`));
      expect(declaration, `${token} is declared on the group`).not.toBeNull();
      expect(declaration[1]).toMatch(/color-mix\(in srgb, var\(--accent\) \d+%, transparent\)/);
      const share = Number(declaration[1].match(/var\(--accent\) (\d+)%/)[1]);
      expect(share).toBeLessThanOrEqual(40);
    }
  });

  it("nests thread rows under the project head on their own rail", () => {
    const list = rule(css(), ".provider-group-list");
    expect(list).toMatch(/border-left:\s*1px solid var\(--rail-thread-rail\)/);
    expect(list).toMatch(/padding-left:\s*[1-9]/);
    // Track containment still holds with the indent (sidebar blowout guard).
    expect(list).toMatch(/grid-template-columns:\s*minmax\(0,\s*1fr\)/);
  });
});
