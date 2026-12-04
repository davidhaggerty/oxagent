// Tests for the composer's glyph mirror (render/composer-highlight.js): the
// draft painted behind the textarea so a command or skill is drawn the way the
// popup draws it while the operator is still typing it.
//
// The contract under test is the one that makes an overlay usable at all: the
// mirror renders the SAME characters the textarea does, with each glyph paying
// back the width of the `/` it stands in for. A regression that drops the `/`
// without paying its width would shift every line below it by a slash.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../test/_harness.js";
import { renderChat } from "../render.js";
import { composerHighlightHtml, syncComposerHighlight } from "./composer-highlight.js";

const SKILLS = ["session-audit", "code-review"];

/// The mirror's visible text — the glyphs carry no text, so this is what the
/// operator reads.
const visibleText = (html) => parse(html).textContent;

describe("composerHighlightHtml — a typed skill is drawn as the popup draws it", () => {
  it("gives `/skill <name>` the skill glyph, standing in for the prefix", () => {
    const html = composerHighlightHtml("/skill session-audit", SKILLS);
    const node = parse(html);
    const run = node.querySelector(".composer-hl--skill");
    expect(run).toBeTruthy();
    // The popup's own glyph for a skill row, so the composer and the popup
    // agree on what a skill looks like.
    expect(run.querySelector(".composer-hl-glyph svg")).toBeTruthy();
    // The glyph replaces the WHOLE `/skill` prefix: the operator reads mark
    // then name, with no redundant "skill" word between them, and the mark has
    // six characters of advance to sit in instead of one.
    expect(visibleText(html)).toBe(" session-audit");
  });

  it("gives the direct `/<name>` form the skill ink, without a glyph", () => {
    // The direct form keeps its slash as the label: a lone `/` is ~0.3em
    // against a 1.15em mark, so a glyph dropped in its place would overflow
    // onto the first letter. Ink carries the signal; the glyph arrives once
    // the canonical `/skill <name>` form is present.
    const html = composerHighlightHtml("/code-review fix the glyph", SKILLS);
    const node = parse(html);
    expect(node.querySelector(".composer-hl--skill")).toBeTruthy();
    expect(node.querySelector(".composer-hl-glyph")).toBeNull();
    expect(visibleText(html)).toBe("/code-review fix the glyph");
  });

  it("leaves prose exactly as typed", () => {
    const html = composerHighlightHtml("fix the composer and merge to main", SKILLS);
    expect(parse(html).querySelector(".composer-hl")).toBeNull();
    expect(visibleText(html)).toBe("fix the composer and merge to main");
  });

  it("draws every catalog command with its own mark", () => {
    // Every command has a mark, and no two share one: inline, a mark REPLACES
    // the command word, so the mark is the label and two commands sharing it
    // would be indistinguishable.
    const html = composerHighlightHtml("/goal ship it", SKILLS);
    const run = parse(html).querySelector(".composer-hl--command");
    expect(run).toBeTruthy();
    expect(run.querySelector(".composer-hl-glyph svg")).toBeTruthy();
    expect(parse(html).querySelector(".composer-hl--skill")).toBeNull();
    // The mark stands in for `/goal`; the argument is untouched.
    expect(visibleText(html)).toBe(" ship it");
  });

  it("never styles a slash that belongs to a path, URL or date", () => {
    // The popup's trigger is word-boundary anchored for the same reason: a
    // mid-word slash is not a command.
    for (const draft of [
      "see https://example.com/a/b for the schema",
      "touch crates/agent/src/runner.rs",
      "ship on 2026/10/03",
    ]) {
      const html = composerHighlightHtml(draft, SKILLS);
      expect(parse(html).querySelector(".composer-hl")).toBeNull();
      expect(visibleText(html)).toBe(draft);
    }
  });

  it("escapes the draft — a command run can never inject markup", () => {
    const html = composerHighlightHtml("/goal <img src=x onerror=alert(1)>", SKILLS);
    expect(html).not.toContain("<img");
    expect(visibleText(html)).toContain("<img src=x");
  });

  it("styles every token in a draft, not just the first", () => {
    const html = composerHighlightHtml("/goal then /code-review", SKILLS);
    const node = parse(html);
    expect(node.querySelectorAll(".composer-hl").length).toBe(2);
    expect(visibleText(html)).toBe(" then /code-review");
  });

  it("carries the draft's newlines through verbatim", () => {
    // The mirror wraps where the textarea wraps only if the line structure is
    // identical: `pre-wrap` preserves a trailing segment break (only `normal`
    // collapses it), so the newline rides through untouched. Asserted on the
    // markup — happy-dom's parser trims trailing whitespace out of a fragment,
    // so what the DOM would actually paint is not observable in this suite.
    const html = composerHighlightHtml("hello\nworld\n", SKILLS);
    expect(html).toBe("hello\nworld\n");
    expect(visibleText(html)).toContain("hello\nworld");
  });

  it("ignores a skill name the catalog does not offer", () => {
    const html = composerHighlightHtml("/not-a-real-skill", SKILLS);
    expect(parse(html).querySelector(".composer-hl")).toBeNull();
    expect(visibleText(html)).toBe("/not-a-real-skill");
  });
});

describe("syncComposerHighlight — the mirror follows the live draft", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.sessions = [{ session_id: "s1", title: "Test" }];
    state.drafts = {};
    state.skills = [{ name: "session-audit", enabled: true }];
    state.attachments = [];
    state.history = [];
    state.streaming = null;
    renderChat();
  });

  it("paints the mirror from the textarea's own value", () => {
    const textarea = document.querySelector('textarea[data-input="draft"]');
    textarea.value = "/skill session-audit";
    syncComposerHighlight(textarea);
    const mirror = textarea.closest(".composer-field").querySelector(".composer-highlight");
    expect(mirror.querySelector(".composer-hl--skill")).toBeTruthy();
    expect(mirror.querySelector(".composer-hl-glyph svg")).toBeTruthy();
  });

  it("keeps the mirror's scroll with a long draft's", () => {
    const textarea = document.querySelector('textarea[data-input="draft"]');
    textarea.value = "/skill session-audit";
    syncComposerHighlight(textarea);
    const mirror = textarea.closest(".composer-field").querySelector(".composer-highlight");
    Object.defineProperty(textarea, "scrollTop", { value: 42, configurable: true });
    syncComposerHighlight(textarea);
    expect(mirror.scrollTop).toBe(42);
  });

  it("is inert without a mirror to paint (never throws on a bare textarea)", () => {
    const bare = document.createElement("textarea");
    expect(() => syncComposerHighlight(bare)).not.toThrow();
    expect(() => syncComposerHighlight(null)).not.toThrow();
  });

  it("the draft keeps its real value — the mirror never becomes the source", () => {
    const textarea = document.querySelector('textarea[data-input="draft"]');
    textarea.value = "/skill session-audit";
    syncComposerHighlight(textarea);
    expect(textarea.value).toBe("/skill session-audit");
  });
});

describe("the mirror is actually visible — the paint-order contract", () => {
  // The failure this guards is invisible to a DOM assertion: the textarea sits
  // ABOVE the mirror (the caret has to), so an opaque input background on it
  // paints straight over the mirror and the composer looks like plain text
  // again — the exact bug the mirror was built to remove. The surface therefore
  // lives on the wrapper and the textarea is clear ink.
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "..", "styles.css"), "utf8");
  // Every block whose selector list names this one — several rules share the
  // mirror's geometry (a combined wrapping rule, the main block), and asserting
  // against only the first match would pass on the wrong one.
  const ruleFor = (selector) => css
    .split("}")
    .filter((block) => block.includes("{") && block.slice(0, block.indexOf("{")).includes(selector))
    .map((block) => block.slice(block.indexOf("{")))
    .join(";");

  it("the wrapper carries the input surface", () => {
    expect(ruleFor(".composer-field")).toContain("background: var(--input-bg)");
  });

  it("the textarea above the mirror paints no background of its own", () => {
    const textarea = ruleFor(".composer-field > textarea");
    expect(textarea).toContain("background: transparent");
    expect(textarea).toContain("color: transparent");
    expect(textarea).toContain("-webkit-text-fill-color: transparent");
  });

  it("the caret stays above the mirror (textarea paints last)", () => {
    const textarea = ruleFor(".composer-field > textarea");
    const mirror = ruleFor(".composer-highlight");
    const textareaZ = Number(textarea.match(/z-index:\s*(\d+)/)?.[1]);
    const mirrorZ = Number(mirror.match(/z-index:\s*(\d+)/)?.[1]);
    expect(textareaZ).toBeGreaterThan(mirrorZ);
    expect(textarea).toContain("caret-color:");
  });

  it("the mirror shares the draft's font, wrapping and padding", () => {
    const mirror = ruleFor(".composer-highlight");
    // Wrapping first: a mirror that wraps on different words misaligns every
    // line below the first glyph.
    expect(mirror).toContain("overflow-wrap: break-word");
    expect(mirror).toContain("font-size: 13px");
    expect(mirror).toContain("line-height: 1.5");
    // The draft's own border and padding, so the two share one text origin.
    expect(mirror).toContain("inset: 1px");
    expect(mirror).toContain("padding: 7px 9px");
  });

  it("both surfaces reserve the scrollbar gutter, in one shared rule", () => {
    // The failure this guards needed a long draft to show: the textarea's
    // `overflow: auto` grows a classic (space-consuming) scrollbar once the
    // height cap forces an inner scroll while the mirror kept the full width,
    // so the two wrapped on different words and the native caret landed far
    // right of the visible text. The reservation has to live in ONE rule
    // naming both surfaces — split rules drift apart in exactly the edit this
    // suite exists to catch.
    const shared = css
      .split("}")
      .filter((block) => block.includes("{"))
      .find((block) => {
        const selector = block.slice(0, block.indexOf("{"));
        return selector.includes(".composer-field > textarea") && selector.includes(".composer-highlight");
      });
    expect(shared).toBeTruthy();
    expect(shared).toContain("overflow-y: scroll");
  });

  it("the mirror's own scrollbar paints nothing", () => {
    // The reserved gutter must not paint a second bar under the textarea's:
    // same box, same scrollTop — the textarea's thumb is the only one.
    const thumb = css
      .split("}")
      .find((block) => block.includes(".composer-highlight::-webkit-scrollbar-thumb"));
    expect(thumb).toBeTruthy();
    expect(thumb).toContain("background: transparent");
    expect(ruleFor(".composer-highlight")).toContain("scrollbar-color: transparent transparent");
  });

  it("a mark carries ink only, never shaping — the register contract", () => {
    // A mark stands in for text the textarea draws at ONE weight, so bolding
    // or transforming a mirrored run widens it, pushes every word after it off
    // the caret's own layout, and the native caret lands mid-word — the
    // "blinker out of place" bug. Color is free; ADVANCES must match the
    // textarea exactly, so no text-run rule may touch shaping.
    const runRules = css
      .split("}")
      .filter((block) => block.includes("{"))
      .filter((block) => block
        .slice(0, block.indexOf("{"))
        .split(",")
        .map((sel) => sel.trim())
        .some((sel) => sel.endsWith(".composer-hl")
          || sel.includes(".composer-hl--skill")
          || sel.includes(".composer-hl--command")))
      .map((block) => block.slice(block.indexOf("{") + 1))
      .join(";");
    const shaping = /\b(font-weight|font-style|font-size|font-family|font-stretch|font-variant|letter-spacing|word-spacing|text-transform|text-indent)\s*:/;
    expect(runRules).not.toMatch(shaping);
  });

  it("native-ink mode keeps the caret's own layout the one the glyphs paint in", () => {
    // A plain draft (no command, no skill) must not pay the double-paint
    // register tax: the textarea paints its own ink while the mirror leaves
    // the layout. The queued tint rides the textarea in that mode — the
    // mirror that normally carries it is display:none.
    expect(css).toContain(".composer-field.is-native-ink > textarea {");
    expect(css).toContain(".composer-field.is-native-ink .composer-highlight { display: none; }");
    expect(css).toContain(".composer-field.is-native-ink.is-queued > textarea {");
  });
});

describe("the composer's accessible surface is unchanged", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.sessions = [{ session_id: "s1", title: "Test" }];
    state.drafts = {};
    state.skills = [];
    state.history = [];
    state.streaming = null;
    renderChat();
  });

  it("the draft is still the labelled textarea holding the message", () => {
    const textarea = document.querySelector('textarea[data-input="draft"]');
    expect(textarea.getAttribute("aria-label")).toBe("Message");
    expect(textarea.name).toBe("message");
  });

  it("the mirror is hidden from assistive tech", () => {
    // The textarea is the accessible control; the mirror is decoration that
    // happens to paint text, and announcing it twice would read the draft twice.
    const mirror = document.querySelector(".composer-highlight");
    expect(mirror.getAttribute("aria-hidden")).toBe("true");
  });
});

describe("native-ink mode — a plain draft drops the overlay entirely", () => {
  // The double-paint exists to color slash runs. With no run in the draft it
  // only adds a second text layout the native caret must stay in register
  // with, and any engine-level divergence between a textarea's layout and a
  // div's accumulates per character — the caret reads as trailing the typed
  // text. Native-ink mode is the structural cure: one box owns both the
  // glyphs and the caret.
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.sessions = [{ session_id: "s1", title: "Test" }];
    state.drafts = {};
    state.skills = [];
    state.history = [];
    state.streaming = null;
    renderChat();
  });

  const fieldOf = () => document.querySelector("textarea[data-input='draft']").closest(".composer-field");

  it("a plain draft renders native ink — the mirror leaves the layout", () => {
    const textarea = document.querySelector('textarea[data-input="draft"]');
    textarea.value = "just typing words with no slash at all";
    syncComposerHighlight(textarea);
    expect(fieldOf().classList.contains("is-native-ink")).toBe(true);
  });

  it("a draft carrying a command engages the mirror overlay", () => {
    const textarea = document.querySelector('textarea[data-input="draft"]');
    textarea.value = "/goal ship it";
    syncComposerHighlight(textarea);
    expect(fieldOf().classList.contains("is-native-ink")).toBe(false);
  });

  it("the mode follows the draft: deleting the run returns native ink", () => {
    const textarea = document.querySelector('textarea[data-input="draft"]');
    textarea.value = "/goal ship it";
    syncComposerHighlight(textarea);
    expect(fieldOf().classList.contains("is-native-ink")).toBe(false);
    // Without the leading slash the word is plain prose — no run to draw,
    // so the field is native ink again.
    textarea.value = "goal ship it";
    syncComposerHighlight(textarea);
    expect(fieldOf().classList.contains("is-native-ink")).toBe(true);
  });

  it("a bare slash or a path never counts as a run — those drafts stay native", () => {
    const textarea = document.querySelector('textarea[data-input="draft"]');
    for (const draft of ["see crates/agent/src/lib.rs", "what about /?", "/not-a-command word"]) {
      textarea.value = draft;
      syncComposerHighlight(textarea);
      expect(fieldOf().classList.contains("is-native-ink"), draft).toBe(true);
    }
  });
});