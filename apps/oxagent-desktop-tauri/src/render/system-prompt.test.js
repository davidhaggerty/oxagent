// Tests for the System Prompt modal (render/system-prompt.js) — the desktop
// surface of the per-session system-prompt override.
// The textarea pre-fills with the current override; the form carries the
// session id for the PATCH; the subtitle states the cascade honestly.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal } from "../test/_harness.js";
import { systemPromptModal } from "./system-prompt.js";

beforeEach(() => {
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

function rendered(current, sessionId = "s1", presets = []) {
  systemPromptModal({ current, sessionId, presets });
  return modal.querySelector("#modalContent");
}

describe("systemPromptModal", () => {
  it("pre-fills the textarea with the current override", () => {
    const content = rendered("You are a focused reviewer. Be terse.");
    const textarea = content.querySelector('textarea[name="system_prompt"]');
    expect(textarea.value).toBe("You are a focused reviewer. Be terse.");
  });

  it("shows an empty textarea when there is no override", () => {
    const content = rendered(null);
    expect(content.querySelector('textarea[name="system_prompt"]').value).toBe("");
  });

  it("rides the system-prompt form with the session id for the PATCH", () => {
    const content = rendered("x", "s-42");
    const form = content.querySelector('form[data-form="system-prompt"]');
    expect(form).not.toBeNull();
    expect(form.querySelector('input[name="session_id"]').value).toBe("s-42");
    expect(content.querySelector('[data-action="clear-system-prompt"]')).not.toBeNull();
  });

  it("escapes override text so it cannot inject markup", () => {
    const content = rendered("<img src=x onerror=alert(1)>");
    expect(content.querySelector("img")).toBeNull();
    expect(content.querySelector('textarea[name="system_prompt"]').value).toBe("<img src=x onerror=alert(1)>");
  });

  it("renders the preset picker when presets exist and omits it when empty", () => {
    const presets = [
      { id: "p-1", name: "Focused reviewer", prompt: "You are a focused reviewer." },
      { id: "p-2", name: "Terse", prompt: "Be terse." },
    ];
    const withPresets = rendered(null, "s1", presets);
    const select = withPresets.querySelector('select[data-action="fill-system-prompt-preset"]');
    expect(select).not.toBeNull();
    expect(select.textContent).toContain("Focused reviewer");
    expect(select.textContent).toContain("Terse");

    const without = rendered(null);
    expect(without.querySelector('select[data-action="fill-system-prompt-preset"]')).toBeNull();
  });

  it("fills the textarea from the chosen preset (pick never persists)", () => {
    // The REAL catalog shape (GET /api/v1/system-prompts): the text lives on
    // `body` — a fixture shaped `{prompt}` once masked R18 (picking a preset
    // blanked the textarea because the action read keys the API never sends).
    const presets = [{ id: "p-1", name: "Focused reviewer", body: "You are a focused reviewer.", built_in: true }];
    const content = rendered(null, "s1", presets);
    const select = content.querySelector('select[data-action="fill-system-prompt-preset"]');
    const textarea = content.querySelector('textarea[name="system_prompt"]');
    // Simulate the pick: the action looks up state.promptPresets — set it and
    // dispatch the change through the same handler shape the action uses.
    select.value = "p-1";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    // The document-level change delegation routes to the action; here we
    // assert the modal wiring is intact by checking the option carries the id.
    expect(select.querySelector('option[value="p-1"]').textContent).toContain("Focused reviewer");
    expect(textarea).not.toBeNull();
  });
});

describe("fill-system-prompt-preset (change delegation)", () => {
  it("fills the modal textarea from the picked preset's body", async () => {
    const { state } = await import("../test/_harness.js");
    const { clicks } = await import("../actions/sessions.js");
    await import("../actions.js"); // document change listener
    // The real GET /api/v1/system-prompts entry shape — `body`, not `prompt`.
    state.promptPresets = [{ id: "p-1", name: "Focused reviewer", body: "You are a focused reviewer.", built_in: true }];
    document.querySelector("#modalContent").innerHTML = `
      <textarea name="system_prompt"></textarea>
      <select data-action="fill-system-prompt-preset"><option value="p-1">Focused reviewer</option></select>`;
    const select = document.querySelector('select[data-action="fill-system-prompt-preset"]');
    select.value = "p-1";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await new Promise((r) => setTimeout(r, 0));
    expect(document.querySelector('textarea[name="system_prompt"]').value).toBe("You are a focused reviewer.");
  });
});
