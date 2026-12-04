// Tests for the composer's slash-argument compose mode: Enter (or a click) on
// an argument-declaring row arms the mode, and the armed command is written
// INTO the draft — not parked in a pill beside the input.
//
// The point of that shape: the composer already paints the draft twice (the
// textarea plus the glyph mirror), so an armed command is drawn inline with the
// same glyph and ink as one the operator typed. Every command reads alike
// whether it was typed, tab-completed or picked, and there is no second
// surface to keep in sync — or to drift out of the mirror's alignment.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state } from "../test/_harness.js";
import "../actions.js"; // wires the document keydown + submit listeners
import { renderChat } from "../render.js";
import { openSlashAutocomplete, closeSlashAutocomplete } from "./slash-commands.js";
import { composePlaceholder } from "./composer.js";
import { getComposingSlashCommand, getComposingSlashLabel, setComposingSlashCommand } from "../state.js";
import { syncComposerHighlight } from "./composer-highlight.js";
import { streamSend } from "../state/streaming.js";

vi.mock("../state/streaming.js", async (importOriginal) => {
  const mod = await importOriginal();
  return { ...mod, streamSend: vi.fn() };
});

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
  vi.mocked(streamSend).mockClear();
  renderChat();
});

function draftTextarea() {
  return document.querySelector('textarea[data-input="draft"]');
}

/// What the operator actually sees painted behind the textarea.
function mirrorHtml() {
  const ta = draftTextarea();
  syncComposerHighlight(ta);
  return ta.closest(".composer-field").querySelector(".composer-highlight").innerHTML;
}

describe("arming — the command lands in the draft, not in a pill", () => {
  it("writes the command into the draft with the caret after it", () => {
    const ta = draftTextarea();
    ta.value = "/goal";
    openSlashAutocomplete(ta);
    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    expect(getComposingSlashCommand("s1")).toBe("goal");
    expect(draftTextarea().value).toBe("/goal ");
    expect(draftTextarea().selectionStart).toBe("/goal ".length);
    // No pill anywhere: the prompt mark stays a plain mark, and the command is
    // the draft's own first characters.
    expect(document.querySelector(".composer-compose-chip")).toBeNull();
    expect(document.querySelector(".composer-prompt")).toBeTruthy();
    expect(draftTextarea().placeholder).toContain("goal");
  });

  it("draws the armed command inline, in its own ink", () => {
    const ta = draftTextarea();
    ta.value = "/goal";
    openSlashAutocomplete(ta);
    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    const mirror = mirrorHtml();
    expect(mirror).toContain("composer-hl--command");
    // An armed command reads exactly like one the operator typed — it is the
    // draft's own first characters, not a chip beside the input.
    expect(document.querySelector(".composer-compose-chip")).toBeNull();
  });

  it("arms a typed skill by name and carries that name in the draft", () => {
    state.skills = [{ name: "session-audit", enabled: true, short_description: "Audit a run." }];
    try {
      const ta = draftTextarea();
      ta.value = "/session-audit";
      openSlashAutocomplete(ta);
      ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
      expect(getComposingSlashCommand("s1")).toBe("skill");
      expect(getComposingSlashLabel("s1")).toBe("session-audit");
      // The name is in the draft — not in a chip label beside it.
      expect(draftTextarea().value).toBe("/skill session-audit ");
      // And it is drawn the way the popup draws a skill.
      const mirror = mirrorHtml();
      expect(mirror).toContain("composer-hl--skill");
      expect(mirror).toContain("<svg");
      expect(draftTextarea().placeholder).toContain("session-audit");
    } finally {
      state.skills = [];
    }
  });

  it("keeps the operator's prose when a command is accepted mid-draft", () => {
    // Mid-draft the command is part of a sentence, not the whole message.
    // Arming REWRITES the draft with the command, so it must not happen here:
    // the completion inserts at the caret and the prose survives.
    const ta = draftTextarea();
    ta.value = "please audit the last run /skill";
    ta.setSelectionRange(ta.value.length, ta.value.length);
    openSlashAutocomplete(ta);
    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    expect(draftTextarea().value).toBe("please audit the last run /skill ");
    expect(getComposingSlashCommand("s1")).toBeNull();
  });

  it("keeps the operator's prose when a skill row is accepted mid-draft", () => {
    state.skills = [{ name: "session-audit", enabled: true, short_description: "Audit a run." }];
    try {
      const ta = draftTextarea();
      ta.value = "please audit /session-audit";
      ta.setSelectionRange(ta.value.length, ta.value.length);
      openSlashAutocomplete(ta);
      ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
      // The skill lands inline with the sentence, and nothing is rewritten.
      expect(draftTextarea().value).toBe("please audit /skill session-audit ");
      expect(getComposingSlashCommand("s1")).toBeNull();
    } finally {
      state.skills = [];
    }
  });

  it("does not arm for an argument-less command — Enter sends it as typed", () => {
    const ta = draftTextarea();
    ta.value = "/status";
    openSlashAutocomplete(ta);
    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    expect(getComposingSlashCommand("s1")).toBeNull();
    expect(streamSend).toHaveBeenCalledWith("/status", [], { editMessageIndex: null });
  });

  it("keeps the slash palette closed for an argument that starts with a slash", () => {
    const ta = draftTextarea();
    ta.value = "/goal";
    openSlashAutocomplete(ta);
    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    ta.value = "/goal /normalize imports and ship";
    ta.dispatchEvent(new Event("input", { bubbles: true }));
    expect(document.querySelector("#slashAutocomplete")).toBeNull();
    expect(getComposingSlashCommand("s1")).toBe("goal");
  });
it("re-opens the slash palette once the draft stops carrying the armed command", () => {
    // A stale mode is poison: the input handler opens the palette only when NOT
    // composing, so a mode left armed by a draft that does not carry its
    // command would suppress the palette for every later keystroke — a skill
    // could not be invoked again in that session without pressing Esc.
    setComposingSlashCommand("goal", "s1");
    state.drafts.s1 = "/goal ";
    renderChat();
    const ta = draftTextarea();
    ta.value = "/skill";
    ta.setSelectionRange(ta.value.length, ta.value.length);
    ta.dispatchEvent(new Event("input", { bubbles: true }));
    expect(getComposingSlashCommand("s1")).toBeNull();
    expect(document.querySelector("#slashAutocomplete")).toBeTruthy();
  });
});

describe("disarming — Esc stops the composition, never the text", () => {
  it("clears the mode and leaves the command in the draft as plain text", () => {
    setComposingSlashCommand("goal");
    state.drafts.s1 = "/goal half a goal";
    renderChat();
    const ta = draftTextarea();
    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    expect(getComposingSlashCommand("s1")).toBeNull();
    // The text is never destroyed — it just stops being a command argument,
    // and it keeps its glyph because it is still a `/goal` token.
    expect(draftTextarea().value).toBe("/goal half a goal");
    expect(mirrorHtml()).toContain("composer-hl--command");
  });
});

describe("submit — the armed draft is the wire message", () => {
  it("sends the draft as it stands, through the normal send path", () => {
    setComposingSlashCommand("goal");
    state.drafts.s1 = "/goal ship the thing";
    renderChat();
    document.querySelector('form[data-form="send-message"]').requestSubmit();
    expect(streamSend).toHaveBeenCalledWith("/goal ship the thing", [], { editMessageIndex: null });
    expect(getComposingSlashCommand("s1")).toBeNull();
  });

  it("sends the bare command when nothing was typed after it", () => {
    setComposingSlashCommand("goal");
    state.drafts.s1 = "/goal ";
    renderChat();
    document.querySelector('form[data-form="send-message"]').requestSubmit();
    expect(streamSend).toHaveBeenCalledWith("/goal", [], { editMessageIndex: null });
  });

  it("sends a skill command with its name, exactly as typed", () => {
    setComposingSlashCommand("skill", "s1", "session-audit");
    state.drafts.s1 = "/skill session-audit audit the last run";
    renderChat();
    document.querySelector('form[data-form="send-message"]').requestSubmit();
    expect(streamSend).toHaveBeenCalledWith(
      "/skill session-audit audit the last run",
      [],
      { editMessageIndex: null },
    );
  });
});

describe("composePlaceholder — names what the rest of the draft will become", () => {
  it("describes the argument and bare-enter behavior for known modes", () => {
    expect(composePlaceholder("goal")).toMatch(/goal/i);
    expect(composePlaceholder("feedback")).toMatch(/feedback/i);
    expect(composePlaceholder("plan")).toContain("on or off");
  });

  it("falls back to a generic argument prompt", () => {
    expect(composePlaceholder("weird-mode")).toContain("/weird-mode");
  });

  it("names the armed skill, since the draft already carries the command", () => {
    expect(composePlaceholder("skill", "session-audit")).toContain("session-audit");
  });
});