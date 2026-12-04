import { describe, it, expect, beforeEach, vi } from "vitest";
import { state } from "../test/_harness.js";
import "../actions.js";
import { renderChat } from "../render.js";
import { openSlashAutocomplete, closeSlashAutocomplete, slashAutocompleteOpen } from "./slash-commands.js";
import { composerHighlightHtml, syncComposerHighlight } from "./composer-highlight.js";

const SKILLS = ["design-review", "release-notes"];

const visibleText = (html) => {
  const div = document.createElement("div");
  div.innerHTML = html;
  return div.textContent;
};

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.composingSlashCommand = {};
  state.drafts = {};
  state.editingMessageIndex = null;
  state.streaming = null;
  state.oxloop = null;
  state.history = [];
  state.attachments = [];
  state.skills = [];
  closeSlashAutocomplete();
  renderChat();
});

function draftTextarea() {
  return document.querySelector('textarea[data-input="draft"]');
}

describe("composerHighlightHtml — the glyph does not mangle the text", () => {
  it("leaves the skill NAME fully visible after the glyph", () => {
    // Regression: the glyph box was the width of a single `/` (~0.3em) while
    // the glyph itself was 1.15em, so the svg overflowed its box and painted
    // over the first letter of the skill name — "skill" rendered as "kill" and
    // a long name lost its leading character to the mark.
    const html = composerHighlightHtml("/skill design-review", SKILLS);
    expect(visibleText(html)).toContain("design-review");
    expect(visibleText(html)).not.toContain("kill");
  });

  it("never emits a glyph box narrower than the glyph it holds", () => {
    // The invariant that stops the overflow: a mark is never drawn in a box
    // narrower than itself. The width is the measured advance of the prefix
    // the mark stands in for, written inline.
    const html = composerHighlightHtml("/skill design-review", SKILLS, () => "24px");
    const glyph = html.match(/<span class="composer-hl-glyph"[^>]*>/)?.[0];
    expect(glyph).toBeTruthy();
    expect(glyph).toContain("width:24px");
  });

  it("stands a command's mark in for the whole word, leaving the argument alone", () => {
    const html = composerHighlightHtml("/goal ship it", SKILLS, () => "31px");
    // The mark pays the advance of the entire `/goal`, which is what gives it
    // room — a mark sized to the lone `/` overflowed onto the first letter.
    expect(html).toContain("width:31px");
    expect(html).toContain("<svg");
    expect(visibleText(html)).toBe(" ship it");
  });
});

describe("composerHighlightHtml — what the operator reads after the glyph", () => {
  it("shows the skill name alone, with no 'skill' word before it", () => {
    // The operator's ask: after the glyph comes the NAME, not "skill <name>".
    // The `/skill ` prefix is the thing the glyph stands in for.
    const html = composerHighlightHtml("/skill design-review", SKILLS);
    expect(visibleText(html)).toBe(" design-review");
  });

  it("shows a command as its mark, with the argument untouched", () => {
    const html = composerHighlightHtml("/goal ship it", SKILLS);
    expect(visibleText(html)).toBe(" ship it");
  });

  it("leaves plain prose byte-for-byte", () => {
    const draft = "please audit the last run and merge to main";
    expect(visibleText(composerHighlightHtml(draft, SKILLS))).toBe(draft);
  });
});

describe("clicking a dropdown row picks it", () => {
  it("completes the command into the draft when the row is clicked", () => {
    const ta = draftTextarea();
    ta.value = "/goal";
    ta.setSelectionRange(ta.value.length, ta.value.length);
    openSlashAutocomplete(ta);
    const rows = [...document.querySelectorAll("#slashAutocomplete .slash-item")];
    expect(rows.length).toBeGreaterThan(0);
    rows[0].dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    expect(draftTextarea().value).toContain("/goal");
  });

  it("completes a skill row clicked on an otherwise empty draft", () => {
    state.skills = [{ name: "design-review", enabled: true, short_description: "Ledger loop." }];
    try {
      const ta = draftTextarea();
      ta.value = "/skill";
      ta.setSelectionRange(ta.value.length, ta.value.length);
      openSlashAutocomplete(ta);
      const rows = [...document.querySelectorAll("#slashAutocomplete .slash-item")];
      const skillRow = rows.find((row) => row.querySelector(".slash-args")?.textContent === "design-review");
      expect(skillRow).toBeTruthy();
      skillRow.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(draftTextarea().value).toContain("design-review");
    } finally {
      state.skills = [];
    }
  });

  it("completes a skill row clicked mid-draft, keeping the prose", () => {
    state.skills = [{ name: "design-review", enabled: true, short_description: "Ledger loop." }];
    try {
      const ta = draftTextarea();
      ta.value = "please run /skill";
      ta.setSelectionRange(ta.value.length, ta.value.length);
      openSlashAutocomplete(ta);
      const rows = [...document.querySelectorAll("#slashAutocomplete .slash-item")];
      const skillRow = rows.find((row) => row.querySelector(".slash-args")?.textContent === "design-review");
      expect(skillRow).toBeTruthy();
      skillRow.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(draftTextarea().value).toContain("please run");
      expect(draftTextarea().value).toContain("design-review");
    } finally {
      state.skills = [];
    }
  });

  it("closes the palette after a pick", () => {
    const ta = draftTextarea();
    ta.value = "/goal";
    ta.setSelectionRange(ta.value.length, ta.value.length);
    openSlashAutocomplete(ta);
    const rows = [...document.querySelectorAll("#slashAutocomplete .slash-item")];
    rows[0].dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    expect(slashAutocompleteOpen()).toBe(false);
  });
});

describe("the mirror is in step with the textarea it mirrors", () => {
  it("repaints from the live textarea value, not a stale capture", () => {
    const ta = draftTextarea();
    ta.value = "/skill design-review";
    syncComposerHighlight(ta);
    const mirror = ta.closest(".composer-field").querySelector(".composer-highlight");
    expect(mirror.textContent).toContain("design-review");
  });
});