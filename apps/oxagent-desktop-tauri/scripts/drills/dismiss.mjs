#!/usr/bin/env node
// Live validation — smoke journey item 10 (durable client-side error card
// with Dismiss, shipped in #316).
//
// Scenario: a message is sent through the real app; the gateway's SSE stream
// starts delivering content deltas (served by the fake provider); the client's
// stream fetch is aborted mid-flight — the streaming client sees a dropped
// stream and, with no terminal event, marks the error durable. The card must
// render a Dismiss button, clicking it must remove the card, and navigating
// away/back must not resurrect it.
//
// The abort is injected by wrapping window.fetch: any request whose URL
// contains "/stream" gets an AbortController that fires after the first
// content delta reaches the DOM.
//
// Requirements: a gateway with the fake provider wired in
// (npm run drill:fake-provider), the vite harness, and a chromium binary for
// playwright-core (see scripts/axe-audit.mjs header).

import { chromium } from "playwright-core";
import { launchApp, createSession, deleteSession } from "./lib.mjs";

function log(...args) { console.log("[dismiss]", ...args); }

const sid = await createSession("dismiss-validation");
log("session", sid);

const { browser, page } = await launchApp(sid);

// Wrap fetch: arm the abort for the stream request.
await page.evaluate(() => {
  window.__abortStream = () => {};
  const realFetch = window.fetch.bind(window);
  window.fetch = async (...args) => {
    const url = String(args[0] || "");
    const init = args[1] || {};
    if (url.includes("/stream") && !init.__abortArmed) {
      const ctrl = new AbortController();
      init.__abortArmed = true;
      init.signal = ctrl.signal;
      window.__abortStream = () => ctrl.abort();
      console.log("[dismiss] armed abort for", url);
    }
    return realFetch(url, init);
  };
});
// Wire a DOM observer for content deltas.
await page.evaluate(() => {
  window.__firstDelta = new Promise((resolve) => {
    const obs = new MutationObserver(() => {
      const text = document.querySelector("#transcript")?.textContent || "";
      if (text.includes("fake provider")) {
        obs.disconnect();
        resolve();
      }
    });
    obs.observe(document.querySelector("#transcript") || document.body, { childList: true, subtree: true, characterData: true });
    setTimeout(() => { obs.disconnect(); resolve(); }, 20000); // safety
  });
});

// Send a message the realistic way: type into the composer, submit with Enter.
await page.fill('textarea[data-input="draft"]', "Run a quick greeting.");
await page.press('textarea[data-input="draft"]', "Enter");

// Wait until a content delta lands in the transcript, then abort the stream.
await page.evaluate(async () => {
  await window.__firstDelta;
  window.__abortStream();
  console.log("[dismiss] aborted the stream");
});

// The dropped stream must render the durable card with a Dismiss button.
await page.waitForSelector('.error-message [data-action="dismiss-stream-error"]', { timeout: 15000 });
const cardText = await page.evaluate(() => document.querySelector(".error-message").textContent);
log("durable card rendered:", JSON.stringify(cardText.slice(0, 160)));
const hasDismiss = await page.evaluate(() => !!document.querySelector('.error-message [data-action="dismiss-stream-error"]'));
if (!hasDismiss) throw new Error("Dismiss button missing on durable card");

// Click Dismiss → card must disappear.
await page.click('.error-message [data-action="dismiss-stream-error"]');
await page.waitForTimeout(600);
const gone = await page.evaluate(() => !document.querySelector(".error-message"));
log("card gone after Dismiss:", gone);
if (!gone) throw new Error("card still present after Dismiss");

// Re-render trigger (navigate away and back) must not resurrect the card.
await page.click('[data-action="select-benchmarks"]').catch(() => {});
await page.waitForTimeout(400);
await page.click('[data-action="select-chat"]').catch(() => {});
await page.waitForTimeout(600);
const afterNav = await page.evaluate(() => !document.querySelector(".error-message"));
log("card stays dismissed across navigation:", afterNav);
if (!afterNav) throw new Error("card resurrected after navigation");

// Cleanup: delete the throwaway session.
log("cleanup DELETE", await deleteSession(sid));

log("LIVE VALIDATION PASSED");
await browser.close();
