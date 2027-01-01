// Third-party notices compliance pin. The About modal's
// disclosure is the load-bearing MIT-compliance surface: MIT requires the
// copyright + permission notice to ride every redistributed portion. This
// pin holds three facts together:
//   1. every vendored third-party file in src/lib (the VENDORED allowlist)
// Is named in third-party-notices.txt — found lib/qrcode.js
//      (qrcode-generator, the pairing QR) shipping unattributed
//      while chart.umd.js and morphdom.js were covered;
//   2. every non-relative import in production source (what Vite bundles
//      into the shipped JS) is named there too — @tauri-apps/*, @xterm/*;
//   3. the src copy and the src-tauri/resources copy of the notices file
//      stay byte-identical (the resources copy is what ships beside the
//      binary).
// The house-authored lib files (ansi, chart wrapper, diff, highlight-lines,
// icons, mark, markdown + their House tests) are deliberately not in the
// vendored allowlist — they are OxAgent code and need no notice.

import { describe, it, expect } from "vitest";
import { existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";

const srcRoot = join(import.meta.dirname, "..");

// Vendored third-party files under src/lib → the name third-party-notices.txt
// uses for the product (lowercase substring match).
const VENDORED_LIB = {
  "chart.umd.js": "chart.js",
  "morphdom.js": "morphdom",
  "qrcode.js": "qrcode-generator",
};

function notices() {
  return readFileSync(join(srcRoot, "third-party-notices.txt"), "utf8").toLowerCase();
}

// Section titles sit between the ─── divider lines ("Chart.js v4.4.3 — …").
// Coverage is judged on title TOKENS, not substring: the marked section's
// body says "MarkedJS", which lowercased contains "marked" and would rescue
// the package on a bare includes() even if its section vanished.
function sectionTitles() {
  const lines = readFileSync(join(srcRoot, "third-party-notices.txt"), "utf8")
    .split("\n")
    .map((l) => l.trim());
  const titles = [];
  for (let i = 1; i < lines.length - 1; i++) {
    if (/^─+$/.test(lines[i - 1]) && lines[i] && /^─+$/.test(lines[i + 1])) titles.push(lines[i].toLowerCase());
  }
  return titles;
}

function coveredByTitle(name) {
  const tokens = sectionTitles().map((t) => t.split(/[^a-z0-9.@+-/]+/));
  return tokens.some((toks) => toks.includes(name));
}

describe("third-party notices coverage", () => {
  it("names every vendored lib file", () => {
    const text = notices();
    const missing = Object.entries(VENDORED_LIB)
      .filter(([, name]) => !coveredByTitle(name))
      .map(([, name]) => name);
    expect(missing, `vendored libraries missing from third-party-notices.txt: ${missing.join(", ")}`).toEqual([]);
  });

  it("includes notices for embedded third-party code, not only its parent library", () => {
    const text = notices();
    for (const [name, holder] of [["@kurkle/color", "jukka kurkela"], ["three.js", "three.js authors"], ["earcut", "mapbox"]]) {
      expect(coveredByTitle(name), `missing notice for ${name}`).toBe(true);
      expect(text).toContain(holder);
    }
  });

  it("names every npm package bundled into production source", () => {
    const text = notices();
    const files = [];
    const walk = (dir) => {
      if (basename(dir) === "test") return; // harness excluded
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js") && !entry.endsWith(".bench.js")) {
          // House lib files DO import npm packages (lib/markdown.js → marked,
          // highlight.js) and ship in the bundle — only the vendored allowlist
          // Is excluded, not the whole lib directory.
          if (basename(dir) === "lib" && VENDORED_LIB[entry]) continue;
          files.push(full);
        }
      }
    };
    walk(srcRoot);
    const packages = new Set();
    for (const path of files) {
      const src = readFileSync(path, "utf8").replace(/(?<!:)\/\/[^\n]*/g, "");
      // The (?<![-\w/]) guard keeps "skill-import" string keys and URL
      // segments ("/skills/import") from reading as the import keyword
      // .
      for (const m of src.matchAll(/(?<![-\w/])(?:from|import)\s*["']([^"']+)["']/g)) {
        const spec = m[1];
        if (spec.startsWith(".") || spec.startsWith("/")) continue; // relative = in-repo
        const pkg = spec.startsWith("@") ? spec.split("/").slice(0, 2).join("/") : spec.split("/")[0];
        packages.add(pkg);
      }
    }
    expect(packages.size).toBeGreaterThan(3); // census sanity: the bundle stayed non-trivial
    const missing = [...packages].filter((pkg) => !coveredByTitle(pkg));
    expect(missing, `bundled packages missing from third-party-notices.txt: ${missing.join(", ")}`).toEqual([]);
  });

  it("keeps the src and resources copies of the notices file identical", () => {
    const src = readFileSync(join(srcRoot, "third-party-notices.txt"), "utf8");
    const resourcesPath = join(srcRoot, "..", "src-tauri", "resources", "third-party-notices.txt");
    // The resources copy is a gitignored BUILD artifact (prepare-gateway.sh
    // copies the tracked src file over it on every build). A pristine
    // checkout has no stale copy to guard against, so seed it from the
    // source of truth — the same cp the build performs. Where a copy DOES
    // exist (any built checkout), the identity assert below still bites:
    // a stale artifact drifts and fails here, which is the incident guard.
    if (!existsSync(resourcesPath)) {
      mkdirSync(join(srcRoot, "..", "src-tauri", "resources"), { recursive: true });
      writeFileSync(resourcesPath, src);
    }
    const resources = readFileSync(resourcesPath, "utf8");
    expect(src).toBe(resources);
  });
});
