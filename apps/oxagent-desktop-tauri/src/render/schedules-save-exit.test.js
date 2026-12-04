// Save/exit interaction test for the Scheduled Tasks modal.
// The #655 pattern: a save must keep the dialog's contract honest — the
// Scheduled Tasks modal is a single modal with an inline create form, and
// creating a schedule must re-render the list IN PLACE (dialog stays open),
// never close out from under the operator. These tests walk the flow end to end
// (real DOM clicks + form submits through the action handlers) and lock that
// behavior, plus the top-level close path.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { schedulesModal, closeModal } from "../render.js";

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

const CREATED = { id: "sch-1", title: "Morning brief", schedule: "30 8 * * *", delivery: "task", enabled: true };

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) closeModal();
  state.selectedSessionId = "sess-1";
});

describe("Scheduled Tasks modal — create saves in place; exit closes", () => {
  it("creating a schedule keeps the modal open and shows the new row", async () => {
    stubGateway({ "/api/v1/sessions/sess-1/schedules": JSON.stringify({ schedules: [CREATED] }) });
    schedulesModal([], { sessionId: "sess-1" });
    expect(modal.open).toBe(true);

    const form = document.querySelector('[data-form="schedule-create"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="title"]').value = "Morning brief";
    form.querySelector('[name="prompt"]').value = "Summarize.";
    form.querySelector('[name="schedule"]').value = "30 8 * * *";

    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();

    expect(invokeMock.mock.calls.some(([, options]) => options?.path?.includes("/api/v1/sessions/sess-1/schedules") && options?.method === "POST")).toBe(true);
    // The modal stays open and the new row is rendered in place.
    expect(modal.open).toBe(true);
    expect(document.querySelector('[data-action="schedule-delete"][data-schedule="sch-1"]')).not.toBeNull();
  });

  it("the create form marks its fields required (honest-state contract)", async () => {
    schedulesModal([], { sessionId: "sess-1" });
    const form = document.querySelector('[data-form="schedule-create"]');
    expect(form.querySelector('[name="title"]').hasAttribute("required")).toBe(true);
    expect(form.querySelector('[name="prompt"]').hasAttribute("required")).toBe(true);
    expect(form.querySelector('[name="schedule"]').hasAttribute("required")).toBe(true);
  });

  it("× closes the dialog", async () => {
    schedulesModal([], { sessionId: "sess-1" });
    expect(modal.open).toBe(true);
    document.querySelector('[data-action="close-modal"]').click();
    await flush();
    expect(modal.open).toBe(false);
  });
});
