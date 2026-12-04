// Fork chip navigation: clicking the
// thread-rail fork chip jumps to the SOURCE thread, and the row button's own
// activation must NOT re-select the fork on top of it. This mounts the real
// delegation chain (actions.js document listeners + the shared select-session
// handler) with the chip rendered by renderSidebar, so the wiring under test
// is the actual capture-phase listener, not a direct clicks-map call.

import { beforeEach, describe, expect, it, vi } from "vitest";
import { invokeMock, modal, state } from "../test/_harness.js";

const SOURCE_ID = "session-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue(null);
  state.error = null;
  if (modal.open) modal.close();
});

async function mountWithFork() {
  const { renderSidebar } = await import("../render/nav.js");
  await import("../actions.js"); // binds the delegated listeners under test
  state.sessions = [
    {
      session_id: "fork-1", title: "Debug run (fork)", project_root: "", updated_at: "2026-08-25T00:00:00Z",
      preview: "p", message_count: 2, forked_from: SOURCE_ID, forked_from_title: "Debug run",
    },
    {
      session_id: "source-1", title: "Debug run", project_root: "", updated_at: "2026-08-25T00:00:00Z",
      preview: "p", message_count: 5,
    },
  ];
  state.search = "";
  state.pinnedProjects = new Set();
  state.collapsedProviderGroups = new Set();
  state.sidebarThreadCapsOpen = new Set();
  state.messageHits = [];
  state.messageSearchQuery = "";
  state.messageSearching = false;
  state.loading = false;
  state.sidebarMode = "threads";
  state.centerTab = "chat";
  state.selectedSessionId = "fork-1";
  renderSidebar();
  return document.querySelector('.thread-card[data-session="fork-1"] .thread-card-fork');
}

describe("fork chip jumps to the source thread", () => {
  it("mouse click selects the SOURCE, and the row button never activates", async () => {
    const chip = await mountWithFork();
    const rowButton = chip.closest(".thread-card-body");
    let buttonActivations = 0;
    rowButton.addEventListener("click", () => { buttonActivations += 1; });

    chip.click();

    // The chip's dispatch already ran synchronously (capture phase).
    expect(state.selectedSessionId).toBe(SOURCE_ID);
    // The capture listener stopped propagation before the click could reach
    // the row's <button> — no synthesized second select of the fork itself.
    expect(buttonActivations).toBe(0);
  });

  it("click on the chip's inner label span resolves to the chip too", async () => {
    const chip = await mountWithFork();
    const label = chip.querySelector(".thread-card-fork-label");
    label.click();
    expect(state.selectedSessionId).toBe(SOURCE_ID);
  });

  it("Enter on the focused chip jumps to the source (keyboard parity)", async () => {
    const chip = await mountWithFork();
    chip.focus();
    chip.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    expect(state.selectedSessionId).toBe(SOURCE_ID);
  });
});