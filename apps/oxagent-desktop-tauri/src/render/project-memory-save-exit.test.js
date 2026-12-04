// Save/exit interaction test for the Project Memory modal (and the System
// Prompt modal, same root-cause fix).
//
// The #655 pattern: a save modal must actually SAVE and then close. A probe
// showed the Project Memory "Save" was a silent no-op — its submit handler read
// a `sessionId` parameter the submit dispatcher never passes (it passes `id`),
// so `if (!sessionId) return` bailed before the gateway call. The System Prompt
// modal had the identical defect. These tests walk the save end to end (real DOM
// clicks + form submits through the action handlers) and assert the PUT fires
// and the dialog closes, plus the cap warning and the draft-reset-on-close
// contract.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { projectMemoryModal, systemPromptModal, closeModal, memoryDraftValue, resetMemoryDraft } from "../render.js";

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

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) closeModal();
  state.selectedSessionId = "sess-1";
  // Reset the module-local draft so each test's content is adopted fresh.
  resetMemoryDraft();
});

describe("Project Memory modal — save/exit", () => {
  it("Save sends the PUT and closes the dialog", async () => {
    stubGateway({ "/api/v1/sessions/sess-1/memory": "{}" });
    projectMemoryModal("decisions: use Rust");
    const form = document.querySelector('[data-form="memory"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="content"]').value = "decisions: use Rust";

    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();

    expect(invokeMock.mock.calls.some(([, options]) => options?.path === "/api/v1/sessions/sess-1/memory" && options?.method === "PUT")).toBe(true);
    expect(modal.open).toBe(false);
  });

  it("× closes the dialog and resets the module draft", async () => {
    projectMemoryModal("stale draft");
    expect(modal.open).toBe(true);
    expect(memoryDraftValue()).toBe("stale draft");

    document.querySelector('[data-action="close-modal"]').click();
    await flush();

    expect(modal.open).toBe(false);
    // registerOnModalClose(resetMemoryDraft) ran via closeModalGuarded.
    expect(memoryDraftValue()).toBe("");
  });

  it("over-cap content shows the 8,192 save-cap warning", async () => {
    projectMemoryModal("x".repeat(9000));
    expect(document.querySelector(".memory-cap").textContent).toContain("over the 8,192 save cap");
  });
});

describe("System Prompt modal — save (same #655-era param bug)", () => {
  it("Save sends the PUT and closes the dialog", async () => {
    stubGateway({ "/api/v1/sessions/sess-1/system-prompt": "{}" });
    systemPromptModal({ current: null, sessionId: "sess-1", presets: [] });
    const form = document.querySelector('[data-form="system-prompt"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="system_prompt"]').value = "Be concise.";

    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();

    expect(invokeMock.mock.calls.some(([, options]) => options?.path === "/api/v1/sessions/sess-1/system-prompt" && options?.method === "PATCH")).toBe(true);
    expect(modal.open).toBe(false);
  });
});
