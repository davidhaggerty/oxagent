// Save/exit interaction test for the Skills View → Edit drill-down.
// Modal return-layer contract: a nested surface must
// RETURN to its parent with the dialog still open. The skills View's "Edit"
// form must keep a return layer — saving must never drop
// the whole dialog back to the Skills page. These tests walk the
// flow end to end (real DOM clicks + form submits through the action handlers)
// and assert that saving OR cancelling the edit returns to the still-open View.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { skillViewModal, closeModal } from "../render.js";

function stubGateway(routes) {
  invokeMock.mockImplementation((cmd, options) => {
    const path = options?.path || "";
    for (const fragment of Object.keys(routes)) {
      if (path.includes(fragment)) {
        return Promise.resolve(typeof routes[fragment] === "string" ? routes[fragment] : JSON.stringify(routes[fragment]));
      }
    }
    return Promise.resolve("{}");
  });
}
function flush() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

const SKILL = { name: "my-skill", description: "d", instructions: "body", license: "", compatibility: "" };

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) closeModal();
});

describe("Skills View → Edit follows the #655 return-layer contract", () => {
  it("opens the edit form nested over the View (dialog stays open)", async () => {
    skillViewModal(SKILL);
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle").textContent).toContain("my-skill");
    const editBtn = document.querySelector('[data-action="edit-skill"]');
    expect(editBtn).not.toBeNull();

    stubGateway({ "/api/v1/skills/my-skill": JSON.stringify({ skill: SKILL }) });
    editBtn.click();
    await flush();
    expect(modal.open).toBe(true);
    expect(document.querySelector('[data-form="skill"]')).not.toBeNull();
  });

  it("× on the edit form returns to the View (dialog stays open)", async () => {
    skillViewModal(SKILL);
    stubGateway({ "/api/v1/skills/my-skill": JSON.stringify({ skill: SKILL }) });
    document.querySelector('[data-action="edit-skill"]').click();
    await flush();
    expect(document.querySelector('[data-form="skill"]')).not.toBeNull();

    document.querySelector('[data-action="close-modal"]').click();
    await flush();

    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle").textContent).toContain("my-skill");
    expect(document.querySelector('[data-form="skill"]')).toBeNull();
  });

  it("saving the edit returns to the View with the dialog still open", async () => {
    stubGateway({
      "/api/v1/skills/my-skill": JSON.stringify({ skill: SKILL }),
      "/api/v1/skills": "[]",
    });
    skillViewModal(SKILL);
    document.querySelector('[data-action="edit-skill"]').click();
    await flush();
    const form = document.querySelector('[data-form="skill"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="description"]').value = "updated description";

    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();

    expect(invokeMock.mock.calls.some(([, options]) => options?.path?.includes("/api/v1/skills/my-skill"))).toBe(true);
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle").textContent).toContain("my-skill");
    expect(document.querySelector('[data-form="skill"]')).toBeNull();
  });
});
