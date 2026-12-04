#!/usr/bin/env node
// Live validation — smoke journey item 11 (composer Send enables on typing
// and sends on CLICK, shipped in #317). Also verifies focus/caret survive
// typing (no per-keystroke re-render). Runs against the real gateway + fake
// streaming provider.

import { launchApp, createSession, deleteSession } from "./lib.mjs";

function log(...args) { console.log("[send-click]", ...args); }

const sid = await createSession("send-click-validation");
log("session", sid);

const { browser, page } = await launchApp(sid);

const btn = page.locator('form[data-form="send-message"] button[type="submit"]');
log("send disabled before typing:", await btn.isDisabled());

// Type character-by-character so focus/caret stay in the textarea.
const ta = page.locator('textarea[data-input="draft"]');
await ta.click();
await page.keyboard.type("Click me to send", { delay: 40 });
await page.waitForTimeout(300);

log("send disabled after typing:", await btn.isDisabled());
const focusOk = await page.evaluate(() => document.activeElement?.matches?.('textarea[data-input="draft"]'));
log("textarea still focused after typing:", focusOk);
if (await btn.isDisabled()) throw new Error("Send button did not enable on typing");
if (!focusOk) throw new Error("typing lost textarea focus");

// Track the stream fetch so we can wait for the run to start.
await page.evaluate(() => {
  window.__streamStarted = new Promise((resolve) => {
    const realFetch = window.fetch.bind(window);
    window.fetch = async (...args) => {
      if (String(args[0] || "").includes("/stream")) resolve(true);
      return realFetch(...args);
    };
  });
});

// CLICK Send — the path that was dead before the fix.
await btn.click();
await page.evaluate(async () => { await window.__streamStarted; });
// The operator's own turn must be on screen from the click: the composer
// clears the draft and the persisted row only arrives with the terminal
// history reload, so without the optimistic echo the message they just sent is
// invisible for the whole run.
await page.waitForTimeout(400);
const echoed = await page.evaluate(() =>
  [...document.querySelectorAll("#transcript .message.user .message-content")]
    .map((node) => node.textContent.trim()));
log("user bubble right after the click:", JSON.stringify(echoed));
const copies = echoed.filter((text) => text.includes("Click me to send")).length;
if (copies !== 1) {
  throw new Error(`expected the sent message once while its run is in flight, saw ${copies}: ${JSON.stringify(echoed)}`);
}

await page.waitForTimeout(2100);
const transcript = await page.evaluate(() => document.querySelector("#transcript")?.textContent || "");
log("transcript has assistant content:", transcript.includes("fake provider"));
if (!transcript.includes("fake provider")) throw new Error("clicked send did not produce a run");

// The draft was consumed.
const taValue = await page.evaluate(() => document.querySelector('textarea[data-input="draft"]')?.value);
log("draft cleared after send:", taValue === "");

// Wait for the run to complete (fake provider finishes ~3s), then the Send
// button must be enabled again with an empty draft (gated off).
await page.waitForTimeout(4000);
// Under heavy suite load the dev-harness proxy has occasionally dropped the
// SSE stream mid-run — the app then honestly renders its dropped-run card
// (Retry, no composer submit). That's a fixture failure, not a product one:
// fail fast with a clear signal instead of a 30s locator timeout.
for (let i = 0; i < 20 && !(await btn.count()); i++) {
  const dropped = await page.evaluate(() =>
    /connection to the gateway dropped/i.test(document.body.textContent || ""));
  if (dropped) throw new Error("harness stream dropped mid-run (fixture instability under suite load) — re-run the drill");
  await page.waitForTimeout(500);
}
log("send disabled after completion:", await btn.isDisabled());

// After the run, the persisted row owns the turn — the echo yielded, so the
// message appears exactly once, and it is now the real (rateable) row.
const settled = await page.evaluate(() =>
  [...document.querySelectorAll("#transcript .message.user .message-content")]
    .map((node) => node.textContent.trim()));
const settledCopies = settled.filter((text) => text.includes("Click me to send")).length;
log("user bubble after completion:", JSON.stringify(settled));
if (settledCopies !== 1) {
  throw new Error(`after the run the sent message renders ${settledCopies} times: ${JSON.stringify(settled)}`);
}

// Cleanup.
log("cleanup DELETE", await deleteSession(sid));

log("LIVE VALIDATION PASSED");
await browser.close();
