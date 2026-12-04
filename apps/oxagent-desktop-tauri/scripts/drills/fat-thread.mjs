#!/usr/bin/env node
// Fat-thread open measurement: seed ONE
// session with ~800 messages across ~10 runs, open it in the real rendered
// app, and time click → first transcript block paint → transcript settled.
// The regression gate for thread-open work.
//
// With the open path painting a tail window and backfilling the rest (W2.2),
// "first paint" is the WINDOW's paint and "settled" is the FULL transcript
// after the backfill — the loop below keeps polling until the block count
// reaches the seeded thread's renderable count, so a backfill that stalls is
// a failed run rather than a fast one.
//
// Usage:
//   npm run drill:fat-thread                       # seed 800/10, measure, clean up
//   npm run drill:fat-thread -- --messages 1600    # fatter thread
//   npm run drill:fat-thread -- --keep             # leave the seed in place
//   npm run drill:fat-thread -- --reuse            # measure the existing seed
//
// Requires the usual drill env (OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
// chromium) plus OXAGENT_DB_PATH — seeding writes straight to the gateway DB.

import { HARNESS, launchApp } from "./lib.mjs";
import { seedFatThread, cleanupFatThread, fatThreadSessionId, fatThreadBlockCount } from "./seed-fat-thread.mjs";

function log(...args) { console.log("[fat-thread]", ...args); }

const arg = (name) => {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 ? process.argv[i + 1] : undefined;
};
const messages = Number(arg("messages") || 800);
const runs = Number(arg("runs") || 10);
const keep = process.argv.includes("--keep");
const reuse = process.argv.includes("--reuse");

let seed = null;
if (reuse) {
  const existing = fatThreadSessionId();
  if (!existing) throw new Error("--reuse found no seeded fat thread — run without --reuse first");
  log(`reusing seeded session ${existing}`);
  seed = { sessionId: existing };
} else {
  log(`seeding ${messages} messages across ${runs} runs...`);
  seed = seedFatThread({ messages, runs });
  log(`seeded ${seed.sessionId}: ${seed.messages} messages, ${seed.runs} runs, ${seed.steps} steps, ${seed.events} events`);
}
const expectedBlocks = fatThreadBlockCount(seed.sessionId);
if (!expectedBlocks) throw new Error("seeded session has no renderable blocks — wrong DB file?");

try {
  const { browser, page } = await launchApp(null, { navigate: false });
  try {
    const navStart = Date.now();
    await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
    // Boot to a rendered sidebar (the fat thread's card present).
    await page.waitForSelector(`.thread-card[data-session="${seed.sessionId}"]`, { timeout: 20_000 });
    const bootMs = Date.now() - navStart;
    log(`boot to sidebar with the fat thread: ${bootMs}ms`);

    // Click → first transcript block paint → settled block count. The app
    // boots with no session selected, so the first [data-tkey] block in the
    // message list IS the fat thread's first paint.
    const open = await page.evaluate(async ({ sessionId, expectedBlocks }) => {
      const card = document.querySelector(`.thread-card[data-session="${sessionId}"] [data-action="select-session"]`);
      if (!card) throw new Error("fat thread card vanished before click");
      const blockCount = () => document.querySelectorAll(".message-list [data-tkey]").length;
      const apiResources = () => performance.getEntriesByType("resource")
        .filter((r) => r.name.includes("/__tauri_gateway/api/v1/"))
        .length;
      const resourcesBefore = apiResources();
      const t0 = performance.now();
      card.click();
      let firstPaintMs = null;
      let settledCount = 0;
      let stablePolls = 0;
      for (let i = 0; i < 200; i++) {
        await new Promise((r) => setTimeout(r, 100));
        const now = blockCount();
        if (firstPaintMs === null && now > 0) firstPaintMs = performance.now() - t0;
        if (now === settledCount && now > 0) stablePolls += 1;
        else { stablePolls = 0; settledCount = now; }
        if (stablePolls >= 5 && now >= expectedBlocks) break;
      }
      // The open-path request waterfall: only entries the click added, named
      // without the harness proxy prefix, with sizes (transferSize is 0 for
      // 304s / cached — decodedBodySize covers those).
      const opened = performance.getEntriesByType("resource")
        .slice(resourcesBefore)
        .filter((r) => r.name.includes("/__tauri_gateway/api/v1/"))
        .map((r) => ({
          path: r.name.split("/__tauri_gateway")[1],
          bytes: r.decodedBodySize || r.transferSize || 0,
        }));
      const totalBytes = opened.reduce((sum, r) => sum + r.bytes, 0);
      const largest = opened.reduce((a, b) => (b.bytes > (a?.bytes ?? -1) ? b : a), null);
      return {
        firstPaintMs,
        settledMs: performance.now() - t0,
        blocks: blockCount(),
        expectedBlocks,
        requests: opened.length,
        totalBytes,
        largest,
      };
    }, { sessionId: seed.sessionId, expectedBlocks });

    if (open.blocks === 0) {
      throw new Error("transcript never painted — not a measurement");
    }
    // Tolerance for renderer-side collapsing (e.g. empty-content turns) — a
    // count far below the seeded shape means the history render silently
    // truncated, which is exactly the regression this drill guards.
    if (open.blocks < Math.floor(expectedBlocks * 0.9)) {
      throw new Error(`transcript settled at ${open.blocks} blocks (expected ${expectedBlocks}) — truncated render`);
    }
    log(`click → first transcript block: ${open.firstPaintMs?.toFixed(0)}ms`);
    log(`click → transcript settled (${open.blocks}/${open.expectedBlocks} blocks): ${open.settledMs.toFixed(0)}ms`);
    log(`open-path requests: ${open.requests} (${(open.totalBytes / 1024).toFixed(0)} KiB; largest ${open.largest ? `${(open.largest.bytes / 1024).toFixed(0)} KiB ${open.largest.path}` : "n/a"})`);
    console.log("LIVE VALIDATION PASSED");
  } finally {
    await browser.close();
  }
} finally {
  if (!keep && !reuse) {
    const removed = cleanupFatThread();
    log(`cleaned up ${removed} seeded session(s)`);
  }
}
