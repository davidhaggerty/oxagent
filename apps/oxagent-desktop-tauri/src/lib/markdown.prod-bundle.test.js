// Production-bundle contract for the highlight registry.
//
// The renderer registers each highlight.js grammar with
// `hljs.registerLanguage(name, module)`. The registry key must be the
// canonical string ("swift", "javascript", …) that resolveLanguage() and
// DIFF_LANG_BY_EXT emit. It must NEVER be derived from the grammar module
// function's own `.name`: minification mangles function names, so a
// `.name`-keyed registry ships every language under garbage keys and every
// highlight call degrades to escaped plain text — invisible to every
// unminified lane (happy-dom, the dev harness, drills), which is exactly how
// it reached production.
//
// This test bundles markdown.js the way the release build does (esbuild,
// minified) and asserts highlighting still works in that artifact.
import { describe, it, expect } from "vitest";
import { build } from "esbuild";
import { mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const OUT_DIR = join(process.cwd(), "node_modules/.vitest-prod-bundle");

describe("markdown highlight registry survives minification", () => {
  it("minified bundle still colors swift, javascript, and aliased code", async () => {
    rmSync(OUT_DIR, { recursive: true, force: true });
    mkdirSync(OUT_DIR, { recursive: true });
    const outfile = join(OUT_DIR, "markdown.min.mjs");
    try {
      await build({
        entryPoints: [join(process.cwd(), "src/lib/markdown.js")],
        bundle: true,
        minify: true,
        format: "esm",
        platform: "browser",
        outfile,
        logLevel: "silent",
      });
      const bundled = await import(pathToFileURL(outfile).href);
      expect(bundled.highlightCode("let x = 42 // hi", "swift"))
        .toContain('class="hljs-keyword"');
      expect(bundled.highlightCode("const answer = 42; // hi", "javascript"))
        .toContain('class="hljs-keyword"');
      // The alias path resolves through the same registry.
      expect(bundled.highlightCode("fn main() {}", "rs"))
        .toContain('class="hljs-keyword"');
    } finally {
      rmSync(OUT_DIR, { recursive: true, force: true });
    }
  });
});
