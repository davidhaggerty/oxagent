// Tests for the project-memory editor modal (render/project-memory.js) — the
// desktop sibling of `oxagent sessions memory` / `memory-clear`. The modal shows
// the model-curated `.oxagent/project-memory.md` in an editable textarea with a
// Save submit + a destructive Clear. The Save/Clear wiring itself lives in
// actions/sessions.js; these tests pin the render + the draft lifecycle.

import { describe, it, expect, beforeEach } from "vitest";
import { modal } from "../test/_harness.js";
import {
  projectMemoryModal,
  resetMemoryDraft,
  memoryDraftValue,
  syncMemoryEditorLive,
} from "./project-memory.js";
import { closeModal } from "./_internal.js";

beforeEach(() => {
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
  resetMemoryDraft();
});

describe("projectMemoryModal — the project-memory editor", () => {
  it("opens and shows the fetched content in an editable textarea", () => {
    const content = "# Conventions\n\nUse `uv run` for Python tests.\n";
    projectMemoryModal(content);
    expect(modal.open).toBe(true);
    const body = document.querySelector("#modalContent");
    expect(body.textContent).toContain("Project Memory");
    const ta = body.querySelector('textarea[name="content"]');
    expect(ta).not.toBeNull();
    expect(ta.value).toBe(content);
    // The form carries the data-form the submit handler reads.
    expect(body.querySelector('form[data-form="memory"]')).not.toBeNull();
  });

  it("adopts the fetched content as the draft only on the first load", () => {
    // First load: the draft takes the fetched content.
    projectMemoryModal("first content");
    expect(memoryDraftValue()).toBe("first content");
    // A later call with different content does NOT clobber the draft — the
    // editor keeps the user's in-progress text across a re-render (e.g. after a
    // save). This is the whole point of the loaded flag.
    projectMemoryModal("second content that should be ignored");
    expect(memoryDraftValue()).toBe("first content");
    expect(document.querySelector('textarea[name="content"]').value).toBe("first content");
  });

  it("resetMemoryDraft clears the draft so a fresh open fetches fresh", () => {
    projectMemoryModal("some content");
    expect(memoryDraftValue()).toBe("some content");
    resetMemoryDraft();
    expect(memoryDraftValue()).toBe("");
    // After reset, the next render adopts the new content again.
    projectMemoryModal("fresh after reset");
    expect(memoryDraftValue()).toBe("fresh after reset");
  });

  it("shows an empty textarea with a placeholder when there is no memory", () => {
    projectMemoryModal("");
    const ta = document.querySelector('textarea[name="content"]');
    expect(ta.value).toBe("");
    expect(ta.getAttribute("placeholder")).toContain("Decisions");
    // The Clear button is disabled when the memory is empty.
    const clearBtn = document.querySelector('[data-action="clear-project-memory"]');
    expect(clearBtn.hasAttribute("disabled")).toBe(true);
    // The disabled reason must be visible text — browsers suppress title
    // tooltips on disabled buttons (the #547 gate-honesty pattern).
    const reason = document.querySelector(".memory-foot-reason");
    expect(reason).not.toBeNull();
    expect(reason.textContent).toBe("No memory to clear");
  });

  it("handles a null content as empty", () => {
    projectMemoryModal(null);
    expect(document.querySelector('textarea[name="content"]').value).toBe("");
  });

  it("renders the Save submit button", () => {
    projectMemoryModal("x");
    const saveBtn = document.querySelector('form[data-form="memory"] button[type="submit"]');
    expect(saveBtn).not.toBeNull();
    expect(saveBtn.textContent.trim()).toBe("Save");
  });

  it("enables Clear when there is content", () => {
    projectMemoryModal("remember this");
    const clearBtn = document.querySelector('[data-action="clear-project-memory"]');
    expect(clearBtn.hasAttribute("disabled")).toBe(false);
    expect(clearBtn.textContent.trim()).toContain("Clear");
    // No gate reason when the action is available.
    expect(document.querySelector(".memory-foot-reason")).toBeNull();
  });

  it("shows a live character count", () => {
    const content = "x".repeat(1234);
    projectMemoryModal(content);
    const cap = document.querySelector(".memory-cap");
    expect(cap.textContent).toContain("1,234 chars");
  });

  it("flags content over the 8,192-char save cap", () => {
    projectMemoryModal("x".repeat(9000));
    const cap = document.querySelector(".memory-cap");
    expect(cap.textContent).toContain("over the 8,192 save cap");
  });

  it("warns past the INJECTION cap, long before the save cap", () => {
    // The retention bug this pins: 5,000 chars saves fine and reads as fully
    // remembered, yet only the first 2,600 reach a run. The editor has to say
    // so at the budget that actually loses the content.
    projectMemoryModal("x".repeat(5000));
    const cap = document.querySelector(".memory-cap");
    expect(cap.textContent).toContain("5,000 chars");
    expect(cap.textContent).toContain("only the first 2,600 reach the model");
    expect(cap.textContent).not.toContain("save cap");
  });

  it("stays quiet under the injection cap", () => {
    projectMemoryModal("x".repeat(2599));
    expect(document.querySelector(".memory-cap").textContent).toBe("2,599 chars");
  });

  it("renders the caps the server reported rather than client constants", () => {
    projectMemoryModal("x".repeat(3000), { saveCap: 5000, injectionCap: 1000 });
    const cap = document.querySelector(".memory-cap");
    expect(cap.textContent).toContain("only the first 1,000 reach the model");
    const note = document.querySelector(".memory-note");
    expect(note.textContent).toContain("Saved up to 5,000 characters");
    expect(note.textContent).toContain("only the first 1,000 reach the model");
    // At the server's save cap the refusal language replaces the retention one.
    resetMemoryDraft();
    projectMemoryModal("y".repeat(6000), { saveCap: 5000, injectionCap: 1000 });
    expect(document.querySelector(".memory-cap").textContent).toContain("over the 5,000 save cap");
  });

  it("keeps the default caps when the fetch reports none", () => {
    projectMemoryModal("x".repeat(5000), {});
    expect(document.querySelector(".memory-cap").textContent).toContain(
      "only the first 2,600 reach the model",
    );
  });

  it("escapes content so it can never inject markup into the textarea", () => {
    const content = "</textarea><script>alert(1)</script>";
    projectMemoryModal(content);
    // The textarea's value must be the literal text, not parsed as HTML.
    const ta = document.querySelector('textarea[name="content"]');
    expect(ta.value).toBe(content);
    expect(document.querySelector("#modalContent script")).toBeNull();
  });
});

describe("syncMemoryEditorLive — the counter tracks typing (R21)", () => {
  // The counter and Clear state must track typing. Rendering once from the
  // loaded draft alone would never show the over-cap warning,
  // yet Save truncates server-side, hiding silent data loss behind a stale
  // "56 chars" read.
  const type = (value) => {
    const ta = document.querySelector('textarea[name="content"]');
    ta.value = value;
    syncMemoryEditorLive(ta);
  };

  it("updates the counter as the operator types", () => {
    projectMemoryModal("short");
    type("x".repeat(1234));
    expect(document.querySelector(".memory-cap").textContent).toContain("1,234 chars");
    expect(document.querySelector(".memory-cap").textContent).not.toContain("over the");
  });

  it("flags typing past the 8,192-char save cap", () => {
    projectMemoryModal("short");
    type("y".repeat(9000));
    const cap = document.querySelector(".memory-cap");
    expect(cap.textContent).toContain("9,000 chars");
    expect(cap.textContent).toContain("over the 8,192 save cap");
  });

  it("clears the flag when the operator cuts back under the cap", () => {
    projectMemoryModal("x".repeat(9000));
    type("z".repeat(100));
    const cap = document.querySelector(".memory-cap");
    expect(cap.textContent).toContain("100 chars");
    expect(cap.textContent).not.toContain("over the");
  });

  it("mirrors the typed value into the draft so saves and re-renders agree", () => {
    projectMemoryModal("loaded");
    type("typed over the loaded content");
    expect(memoryDraftValue()).toBe("typed over the loaded content");
    // A re-render (e.g. after an unrelated refresh) keeps the typed text.
    projectMemoryModal("ignored — draft already loaded");
    expect(document.querySelector('textarea[name="content"]').value).toBe("typed over the loaded content");
  });

  it("enables Clear when typing into an empty editor", () => {
    projectMemoryModal("");
    const clearBtn = document.querySelector('[data-action="clear-project-memory"]');
    expect(clearBtn.hasAttribute("disabled")).toBe(true);
    type("now there is content");
    expect(clearBtn.hasAttribute("disabled")).toBe(false);
    // The "No memory to clear" gate reason hides with content on screen.
    expect(document.querySelector(".memory-foot-reason").style.display).toBe("none");
    type("   ");
    expect(clearBtn.hasAttribute("disabled")).toBe(true);
  });
});
