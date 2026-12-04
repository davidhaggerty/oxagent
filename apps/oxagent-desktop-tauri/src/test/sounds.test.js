// The completion-sound synth (state/sounds.js): a stubbed AudioContext stands
// in for the webview's, and the tests pin the preference gating (off / when
// unfocused / always), the per-event note choice (done chime vs error tone vs
// the retry blip and its throttle vs the goal arpeggio vs the approval ask
// chime and its coalescing window), and that an AudioContext failure can never
// break the caller — the playback paths ride on run completion, goal events,
// and approval requests.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, applyCompletionSound, applyMute } from "../state.js";
import {
  playRunSound,
  playRetryBlip,
  playApprovalSound,
  playGoalCompleteSound,
  primeAudioContext,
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

function installMockAudioContext() {
  vi.stubGlobal("AudioContext", MockAudioContext);
}

beforeEach(() => {
  contexts.length = 0;
  oscillators.length = 0;
  resetAudioContextForTest();
  localStorage.clear();
  document.documentElement.removeAttribute("data-window-inactive");
});

afterEach(() => {
  applyCompletionSound("unfocused");
  applyMute(false);
  resetAudioContextForTest();
  vi.unstubAllGlobals();
});

function setWindowInactive(inactive) {
  document.documentElement.toggleAttribute("data-window-inactive", inactive);
}

describe("applyCompletionSound", () => {
  it("defaults to unfocused at module init", () => {
    expect(state.completionSound).toBe("unfocused");
  });

  it("persists the chosen mode", () => {
    applyCompletionSound("always");
    expect(state.completionSound).toBe("always");
    expect(localStorage.getItem("oxagent.completionSound")).toBe("always");
    applyCompletionSound("off");
    expect(state.completionSound).toBe("off");
    expect(localStorage.getItem("oxagent.completionSound")).toBe("off");
  });

  it("coerces unknown values back to unfocused", () => {
    applyCompletionSound("bogus");
    expect(state.completionSound).toBe("unfocused");
    expect(localStorage.getItem("oxagent.completionSound")).toBe("unfocused");
  });
});

describe("playback gating", () => {
  it("off never constructs an AudioContext, even unfocused", () => {
    applyCompletionSound("off");
    setWindowInactive(true);
    installMockAudioContext();
    playRunSound("completed");
    expect(contexts).toHaveLength(0);
  });

  it("unfocused stays silent while the window is frontmost", () => {
    applyCompletionSound("unfocused");
    setWindowInactive(false);
    installMockAudioContext();
    playRunSound("completed");
    expect(contexts).toHaveLength(0);
  });

  it("unfocused plays when the window is not frontmost", () => {
    applyCompletionSound("unfocused");
    setWindowInactive(true);
    installMockAudioContext();
    playRunSound("completed");
    expect(contexts).toHaveLength(1);
    expect(oscillators.map((oscillator) => oscillator.frequency.value)).toEqual([783.99, 1046.5]);
  });

  it("always plays even while the window is frontmost", () => {
    applyCompletionSound("always");
    setWindowInactive(false);
    installMockAudioContext();
    playRunSound("completed");
    expect(contexts).toHaveLength(1);
    expect(oscillators).toHaveLength(2);
  });
});

describe("per-event sound choice", () => {
  beforeEach(() => {
    applyCompletionSound("always");
    installMockAudioContext();
  });

  it("a completed run climbs G5 → C6 with sine voices", () => {
    playRunSound("completed");
    expect(oscillators.map((oscillator) => oscillator.frequency.value)).toEqual([783.99, 1046.5]);
    expect(oscillators.every((oscillator) => oscillator.type === "sine")).toBe(true);
  });

  it("a failed run (llm_error, max_iterations) descends E4 → B3 with triangle voices", () => {
    playRunSound("llm_error");
    expect(oscillators.map((oscillator) => oscillator.frequency.value)).toEqual([329.63, 246.94]);
    expect(oscillators.every((oscillator) => oscillator.type === "triangle")).toBe(true);
    playRunSound("max_iterations");
    // The mock accumulates across plays — the appended pair carries the tone.
    expect(oscillators.slice(2).map((oscillator) => oscillator.frequency.value)).toEqual([
      329.63, 246.94,
    ]);
  });

  it("a completed goal adds the terminal high note", () => {
    playGoalCompleteSound();
    expect(oscillators.map((oscillator) => oscillator.frequency.value)).toEqual([
      783.99, 1046.5, 1318.51,
    ]);
  });
});

describe("retry blip", () => {
  beforeEach(() => {
    applyCompletionSound("always");
    installMockAudioContext();
  });

  it("a provider-trouble frame pops one low triangle note", () => {
    playRetryBlip();
    expect(contexts).toHaveLength(1);
    expect(oscillators.map((oscillator) => oscillator.frequency.value)).toEqual([329.63]);
    expect(oscillators.every((oscillator) => oscillator.type === "triangle")).toBe(true);
  });

  it("throttles a burst to one blip per window", () => {
    let now = 1_000_000;
    const clock = vi.spyOn(Date, "now").mockImplementation(() => now);
    playRetryBlip();
    playRetryBlip();
    now += 2_000;
    playRetryBlip();
    expect(oscillators).toHaveLength(1);
    now += 10_001;
    playRetryBlip();
    expect(oscillators).toHaveLength(2);
    clock.mockRestore();
  });

  it("the test hook resets the throttle with the context", () => {
    playRetryBlip();
    resetAudioContextForTest();
    installMockAudioContext();
    playRetryBlip();
    expect(contexts).toHaveLength(2);
  });
});

describe("approval ask chime", () => {
  beforeEach(() => {
    applyCompletionSound("always");
    installMockAudioContext();
  });

  it("opens on the done chime's G5 and steps up a tone instead of resolving", () => {
    playApprovalSound();
    // The app's voice, asking rather than answering: the same opening note,
    // then A5 — where the done chime would have gone to C6. It never lands.
    expect(oscillators.map((oscillator) => oscillator.frequency.value)).toEqual([783.99, 880.0]);
    expect(oscillators.every((oscillator) => oscillator.type === "sine")).toBe(true);
  });

  it("never resolves — it is not the done chime", () => {
    playApprovalSound();
    expect(oscillators.map((oscillator) => oscillator.frequency.value)).not.toContain(1046.5);
  });

  it("coalesces a burst of approvals into one knock", () => {
    let now = 1_000_000;
    const clock = vi.spyOn(Date, "now").mockImplementation(() => now);
    playApprovalSound();
    playApprovalSound();
    now += 500;
    playApprovalSound();
    expect(oscillators).toHaveLength(2);
    // Two approvals minutes apart are two moments, both of which land.
    now += 4_001;
    playApprovalSound();
    expect(oscillators).toHaveLength(4);
    clock.mockRestore();
  });

  it("stays silent while the window is frontmost and unmuted-unfocused mode is on", () => {
    applyCompletionSound("unfocused");
    setWindowInactive(false);
    playApprovalSound();
    expect(contexts).toHaveLength(0);
  });

  it("rides the blanket mute as the rest of the floor does", () => {
    applyMute(true);
    playApprovalSound();
    expect(contexts).toHaveLength(0);
  });

  it("the test hook resets its throttle with the context", () => {
    playApprovalSound();
    resetAudioContextForTest();
    installMockAudioContext();
    playApprovalSound();
    expect(contexts).toHaveLength(2);
  });
});

describe("resilience", () => {
  it("a throwing AudioContext constructor never breaks the caller", () => {
    applyCompletionSound("always");
    vi.stubGlobal("AudioContext", class {
      constructor() {
        throw new Error("no audio device");
      }
    });
    expect(() => primeAudioContext()).not.toThrow();
    expect(() => playRunSound("completed")).not.toThrow();
    expect(() => playGoalCompleteSound()).not.toThrow();
  });

  it("reuses one context across plays", () => {
    applyCompletionSound("always");
    installMockAudioContext();
    primeAudioContext();
    playRunSound("completed");
    playGoalCompleteSound();
    expect(contexts).toHaveLength(1);
  });
});
