// The keyboard path's acknowledgment inheritance (F-DEL-28). The census
// audited 202 delegated CLICK handlers; shortcuts dispatch through
// actions.js's global keydown listener instead — a separate entry point
// that was never in the census's scope.
//
// Baseline verdict from the source: the listener routes its named shortcuts
// through the SAME `clicks` aggregate the mouse path takes (steer-message,
// crew-save, center-tab, …), so acknowledgment coverage inherits for free.
// The catch that makes this worth pinning: the dispatch is OPTIONAL-CHAINED
// (`clicks["x"]?.()`), so a renamed or removed handler is a silent no-op —
// the exact failure the delight loop exists to prevent, invisible until a
// key press does nothing.
//
// The keyboard-native arms (Esc clearing thread search, menu arrow
// navigation) don't go through the map — their effect is focus + render,
// which is its own acknowledgment. Both halves are pinned here.

import { describe, it, expect } from "vitest";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";

const SRC = join(import.meta.dirname, "..");
const actionsJs = () => readFileSync(join(SRC, "actions.js"), "utf8");

/// Every handler defined in the actions/ modules — the same shape the
/// acknowledgment census extracts (including zero-arg `"name"() {`
/// methods, which the census's first regex missed), so "exists here"
/// means "is (or will be) audited".
function definedHandlerNames() {
  const names = new Set();
  const dir = join(SRC, "actions");
  for (const file of readdirSync(dir)) {
    if (!file.endsWith(".js") || file.endsWith(".test.js")) continue;
    const src = readFileSync(join(dir, file), "utf8");
    const re = /(["'`])([a-z][a-z0-9-]*)\1\s*\(\s*(?:\{[^}]*\})?\s*\)\s*\{/g;
    let m;
    while ((m = re.exec(src))) names.add(m[2]);
  }
  return names;
}

function dispatchedNames() {
  return [...new Set([...actionsJs().matchAll(/clicks\["([\w-]+)"\]/g)].map((m) => m[1]))];
}

describe("the keyboard path inherits the audited click handlers", () => {
  it("the global keydown listener exists where the tests bind", () => {
    expect(actionsJs()).toMatch(/document\.addEventListener\("keydown"/);
  });

  it("dispatches through the clicks aggregate — one handler set, one audit", () => {
    expect(dispatchedNames().length).toBeGreaterThanOrEqual(10);
  });

  it.each(dispatchedNames())('clicks["%s"] resolves to a real handler', (name) => {
    // The optional-chained dispatch would silently no-op on a rename — this
    // is the tripwire that fails before a key press ever does.
    expect(
      definedHandlerNames(),
      `clicks["${name}"] has no handler in src/actions/ — the dispatch would no-op silently`,
    ).toContain(name);
  });
});

describe("the keyboard-native arms acknowledge on their own", () => {
  it("Esc clearing the thread search repaints the sidebar", () => {
    // This arm doesn't route through the map: its effect is a cleared query
    // plus focus handed back to the draft. The render is the acknowledgment.
    const src = actionsJs();
    const arm = src.slice(
      src.indexOf('event.target?.dataset?.input === "search"'),
      src.indexOf("Overflow + context-menu keyboard navigation"),
    );
    expect(arm).toContain("renderSidebar()");
    expect(arm).toContain("blur()");
  });

  it("menu arrow navigation moves focus — the focus IS the effect", () => {
    expect(actionsJs()).toMatch(/menuOpen \|\| state\.cardMenu \|\| state\.contextMenu/);
  });
});
