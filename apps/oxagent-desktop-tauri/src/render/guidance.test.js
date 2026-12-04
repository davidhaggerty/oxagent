// Tests for the Guidance modal (render/guidance.js): entries render name +
// guidance text + tags, the empty state is honest, and strings escape.

import { describe, it, expect, beforeEach } from "vitest";
import { modal } from "../test/_harness.js";
import { guidanceModal } from "./guidance.js";
import { closeModal } from "./_internal.js";

beforeEach(() => {
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
});

describe("guidanceModal", () => {
  it("lists every entry with name, guidance text, and tags", () => {
    guidanceModal([
      { id: "g-1", name: "Style", guidance: "Be terse in replies.", tags: ["style", "terse"] },
      { id: "g-2", name: "Scope", guidance: "Stay in the workspace.", tags: [] },
    ], { sessionId: "s1" });
    const content = modal.querySelector("#modalContent");
    expect(content.textContent).toContain("2 guidance entries");
    const rows = content.querySelectorAll(".guidance-row");
    expect(rows.length).toBe(2);
    expect(rows[0].textContent).toContain("Style");
    expect(rows[0].textContent).toContain("Be terse in replies.");
    expect(rows[0].textContent).toContain("style · terse");
    expect(rows[1].querySelector(".guidance-tags")).toBeNull();
  });

  it("renders the empty state honestly", () => {
    guidanceModal([], { sessionId: "s1" });
    expect(modal.querySelector("#modalContent").textContent).toContain("No guidance entries");
  });

  it("escapes entry text", () => {
    guidanceModal([{ id: "g-1", name: "<img src=x onerror=alert(1)>", guidance: "<b>hi</b>", tags: [] }]);
    const content = modal.querySelector("#modalContent");
    expect(content.querySelector("img")).toBeNull();
    expect(content.querySelector(".guidance-row strong").textContent).toBe("<img src=x onerror=alert(1)>");
    expect(content.querySelector(".guidance-text").textContent).toBe("<b>hi</b>");
  });
});

describe("guidance-add form (card 93)", () => {
  it("renders the Add form with name, guidance, and tags fields", () => {
    guidanceModal([], { sessionId: "s1" });
    const form = modal.querySelector('#modalContent form[data-form="guidance-add"]');
    expect(form).not.toBeNull();
    expect(form.querySelector('input[name="name"]')).not.toBeNull();
    expect(form.querySelector('textarea[name="guidance"]')).not.toBeNull();
    expect(form.querySelector('input[name="tags"]')).not.toBeNull();
    expect(form.querySelector('input[name="session_id"]').value).toBe("s1");
    expect(form.querySelector('button[type="submit"]').textContent).toBe("Add Guidance");
  });
});
