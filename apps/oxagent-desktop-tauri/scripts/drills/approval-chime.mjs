#!/usr/bin/env node
// Live proof of the approval ask chime (delight loop, F-DEL-1). The unit
// tests pin the synth in isolation; this proves the REAL app, in a REAL
// browser, against a REAL gateway, schedules the ask chime's two notes at the
// moment a run actually parks on an approval — the one moment an operator who
// walked away from the window has to be called back for.
//
// How it observes audio without a speaker: an init script wraps AudioContext
// before the app's first line runs and records every oscillator's frequency
// into `window.__oscNotes`. Chromium renders the graph whether or not the
// machine has an output device, so the note list IS the proof. The same list
// then has to be checked for what it must NOT contain: the done chime's
// resolving C6 (1046.5 Hz). An approval is a question, and a question never
// resolves — if the run also finished here, the assertion would pass on the
// wrong sound.
//
// The fake provider returns a `write` tool call when the prompt contains
// "approval"; under the prompt approval policy the agent loop opens a pending
// approval and the floater renders — same fixture as approval-floater.mjs.

import { createSession, deleteSession, launchApp } from "./lib.mjs";

const log = (...a) => console.log("[approval-chime]", ...a);
const ASK_CHIME = [783.99, 880.0];
const DONE_CHIME_RESOLUTION = 1046.5;

const sid = await createSession("approval-chime-drill");
const { browser, page } = await launchApp(sid);

// Record the Web Audio graph from before the app boots. `wrap` keeps the real
// prototype chain intact so the app's own priming/resume logic is untouched —
// only the oscillators are tallied.
await page.addInitScript(() => {
  window.__oscNotes = [];
  const Native = window.AudioContext;
  if (!Native) return;
  class RecordingAudioContext extends Native {
    createOscillator() {
      const osc = super.createOscillator();
      const frequency = osc.frequency;
      const nativeSet = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(frequency), "value");
      Object.defineProperty(frequency, "value", {
        get() { return nativeSet.get.call(frequency); },
        set(v) { window.__oscNotes.push(v); return nativeSet.set.call(frequency, v); },
        configurable: true,
      });
      return osc;
    }
  }
  window.AudioContext = RecordingAudioContext;
});
// The preference is read at the moment the sound would fire; `always` is the
// one mode that is not focus-gated, so the assertion is about the NOTE CHOICE
// rather than about whether this run happened to own the window.
await page.evaluate(() => localStorage.setItem("oxagent.completionSound", "always"));
await page.reload({ waitUntil: "domcontentloaded" });
await page.waitForTimeout(1200);

const ta = page.locator('textarea[data-input="draft"]');
await ta.click();
await page.keyboard.type("approval chime please", { delay: 25 });
await page.waitForTimeout(200);
await page.locator('form[data-form="send-message"] button[type="submit"]').click();

await page
  .waitForSelector('[data-action="approve-oxloop"], .approval-floater, [data-action="deny-oxloop"]', { timeout: 20000 })
  .catch(() => {});
await page.waitForTimeout(1500);

const floaterShown = await page.evaluate(
  () => Boolean(document.querySelector('[data-action="approve-oxloop"], .approval-floater, [data-action="deny-oxloop"]')),
);
if (!floaterShown) {
  const body = await page.evaluate(() => document.body.textContent.slice(0, 300));
  log("no floater; body:", body);
  log("cleanup DELETE", await deleteSession(sid));
  await browser.close();
  process.exit(1);
}

const notes = await page.evaluate(() => window.__oscNotes || []);
log("oscillator notes:", JSON.stringify(notes));
if (notes.length === 0) {
  log("cleanup DELETE", await deleteSession(sid));
  await browser.close();
  throw new Error("no oscillator was scheduled — the app scheduled no sound at the approval");
}

// The ask chime is the done chime's opening note plus a whole tone up, so the
// first two notes are exactly its pair.
const asked = notes.slice(0, 2);
if (asked[0] !== ASK_CHIME[0] || asked[1] !== ASK_CHIME[1]) {
  log("cleanup DELETE", await deleteSession(sid));
  await browser.close();
  throw new Error(`expected the ask chime ${JSON.stringify(ASK_CHIME)}, got ${JSON.stringify(asked)}`);
}
if (notes.includes(DONE_CHIME_RESOLUTION)) {
  log("cleanup DELETE", await deleteSession(sid));
  await browser.close();
  throw new Error("the run's done chime also played — an approval asks, it never resolves");
}

// Deny to unblock the run, then clean up.
await page.evaluate(() => {
  document.querySelector('[data-action="deny-oxloop"], [data-action="resolve-approval"]')?.click();
}).catch(() => {});
await page.waitForTimeout(1000);
log("cleanup DELETE", await deleteSession(sid));
await browser.close();

log("LIVE VALIDATION PASSED");