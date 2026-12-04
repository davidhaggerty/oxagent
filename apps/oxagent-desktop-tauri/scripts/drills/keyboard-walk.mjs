#!/usr/bin/env node
// Drill: keyboard walk of a populated transcript (a11y lens).
//
// Asserts the WAI-ARIA keyboard contract of the chat transcript with a real
// tool-call cell:
//   1. The skip link is the first focusable element in the DOM (and tabbable).
//   2. The app auto-focuses the composer textarea on session load (the
//      type-to-chat pattern) — so the transcript is reached BACKWARD.
//   3. Shift+Tab from the composer reaches the tool-call <summary> within a
//      few stops, with a visible focus ring.
//   4. Enter toggles the <details> disclosure.
//   5. Tabbing forward from the summary never strands on <body>.
//
// The transcript rows are seeded directly into the gateway DB (the same
// shapes the runner persists — ToolCall {id,name,arguments} and
// ToolResult {tool_name,output}); the gateway reads history live, so the
// app renders the cells. Requires OXAGENT_DB_PATH (the drill gateway's
// sqlite file) — same contract as delete-race / benchmark-temp.

import { execSync } from "node:child_process";
import { writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";
import { createSession, deleteSession, launchApp, probeGateway } from "./lib.mjs";

const DB = process.env.OXAGENT_DB_PATH;
if (!DB) {
  console.error("keyboard-walk requires OXAGENT_DB_PATH (the drill gateway's sqlite DB)");
  process.exit(1);
}

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
// Run a SQL script from a temp file — the seed SQL contains JSON with double
// quotes, which would break shell quoting.
const sql = (script) => {
  const f = join(tmpdir(), "kbd-seed.sql");
  writeFileSync(f, script);
  try {
    execSync(`sqlite3 "${DB}" < "${f}"`, { stdio: ["ignore", "pipe", "pipe"] }).toString();
  } finally {
    rmSync(f, { force: true });
  }
};

const main = async () => {
  await probeGateway();
  const sid = await createSession("kbd-walk");
  const ts = new Date().toISOString();
  try {
    // Seed a tool-call transcript exactly as the runner persists it.
    sql(`INSERT INTO messages (session_id, role, content, timestamp, tool_calls_json)
         VALUES ('${sid}','user','list the workspace files','${ts}','[]');
         INSERT INTO messages (session_id, role, content, timestamp, tool_calls_json)
         VALUES ('${sid}','assistant','','${ts}',
           '[{"id":"call_1","name":"process_exec","arguments":{"command":"ls -la"}}]');
         INSERT INTO messages (session_id, role, content, timestamp, tool_results_json, tool_call_id)
         VALUES ('${sid}','tool','','${ts}',
           '[{"tool_name":"process_exec","output":"README.md\\nCargo.toml\\nsrc\\n"}]','call_1');
         INSERT INTO messages (session_id, role, content, timestamp)
         VALUES ('${sid}','assistant','The workspace has a README, Cargo.toml, and src.','${ts}');`);

    const { browser, page } = await launchApp();
    try {
      await page.reload();
      await page.waitForSelector('[data-action="select-session"]', { timeout: 10000 });
      await page.evaluate((want) => {
        const cards = [...document.querySelectorAll('[data-action="select-session"]')];
        const card = cards.find((c) => c.closest(".thread-card")?.textContent.includes(want)) || cards[0];
        card.click();
      }, "kbd-walk");
      await page.waitForSelector(".message-list summary", { timeout: 10000 });
      await page.waitForTimeout(600);
      // 1. Skip link: tabbable and first in the DOM focusable order.
      const skip = await page.evaluate(() => {
        const link = document.querySelector(".skip-link");
        const first = document.querySelector(
          "a[href], button:not([disabled]), select, input, textarea, summary, [tabindex]:not([tabindex='-1'])"
        );
        return { tabbable: link ? link.tabIndex >= 0 : false, isFirst: link === first };
      });
      check("skip link is tabbable", skip.tabbable);
      check("skip link is the first focusable in the DOM", skip.isFirst);

      // 2. The app auto-focuses the composer textarea.
      const focused = await page.evaluate(() => {
        const el = document.activeElement;
        return el?.matches?.('textarea[data-input="draft"]') || false;
      });
      check("composer textarea is auto-focused on session load", focused);

      // 3. Shift+Tab from the composer reaches the tool-call summary with a
      // ring. The walk budget must cover the composer's own controls — the
      // Chat/Auto/Swarm mode switch added three stops between the composer
      // and the transcript (a 6-stop budget predates it and ran out one stop
      // short; the summary is reachable at stop 7).
      let summaryStop = null;
      for (let i = 0; i < 12; i++) {
        await page.keyboard.press("Shift+Tab");
        await page.waitForTimeout(50);
        summaryStop = await page.evaluate(() => {
          const el = document.activeElement;
          if (el?.tagName !== "SUMMARY") return null;
          return {
            text: (el.textContent || "").trim().slice(0, 40),
            ring: getComputedStyle(el).outlineStyle !== "none",
          };
        });
        if (summaryStop) break;
      }
      check("Shift+Tab reaches the tool-call summary", Boolean(summaryStop), summaryStop?.text || "no summary stop");
      check("summary shows a visible focus ring", summaryStop?.ring === true);

      // 4. Enter toggles the disclosure.
      const openBefore = await page.evaluate(() => document.activeElement?.closest("details")?.open ?? null);
      await page.keyboard.press("Enter");
      await page.waitForTimeout(200);
      const openAfter = await page.evaluate(() => document.activeElement?.closest("details")?.open ?? null);
      check("Enter toggles the tool-call disclosure", openBefore === false && openAfter === true, `${openBefore} -> ${openAfter}`);

      // 5. Forward Tab from the summary never strands on <body>.
      let stranded = false;
      let landed = null;
      for (let i = 0; i < 3; i++) {
        await page.keyboard.press("Tab");
        await page.waitForTimeout(50);
        landed = await page.evaluate(() => {
          const el = document.activeElement;
          return el === document.body ? "BODY" : el.tagName;
        });
        if (landed === "BODY") { stranded = true; break; }
      }
      check("Tab forward from the summary does not strand on body", !stranded, landed || "");
    } finally {
      await browser.close();
    }
  } finally {
    // Clean up the throwaway session (its rows cascade).
    await deleteSession(sid).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "keyboard-walk", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
};

main().catch((err) => {
  console.error("keyboard-walk drill failed:", err.message);
  process.exit(1);
});
