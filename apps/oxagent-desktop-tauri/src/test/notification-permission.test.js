// The banner channel's dead end, surfaced where the noise-floor contracts
// live (F-DEL-35). c33/c34 gave the two walk-back moments a durable OS-banner
// channel — both dead on arrival when notification permission is denied,
// because the first-send request swallows its answer. The Mute card is the
// one surface that already names the OS banner, so a denied permission shows
// there: the desc states the effect (a backgrounded window won't hear about a
// finish or an ask) and the path back (System Settings). Reads at render
// time, so flipping the OS setting is reflected by the next Settings open.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state } from "./_harness.js";
import "../actions.js";

async function renderBasicSettings() {
  const { settingsModal } = await import("../render/providers.js");
  state.settingsTab = "basic";
  settingsModal();
}

function muteDesc() {
  const card = [...document.querySelectorAll(".settings-card")].find(
    (c) => c.querySelector("strong")?.textContent === "Mute",
  );
  expect(card, "the Mute card renders").not.toBeNull();
  return card.querySelector("small").textContent;
}

beforeEach(() => {
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

afterEach(() => vi.unstubAllGlobals());

describe("the Mute card reports a blocked banner channel", () => {
  it("names the dead end when permission is denied", async () => {
    vi.stubGlobal("Notification", { permission: "denied" });
    await renderBasicSettings();
    const desc = muteDesc();
    expect(desc).toContain("Banners are blocked");
    expect(desc).toContain("backgrounded window won't hear");
    expect(desc).toContain("System Settings");
  });

  it("stays silent while the channel can still open (granted)", async () => {
    vi.stubGlobal("Notification", { permission: "granted" });
    await renderBasicSettings();
    expect(muteDesc()).not.toContain("Banners are blocked");
  });

  it("stays silent before the first ask (default)", async () => {
    vi.stubGlobal("Notification", { permission: "default" });
    await renderBasicSettings();
    expect(muteDesc()).not.toContain("Banners are blocked");
  });

  it("stays silent where the Notification API does not exist", async () => {
    vi.stubGlobal("Notification", undefined);
    await renderBasicSettings();
    expect(muteDesc()).not.toContain("Banners are blocked");
  });
});
