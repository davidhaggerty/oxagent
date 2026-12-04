// Completion sounds: a tiny Web Audio synth for the moments that matter to
// an operator who isn't watching — a run finished (done chime), a run failed
// (descending error tone), provider trouble popped up mid-run (the retry
// blip: transient-failure retries, empty-response retries, stream recovery),
// or the agent stopped to wait on a decision (the ask chime).
// No audio assets: the notes are synthesized from oscillators, so the sounds
// ship with the bundle, work identically in the Tauri webview and the
// gateway-served browser build, and add nothing to the CSP surface (Web
// Audio needs no media-src entry).
//
// The `oxagent.completionSound` preference (applyCompletionSound in core.js)
// gates playback: "off" never plays, "unfocused" (default) plays only while
// the window is not frontmost (the same signal the chrome-dim CSS reads), and
// "always" ignores focus. Playback is best-effort everywhere — audio must
// never break the run-completion or goal-event paths it rides on.

import { state } from "./core.js";

// WKWebView starts an AudioContext suspended unless one was created inside a
// user gesture, so the context is primed on send (a click/keypress) and on
// the settings toggle — by the time a run completes minutes later it is
// already running. Completion callbacks only ever reuse it.
let audioContext = null;

const COMPLETION_SOUND_MODES = new Set(["off", "unfocused", "always"]);

// Note frequencies (Hz): the done chime climbs G5 → C6; the goal variant adds
// a terminal E6; the ask chime opens on the same G5 and then steps up a whole
// tone to A5 instead of resolving — the app's voice putting a question
// instead of answering one; the error tone descends E4 → B3 so a failure is
// audible as a failure without being an alarm; the retry blip is one low E4.
const NOTE_G5 = 783.99;
const NOTE_C6 = 1046.5;
const NOTE_E6 = 1318.51;
const NOTE_A5 = 880.0;
const NOTE_E4 = 329.63;
const NOTE_B3 = 246.94;

// The retry blip's coalescing window: provider trouble arrives in bursts (a
// backoff ladder, the same frame on two subscriptions), and one blip per
// window is enough to be heard without machine-gunning.
const RETRY_BLIP_MIN_INTERVAL_MS = 10_000;
let lastRetryBlipAt = 0;

// The ask chime's coalescing window. Approvals arrive in bursts by design — a
// question tool's N-question ask emits one approval_requested per question, a
// swarm wave can park several children at once, and one frame can be delivered
// twice (once per subscription). The burst is one moment the operator has to
// walk back to, so it is one chime. The window is shorter than the retry
// blip's: two genuinely separate approvals minutes apart must both land, and
// only the frames inside one burst should collapse.
const APPROVAL_CHIME_MIN_INTERVAL_MS = 4_000;
let lastApprovalChimeAt = 0;

// Test hook: drop the cached context so a freshly stubbed AudioContext global
// is the one the next priming creates, and reset the blip throttle.
export function resetAudioContextForTest() {
  audioContext = null;
  lastRetryBlipAt = 0;
  lastApprovalChimeAt = 0;
}

function windowInactive() {
  try {
    return (
      typeof document !== "undefined" &&
      document.documentElement.hasAttribute("data-window-inactive")
    );
  } catch {
    return false;
  }
}

// Create (or resume) the shared AudioContext. Call from user-gesture paths —
// send and the settings toggle — so the webview counts it as activated.
export function primeAudioContext() {
  try {
    if (typeof AudioContext === "undefined") return;
    if (!audioContext || audioContext.state === "closed") {
      audioContext = new AudioContext();
    }
    if (audioContext.state === "suspended") {
      audioContext.resume().catch(() => {});
    }
  } catch {
    audioContext = null;
  }
}

function completionSoundActive() {
  // The blanket mute outranks the operator's sound mode: "always" + muted is
  // still silent, which is the whole point of having a mute at all.
  if (state.muted) return false;
  const mode = state.completionSound;
  if (!COMPLETION_SOUND_MODES.has(mode) || mode === "off") return false;
  return mode === "always" || windowInactive();
}

function playNotes(notes, oscillatorType, peakGain) {
  if (!completionSoundActive()) return;
  primeAudioContext();
  if (!audioContext || audioContext.state !== "running") return;
  try {
    for (const [frequency, startOffset] of notes) {
      scheduleTone(frequency, startOffset, oscillatorType, peakGain);
    }
  } catch {
    // A failed synth is a silent run completion, never an error card.
  }
}

// One enveloped note: ~12ms attack to the peak, then an exponential decay —
// no click on onset, no sustained oscillator left running.
function scheduleTone(frequency, startOffset, oscillatorType, peakGain) {
  const startTime = audioContext.currentTime + startOffset;
  const duration = 0.5;
  const oscillator = audioContext.createOscillator();
  const gain = audioContext.createGain();
  oscillator.type = oscillatorType;
  oscillator.frequency.value = frequency;
  gain.gain.setValueAtTime(0.0001, startTime);
  gain.gain.exponentialRampToValueAtTime(peakGain, startTime + 0.012);
  gain.gain.exponentialRampToValueAtTime(0.0001, startTime + duration);
  oscillator.connect(gain).connect(audioContext.destination);
  oscillator.start(startTime);
  oscillator.stop(startTime + duration + 0.05);
}

// Run terminal event. "completed" gets the ascending done chime; every other
// terminal status (llm_error, max_iterations, …) gets the descending error
// tone — a failed run has stopped and awaits the operator exactly like a
// completed one. The operator-stop path never calls this — the operator
// stopped it.
export function playRunSound(status) {
  if (status === "completed") {
    playNotes(
      [
        [NOTE_G5, 0],
        [NOTE_C6, 0.16],
      ],
      "sine",
      0.22,
    );
  } else {
    playNotes(
      [
        [NOTE_E4, 0],
        [NOTE_B3, 0.18],
      ],
      "triangle",
      0.18,
    );
  }
}

// Provider trouble popped up mid-run (a retry, a recovery): one short low
// note, throttled to one per RETRY_BLIP_MIN_INTERVAL_MS so a burst of frames
// — the same trouble delivered twice, or a backoff ladder — sounds once.
// The throttle advances on every un-throttled call, even a silent one (the
// preference or focus gated it off): the burst is still one moment.
export function playRetryBlip() {
  const now = Date.now();
  if (now - lastRetryBlipAt < RETRY_BLIP_MIN_INTERVAL_MS) return;
  lastRetryBlipAt = now;
  playNotes([[NOTE_E4, 0]], "triangle", 0.15);
}

// The agent stopped and is waiting on a decision: a command approval, a
// plan-mode gate, or a question it cannot answer alone. This is the one
// moment the operator must walk back to the window for, and it was silent —
// an unattended run could sit on an approval for the length of the broker
// timeout and nothing said so. The chime is the done chime's opening note
// and then, instead of its resolving fourth, a whole tone up that never
// lands: the same voice, asking rather than answering. Throttled to one per
// APPROVAL_CHIME_MIN_INTERVAL_MS so a batch of questions is one knock.
export function playApprovalSound() {
  const now = Date.now();
  if (now - lastApprovalChimeAt < APPROVAL_CHIME_MIN_INTERVAL_MS) return;
  lastApprovalChimeAt = now;
  playNotes(
    [
      [NOTE_G5, 0],
      [NOTE_A5, 0.13],
    ],
    "sine",
    0.2,
  );
}

// Goal verified: the done chime plus a terminal high note — a bigger moment
// than one run, so the arpeggio is one note longer.
export function playGoalCompleteSound() {
  playNotes(
    [
      [NOTE_G5, 0],
      [NOTE_C6, 0.16],
      [NOTE_E6, 0.32],
    ],
    "sine",
    0.22,
  );
}
