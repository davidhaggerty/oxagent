#!/usr/bin/env node
// Live validation — the run-cost line (ux-analytics card 6): the number the
// operator reads is the one surface with no live proof.
//
// The run: "cost please" makes the fake provider answer in TWO provider
// calls — a `glob` tool call whose response carries NO usage chunk (the
// uncounted call, the shape a provider that never sends the terminal usage
// chunk has), then the prose answer WITH usage (the counted call). The run's
// rate therefore covers one of the run's two calls, and the rendered line
// must SAY so: "<rate> tok/s (1 of 2 calls measured)". A bare rate here would
// read as the run's whole speed — the exact lie the line's cohort clause
// exists to prevent.
//
// The drill asserts the PERSISTED line (the one that outlives the run — the
// gateway's reduction of the run's own usage frames) and the invariant over
// every usage line it observed: a rate never renders without its cohort.

import { launchApp, createSession, deleteSession } from "./lib.mjs";

function log(...args) { console.log("[run-cost-line]", ...args); }

const RATE = /(\d+(?:\.\d+)?) tok\/s/;
const CLAUSE = /\(1 of 2 calls measured\)/;

const sid = await createSession("run-cost-line-validation");
log("session", sid);

const { browser, page } = await launchApp(sid);

const ta = page.locator('textarea[data-input="draft"]');
await ta.click();
await page.keyboard.type("cost please", { delay: 30 });
await page.waitForTimeout(300);
await page.locator('form[data-form="send-message"] button[type="submit"]').click();
log("sent 'cost please' — the fixture answers with a usage-less tool call, then the prose");

// Every usage line the app renders — the live bubble's while the run streams
// and the persisted answer row's once it ends.
const observed = new Set();
const deadline = Date.now() + 120_000;
let durable = "";
while (Date.now() < deadline) {
  const lines = await page.evaluate(() =>
    [...document.querySelectorAll("#transcript .streaming-usage")]
      .map((node) => (node.textContent || "").trim())
      .filter(Boolean));
  for (const text of lines) observed.add(text);
  durable = await page.evaluate(() => {
    const row = document.querySelector('#transcript article[data-message-role="assistant"]');
    const line = row?.querySelector(".streaming-usage");
    return line ? (line.textContent || "").trim() : "";
  });
  if (durable) break;
  const dropped = await page.evaluate(() =>
    /connection to the gateway dropped/i.test(document.body.textContent || ""));
  if (dropped) {
    throw new Error("harness stream dropped mid-run (fixture instability under suite load) — re-run the drill");
  }
  await page.waitForTimeout(250);
}

log("usage lines observed:", JSON.stringify([...observed]));
log("persisted run-cost line:", durable);

if (!durable) {
  throw new Error("the persisted answer row carries no run-cost line — the run's usage never reached the transcript");
}
if (!RATE.test(durable)) {
  throw new Error(`the run-cost line carries no rate: ${durable}`);
}
if (!CLAUSE.test(durable)) {
  throw new Error(
    `the run-cost line does not name the rate's cohort (expected "(1 of 2 calls measured)"): ${durable}`,
  );
}

// The invariant over every line observed, live or persisted: a rate never
// renders without the calls it covers.
for (const text of observed) {
  if (RATE.test(text) && !CLAUSE.test(text)) {
    throw new Error(`a rate rendered without its cohort: ${text}`);
  }
}

log("rate:", (durable.match(RATE) || [])[0], "· cohort:", (durable.match(CLAUSE) || [])[0]);

log("cleanup DELETE", await deleteSession(sid));

log("LIVE VALIDATION PASSED");
await browser.close();
