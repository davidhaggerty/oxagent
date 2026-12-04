// Markdown renderer contract (UI/UX audit): model-emitted and
// doc-emitted links must never navigate the app's own webview — the webview
// IS the app shell. Absolute http(s) links carry the external contract
// (target="_blank" rel="noopener noreferrer", the about.js precedent);
// dangerous schemes stay neutralized to href="#" with NO external target,
// and non-web schemes (mailto:, relative fragments) keep their native shape.

import { describe, it, expect } from "vitest";
import { renderMarkdown, highlightCode, highlightCodeStrict, resolveLanguageForHighlight, getCacheSize } from "./markdown.js";

describe("markdown external links", () => {
  it("absolute http(s) links open externally with the noopener contract", () => {
    const html = renderMarkdown("[docs](https://example.com/guide)");
    expect(html).toMatch(/<a href="https:\/\/example\.com\/guide" target="_blank" rel="noopener noreferrer">/);
  });

  it("dangerous schemes stay neutralized and gain no external target", () => {
    const html = renderMarkdown("[x](javascript:alert(1))");
    expect(html).toContain('href="#"');
    expect(html).not.toContain("target=");
  });

  it("mailto links render without an external target", () => {
    const html = renderMarkdown("[mail](mailto:a@b.c)");
    expect(html).toMatch(/href="mailto:a@b\.c"/);
    expect(html).not.toContain("target=");
  });

  it("pre-existing target attributes are not doubled", () => {
    // Hand-shaped HTML carrying its own target must reach the guard that
    // leaves it alone — the markdown link form gets exactly one target from
    // the renderer, which is the separate assert above this one's sibling.
    const html = renderMarkdown('<a href="https://example.com" target="_blank">x</a>', { cache: false });
    const opens = html.match(/target="_blank"/g) || [];
    expect(opens.length).toBe(1);
    expect(html).toContain('href="https://example.com"');
  });
});

// An unpaired raw-text tag that survives sanitization flips the HTML parser
// into raw-text mode once inserted: every sibling after it — the rest of the
// transcript, the composer form — silently renders as tag text. Seen live when
// a model's reasoning mentioned CSS with a bare `<style>` (no closing tag):
// the composer vanished from the DOM on every reload until the message aged
// out of the window.
describe("markdown unpaired raw-text tags (composer-swallow guard)", () => {
  it.each(["style", "script", "textarea", "title", "iframe", "xmp", "plaintext"])(
    "an unpaired <%s> open tag renders as escaped text, not an element",
    (tag) => {
      const html = renderMarkdown(`before <${tag}> after`);
      expect(html).not.toContain(`<${tag}`);
      expect(html).toContain("&lt;");
      expect(html).toContain("after");
    },
  );

  it("an unpaired </style> close tag renders as escaped text", () => {
    const html = renderMarkdown("a </style> b");
    expect(html).not.toContain("</style>");
    expect(html).toContain("b");
  });

  it("well-formed style/script pairs are still stripped entirely", () => {
    const html = renderMarkdown("keep <style>.x{}</style> me <script>bad()</script> visible");
    expect(html).not.toContain("<style");
    expect(html).not.toContain("<script");
    expect(html).toContain("keep");
    expect(html).toContain("visible");
  });
});

// Performance plan W4.3: the code-block path loads highlight.js as core + a
// curated language set (not the full ~190 bundle with highlightAuto), decodes
// entities without a per-block <textarea>, and the render cache accepts a
// stable caller key (message id) that invalidates on content change.
describe("code-block highlighting + entity decode + keyed cache (perf W4.3)", () => {
  it("colors fences in a registered language", () => {
    const html = renderMarkdown("```rust\nfn main() {}\n```");
    expect(html).toContain("code-lang\">rust");
    expect(html).toMatch(/<span class="hljs-/);
  });

  it("renders an unregistered language as plain text, never auto-detect", () => {
    const html = renderMarkdown("```brainfuck\n+[.,]\n```");
    expect(html).toContain("code-lang\">brainfuck");
    expect(html).not.toMatch(/<span class="hljs-/);
    // Content preserved verbatim (escaped), copyable from the button.
    expect(html).toContain("+[.,]");
  });

  it("decodes marked's entity escapes so code content round-trips", () => {
    const html = renderMarkdown("```text\na < b && c > \"d\"\n```");
    // The copy button's data-code carries the raw code URI-encoded.
    const dataCode = html.match(/data-code="([^"]*)"/)?.[1];
    expect(dataCode).toBeDefined();
    expect(decodeURIComponent(dataCode).trimEnd()).toBe('a < b && c > "d"');
  });

  it("double-escaped entities decode to the literal text, like the textarea did", () => {
    // Raw code containing the five literal characters `&lt;`: marked escapes
    // the ampersand (`&amp;lt;` in the stream) and the decoder — taking
    // `&amp;` LAST — yields `&lt;` back, not chasing the second escape level.
    const html = renderMarkdown("```text\n&lt;\n```");
    const dataCode = html.match(/data-code="([^"]*)"/)?.[1];
    expect(decodeURIComponent(dataCode).trimEnd()).toBe("&lt;");
  });

  it("a keyed entry invalidates when the message content changes", () => {
    const first = renderMarkdown("v1 content", { key: "msg:1" });
    expect(renderMarkdown("v1 content", { key: "msg:1" })).toBe(first);
    const second = renderMarkdown("v2 content", { key: "msg:1" });
    expect(second).not.toBe(first);
    // The same key now serves the new content.
    expect(renderMarkdown("v2 content", { key: "msg:1" })).toBe(second);
    expect(getCacheSize()).toBeGreaterThan(0);
  });

  it("distinct keys with identical content do not shadow each other", () => {
    const a = renderMarkdown("same body", { key: "msg:1" });
    const b = renderMarkdown("same body", { key: "msg:2" });
    expect(a).toBe(b);
  });
});

// The syntax-legibility loop c18: a model answering "how do I write fences"
// emits a 4-backtick outer fence whose body carries ``` inner fences.
// CommonMark: the inner markers are CONTENT of the outer block — one
// surface, inner fences as text. This must hold closed AND mid-stream (the
// unclosed outer fence runs to end-of-doc, so a streaming re-parse never
// splits an inner fence into its own block — the transcript-ui probes saw
// exactly that shape from models documenting fence syntax).
describe("nested fences are content of the outer block (loop c18)", () => {
  it("a 4-backtick outer fence renders ONE block with the inner fences as text", () => {
    const html = renderMarkdown("````markdown\n# guide\n\n```js\nconst x = 1;\n```\n\n```python\ny = 2\n```\n````\n");
    expect((html.match(/class="code-block"/g) || []).length).toBe(1);
    expect(html).toContain("code-lang\">markdown");
    expect((html.match(/```/g) || []).length).toBe(4);
    expect(html).toMatch(/<span class="hljs-/);
  });

  it("an unclosed outer fence mid-stream keeps the inner fence as content", () => {
    const html = renderMarkdown("````markdown\n# guide\n\n```js\nconst x = 1;\n```\n");
    expect((html.match(/class="code-block"/g) || []).length).toBe(1);
    expect((html.match(/```/g) || []).length).toBe(2);
  });
});

// The streaming path re-parses the growing bubble every throttle window, so
// its per-parse cost must stay bounded: the URL sanitizer must stay
// backreference-free (a `(['"]).*\1` match forces JavaScriptCore's non-JIT
// Yarr interpreter with quadratic backtracking — the 2026-09-14 freeze), and
// an over-cap fence must highlight only its memoized prefix instead of
// re-running hljs over the whole fence per parse.
describe("live-path parse budget (streaming freeze fix)", () => {
  it("neutralizes dangerous URLs in both quote styles (backreference-free sanitizer)", () => {
    // The neutralized replacement is always `href="#"` — the attribute name
    // does not survive (documented sanitizer contract: the original value is
    // dropped entirely, and the element stays visible/inert).
    const img = renderMarkdown(`<img src="javascript:alert(1)">`, { cache: false });
    expect(img).toContain('href="#"');
    const imgSingle = renderMarkdown(`<img src='javascript:alert(1)'>`, { cache: false });
    expect(imgSingle).toContain('href="#"');
    // Safe URLs survive in both quote styles.
    expect(renderMarkdown(`<a href="https://ok.example">x</a>`, { cache: false })).toContain('href="https://ok.example"');
    expect(renderMarkdown(`<a href='https://ok.example'>x</a>`, { cache: false })).toContain("href='https://ok.example'");
  });

  it("an over-cap fence highlights its prefix once — identically on both paths", () => {
    const bigCode = ["#!/usr/bin/env bash", ...Array.from({ length: 1200 }, (_, i) => `echo "step ${i} status=$(printf 'ok%06d' ${i})"`)].join("\n");
    expect(bigCode.length).toBeGreaterThan(20_000);
    const fence = `\`\`\`bash\n${bigCode}\n\`\`\``;
    const live = renderMarkdown(fence, { cache: false });
    const persisted = renderMarkdown(fence, { cache: false, key: "msg:big-fence" });
    // Handoff stability: live and persisted emit byte-identical HTML.
    expect(persisted).toBe(live);
    // Tier 2: the prefix is highlighted, exactly one boundary marker, and the
    // tail past it is escaped text — content preserved, copy payload whole.
    expect(live).toContain("hljs-");
    expect(live.match(/code-cap-mark/g)).toHaveLength(1);
    const tail = live.slice(live.indexOf("code-cap-mark"));
    expect(tail).not.toContain('<span class="hljs-');
    expect(tail).toContain("&quot;step");
    const dataCode = decodeURIComponent(live.match(/data-code="([^"]*)"/)[1]);
    // marked keeps the newline before the closing fence in the code content.
    expect(dataCode).toBe(`${bigCode}\n`);
    // The prefix render is byte-stable as the fence keeps growing (the memo
    // contract: one hljs pass per (lang, prefix), never per paint). Compare
    // only the code region — the copy button's payload carries the full source.
    const grown = renderMarkdown(`${fence.slice(0, -3)}\necho done\n\`\`\``, { cache: false });
    const codeRegion = (html) => html.slice(html.indexOf("<pre><code"), html.indexOf("code-cap-mark"));
    expect(codeRegion(grown)).toBe(codeRegion(live));
  });

  it("a fence under the cap still highlights whole, on both paths", () => {
    const html = renderMarkdown("```bash\necho hi\n```", { cache: false });
    expect(html).toContain("hljs-");
    expect(html).not.toContain("code-cap-mark");
    expect(renderMarkdown("```bash\necho hi\n```", { key: "msg:small" })).toBe(html);
  });
});

describe("raw tool-call arg-dump collapse (P3 transcript hygiene)", () => {
  const dump = JSON.stringify(
    { args: ["git", "commit", "-m", "ship the streaming fix", "--no-verify"] },
    null,
    2,
  );

  it("collapses an envelope-shaped JSON fence behind a summary line", () => {
    const html = renderMarkdown("```json\n" + dump + "\n```", { cache: false });
    expect(html).toContain('<details class="arg-dump"');
    expect(html).toContain(`Raw tool-call arguments · ${dump.split("\n").length} lines`);
    expect(html).toContain("data-details-key=\"arg-dump:");
  });

  it("keeps the copy button and full content inside the collapsed block", () => {
    const html = renderMarkdown("```json\n" + dump + "\n```", { cache: false });
    expect(html).toContain("code-copy-btn");
    expect(html).toContain("ship the streaming fix");
  });

  it("leaves prose, logs, and non-envelope JSON alone", () => {
    const prose = renderMarkdown("```js\nconst plan = { args: 1, input: 2, name: 3 };\n```", { cache: false });
    expect(prose).not.toContain('<details class="arg-dump"');
    const payload = renderMarkdown(
      "```json\n" + JSON.stringify({ status: "ok", detail: "everything is fine" }, null, 2) + "\n```",
      { cache: false },
    );
    expect(payload).not.toContain('<details class="arg-dump"');
    // An object with envelope keys but no arguments slot stays visible too.
    const noSlot = renderMarkdown("```json\n" + JSON.stringify({ name: "process_exec", command: "ls" }, null, 2) + "\n```", { cache: false });
    expect(noSlot).not.toContain('<details class="arg-dump"');
  });

  it("leaves a small one-line envelope as a normal code block", () => {
    const html = renderMarkdown('```json\n{"args": ["commit"]}\n```', { cache: false });
    expect(html).not.toContain('<details class="arg-dump"');
  });

  it("collapses a giant envelope block without JSON-parsing it", () => {
    const big = '{\n  "args": [' + '"turn", '.repeat(20_000) + '"last"]\n}';
    expect(big.length).toBeGreaterThan(64_000);
    const html = renderMarkdown("```json\n" + big + "\n```", { cache: false });
    expect(html).toContain('<details class="arg-dump"');
  });

  it("leaves a giant non-envelope JSON block alone", () => {
    const big = '{\n  "log": [\n' + '"entry line of settled history",\n'.repeat(3_000) + '"end"\n  ]\n}';
    const html = renderMarkdown("```json\n" + big + "\n```", { cache: false });
    expect(html).not.toContain('<details class="arg-dump"');
  });
});

describe("language coverage for the gateway's file viewer", () => {
  // `crates/gateway/src/http/project_explorer.rs` `detect_language` emits
  // these identifiers for workspace files; each must color, not degrade to
  // escaped plaintext.
  it("registers the grammars the gateway emits that ship with highlight.js", () => {
    const samples = [
      ["latex", "\\section{Hi}\nbody text"],
      ["r", "x <- c(1, 2)"],
      ["perl", "my $x = 1;"],
      ["elixir", "def f, do: :ok"],
      ["erlang", "f() -> ok."],
      ["haskell", "main = return ()"],
      ["clojure", "(defn f [] 1)"],
      ["scala", "val x = 1"],
      ["dart", "var x = 1;"],
    ];
    for (const [lang, src] of samples) {
      expect(highlightCode(src, lang), lang).toMatch(/<span class="hljs-/);
    }
  });

  it("aliases markup-framework identifiers onto the xml grammar", () => {
    for (const raw of ["html", "htm", "vue", "svelte", "astro"]) {
      expect(resolveLanguageForHighlight(raw), raw).toBe("xml");
    }
    expect(highlightCode('<div class="x">y</div>', "html")).toMatch(/<span class="hljs-/);
  });

  it("aliases react fence names onto their javascript/typescript grammars", () => {
    expect(resolveLanguageForHighlight("jsx")).toBe("javascript");
    expect(resolveLanguageForHighlight("javascriptreact")).toBe("javascript");
    expect(resolveLanguageForHighlight("tsx")).toBe("typescript");
    expect(resolveLanguageForHighlight("typescriptreact")).toBe("typescript");
    expect(highlightCode("const a = <b>x</b>;", "javascriptreact")).toMatch(/<span class="hljs-/);
  });

  it("highlightCode is the safe shell over highlightCodeStrict (identical happy path)", () => {
    expect(highlightCodeStrict("fn main() {}", "rust")).toBe(highlightCode("fn main() {}", "rust"));
    expect(highlightCodeStrict("plain", "text")).toBe(highlightCode("plain", "text"));
  });
});

// Inline handlers run without a <script> tag, so a page the agent fetched — or
// a skill body imported from a project — that reaches the transcript as
// markdown can execute in the app's own origin, which is where the gateway
// token lives. The HTML parser accepts three value spellings and treats `/` as
// an attribute separator; matching only the double-quoted form left the rest.
describe("markdown inline event handlers (transcript XSS guard)", () => {
  it.each([
    ["double-quoted", `<img src=x onerror="alert(1)">`],
    ["single-quoted", `<img src=x onerror='alert(1)'>`],
    ["unquoted", `<img src=x onerror=alert(1)>`],
    ["spaced equals", `<img src=x onerror = "alert(1)">`],
    ["slash-separated", `<img/src=x/onerror=alert(1)>`],
    ["svg onload", `<svg onload='alert(1)'></svg>`],
    ["uppercase", `<IMG SRC=x ONERROR="alert(1)">`],
  ])("strips a %s handler", (_label, md) => {
    const html = renderMarkdown(md, { cache: false });
    expect(html).not.toMatch(/\bon(?:error|load)\s*=/i);
  });

  it("keeps prose that merely names a handler", () => {
    const html = renderMarkdown("The attribute is called onerror in the spec.", {
      cache: false,
    });
    expect(html).toContain("onerror");
  });
});
