#!/usr/bin/env node
// Drill: Auto (router) mode round-trip (live-run surfaces lens). The Brain
// Router's operator journey walked end to end: the `/auto-pick-model-for-turn`
// slash command arms Auto (one-shot), a send routes through
// POST /sessions/:id/router (202 + decision inline), the banner renders the
// decision badge (chosen brain, role, engine, confidence, rationale — in this
// fixture the prompt engine degrades to the deterministic heuristic because
// no router provider is configured), the chosen brain's answer streams into
// the transcript, the banner flips to a Completed summary card with Dismiss,
// and the server's router-run snapshot carries the decision + terminal status.
// The cancel leg stops a slow run through the composer's ⏹ Stop (confirm
// modal) and verifies the cancelled terminal state on both surfaces.
//
// No product defect was found in the walk; the drill locks the journey.
//
// Usage:
//   npm run drill:auto-router
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { chromium } from "playwright-core";
import { probeGateway, gateway } from "./lib.mjs";

const HARNESS = process.env.OXMARK_HARNESS_URL || "http://127.0.0.1:5173";
const TOKEN = process.env.OXAGENT_GATEWAY_TOKEN || (() => { throw new Error("OXAGENT_GATEWAY_TOKEN is required — the gateway no longer has a default token. Derive an isolated config with scripts/make-isolated-config.sh and export OXAGENT_GATEWAY_TOKEN from its output."); })();

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitFor(page, predicate, label, timeoutMs = 90000, pollMs = 500) {
  for (let i = 0; i < timeoutMs / pollMs; i++) {
    if (await predicate()) return true;
    await sleep(pollMs);
  }
  throw new Error(`timed out waiting for ${label}`);
}

const main = async () => {
  await probeGateway();

  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const api = (path, options = {}) => gateway(path, options);
  const routerRuns = async (sid) => (await (await api(`/api/v1/sessions/${sid}/router/runs`)).json().catch(() => null))?.runs || [];
  const banner = () =>
    page.evaluate(() => document.querySelector(".router-banner")?.innerText.replace(/\s+/g, " ").trim() || null);
  const panic = () =>
    page.evaluate(() => ({
      dropped: /connection to the gateway dropped/i.test(document.body.textContent || ""),
      error: document.querySelector(".error-banner")?.textContent?.slice(0, 80) || null,
    }));

  let sid = null;
  try {
    await page.addInitScript((token) => {
      localStorage.setItem("oxagent.gatewayToken", token);
      localStorage.removeItem("oxagent.selectedSession");
    }, TOKEN);
    await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    sid = (await (await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "auto-router-drill" }) })).json()).session_id;
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    await page.evaluate((id) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.click();
    }, sid);
    await page.waitForTimeout(800);

    // Arm Auto with the `/auto-pick-model-for-turn` slash command — the arm is
    // session metadata (`oxagent.route_next`) that the next send consumes, and
    // the model picker carries no Auto row. The arm is ONE-SHOT: the send
    // clears it and the router pins the winner, so the cancel leg below
    // re-arms. The arm's effect is proven downstream by the decision badge;
    // here we only wait for the command's own ack.
    const armAuto = async (label) => {
      const ta = page.locator('textarea[data-input="draft"]');
      await ta.click();
      await page.keyboard.type("/auto-pick-model-for-turn", { delay: 8 });
      await page.keyboard.press("Enter");
      await page.waitForTimeout(250);
      // A compose-mode chip swallows the first Enter when it opens for the
      // command; the second dispatches (the slash-gauntlet pattern).
      if (await page.evaluate(() => Boolean(document.querySelector(".composer-compose-chip")))) {
        await page.keyboard.press("Enter");
      }
      await waitFor(page, () => page.evaluate(() => /Auto routing armed/i.test(document.querySelector(".message-list")?.textContent || "")), label, 12000);
    };

    // ── 1. Arm Auto mode.
    await armAuto("the Auto arm ack");
    check("`/auto-pick-model-for-turn` arms routing (ack lands in the transcript)",
      await page.evaluate(() => /Auto routing armed/i.test(document.querySelector(".message-list")?.textContent || "")));

    // ── 2. Send → the decision badge renders (202 carries the decision inline;
    // the badge exists briefly as a "Routing" shimmer before the decision
    // lands, so wait for the decision CONTRACT, not the element).
    await page.locator('textarea[data-input="draft"]').fill("Hello there, general greeting");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(page, () => page.evaluate(() => {
      const b = document.querySelector(".router-banner .router-badge")?.textContent || "";
      return /brain/i.test(b) && /\d{1,3}%/.test(b);
    }), "the decision badge", 30000, 300);
    const badge = await banner();
    // The prompt engine now answers in fixtures (the fake provider's router
    // classifier), so assert the DECISION CONTRACT — chosen brain, role,
    // confidence %, rationale — not the deterministic engine's specific
    // rationale phrase.
    check("the decision badge renders the chosen brain + rationale",
      /→\s*\S+/i.test(badge || "") && /brain/i.test(badge || "") && /\d{1,3}%/.test(badge || "") && /rationale|picks|quick question/i.test(badge || ""), badge);

    // ── 3. The chosen brain's answer streams into the transcript.
    await waitFor(page, () => page.evaluate(() => /stream is alive/i.test(document.querySelector("#transcript")?.textContent || "")), "the streamed answer", 90000, 1000);
    check("the chosen brain's answer lands in the transcript", true);

    // ── 4. The banner flips to the Completed summary card.
    await waitFor(page, () => page.evaluate(() => /completed/i.test(document.querySelector(".router-banner")?.innerText || "")), "the completed summary card", 30000, 500);
    const summary = await banner();
    check("the banner flips to a Completed summary card", /completed/i.test(summary || ""), summary);

    // ── 5. Server truth: the run snapshot carries the decision + terminal status
    //       (the row shape is FLAT — chosen_agent/strategy are top-level keys,
    //       not nested under a decision object).
    await waitFor(page, async () => (await routerRuns(sid)).length > 0, "the router run row", 15000);
    const [run] = await routerRuns(sid);
    check("the router run completed server-side with a persisted decision",
      run?.status === "completed" && !!run?.chosen_agent && !!run?.strategy,
      JSON.stringify(run && { status: run.status, chosen: run.chosen_agent, strategy: run.strategy }));

    // ── 6. Dismiss clears the summary card.
    await page.evaluate(() => document.querySelector('[data-action="dismiss-router"]')?.click());
    await waitFor(page, () => page.evaluate(() => document.querySelector(".router-banner") === null), "Dismiss to clear the banner", 10000);
    check("Dismiss clears the summary card", true);

    // ── 7. Cancel leg: a slow Auto run stopped through the composer.
    // RE-ARM Auto first: the arm is one-shot by design (the send consumes it
    // and the router pins the winner), so the earlier legs left the session
    // armed-once-and-spent — a bare fill+submit here would launch a plain chat
    // message and the Stop button would never exist to find.
    await armAuto("the Auto re-arm ack for the cancel leg");
    // A "reasoning" message keeps the non-streaming routed turn observable
    // (2.5s provider delay + a visible thinking phase). Bare "slow" no longer
    // widens the NON-streaming window — the scoped 8s delay keys on the
    // delegated swarm task text, and the router classifier embeds the draft,
    // so any blanket non-stream delay lands the 202 after the Stop click.
    await page.locator('textarea[data-input="draft"]').fill("reasoning please, take your time");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(page, () => page.evaluate(() => !!document.querySelector('[data-action="stop-router"]')), "the composer Stop button", 30000, 300);
    check("the composer offers ⏹ Stop for a live Auto run", true);
    await page.evaluate(() => document.querySelector('[data-action="stop-router"]')?.click());
    await waitFor(page, () => page.evaluate(() => /stop auto run/i.test(document.querySelector("#modal[open]")?.textContent || "")), "the stop confirm modal", 10000);
    check("stopping an Auto run confirms first (the partial transcript stays)", true);
    await page.locator("#modal button").filter({ hasText: /^Stop$/ }).first().click();
    await waitFor(page, () => page.evaluate(() => /cancelled|failed/i.test(document.querySelector(".router-banner")?.innerText || "")), "the banner to report the cancel", 30000, 500);
    const cancelledBanner = await banner();
    check("the banner reports the cancelled run", /cancelled/i.test(cancelledBanner || ""), cancelledBanner);
    await waitFor(page, async () => {
      const runs = await routerRuns(sid);
      return runs.length >= 2 && runs[0]?.status === "cancelled";
    }, "the server run to settle cancelled", 30000, 500);
    const [cancelledRun] = await routerRuns(sid);
    check("the router run is cancelled server-side", cancelledRun?.status === "cancelled", cancelledRun?.status);

    const p = await panic();
    check("no error banner / drop card through both runs", !p.error && !p.dropped, p.error || "");
  } finally {
    if (sid) await api(`/api/v1/sessions/${sid}`, { method: "DELETE" }).catch(() => {});
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "auto-router", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("auto-router drill failed:", err.message);
  process.exit(1);
});
