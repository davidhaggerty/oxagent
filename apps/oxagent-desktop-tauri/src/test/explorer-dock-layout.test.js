// The Explorer tab's dock layout contract, pinned at the rule level.
//
// happy-dom performs no layout, so geometry itself can't be asserted here —
// what CAN be asserted is the CSS shape the geometry depends on. Two failure
// modes this pins, both of which render the tab unusable in the live app:
//
//   1. The panel needs a definite height under its host. In the dock,
//      .inspector-body is a block scroll container, so a bare auto-height
//      .explorer-panel gives the tree's max-height:42% nothing to resolve
//      against and leaves the flex-basis-0 viewer with zero free space — the
//      viewer collapses to 0px and every opened file is invisible.
//   2. The Analytics pivot card shares the .explorer-panel class name. Its
//      card chrome (border, padding, trailing section margin) scoped to the
//      bare class lands on the tab too — the margin alone scrolls the whole
//      panel body past its height.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const SRC = join(import.meta.dirname, "..");
const css = () => readFileSync(join(SRC, "styles.css"), "utf8");

describe("the Explorer tab's panel geometry contract", () => {
  it("the tab's panel rule is scoped to its host and gives it a definite height", () => {
    const match = css().match(/\.inspector-body \.explorer-panel \{[^}]*\}/);
    expect(match, "the .inspector-body .explorer-panel rule is missing").not.toBeNull();
    expect(match[0]).toContain("height: 100%");
    expect(match[0]).toContain("flex-direction: column");
    expect(match[0]).toContain("min-height: 0");
  });

  it("the tree keeps its 42% cap and the viewer keeps its own scroll", () => {
    const sheet = css();
    const tree = sheet.match(/\.explorer-panel-tree \{[^}]*\}/);
    expect(tree, "the tree block rule is missing").not.toBeNull();
    expect(tree[0]).toContain("max-height: 42%");
    expect(tree[0]).toContain("overflow-y: auto");
    const viewer = sheet.match(/\.explorer-panel-viewer \{[^}]*\}/);
    expect(viewer, "the viewer rule is missing").not.toBeNull();
    expect(viewer[0]).toContain("overflow-y: auto");
    expect(viewer[0]).toContain("flex: 1 1 0");
  });

  it("the Analytics pivot card's chrome is scoped under its own tab", () => {
    const sheet = css();
    expect(sheet).toContain(".benchmark-panel .explorer-panel {");
    // No rule may address the shared class bare — every .explorer-panel
    // declaration block names the host it belongs to.
    const bare = [...sheet.matchAll(/(^|\n)(\s*)\.explorer-panel \{/g)];
    expect(bare, "a bare `.explorer-panel {` rule would bleed into the other surface").toEqual([]);
  });

  it("both panel hosts wrap the tab body in .inspector-body", () => {
    // The scoped rule above only reaches the tab if every host — the docked
    // chrome and the float window — emits the .inspector-body wrapper around
    // the shared panelBodyHtml().
    const sidePanel = readFileSync(join(SRC, "render", "side-panel.js"), "utf8");
    const wrappers = sidePanel.match(/<div class="inspector-body">\s*\$\{panelBodyHtml\(\)\}/g) || [];
    expect(wrappers.length, "dock + float must both wrap the body").toBeGreaterThanOrEqual(2);
  });
});