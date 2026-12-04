// The completion-sound preference (Settings → Basic): the "agent stopped"
// chime is Off / When unfocused (default) / Always. The toggle persists, the
// open Settings modal's segment re-syncs in place (no re-render steals
// focus), and switching a non-Off mode on plays the done chime once — an
// audible preview whose click is also the user gesture that unlocks the
// AudioContext.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state } from "../test/_harness.js";
import { applyCompletionSound } from "../state.js";
import { resetAudioContextForTest } from "../state/sounds.js";
import "../actions.js";

const contexts = [];

class MockAudioContext {
  constructor() {
    this.state = "running";
    this.currentTime = 0;
    this.destination = { role: "destination" };
    contexts.push(this);
  }
  resume() {
    this.state = "running";
    return Promise.resolve();
  }
  createOscillator() {
    return {
      type: "",
      frequency: { value: 0 },
      start() {},
      stop() {},
      connect(destination) {
        return destination;
      },
    };
  }
  createGain() {
    return {
      gain: { setValueAtTime() {}, exponentialRampToValueAtTime() {} },
      connect(destination) {
        return destination;
      },
    };
  }
}

beforeEach(() => {
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
  contexts.length = 0;
  resetAudioContextForTest();
  vi.stubGlobal("AudioContext", MockAudioContext);
});

afterEach(() => {
  applyCompletionSound("unfocused");
  resetAudioContextForTest();
  vi.unstubAllGlobals();
});

async function openBasicSettings() {
  const { settingsModal } = await import("./providers.js");
  state.settingsTab = "basic";
  settingsModal();
}

describe("completion sound preference", () => {
  it("defaults to when-unfocused", () => {
    expect(state.completionSound).toBe("unfocused");
  });

  it("renders the three-way segment with the active mode lit", async () => {
    await openBasicSettings();
    const segment = document.querySelector(".completion-sound-segment");
    expect(segment).not.toBeNull();
    const active = segment.querySelector(".active");
    expect(active.dataset.mode).toBe("unfocused");
    expect(segment.querySelectorAll("[data-mode]")).toHaveLength(3);
  });

  it("switches to always: persists, re-syncs the segment, and previews the chime", async () => {
    await openBasicSettings();
    const alwaysBtn = document.querySelector('.completion-sound-segment [data-mode="always"]');
    alwaysBtn.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    expect(state.completionSound).toBe("always");
    expect(localStorage.getItem("oxagent.completionSound")).toBe("always");
    expect(alwaysBtn.classList.contains("active")).toBe(true);
    expect(
      document.querySelector('.completion-sound-segment [data-mode="unfocused"]').classList.contains("active"),
    ).toBe(false);
    // The preview chime played — and the click was the gesture that unlocked it.
    expect(contexts).toHaveLength(1);
  });

  it("switches to off: persists, re-syncs, and stays silent", async () => {
    await openBasicSettings();
    const offBtn = document.querySelector('.completion-sound-segment [data-mode="off"]');
    offBtn.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    expect(state.completionSound).toBe("off");
    expect(localStorage.getItem("oxagent.completionSound")).toBe("off");
    expect(offBtn.classList.contains("active")).toBe(true);
    expect(contexts).toHaveLength(0);
  });

  it("coerces unknown stored values back to when-unfocused", () => {
    applyCompletionSound("bogus");
    expect(state.completionSound).toBe("unfocused");
  });
});
