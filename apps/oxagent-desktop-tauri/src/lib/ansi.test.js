import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { renderAnsiToHtml } from "./ansi.js";

const ESC = "\x1b";

describe("renderAnsiToHtml — fast path", () => {
  it("returns null for plain text (caller keeps the esc fast path)", () => {
    expect(renderAnsiToHtml("plain output")).toBeNull();
    expect(renderAnsiToHtml("multi\nline\ntext")).toBeNull();
    expect(renderAnsiToHtml("<script>alert(1)</script>")).toBeNull();
  });
});

describe("renderAnsiToHtml — carriage-return overwrite", () => {
  it("renders the final state of a progress bar", () => {
    // "100%\r\x1b[KOK" — the classic single-line progress rewrite.
    expect(renderAnsiToHtml(`100%\r${ESC}[KOK`)).toBe("OK");
  });

  it("overwrites in place without erase", () => {
    // "12%\r34%" → the second write overwrites the first two columns.
    expect(renderAnsiToHtml("12%\r34%")).toBe("34%");
  });

  it("keeps per-line overwrite independent across newlines", () => {
    expect(renderAnsiToHtml("a\rb\nc\rd")).toBe("b\nd");
  });

  it("erases the whole line with ESC[2K", () => {
    expect(renderAnsiToHtml(`old${ESC}[2Knew`)).toBe("new");
  });
});

describe("renderAnsiToHtml — SGR colors", () => {
  it("wraps colored segments in spans", () => {
    const html = renderAnsiToHtml(`${ESC}[31mERR${ESC}[0m done`);
    expect(html).toContain('<span class="ansi-fg-red">ERR</span>');
    expect(html).toContain(" done");
  });

  it("stacks bold + color and closes on reset", () => {
    const html = renderAnsiToHtml(`${ESC}[1;32mok${ESC}[0m`);
    expect(html).toContain('<span class="ansi-bold ansi-fg-green">ok</span>');
  });

  it("applies color after a carriage-return overwrite", () => {
    // Progress with color: the SGR token survives normalization.
    const html = renderAnsiToHtml(`10%\r${ESC}[32m20%${ESC}[0m`);
    expect(html).toContain('<span class="ansi-fg-green">20%</span>');
    expect(html).not.toContain("10%");
  });

  it("replaces a same-family color instead of nesting", () => {
    const html = renderAnsiToHtml(`${ESC}[31mred${ESC}[32mgreen${ESC}[0m`);
    expect(html).toContain('<span class="ansi-fg-red">red</span>');
    expect(html).toContain('<span class="ansi-fg-green">green</span>');
    expect(html.match(/<span/g)).toHaveLength(2);
  });

  it("drops unknown SGR parameters without echoing them", () => {
    const html = renderAnsiToHtml(`${ESC}[38;5;196mx${ESC}[0m`);
    expect(html).toContain("x");
    expect(html).not.toContain("38");
    expect(html).not.toContain("5");
  });
});

describe("renderAnsiToHtml — stripping and safety", () => {
  it("strips non-SGR CSI sequences (cursor moves, modes)", () => {
    const html = renderAnsiToHtml(`${ESC}[2J${ESC}[1;1Hclean`);
    expect(html).toBe("clean");
  });

  it("strips OSC sequences (e.g. title escapes)", () => {
    const html = renderAnsiToHtml(`${ESC}]0;title\x07body`);
    expect(html).toBe("body");
  });

  it("drops a truncated trailing escape sequence", () => {
    expect(renderAnsiToHtml(`cut mid${ESC}[31`)).toBe("cut mid");
  });

  it("escapes HTML while transforming", () => {
    const html = renderAnsiToHtml(`${ESC}[31m<b>&"${ESC}[0m`);
    expect(html).toContain("&lt;b&gt;&amp;&quot;");
    expect(html).not.toContain("<b>");
  });
});

describe("renderAnsiToHtml — the SGR palette the stylesheet must cover", () => {
  it("every class the renderer can emit has a rule in styles.css", () => {
    // Feed every SGR parameter 0..110 in one pass and scrape what the
    // renderer emits — the emission set is discovered here, not duplicated,
    // so a code the map gains later is covered without touching this test.
    // The stylesheet side is the census's own standard: an emitted token
    // class that resolves to plain ink is a silent no-op.
    const input = Array.from({ length: 111 }, (_, code) => `${ESC}[${code}m·`).join("");
    const html = renderAnsiToHtml(input);
    const emitted = [...new Set(html.match(/class="([^"]+)"/g).flatMap((m) => m.slice(7, -1).split(" ")))];
    const css = readFileSync(join(import.meta.dirname, "../styles.css"), "utf8");
    const uncovered = emitted.filter(
      (cls) => !css.includes(`.tc-output.tc-ansi .${cls} `),
    );
    expect(uncovered, `emitted classes with no CSS rule: ${uncovered.join(", ")}`).toEqual([]);
  });
});
