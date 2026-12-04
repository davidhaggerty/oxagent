// Brand-mark contract (lib/mark.js): the app renders the authored pixel-art
// SVGs everywhere the ox appears — never the tiled app-icon PNGs (a 64px
// raster of the brown ox on a white rounded tile: blurry, opaque, and
// brown-only). These tests pin the two colorways, their transparency, and the
// no-PNG regression guard.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { execSync } from "node:child_process";
import { brandMark } from "../lib/mark.js";
import { themeMark } from "../render/_internal.js";
import { state, applyTheme } from "../state.js";

const SRC = join(__dirname, "..");

describe("brand mark (lib/mark.js)", () => {
  it("both colorways render an inline SVG of crisp rects", () => {
    for (const variant of ["brown", "dark"]) {
      const svg = brandMark(variant);
      expect(svg).toMatch(/^<svg [^>]*viewBox="0 0 \d+ \d+"[^>]*>/);
      expect(svg).toContain("<rect");
      expect(svg).toContain('fill="#');
    }
  });

  it("the colorways share one face with distinct, non-neon body colors", () => {
    const brown = brandMark("brown");
    const dark = brandMark("dark");
    expect(brown).not.toBe(dark);
    expect(brown).toContain("#c86e37"); // sunset-copper body
    expect(dark).toContain("#343148"); // midnight-violet body
    expect(brown).toContain("#ffe2a3"); // matching eye highlights
    expect(dark).toContain("#ffe2a3");
    expect(brown).not.toMatch(/#05baee|#ff69b4/i);
    expect(dark).not.toMatch(/#05baee|#ff69b4/i);
  });

  it("marks are truly transparent — no rect covers the whole canvas", () => {
    for (const variant of ["brown", "dark"]) {
      const svg = brandMark(variant);
      const [, w, h] = svg.match(/viewBox="0 0 (\d+) (\d+)"/).map(Number);
      for (const m of svg.matchAll(/<rect x="(\d+)" y="(\d+)" width="(\d+)" height="(\d+)"/g)) {
        const [, x, y, rw, rh] = m.map(Number);
        const coversCanvas = x === 0 && y === 0 && rw === w && rh === h;
        expect(coversCanvas).toBe(false);
      }
    }
  });

  it("themeMark picks the colorway that reads on the active theme", () => {
    // The dark colorway's near-black body vanishes on the dark background,
    // so the dark theme carries brown and the light theme carries the ink art.
    const saved = state.theme;
    try {
      applyTheme("dark");
      expect(themeMark()).toContain("#c86e37");
      applyTheme("light");
      expect(themeMark()).toContain("#343148");
    } finally {
      applyTheme(saved);
    }
  });

  it("no render-tree file imports the app-icon PNGs (the tile regression)", () => {
    const repo = join(__dirname, "..", "..", "..", "..");
    const files = execSync("git ls-files 'apps/oxagent-desktop-tauri/src/**/*.js'", {
      cwd: repo,
      encoding: "utf8",
    }).trim().split("\n").filter(Boolean);
    const offenders = files
      .filter((rel) => !rel.endsWith(".test.js"))
      .filter((rel) => /src-tauri\/icons\/.*\.png/.test(readFileSync(join(repo, rel), "utf8")));
    expect(offenders).toEqual([]);
  });
});
