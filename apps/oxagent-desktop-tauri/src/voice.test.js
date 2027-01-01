// The voice dictation service: phase machine, permission/availability flow,
// model install, and draft insertion. The plugin's invoke surface is mocked at
// the @tauri-apps boundary (the harness mocks), so these tests pin the
// FRONTEND contract — which commands fire in which order, what each event
// payload does to the phase and the draft — not the plugin's behavior.

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";

// voice.js imports patch/showToast from render/_internal.js; the toast surface
// needs DOM chrome the unit harness doesn't mount, so the two are stubbed and
// the toast call itself is asserted. api.js is mocked at the same seam — the
// polish pass is voice.js's only gateway dependency.
const polishMock = vi.fn();
vi.mock("./api.js", () => ({ polishVoiceText: (...args) => polishMock(...args) }));
vi.mock("./render/_internal.js", () => ({
  patch: vi.fn(),
  showToast: vi.fn(),
}));

import { state } from "./state.js";
import { invokeMock, pluginListenerMock, listenMock, parse } from "./test/_harness.js";
import { showToast } from "./render/_internal.js";
import {
  __forcePhaseForTests,
  __resetVoiceForTests,
  desktopDictationAvailable,
  initVoice,
  insertTranscript,
  pickModel,
  setVoicePolish,
  syncVoiceButton,
  toggleDictation,
  voiceButtonHtml,
  voicePhase,
  voicePolishEnabled,
  voiceShortcutAvailable,
} from "./voice.js";

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

/// Desktop capture is gated to macOS — whisper.cpp behind tauri-plugin-stt is
/// verified there only — so the phase-machine tests declare a macOS webview.
/// The platform-gate tests below flip this to a Windows UA.
const MAC_UA = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)";
const WINDOWS_UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36 Edg/120.0.0.0";

/// Swap the platform the gate reads, returning the restore (stackable: a
/// nested call restores the value it replaced).
function setUserAgent(ua) {
  const previous = Object.getOwnPropertyDescriptor(Navigator.prototype, "userAgent");
  Object.defineProperty(Navigator.prototype, "userAgent", { value: ua, configurable: true });
  return () => {
    if (previous) Object.defineProperty(Navigator.prototype, "userAgent", previous);
  };
}

/// Point `invokeMock` at a command → result table for the plugin surface.
/// Values always resolve through a Promise — the real `invoke` is
/// promise-valued, and the service chains `.then` off some calls.
function mockStt(results) {
  invokeMock.mockImplementation((command) => {
    if (!(command in results)) return Promise.reject(new Error(`unexpected invoke: ${command}`));
    const value = results[command];
    return value instanceof Error ? Promise.reject(value) : Promise.resolve(value);
  });
}

/// The handlers initVoice registered, by event name — the test fires plugin
/// events through them instead of a real Tauri bus.
function eventHandlers() {
  const handlers = {};
  for (const [, event, handler] of pluginListenerMock.mock.calls) handlers[event] = handler;
  return handlers;
}

/// The download-progress listeners, pre-wrapped so a test hands over the
/// payload and the helper supplies the Event envelope `listen` delivers.
function downloadHandlers() {
  return listenMock.mock.calls
    .filter(([event]) => event === "stt://download-progress")
    .map(([, handler]) => (payload) => handler({ event: "stt://download-progress", id: 1, payload }));
}

/// The Tauri bus handlers (`listen`) for one event name. `listen` callbacks
/// take an Event envelope — these tests fire the real envelope shape.
function busHandlers(eventName) {
  return listenMock.mock.calls
    .filter(([event]) => event === eventName)
    .map(([, handler]) => handler);
}

function draftTextarea(value = "", caret = null) {
  document.body.innerHTML = `<textarea data-input="draft"></textarea>`;
  const ta = document.querySelector('textarea[data-input="draft"]');
  ta.value = value;
  const at = caret ?? value.length;
  ta.setSelectionRange(at, at);
  return ta;
}

let restoreUserAgent = null;

beforeEach(() => {
  invokeMock.mockReset();
  pluginListenerMock.mockClear();
  listenMock.mockClear();
  showToast.mockClear();
  polishMock.mockReset();
  __resetVoiceForTests();
  setVoicePolish(false);
  state.webMode = false;
  restoreUserAgent = setUserAgent(MAC_UA);
  document.body.innerHTML = "";
});

afterEach(() => {
  state.webMode = false;
  restoreUserAgent?.();
  restoreUserAgent = null;
});

describe("voiceButtonHtml", () => {
  it("renders nothing in the browser build without a speech engine, and a toggle button on desktop", () => {
    state.webMode = true;
    expect(voiceButtonHtml({})).toBe("");
    state.webMode = false;
    const btn = parse(voiceButtonHtml({})).querySelector("button");
    expect(btn.dataset.action).toBe("voice-toggle");
    expect(btn.getAttribute("aria-pressed")).toBe("false");
    expect(btn.getAttribute("aria-label")).toContain("voice dictation");
  });

  it("paints the recording phase on the template, so any render agrees", async () => {
    // The template reads the live phase — a re-render mid-recording cannot
    // repaint the mic as idle.
    mockStt({
      "plugin:stt|check_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: true },
      "plugin:stt|start_listening": undefined,
    });
    await toggleDictation();
    const btn = parse(voiceButtonHtml({})).querySelector("button");
    expect(btn.classList.contains("is-recording")).toBe(true);
    expect(btn.classList.contains("is-busy")).toBe(true);
    expect(btn.getAttribute("aria-pressed")).toBe("true");
    expect(btn.getAttribute("aria-label")).toContain("Stop");
  });
});

describe("platform gate — the mic arms only where capture is verified", () => {
  it("dims the mic on a Windows build and keeps it armed on macOS", () => {
    const restore = setUserAgent(WINDOWS_UA);
    try {
      expect(desktopDictationAvailable()).toBe(false);
      const btn = parse(voiceButtonHtml({})).querySelector("button");
      expect(btn.disabled).toBe(true);
      expect(btn.classList.contains("is-unavailable")).toBe(true);
      expect(btn.dataset.action).toBeUndefined();
      expect(btn.getAttribute("title")).toContain("macOS only");
      expect(voiceShortcutAvailable()).toBe(false);
    } finally {
      restore();
    }
    expect(desktopDictationAvailable()).toBe(true);
    const macBtn = parse(voiceButtonHtml({})).querySelector("button");
    expect(macBtn.disabled).toBe(false);
    expect(macBtn.dataset.action).toBe("voice-toggle");
  });

  it("a dimmed build refuses the click without touching the plugin", async () => {
    const restore = setUserAgent(WINDOWS_UA);
    try {
      await toggleDictation();
      expect(invokeMock).not.toHaveBeenCalled();
      expect(showToast).toHaveBeenCalledWith(expect.stringContaining("macOS only"), "error");
      expect(voicePhase()).toBe("idle");
    } finally {
      restore();
    }
  });
});

describe("toggleDictation — the happy path", () => {
  it("checks permission, then availability, then starts listening", async () => {
    mockStt({
      "plugin:stt|check_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: true },
      "plugin:stt|start_listening": undefined,
    });
    await toggleDictation();
    expect(invokeMock).toHaveBeenCalledWith("plugin:stt|start_listening", { config: { maxDuration: 120000 } });
    expect(voicePhase()).toBe("recording");
  });

  it("stops and transcribes when recording; a second stop is a no-op", async () => {
    mockStt({
      "plugin:stt|check_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: true },
      "plugin:stt|start_listening": undefined,
      "plugin:stt|stop_listening": undefined,
    });
    await toggleDictation();
    await toggleDictation();
    expect(invokeMock).toHaveBeenCalledWith("plugin:stt|stop_listening");
    expect(voicePhase()).toBe("transcribing");
  });

  it("asks for permission only when the check is not granted", async () => {
    mockStt({
      "plugin:stt|check_permission": { microphone: "unknown" },
      "plugin:stt|request_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: true },
      "plugin:stt|start_listening": undefined,
    });
    await toggleDictation();
    expect(invokeMock).toHaveBeenCalledWith("plugin:stt|request_permission");
    expect(voicePhase()).toBe("recording");
  });
});

describe("toggleDictation — refusals", () => {
  it("denied permission names the fix and never starts the mic", async () => {
    mockStt({
      "plugin:stt|check_permission": { microphone: "denied" },
      "plugin:stt|request_permission": { microphone: "denied" },
    });
    await toggleDictation();
    expect(invokeMock).not.toHaveBeenCalledWith("plugin:stt|start_listening", expect.anything());
    expect(voicePhase()).toBe("idle");
    expect(showToast).toHaveBeenCalledWith(expect.stringContaining("System Settings"), "error");
  });

  it("a failed start lands back on idle with the error stated", async () => {
    mockStt({
      "plugin:stt|check_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: true },
      "plugin:stt|start_listening": new Error("audio device busy"),
    });
    await toggleDictation();
    expect(voicePhase()).toBe("idle");
    expect(showToast).toHaveBeenCalledWith(expect.stringContaining("audio device busy"), "error");
  });

  it("the browser build toasts instead of invoking", async () => {
    state.webMode = true;
    await toggleDictation();
    expect(invokeMock).not.toHaveBeenCalled();
    expect(showToast).toHaveBeenCalledWith(expect.stringContaining("desktop app"), "error");
  });

  it("the no-mic CoreAudio error becomes a connect-a-mic instruction", async () => {
    mockStt({
      "plugin:stt|check_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: true },
      "plugin:stt|start_listening": new Error(
        "Recording error: input config: A backend-specific error has occurred: OSStatus: 560947818",
      ),
    });
    await toggleDictation();
    expect(showToast).toHaveBeenCalledWith(
      expect.stringContaining("no microphone answered"),
      "error",
    );
    expect(voicePhase()).toBe("idle");
  });
});

describe("the first-use model install", () => {
  it("installs the recommended model, then activates it and starts on completion", async () => {
    await initVoice();
    mockStt({
      "plugin:stt|check_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: false },
      "plugin:stt|list_models": {
        models: [
          { id: "tiny.en", installed: false, recommended: false, fitsInMemory: true, advanced: false },
          { id: "base.en", installed: false, recommended: true, fitsInMemory: true, advanced: false },
        ],
      },
      "plugin:stt|install_model": undefined,
      "plugin:stt|set_active_model": undefined,
      "plugin:stt|start_listening": undefined,
    });
    await toggleDictation();
    expect(invokeMock).toHaveBeenCalledWith("plugin:stt|install_model", { id: "base.en" });
    expect(voicePhase()).toBe("installing");

    // The download completion event activates the model and starts listening.
    for (const handler of downloadHandlers()) {
      handler({ status: "complete", modelId: "base.en" });
    }
    await flush();
    expect(invokeMock).toHaveBeenCalledWith("plugin:stt|set_active_model", { id: "base.en" });
    expect(invokeMock).toHaveBeenCalledWith("plugin:stt|start_listening", { config: { maxDuration: 120000 } });
    expect(voicePhase()).toBe("recording");
  });

  it("a download that is not ours is ignored; a failed one lands on idle", async () => {
    await initVoice();
    mockStt({
      "plugin:stt|check_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: false },
      "plugin:stt|list_models": {
        models: [{ id: "base.en", installed: false, recommended: true, fitsInMemory: true, advanced: false }],
      },
      "plugin:stt|install_model": undefined,
    });
    await toggleDictation();
    for (const handler of downloadHandlers()) {
      handler({ status: "complete", modelId: "someone-else" });
    }
    await flush();
    expect(invokeMock).not.toHaveBeenCalledWith("plugin:stt|set_active_model", expect.anything());
    for (const handler of downloadHandlers()) {
      handler({ status: "error", modelId: "base.en", message: "network gone" });
    }
    await flush();
    expect(voicePhase()).toBe("idle");
    expect(showToast).toHaveBeenCalledWith(expect.stringContaining("network gone"), "error");
  });
});

describe("plugin events", () => {
  it("the transcription result lands in the draft at the caret and resets the phase", async () => {
    await initVoice();
    mockStt({
      "plugin:stt|check_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: true },
      "plugin:stt|start_listening": undefined,
      "plugin:stt|stop_listening": undefined,
    });
    await toggleDictation();
    await toggleDictation();
    const ta = draftTextarea("hello world", 5);
    let inputs = 0;
    ta.addEventListener("input", () => { inputs += 1; });
    eventHandlers().result({ transcript: "and then" });
    expect(ta.value).toBe("hello and then world");
    expect(inputs).toBe(1);
    expect(voicePhase()).toBe("idle");
  });

  it("a transcript delivered on both event paths inserts once", async () => {
    await initVoice();
    const ta = draftTextarea("", 0);
    const handler = eventHandlers().result;
    handler({ transcript: "once only" });
    handler({ transcript: "once only" });
    expect(ta.value).toBe("Once only");
  });

  it("a result on the Tauri bus envelope lands in the draft", async () => {
    await initVoice();
    const ta = draftTextarea("", 0);
    const handlers = busHandlers("plugin:stt:result");
    expect(handlers.length).toBeGreaterThan(0);
    for (const handler of handlers) {
      handler({ event: "plugin:stt:result", id: 1, payload: { transcript: "from the bus" } });
    }
    expect(ta.value).toBe("From the bus");
    expect(voicePhase()).toBe("idle");
  });

  it("a state change on the Tauri bus envelope reaches the phase machine", async () => {
    await initVoice();
    __forcePhaseForTests("transcribing");
    for (const handler of busHandlers("plugin:stt:stateChange")) {
      handler({ event: "plugin:stt:stateChange", id: 2, payload: { state: "idle" } });
    }
    expect(voicePhase()).toBe("idle");
  });

  it("NO_SPEECH says so quietly; other errors state the failure", async () => {
    await initVoice();
    eventHandlers().error({ code: "NO_SPEECH", message: "no speech" });
    expect(showToast).toHaveBeenCalledWith(expect.stringContaining("No speech detected"), "info");
    eventHandlers().error({ code: "AUDIO_ERROR", message: "mic vanished" });
    expect(showToast).toHaveBeenCalledWith(expect.stringContaining("mic vanished"), "error");
    expect(voicePhase()).toBe("idle");
  });

  it("the lost-result backstop: an idle state after stop clears the phase", async () => {
    await initVoice();
    mockStt({
      "plugin:stt|check_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: true },
      "plugin:stt|start_listening": undefined,
      "plugin:stt|stop_listening": undefined,
    });
    await toggleDictation();
    await toggleDictation();
    eventHandlers().stateChange({ state: "idle" });
    expect(voicePhase()).toBe("idle");
  });
});

describe("insertTranscript — the draft seams", () => {
  it("capitalizes when starting a fresh draft", () => {
    const ta = draftTextarea("", 0);
    insertTranscript("make the thing faster");
    expect(ta.value).toBe("Make the thing faster");
  });

  it("spaces both seams against mid-word caret neighbors", () => {
    const ta = draftTextarea("fix thebug", 7);
    insertTranscript("please");
    expect(ta.value).toBe("fix the please bug");
  });

  it("does not double-space against whitespace neighbors", () => {
    const ta = draftTextarea("rewrite this ", 13);
    insertTranscript("file");
    expect(ta.value).toBe("rewrite this file");
  });

  it("leaves a trailing space when the caret sits mid-word", () => {
    const ta = draftTextarea("abc def", 3);
    insertTranscript("hey");
    expect(ta.value).toBe("abc hey def");
  });

  it("collapses runs of blank lines from spoken pauses", () => {
    const ta = draftTextarea("", 0);
    insertTranscript("first\n\n\n\n\nlast");
    expect(ta.value).toBe("First\n\nlast");
  });

  it("does nothing without a composer on screen", () => {
    document.body.innerHTML = "";
    expect(() => insertTranscript("orphan")).not.toThrow();
  });
});

describe("pickModel — the catalogue choice", () => {
  it("prefers installed, then recommended-and-fitting, then any fitting non-advanced", () => {
    const models = [
      { id: "small", installed: false, recommended: false, fitsInMemory: true, advanced: false },
      { id: "base", installed: false, recommended: true, fitsInMemory: true, advanced: false },
      { id: "large", installed: false, recommended: false, fitsInMemory: true, advanced: true },
    ];
    expect(pickModel(models).id).toBe("base");
    expect(pickModel([{ id: "tiny", installed: true, recommended: false, fitsInMemory: true }]).id).toBe("tiny");
    expect(pickModel([{ id: "small", installed: false, recommended: false, fitsInMemory: true, advanced: false }]).id).toBe("small");
    expect(pickModel([{ id: "huge", installed: false, recommended: true, fitsInMemory: false, advanced: true }])).toBeNull();
    expect(pickModel([])).toBeNull();
  });
});

describe("syncVoiceButton", () => {
  it("is a no-op without a mounted button", () => {
    expect(() => syncVoiceButton()).not.toThrow();
  });
});

describe("the lost-event escape", () => {
  const startMocks = () =>
    mockStt({
      "plugin:stt|check_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: true },
      "plugin:stt|start_listening": undefined,
    });

  it("a transcribing phase past its window yields to the next click", async () => {
    startMocks();
    __forcePhaseForTests("transcribing", 21_000);
    await toggleDictation();
    expect(invokeMock).toHaveBeenCalledWith("plugin:stt|start_listening", expect.anything());
    expect(voicePhase()).toBe("recording");
  });

  it("a fresh phase still ignores the click — the escape is not a skip", async () => {
    startMocks();
    __forcePhaseForTests("transcribing", 0);
    await toggleDictation();
    expect(invokeMock).not.toHaveBeenCalledWith("plugin:stt|start_listening", expect.anything());
  });

  it("a recording phase past the utterance cap escapes instead of sealing the mic", async () => {
    startMocks();
    __forcePhaseForTests("recording", 130_001);
    await toggleDictation();
    expect(invokeMock).toHaveBeenCalledWith("plugin:stt|start_listening", expect.anything());
    expect(voicePhase()).toBe("recording");
  });

  it("an installing phase with a fresh progress heartbeat is not cut off", async () => {
    await initVoice();
    __forcePhaseForTests("installing", 80_000);
    for (const handler of downloadHandlers()) {
      handler({ status: "downloading", progress: 40 });
    }
    await toggleDictation();
    expect(invokeMock).not.toHaveBeenCalled();
  });
});

describe("the polish pass", () => {
  it("rewrites the transcript through the gateway before insertion", async () => {
    await initVoice();
    mockStt({
      "plugin:stt|check_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: true },
      "plugin:stt|start_listening": undefined,
      "plugin:stt|stop_listening": undefined,
    });
    await toggleDictation();
    await toggleDictation();
    setVoicePolish(true);
    const ta = draftTextarea("", 0);
    let inputs = 0;
    ta.addEventListener("input", () => { inputs += 1; });
    polishMock.mockResolvedValue("Make the retry path idempotent");
    eventHandlers().result({ transcript: "um, make the thing, the retry thing, fast please" });
    expect(voicePhase()).toBe("polishing");
    await flush();
    expect(polishMock).toHaveBeenCalledWith("um, make the thing, the retry thing, fast please");
    expect(ta.value).toBe("Make the retry path idempotent");
    expect(inputs).toBe(1);
    expect(voicePhase()).toBe("idle");
  });

  it("a failed polish lands the raw transcript — polish is never a gate", async () => {
    await initVoice();
    mockStt({
      "plugin:stt|check_permission": { microphone: "granted" },
      "plugin:stt|is_available": { available: true },
      "plugin:stt|start_listening": undefined,
      "plugin:stt|stop_listening": undefined,
    });
    await toggleDictation();
    await toggleDictation();
    setVoicePolish(true);
    const ta = draftTextarea("", 0);
    polishMock.mockRejectedValue(new Error("gateway down"));
    eventHandlers().result({ transcript: "raw words survive" });
    await flush();
    expect(ta.value).toBe("Raw words survive");
    expect(voicePhase()).toBe("idle");
  });

  it("polish off lands the raw words without a gateway call", async () => {
    await initVoice();
    const ta = draftTextarea("", 0);
    eventHandlers().result({ transcript: "as spoken" });
    await flush();
    expect(polishMock).not.toHaveBeenCalled();
    expect(ta.value).toBe("As spoken");
    expect(voicePhase()).toBe("idle");
  });

  it("the preference persists across the toggle", () => {
    expect(voicePolishEnabled()).toBe(false); // beforeEach set it off
    setVoicePolish(true);
    expect(voicePolishEnabled()).toBe(true);
    setVoicePolish(false);
    expect(voicePolishEnabled()).toBe(false);
  });
});

describe("web dictation (SpeechRecognition)", () => {
  /// The browser build's engine, faked: a SpeechRecognition constructor on
  /// the global plus an explicit isSecureContext — the two gates the real
  /// page derives from its origin. `fire` drives whichever handler the
  /// service registered on each instance.
  function mockWebSpeech({ secure = true } = {}) {
    const originalSecure = Object.getOwnPropertyDescriptor(globalThis, "isSecureContext");
    const instances = [];
    class FakeRecognition {
      constructor() {
        this.continuous = false;
        this.interimResults = false;
        this.lang = "";
        instances.push(this);
      }
      start() { this.started = true; }
      stop() { this.stopped = true; }
    }
    globalThis.SpeechRecognition = FakeRecognition;
    Object.defineProperty(globalThis, "isSecureContext", { value: secure, configurable: true, writable: true });
    return {
      instances,
      fire: (name, event) => {
        for (const recognition of instances) recognition[`on${name}`]?.(event);
      },
      restore: () => {
        delete globalThis.SpeechRecognition;
        delete globalThis.webkitSpeechRecognition;
        delete globalThis.isSecureContext;
        if (originalSecure) Object.defineProperty(globalThis, "isSecureContext", originalSecure);
      },
    };
  }

  /// A result payload shaped like SpeechRecognitionEvent: results carry
  /// isFinal flags and the transcript at index 0.
  const resultEvent = (results) => ({ results });

  it("renders the mic where a speech engine exists in a secure context, hides it otherwise", () => {
    state.webMode = true;
    const web = mockWebSpeech();
    expect(parse(voiceButtonHtml({})).querySelector("button")).toBeTruthy();
    web.restore();

    const insecure = mockWebSpeech({ secure: false });
    expect(voiceButtonHtml({})).toBe("");
    insecure.restore();

    expect(voiceButtonHtml({})).toBe("");
  });

  it("⌥V availability follows the same gate; desktop claims the key only where capture is verified", () => {
    state.webMode = true;
    const web = mockWebSpeech();
    expect(voiceShortcutAvailable()).toBe(true);
    web.restore();
    expect(voiceShortcutAvailable()).toBe(false);
    state.webMode = false;
    expect(voiceShortcutAvailable()).toBe(true);
  });

  it("the gate reads the engine, not the OS: a Windows browser page still dictates", () => {
    // WebView2 on Windows has no capture path, but a paired page with
    // SpeechRecognition does — so the desktop gate must not follow it here.
    state.webMode = true;
    const web = mockWebSpeech();
    const restore = setUserAgent(WINDOWS_UA);
    try {
      expect(parse(voiceButtonHtml({})).querySelector("button")).toBeTruthy();
      expect(voiceShortcutAvailable()).toBe(true);
    } finally {
      restore();
      web.restore();
    }
  });

  it("starts and stops recognition through the same phase machine", async () => {
    state.webMode = true;
    const web = mockWebSpeech();
    draftTextarea();
    await toggleDictation();
    expect(web.instances[0].started).toBe(true);
    expect(web.instances[0].interimResults).toBe(true);
    expect(web.instances[0].lang).toBeTruthy();
    expect(voicePhase()).toBe("requesting");
    web.fire("start", {});
    expect(voicePhase()).toBe("recording");
    await toggleDictation();
    expect(web.instances[0].stopped).toBe(true);
    expect(voicePhase()).toBe("transcribing");
    web.fire("end", {});
    expect(voicePhase()).toBe("idle");
    web.restore();
  });

  it("previews interim text live and lands exactly what the operator saw", async () => {
    state.webMode = true;
    const web = mockWebSpeech();
    const ta = draftTextarea();
    await toggleDictation();
    web.fire("start", {});
    web.fire("result", resultEvent([{ isFinal: false, 0: { transcript: "hello wor" } }]));
    expect(ta.value).toBe("Hello wor");
    web.fire("result", resultEvent([
      { isFinal: true, 0: { transcript: "hello world" } },
      { isFinal: false, 0: { transcript: "it works" } },
    ]));
    expect(ta.value).toBe("Hello world it works");
    await toggleDictation();
    web.fire("end", {});
    await flush();
    expect(ta.value).toBe("Hello world it works");
    web.restore();
  });

  it("polish rewrites the session's own words in place", async () => {
    state.webMode = true;
    setVoicePolish(true);
    const web = mockWebSpeech();
    const ta = draftTextarea("existing ");
    polishMock.mockResolvedValue("Polished words!");
    await toggleDictation();
    web.fire("start", {});
    web.fire("result", resultEvent([{ isFinal: true, 0: { transcript: "raw words" } }]));
    expect(ta.value).toBe("existing raw words");
    await toggleDictation();
    web.fire("end", {});
    await flush();
    await flush();
    expect(polishMock).toHaveBeenCalledWith("raw words");
    expect(ta.value).toBe("existing Polished words!");
    expect(voicePhase()).toBe("idle");
    web.restore();
  });

  it("a denied microphone names the browser-level fix and clears the preview", async () => {
    state.webMode = true;
    const web = mockWebSpeech();
    const ta = draftTextarea();
    await toggleDictation();
    web.fire("start", {});
    web.fire("result", resultEvent([{ isFinal: false, 0: { transcript: "partial" } }]));
    web.fire("error", { error: "not-allowed" });
    web.fire("end", {});
    expect(voicePhase()).toBe("idle");
    expect(ta.value).toBe("");
    expect(showToast).toHaveBeenCalledWith(expect.stringContaining("site settings"), "error");
    web.restore();
  });

  it("no-speech is quiet, an unknown error is loud", async () => {
    state.webMode = true;
    const web = mockWebSpeech();
    await toggleDictation();
    web.fire("start", {});
    web.fire("error", { error: "no-speech" });
    web.fire("end", {});
    expect(showToast).toHaveBeenCalledWith(expect.stringContaining("No speech detected"), "info");
    web.restore();

    const loud = mockWebSpeech();
    await toggleDictation();
    loud.fire("start", {});
    loud.fire("error", { error: "language-not-supported" });
    loud.fire("end", {});
    expect(showToast).toHaveBeenCalledWith(expect.stringContaining("language-not-supported"), "error");
    loud.restore();
  });

  it("an empty session ends quietly, like the plugin's empty transcript", async () => {
    state.webMode = true;
    const web = mockWebSpeech();
    draftTextarea();
    await toggleDictation();
    web.fire("start", {});
    await toggleDictation();
    web.fire("end", {});
    expect(voicePhase()).toBe("idle");
    expect(showToast).not.toHaveBeenCalled();
    web.restore();
  });

  it("caps an utterance at two minutes, like the plugin path", async () => {
    state.webMode = true;
    const web = mockWebSpeech();
    draftTextarea();
    vi.useFakeTimers();
    try {
      await toggleDictation();
      web.fire("start", {});
      await vi.advanceTimersByTimeAsync(120_000);
      expect(web.instances[0].stopped).toBe(true);
      expect(voicePhase()).toBe("transcribing");
      web.fire("end", {});
      expect(voicePhase()).toBe("idle");
    } finally {
      vi.useRealTimers();
      web.restore();
    }
  });
});
