import { afterEach, describe, expect, it, vi } from "vitest";
import { modal, state } from "./_harness.js";
import { closeModal } from "../render/_internal.js";
import { settingsModal } from "../render/providers.js";

function openUpdatesCard() {
  state.settingsTab = "basic";
  settingsModal();
  return [...modal.querySelectorAll(".settings-card")].find(
    (card) => card.querySelector("strong")?.textContent === "Updates",
  );
}

afterEach(() => {
  closeModal();
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
});

describe("Settings → Updates", () => {
  it.each([
    ["source build", undefined, {}],
    ["browser", "true", { webShim: true }],
    ["explicitly disabled build", "false", {}],
  ])("disables the check in a %s and explains why", (_label, flag, bridge) => {
    vi.stubEnv("VITE_OXAGENT_UPDATER_ENABLED", flag);
    vi.stubGlobal("__TAURI_INTERNALS__", bridge);
    const card = openUpdatesCard();
    const button = card.querySelector("button");
    expect(button.disabled).toBe(true);
    expect(button.hasAttribute("data-action")).toBe(false);
    expect(card.textContent).toContain("Automatic updates aren’t available in this build.");
  });

  it("exposes the update action in an opted-in desktop build", () => {
    vi.stubEnv("VITE_OXAGENT_UPDATER_ENABLED", "true");
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    const card = openUpdatesCard();
    const button = card.querySelector("button");
    expect(button.disabled).toBe(false);
    expect(button.dataset.action).toBe("check-for-updates");
    expect(card.textContent).not.toContain("aren’t available");
  });
});
