// Icon-name validity contract: `icon()` fails
// soft — an unknown name renders "" silently, so a renamed icon would blank a
// button's glyph with no error anywhere. This test enumerates the defined
// names in lib/icons.js and asserts that every `icon("...")` / `svgIcon("...")`
// call in the render tree uses one of them. A rename or a typo at a call site
// fails the build instead of silently losing a glyph.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { execSync } from "node:child_process";

const SRC = join(__dirname, "..");
const ICONS = readFileSync(join(SRC, "lib/icons.js"), "utf8");

function definedNames() {
  // The ICONS map keys: quoted or bare identifier keys followed by ":".
  const re = /^\s{2}(["']?)([a-z0-9-]+)\1:\s*'/gm;
  const names = [];
  let m;
  while ((m = re.exec(ICONS)) !== null) names.push(m[2]);
  return names;
}

function callSites() {
  // Every render-tree file except the icon library itself (and tests — test
  // fixtures may reference arbitrary strings). Use `git ls-files` so the
  // contract covers only tracked sources.
  const files = execSync("git ls-files 'apps/oxagent-desktop-tauri/src/**/*.js'", {
    cwd: join(__dirname, "..", "..", "..", ".."),
    encoding: "utf8",
  }).trim().split("\n").filter(Boolean);
  const sites = [];
  for (const rel of files) {
    if (rel.endsWith("/lib/icons.js") || rel.endsWith(".test.js")) continue;
    const text = readFileSync(join(__dirname, "..", "..", "..", "..", rel), "utf8");
    const re = /(?:icon|svgIcon)\(\s*["']([^"']+)["']\s*\)/g;
    let m;
    while ((m = re.exec(text)) !== null) sites.push({ file: rel, name: m[1] });
  }
  return sites;
}

describe("icon-name validity", () => {
  it("every icon() call in the render tree uses a defined name", () => {
    const defined = new Set(definedNames());
    expect(defined.size).toBeGreaterThan(10);
    const unknown = callSites().filter((s) => !defined.has(s.name));
    // The names of the unknowns, deduped and sorted, in the failure message.
    expect(unknown.map((s) => `${s.file}: ${s.name}`)).toEqual([]);
  });
});
