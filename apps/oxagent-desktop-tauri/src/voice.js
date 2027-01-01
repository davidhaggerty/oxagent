// Voice dictation: push-to-talk transcription for the composer, one phase
// machine over two engines. The desktop shell rides tauri-plugin-stt
// (whisper.cpp, Metal on Apple Silicon); the browser build — the paired
// phone, any remote client — rides the browser's SpeechRecognition (Apple's
// dictation stack in Safari), which exists only in a secure context, so an
// insecure page hides the mic rather than rendering a dead one.
//
// The service owns the whole phase machine — permission, model install,
// listening, transcription, draft insertion — so the composer only renders
// `voiceButtonHtml()` and the delegated click lands in `toggleDictation()`.
// Desktop event delivery is subscribed on BOTH paths the plugin's
// own guest wrapper uses (`addPluginListener` + the global `plugin:stt:*`
// emit); where a desktop build delivers both, the result/error handlers
// dedupe identical payloads inside a short window rather than guessing which
// single path fires.
//
// The mic never triggers a boot-time probe: permission is only asked when the
// operator first arms dictation, and `is_available`/`list_models` run inside
// that click, so idle OxAgent costs zero invokes and zero prompts.

import { addPluginListener, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { state } from "./state.js";
import { polishVoiceText } from "./api.js";
import { icon } from "./lib/icons.js";
import { patch, showToast } from "./render/_internal.js";

/// Cap an utterance at two minutes: dictation is a prompt input, not an
/// interview recorder, and a stuck recording must not hold the microphone
/// forever (the plugin stops itself at the cap and returns what it heard).
const MAX_UTTERANCE_MS = 120_000;
/// Identical result/error payloads inside this window are treated as one
/// delivery (the dual-subscription dedupe above).
const DEDUPE_WINDOW_MS = 500;

const voice = {
  initialized: false,
  /// idle → requesting (permission/availability) → recording → transcribing →
  /// idle, with `installing` between requesting and recording when the model
  /// still has to download, and `polishing` between transcribing and the
  /// insert when the rewrite pass is enabled. Everything else derives from
  /// this one field.
  phase: "idle",
  /// When the current phase began — the staleness clock for the lost-event
  /// escape in toggleDictation. Refreshed by download progress so a slow but
  /// alive install is never cut off.
  phaseSince: Date.now(),
  installProgress: null,
  installModelId: null,
  lastResult: null,
  lastError: null,
  unlisten: null,
};

export function voicePhase() {
  return voice.phase;
}

/// The polish preference is a client-side setting stored as its negation:
/// `off` is written, absence means on — the Cursor-feel default. The guards
/// keep a dead localStorage (private mode) from breaking dictation.
const POLISH_OFF_KEY = "oxagent.voicePolish";

export function voicePolishEnabled() {
  try {
    return localStorage.getItem(POLISH_OFF_KEY) !== "off";
  } catch {
    return true;
  }
}

export function setVoicePolish(enabled) {
  try {
    if (enabled) localStorage.removeItem(POLISH_OFF_KEY);
    else localStorage.setItem(POLISH_OFF_KEY, "off");
  } catch { /* a dead localStorage must not break dictation */ }
}

/// Test hook: the service is a module singleton, so the suite resets the
/// machine between scenarios. Never called from production code.
export function __resetVoiceForTests() {
  if (webSession) {
    clearTimeout(webSession.timer);
    webSession = null;
  }
  voice.initialized = false;
  voice.phase = "idle";
  voice.phaseSince = Date.now();
  voice.installProgress = null;
  voice.installModelId = null;
  voice.lastResult = null;
  voice.lastError = null;
}

/// Test hook: place the machine in an arbitrary phase with an arbitrary age,
/// to exercise the lost-event escape.
export function __forcePhaseForTests(phase, ageMs = 0) {
  voice.phase = phase;
  voice.phaseSince = Date.now() - ageMs;
}

/// Tauri's `listen` callbacks receive an Event envelope whose payload sits in
/// `.payload`; the plugin's own listener channel delivers the payload bare.
/// Plugin payloads never carry both an `event` name and a `payload` box, so
/// that pair is the envelope's signature.
function unwrapEventPayload(value) {
  if (value && typeof value === "object" && typeof value.event === "string" && "payload" in value) {
    return value.payload;
  }
  return value;
}

/// Boot wiring — once, desktop only. Every failure here degrades to
/// "unsupported" (the button still renders; the click toasts honestly)
/// rather than breaking boot.
export async function initVoice() {
  if (state.webMode || voice.initialized) return;
  voice.initialized = true;
  try {
    const unlisteners = [];
    // `addPluginListener`'s channel delivers the plugin's payload bare;
    // Tauri's `listen` delivers an Event envelope (`{event, id, payload}`).
    // Unwrap the envelope once here so every handler sees the payload.
    const onEvent = (handler) => (value) => handler(unwrapEventPayload(value));
    const onResult = (payload) => handleResult(payload);
    const onError = (payload) => handleError(payload);
    const onState = (payload) => handleState(payload);
    unlisteners.push(await addPluginListener("stt", "result", onResult));
    unlisteners.push(await listen("plugin:stt:result", onEvent(onResult)));
    unlisteners.push(await addPluginListener("stt", "error", onError));
    unlisteners.push(await listen("plugin:stt:error", onEvent(onError)));
    unlisteners.push(await addPluginListener("stt", "stateChange", onState));
    unlisteners.push(await listen("plugin:stt:stateChange", onEvent(onState)));
    unlisteners.push(await listen("stt://download-progress", onEvent(handleProgress)));
    voice.unlisten = () => unlisteners.forEach((fn) => {
      try { fn(); } catch { /* a dead channel must not break teardown */ }
    });
  } catch {
    voice.initialized = false;
  }
}

/// The browser build's dictation engine: SpeechRecognition — Apple's
/// dictation stack under Safari, the platform's own under Chrome/Edge.
/// Secure-context only (mic capture and speech APIs are refused on plain
/// http), and the pairing link rides HTTPS by default; where the page is
/// insecure the mic hides instead of rendering dead.
function speechRecognitionConstructor() {
  return globalThis.SpeechRecognition ?? globalThis.webkitSpeechRecognition ?? null;
}

export function webDictationAvailable() {
  return Boolean(state.webMode && globalThis.isSecureContext && speechRecognitionConstructor());
}

/// The desktop build's capture path is whisper.cpp behind tauri-plugin-stt,
/// verified on macOS only. A Windows or Linux desktop build ships no verified
/// microphone path, so the composer dims the mic and refuses the click instead
/// of arming a control that fails at capture time. One predicate, so enabling
/// another platform is a change here once that platform is verified.
export function desktopDictationAvailable() {
  return /Macintosh|Mac OS X/i.test(globalThis.navigator?.userAgent ?? "");
}

/// Whichever engine this build would use — the single answer the composer, the
/// shortcut, and the click path agree on.
export function voiceAvailable() {
  return state.webMode ? webDictationAvailable() : desktopDictationAvailable();
}

/// Whether ⌥V may claim the key: only where dictation can actually start —
/// ⌥V/Alt+V types a character into text fields when unhandled.
export function voiceShortcutAvailable() {
  return voiceAvailable();
}

/// Why the composer keeps a dimmed mic on a desktop build without a verified
/// capture path: the control stays discoverable and its title says what would
/// enable it, instead of the button vanishing as if the feature never existed.
const UNAVAILABLE_TITLE =
  "Voice dictation is available on macOS only for now — this build has no verified microphone path";

/// The composer's mic button — same icon-button pattern as attach. The
/// template reads the live phase, so any render paints the current state
/// even if a phase change raced a repaint.
export function voiceButtonHtml({ inputDisabled = false } = {}) {
  if (state.webMode && !webDictationAvailable()) return "";
  if (!voiceAvailable()) {
    return `<button type="button" class="composer-voice icon is-unavailable" disabled aria-disabled="true" aria-pressed="false" aria-label="${UNAVAILABLE_TITLE}" title="${UNAVAILABLE_TITLE}">${icon("mic")}</button>`;
  }
  const phase = voice.phase;
  const recording = phase === "recording";
  const busy = phase !== "idle";
  const labels = {
    idle: "Start voice dictation (⌥V)",
    requesting: "Preparing voice dictation…",
    recording: "Stop dictation and transcribe (⌥V)",
    transcribing: "Transcribing…",
    polishing: "Polishing your dictation…",
    installing: `Installing the speech model${voice.installProgress != null ? ` — ${Math.round(voice.installProgress)}%` : "…"}`,
  };
  const title = voice.error
    ? `${labels[phase]} — last attempt failed: ${voice.error}`
    : labels[phase];
  return `<button type="button" class="composer-voice icon${recording ? " is-recording" : ""}${busy ? " is-busy" : ""}" data-action="voice-toggle"${inputDisabled && !recording ? " disabled" : ""} aria-label="${title}" aria-pressed="${recording}" title="${title}">${icon("mic")}</button>`;
}

/// Repaint just the button after a phase change — phase transitions are
/// operator-paced (clicks, one transcript), so a node patch beats a composer
/// render and can never lose the textarea's caret or focus.
export function syncVoiceButton() {
  const btn = document.querySelector(".composer-voice");
  if (!btn) return;
  const inputDisabled = btn.disabled && voice.phase === "idle";
  patch(btn, voiceButtonHtml({ inputDisabled }));
}

function setPhase(phase) {
  voice.phase = phase;
  voice.phaseSince = Date.now();
  if (phase !== "installing") {
    voice.installProgress = null;
    voice.installModelId = null;
  }
  syncVoiceButton();
}

/// Per-phase staleness bounds for the lost-event escape in toggleDictation.
/// Chosen above every legitimate wait: an unanswered macOS permission prompt
/// can sit far longer than 60s (the flow continues on its own when it is
/// answered), and installing's clock is the last progress event, not phase
/// entry, so a slow download is never cut off mid-flight.
const STUCK_LIMITS = {
  requesting: 60_000,
  transcribing: 20_000,
  polishing: 20_000,
  installing: 90_000,
};
/// Above the plugin's own 120 s utterance cap — if recording outlives that,
/// the completion event was lost and the mic must not stay sealed.
const RECORDING_ESCAPE_MS = 130_000;

/// Lost-event escape shared by both engines: a phase that outlived its
/// legitimate window (an event dropped, a wedged page state) must not turn
/// the mic into permanent no-ops — the click resets it and starts the flow
/// fresh.
function escapeStuckPhase() {
  const stuckLimit = STUCK_LIMITS[voice.phase];
  if (stuckLimit && Date.now() - voice.phaseSince > stuckLimit) setPhase("idle");
  if (voice.phase === "recording" && Date.now() - voice.phaseSince > RECORDING_ESCAPE_MS) {
    setPhase("idle");
  }
}

/// The click (and the ⌥V binding): start, or stop-and-transcribe when live.
/// A click during requesting/transcribing/installing is a no-op — one flow at
/// a time, and the button's title says what is happening.
export async function toggleDictation() {
  if (state.webMode) {
    if (!webDictationAvailable()) {
      showToast("Voice dictation needs the desktop app — or the paired page over HTTPS in a browser with speech recognition.", "error");
      return;
    }
    escapeStuckPhase();
    if (voice.phase === "recording") {
      stopWebDictation();
      return;
    }
    if (voice.phase !== "idle") return;
    voice.error = null;
    startWebDictation();
    return;
  }
  // A desktop build with no verified capture path refuses the click here too:
  // the button is disabled, but ⌥V and a direct call must not start a flow that
  // can only fail at the stream.
  if (!desktopDictationAvailable()) {
    showToast(`${UNAVAILABLE_TITLE}.`, "error");
    return;
  }
  escapeStuckPhase();
  if (voice.phase === "recording") {
    await stopDictation();
    return;
  }
  if (voice.phase !== "idle") return;
  voice.error = null;
  setPhase("requesting");
  try {
    const permission = await invoke("plugin:stt|check_permission");
    if (permission?.microphone !== "granted") {
      const granted = await invoke("plugin:stt|request_permission");
      if (granted?.microphone !== "granted") {
        voice.error = "microphone access denied";
        showToast("Voice dictation needs the microphone — allow OxAgent in System Settings → Privacy & Security → Microphone.", "error");
        setPhase("idle");
        return;
      }
    }
    const availability = await invoke("plugin:stt|is_available");
    if (!availability?.available) {
      await installThenStart();
      return;
    }
    await beginListening();
  } catch (err) {
    const raw = String(err?.message ?? err);
    voice.error = raw;
    showToast(`Voice dictation failed: ${friendlyVoiceError(raw)}`, "error");
    setPhase("idle");
  }
}

/// CoreAudio's device errors, translated. `!obj` (OSStatus 560947818) at
/// "input config" is what a Mac with NO usable input device — or a default
/// pointing at a disconnected one — answers with; the classic case is a Mac
/// mini whose only audio devices are an HDMI monitor speaker and the
/// built-in speakers, neither of which records.
export function friendlyVoiceError(raw) {
  const text = String(raw ?? "");
  if (/560947818|!obj|input config|no input device|recording error/i.test(text)) {
    return "no microphone answered. Connect one (USB mic, Bluetooth headset, or iPhone Continuity Camera), select it in System Settings → Sound → Input, then click the mic again.";
  }
  return text;
}

async function beginListening() {
  await invoke("plugin:stt|start_listening", { config: { maxDuration: MAX_UTTERANCE_MS } });
  setPhase("recording");
}

async function stopDictation() {
  setPhase("transcribing");
  try {
    await invoke("plugin:stt|stop_listening");
    // The final transcript arrives as a result event; `idle` (via the state
    // events) is the backstop if one never comes.
  } catch (err) {
    voice.error = String(err?.message ?? err);
    showToast(`Voice dictation failed: ${voice.error}`, "error");
    setPhase("idle");
  }
}

/// Web dictation (the browser build): SpeechRecognition replaces the plugin.
/// One session per utterance, interim results previewed live in the draft
/// through the same door typing uses, and the session's words kept in one
/// marked range so polish rewrites exactly what was heard — never a doubling
/// of it.
let webSession = null;

function startWebDictation() {
  const recognition = new (speechRecognitionConstructor())();
  // `continuous` is at best advisory on iOS (Safari ends on silence); the
  // session treats that end as the same stop a second click performs.
  recognition.continuous = true;
  recognition.interimResults = true;
  recognition.lang = navigator.language || "en-US";
  recognition.onstart = () => setPhase("recording");
  recognition.onresult = (event) => deliverWebResult(event);
  recognition.onerror = (event) => handleWebError(event?.error);
  recognition.onend = () => finishWebSession();
  setPhase("requesting");
  try {
    recognition.start();
    const draft = document.querySelector('textarea[data-input="draft"]');
    webSession = {
      recognition,
      failed: false,
      finalized: "",
      live: "",
      painted: "",
      /// Where this session's words live in the draft. Words typed around
      /// the range while recording are not re-anchored — dictating and
      /// typing at once is not a supported combination.
      anchor: { start: draft ? draft.selectionStart ?? draft.value.length : 0 },
      timer: setTimeout(() => stopWebDictation(), MAX_UTTERANCE_MS),
    };
  } catch (err) {
    voice.error = String(err?.message ?? err);
    showToast(`Voice dictation failed: ${voice.error}`, "error");
    setPhase("idle");
  }
}

function stopWebDictation() {
  const session = webSession;
  if (!session) return;
  setPhase("transcribing");
  try {
    session.recognition.stop();
  } catch { /* already stopped — onend finalizes */ }
}

function deliverWebResult(event) {
  const session = webSession;
  if (!session) return;
  let finalized = "";
  let interim = "";
  for (let index = 0; index < event.results.length; index += 1) {
    const result = event.results[index];
    const text = (result[0]?.transcript ?? "").trim();
    if (!text) continue;
    if (result.isFinal) finalized = finalized ? `${finalized} ${text}` : text;
    else interim = interim ? `${interim} ${text}` : text;
  }
  session.finalized = finalized;
  // The landing text is the composite the operator watched appear — an
  // interim tail the engine never finalized must not vanish at stop.
  session.live = finalized || interim ? `${finalized} ${interim}`.trim() : "";
  paintSessionText(session, session.live);
}

/// Paint the session's live text into the draft, replacing what the session
/// last painted: the interim stream previews, the final transcript lands,
/// and polish swaps its rewrite in place. The range is the session's own —
/// words the operator typed around it are never touched.
function paintSessionText(session, text) {
  const draft = document.querySelector('textarea[data-input="draft"]');
  if (!draft) return;
  const start = session.anchor.start;
  const insert = dressedForInsertion(
    draft.value.slice(0, start),
    draft.value.slice(start + session.painted.length),
    text,
  );
  draft.focus();
  draft.setRangeText(insert, start, start + session.painted.length, "end");
  session.painted = insert;
  draft.dispatchEvent(new Event("input", { bubbles: true }));
}

/// SpeechRecognition's error names, translated to fixes the operator can act
/// on. `aborted` accompanies the session's own stop — quiet, like the
/// plugin's mumble-before-the-mic-was-live case.
function handleWebError(code) {
  if (webSession && code !== "aborted") webSession.failed = true;
  if (voice.phase !== "idle") setPhase("idle");
  if (code === "not-allowed" || code === "service-not-allowed") {
    voice.error = "microphone access denied";
    showToast("Voice dictation needs the microphone — allow it for this page in the browser's site settings.", "error");
  } else if (code === "audio-capture") {
    voice.error = "no microphone answered";
    showToast("Voice dictation failed: this device has no microphone.", "error");
  } else if (code === "network") {
    voice.error = "speech service unreachable";
    showToast("Voice dictation failed: the browser's speech service was unreachable.", "error");
  } else if (code === "no-speech") {
    showToast("No speech detected — nothing was transcribed.", "info");
  } else if (code !== "aborted") {
    voice.error = String(code ?? "unknown error");
    showToast(`Voice dictation failed: ${voice.error}`, "error");
  }
}

/// Recognition ended — by the operator's stop, the utterance cap, Safari's
/// own silence cutoff, or an error (which already toasted). A clean end
/// lands whatever final text the session holds; an empty one just clears the
/// preview, matching the plugin's empty-transcript behavior.
function finishWebSession() {
  const session = webSession;
  webSession = null;
  if (!session) return;
  clearTimeout(session.timer);
  if (session.failed || !session.live.trim()) {
    if (session.painted) paintSessionText(session, "");
    setPhase("idle");
    return;
  }
  // Polish is an enhancement, never a gate: any failure keeps the raw
  // transcript — a slow or missing model can only cost the shine.
  if (voicePolishEnabled()) {
    setPhase("polishing");
    polishVoiceText(session.live)
      .catch(() => session.live)
      .then((polished) => {
        setPhase("idle");
        paintSessionText(session, polished);
      });
    return;
  }
  setPhase("idle");
  paintSessionText(session, session.live);
}

/// First-use (or model-removed) path: pick a model and download it. The pick
/// prefers anything already installed, then the plugin's recommended default,
/// then any non-advanced model the machine's RAM can hold — the large tiers
/// are a settings-surface decision, not a surprise download.
async function installThenStart() {
  const catalogue = await invoke("plugin:stt|list_models", { includeAdvanced: false });
  const pick = pickModel(catalogue?.models || []);
  if (!pick) {
    voice.error = "no usable speech model";
    showToast("No speech model is available for this machine.", "error");
    setPhase("idle");
    return;
  }
  voice.installModelId = pick.id;
  voice.installProgress = 0;
  setPhase("installing");
  // The one silent-looking stretch has a spoken intro: a first-use download
  // is ~75–466 MB, and a button that changes nothing for a minute reads as
  // dead. The toast + the busy pulse together name what is happening.
  showToast(`Downloading the speech model (~${Math.round(pick.sizeMb)} MB, one time) — dictation starts the moment it lands.`, "info");
  await invoke("plugin:stt|install_model", { id: pick.id });
  // Completion arrives via stt://download-progress (status "complete");
  // handleProgress activates the model and starts listening.
}

/// Pure choice over the catalogue: installed first, then the recommended
/// default, then the smallest model this machine's RAM can hold.
export function pickModel(models) {
  if (!models.length) return null;
  return models.find((m) => m.installed)
    || models.find((m) => m.recommended && m.fitsInMemory !== false)
    || models.find((m) => m.fitsInMemory !== false && !m.advanced)
    || null;
}

function handleState(payload) {
  if (payload?.state === "listening" && voice.phase !== "recording") {
    setPhase("recording");
  } else if (payload?.state === "processing" && voice.phase === "recording") {
    setPhase("transcribing");
  } else if (payload?.state === "idle" && (voice.phase === "recording" || voice.phase === "transcribing")) {
    // The plugin emits idle only after transcription finished; the result
    // handler normally got there first. This is the lost-result backstop.
    setPhase("idle");
  }
}

function handleProgress(payload) {
  if (voice.phase !== "installing") return;
  if (payload?.modelId && payload.modelId !== voice.installModelId) return;
  if (payload?.status === "downloading") {
    voice.installProgress = typeof payload.progress === "number" ? payload.progress : null;
    voice.phaseSince = Date.now();
    syncVoiceButton();
  } else if (payload?.status === "complete") {
    const modelId = voice.installModelId;
    invoke("plugin:stt|set_active_model", { id: modelId })
      .then(() => {
        showToast(`Speech model installed — dictation is starting.`, "info");
        return beginListening();
      })
      .catch((err) => {
        voice.error = String(err?.message ?? err);
        showToast(`Voice dictation failed: ${voice.error}`, "error");
        setPhase("idle");
      });
  } else if (payload?.status === "error") {
    voice.error = String(payload.message ?? "model download failed");
    showToast(`Speech model install failed: ${voice.error}`, "error");
    setPhase("idle");
  }
}

function handleResult(payload) {
  const text = typeof payload?.transcript === "string" ? payload.transcript : "";
  const now = Date.now();
  // Dual-subscription dedupe: the same transcript delivered on both event
  // paths inside the window inserts once.
  if (voice.lastResult && voice.lastResult.text === text
      && now - voice.lastResult.at < DEDUPE_WINDOW_MS) return;
  voice.lastResult = { text, at: now };
  if (!text.trim()) {
    setPhase("idle");
    return;
  }
  // Polish is an enhancement, never a gate: any failure lands the raw
  // transcript, so a slow or missing model can only cost the shine, never
  // the operator's words.
  if (voicePolishEnabled()) {
    setPhase("polishing");
    polishVoiceText(text)
      .catch(() => text)
      .then((polished) => {
        setPhase("idle");
        insertTranscript(polished);
      });
    return;
  }
  setPhase("idle");
  insertTranscript(text);
}

function handleError(payload) {
  const now = Date.now();
  const key = `${payload?.code ?? ""}:${payload?.message ?? ""}`;
  if (voice.lastError && voice.lastError.key === key
      && now - voice.lastError.at < DEDUPE_WINDOW_MS) return;
  voice.lastError = { key, at: now };
  if (voice.phase !== "idle") setPhase("idle");
  // A silent no-speech is normal mumble-before-the-mic-was-live; say it
  // quietly (info) instead of alarming. Everything else is a real failure.
  if (payload?.code === "NO_SPEECH") {
    showToast("No speech detected — nothing was transcribed.", "info");
  } else {
    voice.error = String(payload?.message ?? payload?.code ?? "unknown error");
    showToast(`Voice dictation failed: ${voice.error}`, "error");
  }
}

/// Seam dressing shared by both insertion doors: spoken text arrives
/// unpunctuated, so a bare join against a mid-word neighbor reads as one
/// giant word, and a fresh draft reads like a sentence, not a fragment.
function dressedForInsertion(before, after, text) {
  const clean = String(text ?? "").replace(/\r/g, "").replace(/\n{3,}/g, "\n\n").trim();
  if (!clean) return "";
  let insert = clean;
  if (before && !/\s$/.test(before) && !/^[.,!?;:)\]]/.test(insert)) insert = ` ${insert}`;
  if (after && !/^\s/.test(after)) insert = `${insert} `;
  if (!before.trim()) insert = insert.charAt(0).toUpperCase() + insert.slice(1);
  return insert;
}

/// Land a transcript in the draft at the caret, through the SAME door typing
/// uses: setRangeText preserves the textarea's own undo where the browser
/// allows it, and a bubbling `input` event drives the delegated draft handler
/// (state.drafts, send-state flip, auto-grow, glyph mirror, slash palette).
export function insertTranscript(text) {
  const ta = document.querySelector('textarea[data-input="draft"]');
  if (!ta) return;
  const value = ta.value;
  const start = ta.selectionStart ?? value.length;
  const end = ta.selectionEnd ?? value.length;
  const insert = dressedForInsertion(value.slice(0, start), value.slice(end), text);
  if (!insert) return;
  ta.focus();
  ta.setRangeText(insert, start, end, "end");
  ta.dispatchEvent(new Event("input", { bubbles: true }));
}
