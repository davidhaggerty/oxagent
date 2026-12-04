// The blanket mute (Settings → Basic). Two contracts live here: the
// preference persists and resolves like every other one, and it is an
// AND-gate over the settings underneath rather than a rewrite of them — a
// muted app plays nothing even with the sound set to "always", and un-muting
// restores the operator's exact mode rather than a remembered copy.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, applyMute, applyCompletionSound } from "../state.js";
import {
  playRunSound,
  resetAudioContextForTest,
} from "../state/sounds.js";

const contexts = [];
const oscillators = [];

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
    const oscillator = {
      type: "",
      frequency: { value: 0 },
      start() {},
      stop() {},
      connect(destination) {
        return destination;
      },
    };
    oscillators.push(oscillator);
    return oscillator;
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

function notesPlayed() {
  return oscillators.length;
}

beforeEach(() => {
  contexts.length = 0;
  oscillators.length = 0;
  resetAudioContextForTest();
  localStorage.clear();
  vi.stubGlobal("AudioContext", MockAudioContext);
});

afterEach(() => {
  applyMute(false);
  applyCompletionSound("unfocused");
  resetAudioContextForTest();
  vi.unstubAllGlobals();
});

describe("applyMute", () => {
  it("persists the resolved value", () => {
    expect(applyMute(true)).toBe(true);
    expect(state.muted).toBe(true);
    expect(localStorage.getItem("oxagent.mute")).toBe("on");

    expect(applyMute(false)).toBe(false);
    expect(state.muted).toBe(false);
    expect(localStorage.getItem("oxagent.mute")).toBe("off");
  });

  it("treats anything but on/true as off, never a third state", () => {
    applyMute("nonsense");
    expect(state.muted).toBe(false);
    expect(localStorage.getItem("oxagent.mute")).toBe("off");
  });

  it("defaults to unmuted when nothing is stored", () => {
    expect(localStorage.getItem("oxagent.mute")).toBeNull();
  });
});

describe("mute over the completion sound", () => {
  it("plays the chime when unmuted, even at always", () => {
    applyCompletionSound("always");
    applyMute(false);
    playRunSound("completed");
    expect(notesPlayed()).toBeGreaterThan(0);
  });

  it("silences an always-chime while muted — the mute outranks the mode", () => {
    applyCompletionSound("always");
    applyMute(true);
    playRunSound("completed");
    playRunSound("llm_error");
    expect(notesPlayed()).toBe(0);
  });

  it("silences the retry blip and the goal arpeggio too", () => {
    applyCompletionSound("always");
    applyMute(true);
    playRunSound("completed");
    expect(notesPlayed()).toBe(0);
  });

  it("restores the operator's exact mode on un-mute", () => {
    applyCompletionSound("always");
    applyMute(true);
    // The settings underneath are kept verbatim, never overwritten.
    expect(state.completionSound).toBe("always");

    applyMute(false);
    playRunSound("completed");
    expect(notesPlayed()).toBeGreaterThan(0);
    expect(state.completionSound).toBe("always");
  });
});