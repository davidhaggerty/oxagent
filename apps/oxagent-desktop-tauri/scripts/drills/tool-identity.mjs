#!/usr/bin/env node
// Drill: per-tool identity on REAL gateway-driven rows (transcript-ui cycle
// 3). The fake provider's approval beat lands a real process_exec call
// through the approval gate, plus a reasoning turn; the walk then asserts the
// persisted rows carry their identity marks (tc-id glyph class + raw-name
// badge) and screenshots the transcript in dark, light, and a narrow window.
// The deterministic identity pins live in tool-cell.test.js /
// tool-style.test.js / theme.test.js — this drill is the live half.

import { chromium } from "playwright-core";
import { mkdirSync } from "node:fs";
import { probeGateway, gateway, createSession, deleteSession } from "./lib.mjs";

const HARNESS = process.env.OXMARK_HARNESS_URL || "http://127.0.0.1:5173";
const TOKEN = process.env.OXAGENT_GATEWAY_TOKEN;
const EVIDENCE = process.env.OXAGENT_EVIDENCE_DIR
  || new URL("../../../.oxagent/transcript-ui-evidence/c3-2026-09-22/", import.meta.url).pathname;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const check = (name, ok, detail = "") => {
  if (!ok) { console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`); process.exitCode = 1; }
  else console.log(`✓ ${name}`);
};
async function waitFor(page, predicate, label, timeoutMs = 60000, pollMs = 500) {
  for (let i = 0; i < timeoutMs / pollMs; i++) {
    if (await predicate()) return true;
    await sleep(pollMs);
  }
  throw new Error(`timed out waiting for ${label}`);
}

const main = async () => {
  await probeGateway();
  mkdirSync(EVIDENCE, { recursive: true });
  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const api = (path, options = {}) => gateway(path, options);
  // A turn is done when the session's run count GREW and the loop went quiet.
  // `active_run == null` alone is satisfied by the PREVIOUS turn's settled
  // state during the new run's start-up window — the race that let the MCP
  // beat's send 409 against turn 2's just-starting run.
  let runs = 0;
  const waitRunSettled = async (label, timeoutMs = 90000) => {
    await waitFor(page, async () => {
      const ox = await (await api(`/api/v1/sessions/${sid}/oxloop`)).json();
      return (ox?.runs?.length || 0) > runs && ox?.active_run == null;
    }, label, timeoutMs);
    runs += 1;
  };
  let sid = null;
  try {
    await page.addInitScript((token) => {
      localStorage.setItem("oxagent.gatewayToken", token);
      localStorage.removeItem("oxagent.selectedSession");
    }, TOKEN);
    await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    sid = await createSession("tool-identity-evidence");
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    await page.evaluate((id) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.click();
    }, sid);
    await page.waitForTimeout(800);

    // Turn 1: a real process_exec call through the approval gate.
    await page.locator('textarea[data-input="draft"]').fill("approval please");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(page, () => page.evaluate(() => !!document.querySelector(".approval-floater")), "the approval floater");
    await page.locator(".approval-floater button").filter({ hasText: /approve/i }).first().click();
    await waitRunSettled("turn 1 to finish");
    // Turn 2: a reasoning turn so the shot also carries the (fixed) thought row.
    await page.locator('textarea[data-input="draft"]').fill("reasoning please");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitRunSettled("turn 2 to finish");
    await page.waitForTimeout(1200);

    const marks = await page.evaluate(() => {
      const cells = [...document.querySelectorAll("#transcript .tool-call")];
      return cells.map((c) => {
        const id = c.querySelector(".tc-id");
        return {
          title: id?.getAttribute("title") || null,
          modifier: [...(id?.classList || [])].find((k) => k.startsWith("tc-id--")) || null,
          badge: c.querySelector(".tc-tool")?.textContent || null,
          chip: c.querySelector(".tc-diff-stat")?.textContent || null,
        };
      });
    });
    // The approval beat lands a workspace WRITE through the gate — whatever
    // the row is, it must carry its identity glyph class and its raw name.
    const row = marks.find((m) => m.title && m.modifier);
    check("a real persisted tool row carries its identity mark",
      Boolean(row) && /^tc-id--/.test(row?.modifier || ""), JSON.stringify(marks));
    check("the persisted row carries the raw-name badge", Boolean(row) && row.badge === row.title);
    // The same write's summary must carry its +N line count (the
    // exact stat from the result's file_diffs — the fake write adds lines).
    check("the persisted patch row carries its +N/−N change stat",
      Boolean(row) && /^\+\d+/.test(row?.chip || ""), JSON.stringify(marks));

    // ── /9: a real MCP round trip — the fixture server rides the
    //    isolated config, the fake provider calls mcp__drill__ping, and the
    //    row must carry its identity: a hashed hue slot and the decoded
    //    hover legend (server name + slot), with the raw wire name badged.
    //    The slow variant holds the call in flight 2.5s so the RUNNING row
    //    is sampleable: its label group must travel as one sweep unit
    // With the identity hue riding inside it.
    await page.locator('textarea[data-input="draft"]').fill("mcp please slow");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(page, () => page.evaluate(() =>
      !!document.querySelector("#transcript .tool-call .tc-run-unit")), "the running row's sweep unit", 30000);
    const runningSweep = await page.evaluate(() => {
      const cell = document.querySelector("#transcript .tool-call .tc-run-unit")?.closest(".tool-call");
      const unit = cell?.querySelector(".tc-run-unit");
      return cell ? {
        mcpInside: Boolean(unit?.querySelector('[class*="tc-id--mcp-"]')),
        clipTextVerb: Boolean(unit?.querySelector(".tc-verb-text.sweep-text")),
      } : null;
    });
    check("the running row's label group travels as one sweep unit",
      Boolean(runningSweep) && runningSweep.mcpInside && !runningSweep.clipTextVerb,
      JSON.stringify(runningSweep));
    await page.screenshot({ path: `${EVIDENCE}/tool-identity-running-sweep.png` });
    await waitFor(page, () => page.evaluate(() =>
      !document.querySelector("#transcript .tool-call .tc-run-unit")), "the mcp row to settle", 60000);
    await waitFor(page, () => page.evaluate(() =>
      !!document.querySelector('#transcript .tool-call [class*="tc-id--mcp-"]')), "the mcp__drill__ping row", 60000);
    const mcpRow = await page.evaluate(() => {
      const cell = [...document.querySelectorAll("#transcript .tool-call")]
        .find((c) => c.querySelector('[class*="tc-id--mcp-"]'));
      const id = cell?.querySelector(".tc-id");
      return cell ? {
        modifier: [...(id?.classList || [])].find((k) => k.startsWith("tc-id--mcp-")) || null,
        title: id?.getAttribute("title") || "",
        badge: cell.querySelector(".tc-tool")?.textContent || null,
      } : null;
    });
    check("a real mcp__ row carries its hue slot + decoded hover legend",
      Boolean(mcpRow) && /^tc-id--mcp-\d$/.test(mcpRow.modifier || "")
        && mcpRow.title.includes("drill") && mcpRow.title.includes("hue slot")
        && mcpRow.badge === "mcp__drill__ping",
      JSON.stringify(mcpRow));
    // The MCP turn ends naturally (fixture answers, provider stops) — settle
    // before the deny beat so its send doesn't hit the single-active-run 409.
    await waitRunSettled("the mcp turn to finish");

    // ── denying the same approval lands a FAILED write row — it
    //    stays collapsed, its reason riding the dotted-underline affordance
    //    (with the copy button), instead of force-opening.
    await page.locator('textarea[data-input="draft"]').fill("approval please");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(page, () => page.evaluate(() => !!document.querySelector(".approval-floater")), "the approval floater again");
    await page.locator(".approval-floater button").filter({ hasText: /deny/i }).first().click();
    // The denial lands its tool row immediately, but the LOOP keeps going
    // after a denial (holds/nudges may re-ask the fixture) — assert the ROW,
    // don't wait for the run to end, and stop the run before cleanup.
    await waitFor(page, () => page.evaluate(() =>
      !!document.querySelector("#transcript .tool-call .tc-fail-word")), "the failed row's affordance", 20000);
    const failedRow = await page.evaluate(() => {
      const cell = document.querySelector("#transcript .tool-call .tc-fail-word")?.closest(".tool-call");
      return cell ? {
        open: cell.hasAttribute("open"),
        reason: cell.querySelector(".tc-fail-word")?.getAttribute("title") || "",
        hasCopy: Boolean(cell.querySelector(".tc-fail-copy[data-action='copy-tool-error']")),
      } : null;
    });
    check("a denied write lands a collapsed failed row with the affordance",
      Boolean(failedRow) && failedRow.open === false && failedRow.hasCopy && failedRow.reason.length > 0,
      JSON.stringify(failedRow));

    await api(`/api/v1/sessions/${sid}/oxloop/cancel`, { method: "POST", body: {} }).catch(() => {});

    await page.screenshot({ path: `${EVIDENCE}/tool-identity-dark.png` });
    // Light theme via the persisted preference, then a narrow window.
    await page.evaluate(() => localStorage.setItem("oxagent.theme", "light"));
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1800);
    await page.evaluate((id) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.click();
    }, sid);
    await page.waitForTimeout(1000);
    await page.screenshot({ path: `${EVIDENCE}/tool-identity-light.png` });
    await page.setViewportSize({ width: 720, height: 900 });
    await page.waitForTimeout(600);
    await page.screenshot({ path: `${EVIDENCE}/tool-identity-light-narrow.png` });
  } finally {
    if (sid) await deleteSession(sid).catch(() => {});
    await browser.close();
  }
  if (process.exitCode) { console.error("tool-identity drill FAILED"); process.exit(1); }
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => { console.error("tool-identity drill failed:", err.message); process.exit(1); });
