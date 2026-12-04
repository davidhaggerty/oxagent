// Settings → Advanced drill-down return stack (combined program §6, WS-D PR 1).
//
// The three Power surfaces — Auto Routing (Auto Settings), Swarm Settings
// (the Workers screen), Archived Threads — swap the app's single <dialog>, so
// without a drill-down layer the way back is lost: reopening Settings resets
// to Basic, and visiting two surfaces costs ~5 clicks. Each therefore opens
// as a drill-down over the still-open Settings dialog with a return control
// naming its destination; Back carries the unchanged close-modal action, so
// ×, Esc, and a
// backdrop click all funnel through the same pop and land on Settings with the
// Advanced tab still active. Reached from a chat-surface hint row there is no
// dialog to return to, so the surface opens at the top level with no Back
// control.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, modal, invokeMock } from "./_harness.js"; // mounts the shell DOM first
import "../actions.js"; // then wire the global delegated listeners (the ×/Esc funnels)
import { clicks as shellClicks, submits as shellSubmits } from "../actions/shell.js";
import { clicks as sessionClicks } from "../actions/sessions.js";
import { settingsModal } from "../render/providers.js";
import { closeModal } from "../render/_internal.js";

const AUTO_SETTINGS = {
  engine: "prompt",
  prefer_local: true,
  enabled: true,
  cohort: { members: [] },
  available_agents: [],
};

beforeEach(() => {
  invokeMock.mockReset().mockResolvedValue({});
  // closeModal (not the raw dialog close) drains any return layer a previous
  // test left pushed — the layer stack is module state in _internal.js.
  for (let i = 0; i < 8 && modal.open; i++) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
  state.settingsTab = "advanced";
  state.routerSettings = { ...AUTO_SETTINGS };
  state.gatewaySettings = {};
  state.recoverySettings = null;
  state.providerConfig = null;
  state.swarmConfig = { max_workers: 8 };
  state.providers = [];
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.archivedSessions = [];
  state.archiveFilter = "";
});

// The live modal header's state: what the operator can see and click.
function dialogState() {
  const dialog = document.querySelector("#modal[open]");
  const advancedTab = dialog?.querySelector('[data-action="settings-tab"][data-tab="advanced"]');
  return {
    open: Boolean(dialog),
    title: dialog?.querySelector("#modalTitle")?.textContent?.trim() || "",
    back: dialog?.querySelector(".modal-back")?.textContent?.trim() || "",
    advancedActive: advancedTab?.getAttribute("aria-selected") === "true",
    hasAdvancedTab: Boolean(advancedTab),
  };
}

// Mount the real Settings modal on its Advanced tab — where the Power surfaces
// live.
function openSettingsAdvanced() {
  state.settingsTab = "advanced";
  settingsModal();
  const opened = dialogState();
  expect(opened.open).toBe(true);
  expect(opened.hasAdvancedTab).toBe(true);
  expect(opened.advancedActive).toBe(true);
}

const DRILLDOWNS = [
  {
    surface: "Auto Routing",
    title: "Auto Settings",
    open: () => shellClicks["auto-settings"](),
  },
  {
    surface: "Swarm Settings",
    title: "Workers",
    open: () => shellClicks["swarm-settings"](),
  },
  {
    surface: "Archived Threads",
    title: "Archived Threads",
    open: () => sessionClicks["show-archive"](),
  },
];

describe("Settings → Advanced drill-downs return to Settings", () => {
  for (const drill of DRILLDOWNS) {
    it(`${drill.surface}: opens with a labeled return control, and Back lands on Advanced`, () => {
      openSettingsAdvanced();
      drill.open();

      const opened = dialogState();
      expect(opened.back).toBe("← Back to Settings");
      expect(opened.title).toBe(drill.title);
      expect(opened.hasAdvancedTab).toBe(false); // the drill-down replaced Settings

      document.querySelector("#modal[open] .modal-back").click();

      const returned = dialogState();
      expect(returned.open).toBe(true);
      expect(modal.open).toBe(true);
      expect(returned.title).toBe("Settings");
      expect(returned.hasAdvancedTab).toBe(true);
      expect(returned.advancedActive).toBe(true);
      expect(returned.back).toBe("");
    });

    it(`${drill.surface}: Esc (the cancel funnel) pops the layer like ×`, () => {
      openSettingsAdvanced();
      drill.open();
      expect(dialogState().back).toBe("← Back to Settings");

      // Native <dialog> Escape: the same funnel × and the backdrop use.
      modal.dispatchEvent(new Event("cancel"));

      const returned = dialogState();
      expect(modal.open).toBe(true);
      expect(returned.title).toBe("Settings");
      expect(returned.advancedActive).toBe(true);
    });
  }

  it("opens at the top level with no Back control when no dialog is up", () => {
    // Auto's hint row ("Configure Auto…") and the composer's Swarm toggle reach
    // these surfaces with no modal open: nothing to return to, so no Back
    // control and × closes the dialog as before.
    if (modal.open) modal.close();
    shellClicks["auto-settings"]();

    const opened = dialogState();
    expect(opened.back).toBe("");
    expect(opened.title).toBe("Auto Settings");

    document.querySelector('#modal[open] [data-action="close-modal"]').click();
    expect(modal.open).toBe(false);
  });

  it("saving inside Auto settings pops back to Settings", async () => {
    openSettingsAdvanced();
    shellClicks["auto-settings"]();
    const form = document.querySelector('[data-form="auto-settings"]');
    expect(form).not.toBeNull();

    shellSubmits["auto-settings"]({ form });

    // The submit's mutate chain (PATCH → refresh → closeModal) is fire-and-
    // forget, so the pop lands a turn later.
    await vi.waitFor(() => {
      expect(dialogState().title).toBe("Settings");
    });
    const returned = dialogState();
    expect(modal.open).toBe(true);
    expect(returned.advancedActive).toBe(true);
  });
});

describe("Providers… drill-ins return to the surface that opened them", () => {
  it("Auto Settings → Providers… → × returns to Auto Settings", () => {
    openSettingsAdvanced();
    shellClicks["auto-settings"]();
    // The roster's fix-link names the modal it lives in.
    const link = document.querySelector('#modal[open] [data-action="providers"][data-return="auto-settings"]');
    expect(link).not.toBeNull();
    link.click();

    // No configured providers, so the surface opens on its Add Provider form.
    expect(dialogState().title).toBe("Providers");
    expect(dialogState().hasAdvancedTab).toBe(false);

    document.querySelector('#modal[open] [data-action="close-modal"]').click();

    const returned = dialogState();
    expect(modal.open).toBe(true);
    expect(returned.title).toBe("Auto Settings");
    expect(returned.back).toBe("← Back to Settings"); // its own return layer survived
  });

  it("Workers (Swarm Settings) → Providers… → × returns to the Workers screen", () => {
    openSettingsAdvanced();
    shellClicks["swarm-settings"]();
    const link = document.querySelector('#modal[open] [data-action="providers"][data-return="swarm-settings"]');
    expect(link).not.toBeNull();
    link.click();

    // No configured providers, so the surface opens on its Add Provider form.
    expect(dialogState().title).toBe("Providers");

    document.querySelector('#modal[open] [data-action="close-modal"]').click();

    const returned = dialogState();
    expect(modal.open).toBe(true);
    expect(returned.title).toBe("Workers");
    expect(returned.back).toBe("← Back to Settings");
  });

  it("opens at the top level with no return layer from a chat-surface link", () => {
    // The gear menu's Providers… item and the empty-chat CTA carry no
    // `data-return`: nothing to push, so × closes the dialog.
    if (modal.open) modal.close();
    shellClicks["providers"]({ target: null });

    expect(dialogState().title).toBe("Providers");
    document.querySelector('#modal[open] [data-action="close-modal"]').click();
    expect(modal.open).toBe(false);
  });
});
