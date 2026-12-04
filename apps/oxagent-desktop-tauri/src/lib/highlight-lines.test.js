// Tests for the whole-file highlighter + span-preserving line splitter
// (src/lib/highlight-lines.js) and the shared highlightCode primitive
// (src/lib/markdown.js). The splitter is the load-bearing piece: it must keep
// a multi-line construct colored on every line it spans, which a naive
// per-line highlight would break.

import { describe, it, expect } from "vitest";
import { highlightedLines, splitHighlightedHtml } from "./highlight-lines.js";
import { highlightCode } from "./markdown.js";

describe("highlightCode", () => {
  it("wraps tokens in hljs spans for a known language", () => {
    const html = highlightCode("fn main() {}", "rust");
    expect(html).toContain("hljs-keyword");
    // The function name gets a title token.
    expect(html).toContain("main");
  });

  it("escapes HTML characters for plaintext", () => {
    const html = highlightCode("a < b > c", "text");
    expect(html).toContain("&lt;");
    expect(html).toContain("&gt;");
    expect(html).not.toContain("hljs-");
  });

  it("falls back to auto-detect for an unknown language", () => {
    // An unregistered language name still returns highlighted HTML (auto-detect)
    // rather than throwing.
    const html = highlightCode("x = 1", "totally-not-a-language");
    expect(typeof html).toBe("string");
    expect(html.length).toBeGreaterThan(0);
  });
});

describe("splitHighlightedHtml", () => {
  it("returns [] for empty input", () => {
    expect(splitHighlightedHtml("")).toEqual([]);
  });

  it("passes through single-line HTML with no spans", () => {
    expect(splitHighlightedHtml("just text")).toEqual(["just text"]);
  });

  it("splits on newlines, dropping a trailing empty line from a final newline", () => {
    const html = "line one\nline two\n";
    expect(splitHighlightedHtml(html)).toEqual(["line one", "line two"]);
  });

  it("preserves the final line when there is no trailing newline", () => {
    expect(splitHighlightedHtml("a\nb")).toEqual(["a", "b"]);
  });

  it("reopens spans on each line so a multi-line construct stays colored throughout", () => {
    // A JS template literal spans two lines; the hljs-string span opened on
    // line 1 must be reopened on line 2 so both halves render green.
    const html = '<span class="hljs-keyword">const</span> s = <span class="hljs-string">`hello\nworld`</span>;\n';
    const lines = splitHighlightedHtml(html);
    expect(lines).toHaveLength(2);
    // Line 1 opens the string span.
    expect(lines[0]).toContain('class="hljs-string"');
    expect(lines[0]).toContain("hello");
    // Line 2 reopens the string span (the naive split would lose it).
    expect(lines[1]).toContain('class="hljs-string"');
    expect(lines[1]).toContain("world");
    // Each emitted line is balanced — span opens and closes within the line.
    expect((lines[0].match(/<span/g) || []).length).toBe((lines[0].match(/<\/span/g) || []).length);
    expect((lines[1].match(/<span/g) || []).length).toBe((lines[1].match(/<\/span/g) || []).length);
  });

  it("handles nested spans across line breaks", () => {
    // Two nested spans where the inner one spans the newline.
    const html = '<span class="hljs-keyword"><span class="hljs-string">a\nb</span></span>';
    const lines = splitHighlightedHtml(html);
    expect(lines).toHaveLength(2);
    // Both lines carry both span classes.
    expect(lines[0]).toContain("hljs-keyword");
    expect(lines[0]).toContain("hljs-string");
    expect(lines[1]).toContain("hljs-keyword");
    expect(lines[1]).toContain("hljs-string");
  });
});

describe("highlightedLines (integration)", () => {
  it("returns one entry per source line, aligned to 1-based line numbers", () => {
    const lines = highlightedLines("fn a() {}\nfn b() {}\n", "rust");
    expect(lines).toHaveLength(2);
    expect(lines[0]).toContain("hljs-keyword");
    expect(lines[1]).toContain("hljs-keyword");
  });

  it("returns [] for empty content", () => {
    expect(highlightedLines("", "rust")).toEqual([]);
    expect(highlightedLines(null, "rust")).toEqual([]);
  });

  it("caches repeated calls (same input returns the same array identity)", () => {
    const a = highlightedLines("let x = 1;", "javascript");
    const b = highlightedLines("let x = 1;", "javascript");
    expect(a).toBe(b);
  });
});
