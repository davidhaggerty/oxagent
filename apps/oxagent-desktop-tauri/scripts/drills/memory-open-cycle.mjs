#!/usr/bin/env node
// Memory loop — popup/menu open-cycle growth probe.
//
// Measures the resident-memory cost of repeatedly opening and closing every
// popup/menu surface in the desktop app: JS heap (performance.memory) and
// DOM node count before/after N (default 20) open/close cycles, per surface.
// Output: <repo>/.oxagent/memory-evidence/<label>/open-cycle.json plus a
// human-readable table on stdout. A surface that cannot be driven is
// recorded as an "undriven" error for follow-up, not a fatal probe failure.
//
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN (from lib.mjs), plus
// OXMARK_MEMORY_LABEL (default ""), OXMARK_OPEN_CYCLES (default 20),
// OXMARK_MEMORY_EVIDENCE_DIR (optional override).

import { mkdirSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { createSession, deleteSession, launchApp } from "./lib.mjs";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..", "..", "..");
const label = process.env.OXMARK_MEMORY_LABEL || "run-1";
const cycles = Number(process.env.OXMARK_OPEN_CYCLES || 20);
const artDir = resolve(process.env.OXMARK_MEMORY_EVIDENCE_DIR || `${repoRoot}/.oxagent/memory-evidence/${label}`);
const log = (...a) => console.log("[memory-open-cycle]", ...a);

mkdirSync(artDir, { recursive: true });

const sid = await createSession(`memory-open-cycle-${label}`);
const { browser, page } = await launchApp(sid);

const sample = async () =>
  page.evaluate(() => {
    const m = performance.memory || {};
    return {
      heapUsed: typeof m.usedJSHeapSize === "number" ? m.usedJSHeapSize : null,
      heapTotal: typeof m.totalJSHeapSize === "number" ? m.totalJSHeapSize : null,
      domNodes: document.querySelectorAll("*").length,
      detailsOpen: document.querySelectorAll("details[open]").length,
    };
  });

const wait = (ms) => page.waitForTimeout(ms);

const results = [];

async function driveSurface(def) {
  const row = { name: def.name, cycles, before: null, after: null, heapDeltaBytes: null, domDelta: null, errors: [] };
  try {
    await wait(300);
    row.before = await sample();
    for (let i = 0; i < cycles; i++) {
      try {
        await def.open(page);
        await wait(120);
        await def.close(page);
        await wait(120);
      } catch (e) {
        row.errors.push(`cycle ${i + 1}: ${String(e).slice(0, 140)}`);
        await page.keyboard.press("Escape").catch(() => {});
        await wait(80);
      }
    }
    await wait(400);
    row.after = await sample();
    if (row.before?.heapUsed != null && row.after?.heapUsed != null) {
      row.heapDeltaBytes = row.after.heapUsed - row.before.heapUsed;
    }
    if (row.before?.domNodes != null && row.after?.domNodes != null) {
      row.domDelta = row.after.domNodes - row.before.domNodes;
    }
  } catch (e) {
    row.errors.push(`fatal: ${String(e).slice(0, 200)}`);
    row.after = await sample().catch(() => null);
  }
  results.push(row);
  log(`${def.name}: heap ${row.heapDeltaBytes == null ? "?" : (row.heapDeltaBytes / 1024).toFixed(1) + " KiB"}  DOM ${row.domDelta == null ? "?" : row.domDelta}  errors ${row.errors.length}`);
  return row;
}

const surfaces = [
  {
    name: "model-picker",
    open: (page) => page.click("details.model-picker > summary", { timeout: 4000 }),
    close: (page) => page.click("details.model-picker > summary", { timeout: 4000 }).catch(() => {}),
  },
  {
    name: "thinking-picker",
    open: (page) => page.click("details.thinking-picker > summary", { timeout: 4000 }),
    close: (page) => page.click("details.thinking-picker > summary", { timeout: 4000 }).catch(() => {}),
  },
  {
    name: "thread-overflow-menu (composer)",
    open: (page) => page.click("details.composer-overflow > summary", { timeout: 4000 }),
    close: (page) => page.click("details.composer-overflow > summary", { timeout: 4000 }).catch(() => {}),
  },
  {
    name: "thread-menu (⋯)",
    open: (page) => page.click('[data-action="open-thread-menu"]', { timeout: 4000 }),
    close: (page) => page.keyboard.press("Escape").catch(() => {}),
  },
  {
    name: "context-popup",
    open: (page) => page.click('[data-action="toggle-context-popup"]', { timeout: 4000 }),
    close: (page) => page.keyboard.press("Escape").catch(() => {}),
  },
  {
    name: "providers-modal",
    open: async (page) => { await page.locator('[data-action="providers"]').first().click({ timeout: 4000, force: true }); },
    close: (page) => page.keyboard.press("Escape").catch(() => {}),
  },
  {
    name: "command-window",
    open: (page) => page.click('[data-action="command-window"]', { timeout: 4000 }),
    close: (page) => page.keyboard.press("Escape").catch(() => {}),
  },
  {
    name: "pair-phone-sheet",
    open: (page) => page.click('[data-action="pair-phone"]', { timeout: 4000 }),
    close: async (page) => {
      await page.click('[data-action="close-modal"]', { timeout: 2000 }).catch(() => {});
      await page.keyboard.press("Escape").catch(() => {});
    },
  },
  {
    name: "side-panel-toggle",
    open: (page) => page.click('[data-action="toggle-side-panel"]', { timeout: 4000 }),
    close: (page) => page.click('[data-action="toggle-side-panel"]', { timeout: 4000 }).catch(() => {}),
  },
];

// Discover any additional <details> surfaces beyond the named ones above.
const discovered = await page.evaluate(() =>
  [...document.querySelectorAll("details")]
    .filter((d) => d.querySelector("summary"))
    .map((d) => (d.className || "").trim())
    .filter(Boolean)
);
const knownClasses = new Set(["model-picker", "thinking-picker", "overflow-menu", "composer-menu", "composer-menu-group"]);
for (const cls of discovered) {
  const firstClass = cls.split(/\s+/).find(Boolean);
  if (!firstClass || knownClasses.has(firstClass)) continue;
  knownClasses.add(firstClass);
  surfaces.push({
    name: `details:${firstClass}`,
    open: (page) => page.click(`details.${firstClass} > summary`, { timeout: 4000 }),
    close: (page) => page.click(`details.${firstClass} > summary`, { timeout: 4000 }).catch(() => {}),
  });
}

// Warm up the Context surface so its one-time state transition
// (its first fetch populates the session-scoped frame the header meter reads)
// doesn't masquerade as per-cycle DOM accumulation in the context-popup row.
try {
  await page.click('[data-action="toggle-context-popup"]', { timeout: 4000 });
  await wait(600);
  await page.keyboard.press("Escape").catch(() => {});
  await wait(600);
} catch (e) {
  log("context warm-up skipped:", String(e).slice(0, 120));
}

const uniform = surfaces.map((s) => ({ name: s.name, open: s.open, close: s.close }));

for (const def of uniform) await driveSurface(def);

const out = {
  label,
  cycles,
  startedISO: new Date().toISOString(),
  surfaces: results.sort((a, b) => (b.heapDeltaBytes ?? 0) - (a.heapDeltaBytes ?? 0)),
};
writeFileSync(`${artDir}/open-cycle.json`, JSON.stringify(out, null, 2) + "\n");

console.log("");
console.log("name".padEnd(26), "heap KiB delta", "DOM delta", "errors");
for (const r of out.surfaces) {
  console.log(
    r.name.padEnd(26),
    String(r.heapDeltaBytes == null ? "?" : Math.round(r.heapDeltaBytes / 1024)).padStart(14),
    String(r.domDelta == null ? "?" : r.domDelta).padStart(9),
    String(r.errors.length).padStart(6),
  );
}

await deleteSession(sid).catch(() => {});
await browser.close().catch(() => {});
log("wrote", `${artDir}/open-cycle.json`);
log("LIVE VALIDATION: probe executed; numbers are evidence, not a pass/fail gate.");
