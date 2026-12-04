#!/usr/bin/env node
// Drill: capture the product screenshots in `assets/screenshots/`.
//
// The README's images are captures of the real frontend renderers against an
// isolated gateway profile, so refreshing them is a repeatable run rather than
// an ad hoc one: this drives the same harness the live-validation drills use
// and writes into `assets/screenshots/`.
//
// Usage (an isolated lane, never the operator's 18789):
//   scripts/make-isolated-config.sh --dir /tmp/oxagent-shots --token "$TOKEN"
//   oxagent gateway start -c /tmp/oxagent-shots/config.toml &
//   OXAGENT_GATEWAY_URL=http://127.0.0.1:18900 OXAGENT_CONFIG_DIR=/tmp/oxagent-shots \
//     npm run web:dev &
//   OXAGENT_GATEWAY_URL=http://127.0.0.1:18900 OXAGENT_GATEWAY_TOKEN="$TOKEN" \
//     npm run drill:product-screenshots
//
// The benchmark capture needs an EMPTY benchmark lab: the welcome card renders
// only when no definition and no run exists, so run it against a fresh profile.

import path from "node:path";
import { fileURLToPath } from "node:url";
import { launchApp } from "./lib.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(here, "../../../..");
const OUT = path.join(REPO, "assets/screenshots/benchmarks.png");
// The default desktop window, and the size every image in this set is shot at.
const VIEWPORT = { width: 1480, height: 940 };

const log = (...args) => console.log("[product-screenshots]", ...args);

const { browser, page } = await launchApp("", {});
try {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.setViewportSize(VIEWPORT);
  // The centre tab is remembered across boots; set it before the paint so the
  // capture never shows the chat surface first.
  await page.evaluate(() => localStorage.setItem("oxagent.centerTab", "benchmarks"));
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForSelector(".benchmark-welcome", { timeout: 30000 });
  // Settled theme and fonts: the first paint after the welcome mounts still
  // swaps the display face in.
  await page.waitForTimeout(1500);
  await page.screenshot({ path: OUT });
  log(`wrote ${OUT}`);
  log(`viewport ${VIEWPORT.width}x${VIEWPORT.height}`);
} finally {
  await browser.close();
}
