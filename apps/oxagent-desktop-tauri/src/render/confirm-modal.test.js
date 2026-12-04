// Tests for confirmModal's bodyHtml slot — the unescaped rich-content channel
// used by the update-confirm dialog to render release notes as formatted HTML
// instead of escaped literal text.
//
// What we verify:
//   - `message` is always escaped (a string with markup shows as literal text).
//   - `bodyHtml` renders unescaped below the message.
//   - omitting bodyHtml leaves the confirm body unchanged (back-compat).

import { describe, it, expect, beforeEach } from "vitest";
import { modal } from "../test/_harness.js";
import { confirmModal, closeModal } from "./_internal.js";

beforeEach(() => {
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
});

describe("confirmModal — bodyHtml slot", () => {
  it("escapes the message (markup is shown as literal text)", () => {
    confirmModal({ title: "Test", message: "<b>hi</b>" });
    // The message paragraph contains the escaped markup, not a rendered <b>.
    const p = document.querySelector("#modalContent .confirm-body p");
    expect(p).not.toBeNull();
    expect(p.innerHTML).toContain("&lt;b&gt;");
    expect(p.querySelector("b")).toBeNull();
  });

  it("renders bodyHtml as unescaped content below the message", () => {
    confirmModal({
      title: "Update to 1.2.3",
      message: "A new version is available.",
      bodyHtml: `<div class="release-notes"><strong>Highlights:</strong> bug fixes</div>`,
    });
    const notes = document.querySelector("#modalContent .release-notes");
    expect(notes).not.toBeNull();
    // The <strong> rendered as a real element, not escaped text.
    expect(notes.querySelector("strong")).not.toBeNull();
    expect(notes.querySelector("strong").textContent).toBe("Highlights:");
  });

  it("omits the bodyHtml slot entirely when not provided (back-compat)", () => {
    confirmModal({ title: "Delete?", message: "Sure?", destructive: true });
    // No extra content div between the confirm-body and the actions.
    const form = document.querySelector('#modalContent form[data-form="confirm"]');
    expect(form).not.toBeNull();
    expect(form.querySelector(".release-notes")).toBeNull();
    expect(form.querySelector(".confirm-body")).not.toBeNull();
  });
});
