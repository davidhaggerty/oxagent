// Unit tests for the incremental streaming markdown renderer
// (lib/markdown-blocks.js): frozen-prefix + tail-only re-parse, the desktop
// parity port of dsh's StreamingRenderer / ZCode's Streamdown. The core
// invariant: for block-clean documents the assembled HTML (frozen + tail)
// equals the whole-text parse, so freezing is invisible; the block-level
// tests pin the splitter's provable-boundary rules.

import { describe, it, expect } from "vitest";
import {
  renderStreamingMarkdown,
  findBlockStarts,
} from "../lib/markdown-blocks.js";
import { renderMarkdown } from "../lib/markdown.js";

function grow(texts, { assertWholeParse = true } = {}) {
  // Feed the texts as successive streaming snapshots, threading the state.
  let state = null;
  const results = [];
  for (const text of texts) {
    const { html, state: nextState } = renderStreamingMarkdown(text, state);
    results.push({ text, html, state: nextState });
    state = nextState;
  }
  if (assertWholeParse) {
    const last = results[results.length - 1];
    expect(last.html).toBe(renderMarkdown(last.text, { cache: false }));
  }
  return results;
}

describe("renderStreamingMarkdown basics", () => {
  it("answers empty for empty and whitespace-only text", () => {
    expect(renderStreamingMarkdown("", null)).toEqual({ html: "", state: null });
    expect(renderStreamingMarkdown("  \n  ", null)).toEqual({ html: "", state: null });
  });

  it("freezes nothing while the document has fewer than three blocks", () => {
    const [r1, r2] = grow(["First paragraph.", "First paragraph.\n\nSecond one."]);
    expect(r1.state).toBeNull();
    expect(r2.state).toBeNull();
  });

  it("starts freezing at the third block and carries state forward", () => {
    const results = grow([
      "One.",
      "One.\n\nTwo.",
      "One.\n\nTwo.\n\nThree.",
      "One.\n\nTwo.\n\nThree.\n\nFour.",
    ]);
    // Block starts: 0, "Two.", "Three.", "Four." — boundary sits two blocks
    // from the end.
    expect(results[2].state.offset).toBe(results[2].text.indexOf("Two."));
    expect(results[3].state.offset).toBe(results[3].text.indexOf("Three."));
    // The frozen prefix is byte-stable: appending never grows a carried
    // offset's frozen HTML, only extends it.
    expect(results[3].state.frozenHtml.startsWith(results[2].state.frozenHtml)).toBe(true);
  });

  it("never lets a replaced snapshot poison the frozen prefix", () => {
    const seed = renderStreamingMarkdown("Alpha.\n\nBeta.\n\nGamma.\n\nDelta.", null);
    expect(seed.state.offset).toBeGreaterThan(0);
    const replaced = "One-half.\n\nTwo-thirds.\n\nThree-quarters.\n\nFour-fifths.";
    const r = renderStreamingMarkdown(replaced, seed.state);
    expect(r.html).not.toContain("Alpha");
    expect(r.html).toContain("Two-thirds");
    expect(r.html).toBe(renderMarkdown(replaced, { cache: false }));
  });
});

describe("splitter block rules", () => {
  it("keeps an unterminated fence in the tail — no freeze inside code", () => {
    const base = "Intro paragraph.\n\n```js\nconst x = 1;\n";
    const grown = base + "const y = 2;\nconst z = 3;\n";
    const [b1, b2] = grow([base, grown]);
    // Two blocks total (paragraph + fence) — nothing safely freezable.
    expect(b1.state).toBeNull();
    expect(b2.state).toBeNull();
    // The fence content survives intact (highlighted — raw text is URL-encoded
    // in the copy button's data attribute).
    expect(b2.html).toContain("const%20z");
  });

  it("freezes past a fence only after it closes and two blocks follow", () => {
    const text = "Intro.\n\n```js\nconst x = 1;\n```\n\nAfter one.\n\nAfter two.";
    const starts = findBlockStarts(text);
    expect(starts.length).toBe(4); // intro, fence, after-one, after-two
    const r = renderStreamingMarkdown(text, null);
    expect(r.state.offset).toBe(text.indexOf("After one."));
    // decorateMarkdownHtml names the block by its resolved highlight.js
    // language, not the raw fence info string.
    expect(r.html).toContain('class="code-lang">javascript');
  });

  it("keeps a loose list one block across blank lines between items", () => {
    const text = "- alpha\n\n- beta\n\n- gamma";
    const starts = findBlockStarts(text);
    expect(starts).toEqual([0]); // one block — never freeze mid-list
    const r = renderStreamingMarkdown(text, null);
    expect(r.state).toBeNull();
    expect(r.html).toBe(renderMarkdown(text, { cache: false }));
  });

  it("keeps a fenced block's internal blank lines inside the fence", () => {
    const text = "Lead.\n\n```text\nline one\n\nline two\n\nline three\n```\n\nTail one.\n\nTail two.";
    const starts = findBlockStarts(text);
    expect(starts.length).toBe(4); // fence swallowed its blanks
    const r = renderStreamingMarkdown(text, null);
    expect(r.state.offset).toBe(text.indexOf("Tail one."));
  });

  it("binds a setext underline to its paragraph", () => {
    const text = "Title\n=====\n\nbody one\n\nbody two";
    const starts = findBlockStarts(text);
    expect(starts).toEqual([0, text.indexOf("body one"), text.indexOf("body two")]);
    const r = renderStreamingMarkdown(text, null);
    expect(r.state.offset).toBe(text.indexOf("body one"));
    expect(r.html).toContain("<h1>");
  });

  it("groups a markdown table as one block", () => {
    const text = "Intro.\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\nAfter.\n\nMore.";
    const r = renderStreamingMarkdown(text, null);
    // Boundary sits two blocks from the end: [table, After.] stay unfrozen,
    // [Intro.] freezes.
    expect(r.state.offset).toBe(text.indexOf("After."));
    expect(r.html).toContain("<table");
    // The whole-table-as-one-block rule keeps the assembled HTML exact.
    expect(r.html).toBe(renderMarkdown(text, { cache: false }));
  });

  it("keeps a blockquote and its lazy continuation together", () => {
    const text = "Before.\n\n> quoted line\nlazy continuation\n\nAfter.\n\nTail.";
    const starts = findBlockStarts(text);
    expect(starts).toEqual([0, text.indexOf("> quoted"), text.indexOf("After."), text.indexOf("Tail.")]);
    // The quote + lazy line render as one blockquote, not prose + quote.
    const r = renderStreamingMarkdown(text, null);
    expect(r.html).toBe(renderMarkdown(text, { cache: false }));
  });
});

describe("runaway tail guard", () => {
  it("promotes a giant unterminated fence's head so per-cycle work stays bounded", () => {
    const giant = "Start.\n\n```text\n" + "x".repeat(40_000) + "\n\nmore fence line\n";
    const r = renderStreamingMarkdown(giant, null);
    // The boundary rules freeze nothing (fence + lead = 2 blocks), but the
    // tail cap promotes the head at a paragraph boundary.
    expect(r.state).not.toBeNull();
    expect(r.state.offset).toBeGreaterThan(0);
    expect(r.state.offset).toBeLessThan(giant.length);
    expect(r.html).toContain("Start.");
  });

  it("keeps the carried state to ONE prefix copy on a long document", () => {
    // The memory contract: the row retains parsedText (whole html) plus the
    // state's frozenHtml — the only retained duplicate is the frozen prefix,
    // and the growing tail is never duplicated into it. Seal drops the state
    // entirely (reducer contract, streaming-parse-throttle.test.js).
    const paragraphs = [];
    for (let i = 0; i < 60; i += 1) paragraphs.push(`Paragraph ${i} with some body text.`);
    let state = null;
    let html = "";
    for (let i = 0; i < paragraphs.length; i += 1) {
      const r = renderStreamingMarkdown(paragraphs.slice(0, i + 1).join("\n\n"), state);
      state = r.state;
      html = r.html;
    }
    expect(state).not.toBeNull();
    expect(html.startsWith(state.frozenHtml)).toBe(true);
    expect(state.frozenHtml.length).toBeLessThanOrEqual(html.length);
    // Exactness survives the whole growth.
    expect(html).toBe(renderMarkdown(paragraphs.join("\n\n"), { cache: false }));
    // Idempotent per text: a repeat cycle neither changes the html nor grows
    // the retained prefix.
    const again = renderStreamingMarkdown(paragraphs.join("\n\n"), state);
    expect(again.html).toBe(html);
    expect(again.state.frozenHtml).toBe(state.frozenHtml);
  });
});
