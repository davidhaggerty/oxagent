#!/usr/bin/env node
// Live sidebar measurement — smoke journey item 12 (~300 seeded sessions):
// boot time to a rendered thread list, and per-search-flush render latency
// (debounced 120ms). Numbers are real-browser timings (headless chromium).
//
// Usage:
//   npm run drill:sidebar-scale             # measure with the DB as-is
//   npm run drill:sidebar-scale -- --seed 300   # seed 300, measure, clean up
//
// Seeding (--seed N) inserts N metadata-marked sessions directly into the
// gateway DB (OXAGENT_DB_PATH) and removes exactly those rows before exiting —
// real sessions are never touched (see seed-sessions.mjs).

import { HARNESS, launchApp, DB_PATH, probeGateway } from "./lib.mjs";
import { seedSessions, cleanupSeeded, seededSessionCount } from "./seed-sessions.mjs";

function log(...args) { console.log("[sidebar-scale]", ...args); }

const seedArg = process.argv.indexOf("--seed");
const seedCount = seedArg >= 0 ? Number(process.argv[seedArg + 1] || 300) : 0;
if (seedCount > 0) {
  if (!DB_PATH) throw new Error("--seed requires OXAGENT_DB_PATH (the gateway's sqlite DB)");
  // Fail before seeding: a dead gateway or wrong token would otherwise pay a
  // seed-then-cleanup round-trip (and the seed only makes sense against the
  // gateway the measurement targets anyway).
  await probeGateway();
  log(`seeding ${seedCount} sessions...`);
  try {
    seedSessions(seedCount);
    const landed = seededSessionCount();
    if (landed < seedCount) {
      throw new Error(`seed verification failed: ${landed}/${seedCount} rows in ${DB_PATH} — wrong DB file or partial insert`);
    }
    log(`seed confirmed: ${landed} rows in ${DB_PATH}`);
  } catch (err) {
    // A verification failure happens before the main try/finally — clean up
    // here or the seeded rows leak into the gateway DB. Cleanup can itself
    // fail (DB unreachable) — never let it mask the original seed error.
    try {
      const removed = cleanupSeeded();
      log(`cleaned up ${removed} leaked seed row(s) after failure`);
    } catch (cleanupErr) {
      log(`cleanup also failed (${cleanupErr.message}) — original seed error follows`);
    }
    throw err;
  }
}

try {
  // No selected session — cold boot to the thread list. launchApp is asked not
  // to navigate so the boot timer starts before the goto.
  const { browser, page } = await launchApp(null, { navigate: false });

  const navStart = Date.now();
  await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
  let cards = 0;
  let stablePolls = 0;
  for (let i = 0; i < 60; i++) {
    await page.waitForTimeout(250);
    const now = await page.evaluate(() => document.querySelectorAll(".thread-card").length);
    // Stability only counts once the list has started painting: a boot where
    // the session fetch is still in flight holds at 0 cards, and breaking on
    // "3 stable zeros" would time-box the measurement before the first paint.
    if (now === cards && now > 0) stablePolls += 1;
    else if (now !== cards) stablePolls = 0;
    cards = now;
    // The 100-card break only fires at scale (300 seeded sessions); below that
    // the poll would run the full 15s and report the timeout as boot time.
    // Break when the count stops growing (3 consecutive stable polls) instead.
    if (cards >= 100 || stablePolls >= 3) break;
  }
  const bootMs = Date.now() - navStart;
  log(`boot to ${cards} thread cards: ${bootMs}ms`);
  // A 0-card boot is a failed measurement, not a valid one: the stable-count
  // break fires on zeros (~750ms), so a boot where the session list never
  // rendered would false-green as a fast "scale" run. The seeded path expects
  // the full group-capped set (10 projects x 30); the unseeded path just needs
  // the list to have rendered at all.
  const expectedMin = seedCount >= 100 ? 100 : 1;
  if (cards < expectedMin) {
    throw new Error(`boot rendered ${cards} thread cards (expected >= ${expectedMin}) — the session list never painted; not a measurement`);
  }

  // Per-search-flush latency: dispatch input, time the debounced re-render via
  // a MutationObserver on the thread list. characterData is required: a
  // no-match search re-renders the same empty-guide structure with a different
  // query string, which morphdom patches as a TEXT change — without
  // characterData the observer never fires and the sample is mislabeled
  // "no mutation (memo skip?)" (measured 124ms with it on).
  const flush = await page.evaluate(async () => {
    const input = document.querySelector('input[data-input="search"]');
    const list = document.querySelector(".rail-section-list.threads");
    const samples = [];
    for (const term of ["alpha", "zzz-nomatch", "", "g", "gamma"]) {
      const start = performance.now();
      let resolved = false;
      await new Promise((resolve) => {
        const obs = new MutationObserver(() => {
          obs.disconnect();
          resolved = true;
          samples.push({ term, ms: performance.now() - start });
          resolve();
        });
        obs.observe(list, { childList: true, subtree: true, characterData: true });
        input.value = term;
        input.dispatchEvent(new Event("input", { bubbles: true }));
        setTimeout(() => {
          if (!resolved) {
            obs.disconnect();
            samples.push({ term, ms: -1 });
            resolve();
          }
        }, 2000);
      });
      await new Promise((r) => setTimeout(r, 250));
    }
    return samples;
  });
  for (const s of flush) log(`search flush "${s.term}": ${s.ms >= 0 ? s.ms.toFixed(1) + "ms" : "no mutation (memo skip?)"}`);

  const cardsNow = await page.evaluate(() => document.querySelectorAll(".thread-card").length);
  log(`thread cards now: ${cardsNow}`);

  // The flush metric times the app's re-render — a gateway that died mid-run
  // would render error states at similar latency, false-greening the samples
  // (measured 122-134ms through a dead gateway in #351). Fail loudly instead.
  const errorState = await page.evaluate(() =>
    !!document.querySelector(".error-banner, [data-error-banner], .run-error-card")
  );
  if (errorState) {
    throw new Error("app rendered an error state during search flushes — the gateway died mid-run; not a measurement");
  }

  await browser.close();
} finally {
  if (seedCount > 0) {
    const removed = cleanupSeeded();
    log(`cleaned up ${removed} seeded session(s)`);
  }
}
