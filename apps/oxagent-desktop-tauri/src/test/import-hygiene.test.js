import { describe, it, expect } from "vitest";

// Import-hygiene walking pin (cycles 58/59). An ESM import binding is
// lexically scoped: if its consumed name never appears in the module text
// outside the import declaration, no code path can reach it — it is dead
// by construction, and it reads as a live dependency to every maintainer.
// This census catches that at build time.
//
// The matcher carries three corrections, each paid for with a real false
// positive (F-UI-68 / F-UI-69):
//   1. Alias resolution — the consumed name is the `as` alias when present
//      (`icon as svgIcon` has zero `icon` uses but four `svgIcon` uses).
//   2. String-adjacency anchoring — the word `import` also appears inside
//      string keys like "skill-import"; the side-effect-import branch only
//      fires at a statement boundary.
//   3. Spread awareness — `{ ...handlerClicks }` operands are uses, not
//      property accesses; a preceding dot counts as a property read only
//      when it is not itself dot-prefixed.
// The census is deliberately conservative in the other direction: a name
// mentioned in a comment or template literal counts as a use, so the pin
// can only under-flag, never fail a live import.

describe("import hygiene census (cycles 58/59)", () => {
  const { readFileSync, readdirSync, statSync } = require("node:fs");
  const { join } = require("node:path");

  // Default, namespace, and named clauses, multi-line safe. The
  // statement-boundary lookbehind keeps "skill-import"-style string keys
  // from matching the side-effect branch.
  const IMPORT_RE =
    /(?<![\w$'"._-])import\s+(?:(\w+)\s*,\s*)?(?:(\w+)\s*|\*\s+as\s+(\w+)\s*|{([^}]*)})?\s*from\s*["']([^"']+)["']|(?<![\w$'"._-])import\s*["']([^"']+)["']/g;

  const collectLocals = (src) => {
    const locals = [];
    for (const m of src.matchAll(IMPORT_RE)) {
      const [, def, named, nsAlias, braceList] = m;
      if (def) locals.push(def);
      if (named) locals.push(named);
      if (nsAlias) locals.push(nsAlias);
      if (braceList) {
        for (const raw of braceList.split(",")) {
          const spec = raw.trim();
          if (!spec) continue;
          const asMatch = spec.match(/^(\S+)\s+as\s+(\S+)$/);
          locals.push(asMatch ? asMatch[2] : spec.split(/\s+/)[0]);
        }
      }
    }
    return locals;
  };

  const collectSrc = () => {
    const root = join(import.meta.dirname, "..");
    const files = [];
    const walk = (dir) => {
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) files.push(full);
      }
    };
    walk(root);
    return files;
  };

  it("every import binding's consumed name appears outside import declarations", () => {
    const dead = [];
    for (const path of collectSrc()) {
      const src = readFileSync(path, "utf8");
      const locals = collectLocals(src);
      if (locals.length === 0) continue;
      const body = src.replace(IMPORT_RE, "");
      const rel = path.replace(/\\/g, "/").replace(/^.*?\/src\//, "");
      for (const name of locals) {
        // Not preceded by a word char or quote; a preceding dot is a
        // property read unless it is a spread (`...name`).
        const used = new RegExp(
          `(?<![\\w$'"\`])(?<![^.]\\.)${name.replace(/\$/g, "\\$")}(?![\\w$])`,
        ).test(body);
        if (!used) dead.push(`${rel}: ${name}`);
      }
    }
    expect(dead).toEqual([]);
  });
});
