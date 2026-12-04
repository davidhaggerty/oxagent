// Tiered-fallback contract for the file viewer's whole-file highlighter.
//
// The desktop shell's engine (JavaScriptCore in WKWebView) throws on some
// whole-file subjects that Node highlights fine, and `highlightCode`'s catch
// turns any throw into escaped plaintext — the viewer reads as "no
// highlighting" with no signal. These tests pin the tiering: a whole-file
// failure retries in char-bounded chunks, a chunk failure retries per line,
// the last tier escapes, and an over-cap file with an unchunkable line is
// refused up front as `plain-by-policy` — none can throw into the render
// path, and each tier drop warns once per language.
//
// The shared highlighter is mocked because no available test engine (Node/V8,
// happy-dom) reproduces the JavaScriptCore failure; the mock stands in for
// the throwing engine. Happy-path whole-file highlighting stays covered for
// real in highlight-lines.test.js.

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";

const state = vi.hoisted(() => ({ impl: null, calls: [] }));

vi.mock("./markdown.js", () => ({
  highlightCodeStrict: (code, lang, opts) => {
    const source = String(code ?? "");
    state.calls.push({ chars: source.length, lines: source.split("\n").length, lang });
    if (!state.impl) throw new Error("tier test must set state.impl");
    return state.impl(source, lang, opts);
  },
}));

import { highlightedLines, highlightedLinesWithReport, CHUNK_MAX_CHARS } from "./highlight-lines.js";

const strictError = new Error("Maximum call stack size exceeded");
const span = (line) => `<span class="hljs-keyword">${line}</span>`;

// Distinct languages per test keep the module-level warn-dedupe Set from
// leaking one test's warning into another's assertion.
let warnSpy;
beforeEach(() => {
  state.impl = null;
  state.calls = [];
  warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
});
afterEach(() => {
  warnSpy.mockRestore();
});

describe("highlightedLines tiered fallback", () => {
  it("whole-file success takes the fast path and colors every line", () => {
    state.impl = (source) => source.split("\n").map(span).join("\n");
    const source = Array.from({ length: 600 }, (_, i) => `let x${i} = ${i};`).join("\n");
    const lines = highlightedLines(source, "tier-fast");
    expect(lines).toHaveLength(600);
    expect(lines[0]).toContain("hljs-keyword");
    expect(lines[599]).toContain("hljs-keyword");
    // Exactly one highlight call — the whole file.
    expect(state.calls).toHaveLength(1);
    expect(state.calls[0].lines).toBe(600);
    expect(warnSpy).not.toHaveBeenCalled();
  });

  it("a whole-file throw retries in size-bounded chunks and still colors every line", () => {
    // The engine mock throws on any subject bigger than one chunk — the real
    // JavaScriptCore failure is size-driven, so the mock keys on CHARS, not
    // lines (a line-count mock is what let the minified shape slip through
    // the old 256-line bound).
    state.impl = (source) => {
      if (source.length > CHUNK_MAX_CHARS) throw strictError;
      return source.split("\n").map(span).join("\n");
    };
    // 600 lines × 200 chars ≈ 117 KB — under the whole-file cap, over one
    // chunk, so the whole attempt throws and the chunk tier must split it.
    const source = Array.from({ length: 600 }, (_, i) => `let x${i} = "${"p".repeat(180)}";`).join("\n");
    const lines = highlightedLines(source, "tier-chunked");
    expect(lines).toHaveLength(600);
    expect(lines.every((line) => line.includes("hljs-keyword"))).toBe(true);
    // First call was the failed whole-file attempt; the rest are chunks, each
    // within the char bound and together covering every source line. (Chunk
    // COUNT is line-packing-dependent — ≥2 here — so it's bounded, not pinned.)
    expect(state.calls.length).toBeGreaterThanOrEqual(3);
    expect(state.calls[0].chars).toBe(source.length);
    expect(state.calls.slice(1).every((call) => call.chars <= CHUNK_MAX_CHARS)).toBe(true);
    expect(state.calls.slice(1).reduce((sum, call) => sum + call.lines, 0)).toBe(600);
    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(warnSpy.mock.calls[0][0]).toContain("chunked fallback");
  });

  it("an over-cap file with an unchunkable line renders plain-by-policy without a highlight call", () => {
    // A minified bundle is one or two giant lines: chunking can't split a
    // line (that would fabricate a line break and shift the gutter), so the
    // only safe outcome is escaped plaintext — and the probe has to say it
    // was policy, not an engine failure.
    state.impl = (source) => source.split("\n").map(span).join("\n");
    const source = `const bundled=${"x".repeat(200 * 1024)};`;
    const lines = highlightedLines(source, "tier-policy");
    expect(lines).toHaveLength(1);
    expect(lines[0]).not.toContain("hljs-");
    // Refused up front: the engine never saw the file at all.
    expect(state.calls).toHaveLength(0);
    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(warnSpy.mock.calls[0][0]).toContain("plain-by-policy fallback");
  });

  it("a chunk throw retries that chunk per line; other chunks stay whole", () => {
    state.impl = (source) => {
      const lineCount = source.split("\n").length;
      if (lineCount > 256) throw strictError;
      if (lineCount > 1) throw strictError;
      return span(source);
    };
    const source = Array.from({ length: 300 }, (_, i) => `let x${i} = ${i};`).join("\n");
    const lines = highlightedLines(source, "tier-per-line");
    expect(lines).toHaveLength(300);
    expect(lines.every((line) => line.includes("hljs-keyword"))).toBe(true);
    expect(warnSpy.mock.calls.some((call) => String(call[0]).includes("per-line fallback"))).toBe(true);
  });

  it("total engine failure degrades to escaped plaintext without throwing", () => {
    state.impl = () => {
      throw strictError;
    };
    const source = 'let a = "<b>";\nlet b = 2;';
    const lines = highlightedLines(source, "tier-escaped");
    expect(lines).toHaveLength(2);
    expect(lines[0]).not.toContain("hljs-");
    expect(lines[0]).toContain("&lt;b&gt;");
    expect(warnSpy).toHaveBeenCalled();
  });

  it("warns once per language even across repeated failures", () => {
    state.impl = () => {
      throw strictError;
    };
    highlightedLines("alpha one", "tier-dedupe");
    highlightedLines("beta two", "tier-dedupe");
    highlightedLines("gamma three", "tier-dedupe");
    const tierWarns = warnSpy.mock.calls.filter((call) => String(call[0]).includes("chunked fallback"));
    expect(tierWarns).toHaveLength(1);
  });

  it("skips the whole-file attempt past the size cap and goes straight to chunks", () => {
    state.impl = (source) => {
      if (source.length > CHUNK_MAX_CHARS) throw strictError;
      return source.split("\n").map(span).join("\n");
    };
    // 200 lines × ~700 chars ≈ 140 KB — over the 128 KiB whole-file cap, so
    // no whole-file call happens at all; the first engine call is already a
    // chunk within the char bound.
    const source = Array.from({ length: 200 }, (_, i) => `let x${i} = "${"p".repeat(680)}";`).join("\n");
    const lines = highlightedLines(source, "tier-cap");
    expect(lines).toHaveLength(200);
    expect(lines.every((line) => line.includes("hljs-keyword"))).toBe(true);
    expect(state.calls.length).toBeGreaterThan(1);
    expect(state.calls.every((call) => call.chars <= CHUNK_MAX_CHARS)).toBe(true);
    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(warnSpy.mock.calls[0][0]).toContain("exceeds the whole-file cap");
  });

  // ---- the diagnostic report the viewer's probe carries ----

  it("reports the whole-file tier and counts the spans it produced", () => {
    state.impl = (source) => source.split("\n").map(span).join("\n");
    const report = highlightedLinesWithReport("let a = 1;\nlet b = 2;", "report-whole");
    expect(report.tier).toBe("whole");
    expect(report.lines).toHaveLength(2);
    expect(report.spans).toBe(2);
  });

  it("reports per-line when a chunk had to fall through", () => {
    // The report has to name the WORST tier any chunk needed: one chunk that
    // degraded is what the operator sees as an uncolored region.
    state.impl = (source) => {
      const lineCount = source.split("\n").length;
      if (lineCount > 256) throw strictError;
      if (lineCount > 1) throw strictError;
      return span(source);
    };
    const source = Array.from({ length: 300 }, (_, i) => `let x${i} = ${i};`).join("\n");
    const report = highlightedLinesWithReport(source, "report-per-line");
    expect(report.tier).toBe("per-line");
    expect(report.spans).toBe(300);
  });

  it("reports plain-by-policy at zero spans when the file is refused up front", () => {
    state.impl = (source) => source.split("\n").map(span).join("\n");
    const report = highlightedLinesWithReport(`const bundled=${"x".repeat(200 * 1024)};`, "report-policy");
    expect(report.tier).toBe("plain-by-policy");
    expect(report.spans).toBe(0);
    expect(report.lines).toHaveLength(1);
  });

  it("reports escaped at zero spans when the engine never tokenized", () => {
    state.impl = () => {
      throw strictError;
    };
    const report = highlightedLinesWithReport("<b>no tokens</b>\nnor here", "report-escaped");
    expect(report.tier).toBe("escaped");
    expect(report.spans).toBe(0);
  });

  it("keeps the bare-lines signature for existing callers", () => {
    state.impl = (source) => source.split("\n").map(span).join("\n");
    expect(highlightedLines("let a = 1;", "report-compat")).toEqual(
      highlightedLinesWithReport("let a = 1;", "report-compat").lines,
    );
  });
});
