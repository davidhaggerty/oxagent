// Tests for the benchmark-editor discard guard (closeModalGuarded in
// actions/_internal.js). The guard prevents a stray backdrop/Escape/× from
// silently discarding an in-progress benchmark suite.
//
// The key regression this covers: the old guard called confirmModal(), which
// overwrites modalContent.innerHTML — destroying the editor form's live DOM
// (including the user's unsaved input values) BEFORE the user decided. If they
// cancelled, the editor was gone and the edits were silently lost. The guard
// now uses the native window.confirm(), which doesn't touch the DOM.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, modal } from "./_harness.js";

beforeEach(() => {
  // Reset the modal + editor state.
  if (modal.open) modal.close();
  document.querySelector("#modalContent").innerHTML = "";
  state.toasts = [];
});

describe("closeModalGuarded — benchmark editor discard guard", () => {
  it("closes immediately when no benchmark editor is open", async () => {
    const { closeModalGuarded } = await import("../actions/_internal.js");
    const { showModal } = await import("../render/_internal.js");
    // Open a non-benchmark modal (e.g. rename).
    showModal(`<section class="modal-sheet"><form data-form="rename"><input /></form></section>`);
    expect(modal.open).toBe(true);

    closeModalGuarded();
    // Closed without any confirm — no editor to guard.
    expect(modal.open).toBe(false);
  });

  it("preserves the editor form when the user cancels the discard confirm", async () => {
    const { closeModalGuarded, markBenchmarkEditorDirty } = await import("../actions/_internal.js");
    const { showModal } = await import("../render/_internal.js");

    // Open a benchmark editor with some user input.
    showModal(`<section class="modal-sheet"><form data-form="benchmark">
      <input name="title" value="My Suite" />
      <textarea name="desc">In-progress edits the user typed</textarea>
    </form></section>`);
    markBenchmarkEditorDirty();
    expect(modal.open).toBe(true);

    // User says "no" to the discard confirm — the native dialog doesn't touch
    // the DOM, so the form survives intact.
    const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(false);
    closeModalGuarded();
    expect(confirmSpy).toHaveBeenCalled();
    // The modal is still open and the form content is preserved.
    expect(modal.open).toBe(true);
    const form = document.querySelector('[data-form="benchmark"]');
    expect(form).not.toBeNull();
    expect(form.querySelector("textarea").value).toBe("In-progress edits the user typed");
    confirmSpy.mockRestore();
  });

  it("discards and closes when the user confirms the discard", async () => {
    const { closeModalGuarded, markBenchmarkEditorDirty } = await import("../actions/_internal.js");
    const { showModal } = await import("../render/_internal.js");

    showModal(`<section class="modal-sheet"><form data-form="benchmark">
      <input name="title" value="My Suite" />
    </form></section>`);
    markBenchmarkEditorDirty();

    const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(true);
    closeModalGuarded();
    expect(confirmSpy).toHaveBeenCalled();
    expect(modal.open).toBe(false);
    confirmSpy.mockRestore();
  });
});
