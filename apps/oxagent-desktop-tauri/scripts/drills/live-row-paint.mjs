#!/usr/bin/env node
// The live row's paint mode: settled history opts into `content-visibility:
// auto`, the streaming row must NOT.
//
// Why this exists. `content-visibility: auto` makes a row its own skip/contain
// paint region. A row whose text grows on every delta crosses that boundary
// over and over, and each skip→render transition re-rasterizes the whole row; a
// region painted on its own loses the ordinary path's subpixel antialiasing, so
// the bubble's prose reads bolder and then normal again on the next paint — the
// operator's "randomly going bold then unbolding" flash. The exemption only
// works if the engine actually resolves the cascade that way, which is the one
// thing happy-dom cannot answer and the stylesheet-source pin cannot see.
//
// Shape-only on purpose: no gateway, no token, no seeded session. The rows carry
// the same markup `render/chat.js` emits (`.message-list > .message`, and
// `.message.assistant.streaming` for the live bubble), against the SHIPPED
// stylesheet read off disk. Run it in the app's engine family:
//
//   node scripts/drills/live-row-paint.mjs --engine=webkit
//   npx playwright-core install webkit   # once per machine

import { readFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { drillEngine, launchDrillBrowser } from "./engine.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const styles = readFileSync(join(here, "../../src/styles.css"), "utf8");

const rows = `
  <div class="message-list" role="log">
    <article class="message user"><div class="message-body"><div class="message-content markdown-body"><p>hello</p></div></div></article>
    <article class="message assistant"><div class="message-body"><div class="message-content markdown-body"><p>hi there</p></div></div></article>
    <article class="message assistant streaming"><div class="message-body"><div class="message-content markdown-body"><p>partial answer</p><span class="stream-caret"></span></div></div></article>
  </div>`;

const engine = drillEngine();
const { browser } = await launchDrillBrowser({ engine });
try {
  const page = await browser.newPage();
  await page.setContent(`<!doctype html><html data-density="terminal"><head><style>${styles}</style></head><body>${rows}</body></html>`);

  const resolved = await page.evaluate(() => {
    const read = (selector) => {
      const el = document.querySelector(selector);
      if (!el) return null;
      const value = getComputedStyle(el).contentVisibility;
      return value === undefined ? "" : String(value);
    };
    return {
      supported: "contentVisibility" in getComputedStyle(document.body),
      settledHistory: [read(".message-list > .message.user"), read(".message-list > .message.assistant:not(.streaming)")],
      live: read(".message-list > .message.streaming"),
    };
  });

  if (!resolved.supported) {
    throw new Error(`${engine} does not expose contentVisibility — this gate cannot run on it, and a silent pass would claim a lane that never ran`);
  }
  if (resolved.live === null) throw new Error("the live row did not render — the fixture shape drifted from render/chat.js");

  const problems = [];
  for (const value of resolved.settledHistory) {
    if (value !== "auto") problems.push(`settled row resolved content-visibility '${value}' — expected 'auto' (the W4.4 skip pass is gone for history)`);
  }
  if (resolved.live !== "visible") {
    problems.push(`LIVE row resolved content-visibility '${resolved.live}' — it must be 'visible': a row repainted on every delta may never be a skip/contain paint region (bold-then-unbold flash)`);
  }
  if (problems.length) throw new Error(`${engine}:\n  - ${problems.join("\n  - ")}`);

  console.log(`${engine}: settled rows '${resolved.settledHistory[0]}' · live row '${resolved.live}'`);
  console.log("LIVE ROW PAINT VALIDATION PASSED");
} finally {
  await browser.close();
}
