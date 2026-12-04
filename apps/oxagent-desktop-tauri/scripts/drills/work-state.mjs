#!/usr/bin/env node
// Drill: the work-state operator family (workflow-coverage lens) — guidance,
// scheduled tasks, inbox, and session feedback, four sibling surfaces sharing
// REST truth. The guidance leg is the R22 red state: GET /guidance answered
// 400 "has no guidance" for a fresh session (a domain error routed through
// the error-sniffing responder), so the Guidance modal — the only desktop
// surface that CREATES guidance — could never open empty.
//
// Usage:
//   npm run drill:work-state
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { launchApp, createSession, deleteSession, gateway } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const modalText = (page) => page.evaluate(() => (document.querySelector("#modal")?.textContent || "").replace(/\s+/g, " "));

async function waitForText(page, re, label, timeoutMs = 15000) {
  for (let i = 0; i < timeoutMs / 250; i++) {
    if (re.test(await modalText(page))) return true;
    await sleep(250);
  }
  throw new Error(`timed out waiting for ${label}`);
}

async function openThreadMenuItem(page, sid, labelRe) {
  await page.evaluate((id) => {
    [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)
      ?.closest(".thread-card")?.querySelector('[data-action="open-thread-menu"]')?.click();
  }, sid);
  for (let i = 0; i < 40; i++) {
    if (await page.locator("#threadContextMenu").count()) break;
    await sleep(150);
  }
  // The work-state surfaces (guidance/schedules/inbox/feedback) live in the
  // thread menu's "More tools…" drill-down — enter it, then click the
  // drill-down modal's button whose label matches (its handler replaces the
  // modal with the target surface).
  await page.evaluate(() => {
    [...document.querySelectorAll("#threadContextMenu [role='menuitem']")].find((b) => /more tools/i.test(b.textContent || ""))?.click();
  });
  for (let i = 0; i < 40; i++) {
    if (await page.locator("#modal[open] .tool-list-btn").count()) break;
    await sleep(150);
  }
  await page.evaluate((re) => {
    [...document.querySelectorAll("#modal[open] .tool-list-btn")].find((b) => new RegExp(re, "i").test(b.textContent || ""))?.click();
  }, labelRe);
}

const main = async () => {
  const sid = await createSession("work-state-validation");
  console.log("[work-state] session", sid);
  const { browser, page } = await launchApp(sid);

  // ---- 1. Guidance: fresh session opens EMPTY (R22), add persists.
  await openThreadMenuItem(page, sid, "^guidance");
  await waitForText(page, /no guidance/i, "guidance modal to open on a fresh session");
  check("guidance modal opens for a fresh session (R22)", true);
  await page.locator('form[data-form="guidance-add"] input[name="name"]').fill("Style");
  await page.locator('form[data-form="guidance-add"] textarea[name="guidance"]').fill("Prefer short answers.");
  await page.locator('form[data-form="guidance-add"] input[name="tags"]').fill("style, terse");
  await page.locator('form[data-form="guidance-add"] button[type="submit"]').click();
  await waitForText(page, /Prefer short answers/, "the added guidance entry");
  check("added guidance renders in place with tags", /style · terse/.test(await modalText(page)));
  const gRes = await (await gateway(`/api/v1/sessions/${sid}/guidance`)).json();
  check("server carries the guidance entry",
    (gRes?.guidance || []).some((g) => g.name === "Style" && g.guidance === "Prefer short answers." && (g.tags || []).join() === "style,terse"));
  await page.keyboard.press("Escape");
  await sleep(300);

  // ---- 2. Schedules: create → row → toggle → confirm-gated delete.
  await openThreadMenuItem(page, sid, "^scheduled tasks");
  await waitForText(page, /no scheduled tasks/i, "schedules modal to open");
  await page.locator('form[data-form="schedule-create"] input[name="title"]').fill("Standup brief");
  await page.locator('form[data-form="schedule-create"] textarea[name="prompt"]').fill("Summarize progress.");
  await page.locator('form[data-form="schedule-create"] input[name="schedule"]').fill("*/15 * * * *");
  await page.locator('form[data-form="schedule-create"] select[name="delivery"]').selectOption("inbox");
  await page.locator('form[data-form="schedule-create"] button[type="submit"]').click();
  await waitForText(page, /Standup brief/, "the created schedule row");
  check("schedule row renders enabled with cron + inbox delivery",
    /enabled/.test(await modalText(page)) && /\*\/15 \* \* \* \*/.test(await modalText(page)) && /inbox message/.test(await modalText(page)));
  let schedules = (await (await gateway(`/api/v1/sessions/${sid}/schedules`)).json()).schedules || [];
  check("server carries the schedule (enabled, next run computed)",
    schedules.length === 1 && schedules[0].enabled === true && !!schedules[0].next_run_at);
  // Toggle disable: no next-run time is faked.
  await page.locator('[data-action="schedule-toggle"]').first().click();
  await waitForText(page, /Next: —/, "the disabled schedule's absent next run");
  schedules = (await (await gateway(`/api/v1/sessions/${sid}/schedules`)).json()).schedules || [];
  check("server schedule disabled", schedules[0]?.enabled === false);
  // Delete is confirm-gated.
  await page.locator('[data-action="schedule-delete"]').first().click();
  await waitForText(page, /delete schedule\?/i, "the delete confirm");
  await page.locator('#modal button:has-text("Delete")').last().click();
  await sleep(1000);
  schedules = (await (await gateway(`/api/v1/sessions/${sid}/schedules`)).json()).schedules || [];
  check("server schedule deleted after confirm", schedules.length === 0);
  await page.keyboard.press("Escape");
  await sleep(300);

  // ---- 3. Inbox: a pending item is armed by QUEUING a followup while a run
  // is active (the old POST /inbox seeding route
  // was removed as client-dead). Start a slow streamed run in the page, queue
  // a followup against it (409 → delivery:"followup" → inbox), then view +
  // dismiss the pending item inside the run's window.
  const draft = page.locator('textarea[data-input="draft"]');
  await draft.click();
  await draft.fill("slow please stream something long enough to steer");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  // Wait for the run to be live, then queue the followup (arms the inbox).
  let liveRunId = null;
  for (let i = 0; i < 40 && !liveRunId; i++) {
    const runs = await (await gateway(`/api/v1/sessions/${sid}/oxloop`)).json().catch(() => null);
    liveRunId = runs?.active_run?.run_id || null;
    if (!liveRunId) await sleep(250);
  }
  if (!liveRunId) throw new Error("slow run never went active — inbox leg cannot arm a followup");
  const queued = await gateway(`/api/v1/sessions/${sid}/message`, {
    method: "POST",
    body: JSON.stringify({ message: "work-state drill item", delivery: "followup" }),
  });
  check("followup queues against the live run (the inbox arm path)", queued.status === 200, `HTTP ${queued.status}`);
  await openThreadMenuItem(page, sid, "^inbox");
  await waitForText(page, /work-state drill item/, "the seeded inbox item");
  check("inbox lists the pending item", /pending/.test(await modalText(page)));
  await page.locator('[data-action="inbox-dismiss"]').first().click();
  await waitForText(page, /remove inbox item\?/i, "the dismiss confirm");
  await page.locator('#modal button:has-text("Remove")').last().click();
  await sleep(1000);
  const inboxNow = ((await (await gateway(`/api/v1/sessions/${sid}/work`)).json()).work?.inbox) || [];
  check("server inbox empty after confirmed dismiss", inboxNow.length === 0);
  await page.keyboard.press("Escape");
  await sleep(300);
  // Let the slow run settle before the feedback leg (its composer send must
  // not land as a steer/queue against a still-live run).
  for (let i = 0; i < 120; i++) {
    const runs = await (await gateway(`/api/v1/sessions/${sid}/oxloop`)).json().catch(() => null);
    if (!runs?.active_run) break;
    await sleep(1000);
  }

  // ---- 4. Feedback: /feedback slash (no model turn) → modal → delete.
  const ta = page.locator('textarea[data-input="draft"]');
  await ta.click();
  await ta.fill("/feedback the flow felt smooth");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  await sleep(2200);
  const transcript = await page.evaluate(() => document.querySelector("#transcript")?.textContent || "");
  check("/feedback reply renders (no model turn)", /feedback/i.test(transcript));
  let entries = (await (await gateway(`/api/v1/sessions/${sid}/session-feedback`)).json()).feedback || [];
  check("server carries the feedback entry verbatim", entries.some((e) => e.text === "the flow felt smooth"));
  await openThreadMenuItem(page, sid, "^feedback");
  await waitForText(page, /the flow felt smooth/, "the feedback modal entry");
  await page.locator('[data-action="delete-session-feedback"]').first().click();
  await sleep(1000);
  entries = (await (await gateway(`/api/v1/sessions/${sid}/session-feedback`)).json()).feedback || [];
  check("server feedback deleted from the modal", entries.length === 0);

  // ---- 5. No error surfaces leaked.
  check("no drop card through the family", await page.evaluate(() =>
    !/connection to the gateway dropped/i.test(document.body.textContent || "")));

  const failed = results.filter((r) => !r.ok);
  console.log(`{"drill":"work-state","checks":${results.length},"failed":${failed.length}}`);
  await deleteSession(sid);
  await browser.close();
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => { console.error(err); process.exit(1); });
