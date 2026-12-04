#!/usr/bin/env node
// Drill: the Swarm deny/conflict/Command-Center siblings — the three
// operator surfaces around a child the operator REFUSES or the workspace
// refuses for, each verified against server truth:
//
//   LEG D — deny + Command Center. Under the `prompt` policy the child's
//   `workspace_patch` parks at the broker; while it waits, the Command
//   Center shows the child's own card (kind "Swarm child", "1 approval
//   waiting" badge, Pause/Resume/Cancel — pause holds the run server-side).
//   Denying completes the run with NOTHING captured: the child row reads
//   `integration_state: "no_changes"` (R30 — it used to read `pending_review`
//   forever, implying integrable work), the wave card renders the honest
//   "no changes" state with NO Review button, and the artifact endpoint
//   answers 200 with null artifact fields.
//
//   LEG E — conflict apply. The apply TOCTOU guard: a stale `expected_head`
//   is refused with 409 naming both heads (the review is stale — rebase or
//   reset), the UI apply with the fresh head succeeds, and re-applying with
//   the now-old head 409s again (the first apply moved it).
//
// Usage:
//   npm run drill:swarm-deny
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_PROVIDER_PORT (the fake provider's port, default 1234).

import { launchApp, createSession, deleteSession, gateway, clickWaveBoardButton } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitFor(page, predicate, label, timeoutMs = 30000) {
  for (let i = 0; i < timeoutMs / 250; i++) {
    if (await predicate()) return;
    await sleep(250);
  }
  // Dump the raw DOM BEFORE theorizing about the app.
  const dump = await page.evaluate(() => document.body.textContent?.replace(/\s+/g, " ").slice(0, 400));
  throw new Error(`timed out waiting for ${label} — body: ${dump}`);
}

async function waitSummary(page, timeoutMs = 90000) {
  await waitFor(page, async () => {
    const t = await page.evaluate(() => document.querySelector(".swarm-summary-title")?.textContent || "");
    return /completed|failed|cancelled/i.test(t);
  }, "the swarm summary card", timeoutMs);
  return page.evaluate(() => document.querySelector(".swarm-summary-title")?.textContent || "");
}

async function firstRun(sid) {
  const body = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs`)).json();
  return (body?.runs || [])[0];
}

async function armAndLaunch(page, goal, policy) {
await page.locator(".agents-pill > summary").click();
  // Grug is Off/On; a deliberate launch is the popover's quick action.
  await page.locator('.agents-pill [data-action="arm-swarm-launch"]').click();
  await waitFor(page, async () => (await page.locator(".swarm-hint--warning").count()) > 0, "the git hint after arming swarm mode");
  await page.locator('[data-action="git-bootstrap"]').click();
  await waitFor(page, async () => (await page.locator('#modal button:has-text("Initialize Git")').count()) > 0, "the Initialize Git confirm");
  await page.locator('#modal button:has-text("Initialize Git")').last().click();
  await waitFor(page, async () => {
    const t = await page.evaluate(() => document.querySelector(".swarm-hint--warning")?.textContent || "");
    return !/isn't a Git repository/i.test(t);
  }, "the git hint to clear after bootstrap", 45000);
  // The launch bar collapsed into a status line — the policy select lives in
  // the "Configure workers…" modal (Workers). The select's change handler
  // applies the policy live; Save writes + closes.
  await waitFor(page, async () => (await page.locator(".swarm-launch-bar").count()) > 0, "the ready launch bar");
  await page.locator('[data-action="swarm-settings"]').first().click();
  await waitFor(page, async () => (await page.locator('#modal[open] [data-action="swarm-approval-policy"]').count()) > 0, "the Workers modal");
  await page.locator('#modal [data-action="swarm-approval-policy"]').selectOption(policy);
  await page.locator('#modal button[type="submit"]').click();
  await waitFor(page, async () => (await page.locator("#modal[open]").count()) === 0, "the modal to close on Save");
  const ta = page.locator('textarea[data-input="draft"]');
  await ta.click();
  await ta.fill(goal);
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
}

async function expandActivity(page) {
  const toggle = page.locator('[data-action="toggle-swarm-activity"]');
  if ((await toggle.count()) && /show activity/i.test(await toggle.textContent())) {
    await toggle.click();
    await sleep(400);
  }
}

async function ccRow(runId) {
  const body = await (await gateway("/api/v1/command-center")).json();
  return (body?.runs || []).find((r) => r.run_id === runId) || null;
}

const main = async () => {
  // ---- 0. Fixture: the swarm roster needs a Small Brain (idempotent).
  const providerPort = process.env.OXAGENT_PROVIDER_PORT || "1234";
  const putRes = await gateway(`/api/v1/provider-config/providers/grug`, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      name: "Grug",
      role: "small",
      base_url: `http://localhost:${providerPort}/v1`,
      model: "auto",
      provider_type: "local",
      api_mode: "chat_completions",
    }),
  });
  check("grug small-brain profile upserted (idempotent fixture)", putRes.ok, `HTTP ${putRes.status}`);

  // ================= LEG D — deny + Command Center =========================
  {
    const sid = await createSession("swarm-deny");
    console.log("[swarm-deny] LEG D deny — session", sid);
    const { browser, page } = await launchApp(sid);
    await armAndLaunch(page, "swarm please delegate the note task", "prompt");
    await waitFor(page, async () => (await page.locator(".swarm-approval-wait").count()) > 0, "the collapsed waiting-approval chip", 60000);

    // The Command Center while the child waits at the broker gate.
    await page.evaluate(() => document.querySelector('[data-action="command-window"]')?.click());
    await waitFor(page, async () => (await page.locator(".cc-card--child").count()) > 0, "the swarm child card in the Command Center", 15000);
    const childCard = await page.evaluate(() => {
      const card = document.querySelector(".cc-card--child");
      return {
        kind: card?.querySelector(".cc-kind")?.textContent.trim(),
        status: card?.querySelector(".cc-status")?.textContent.trim(),
        badge: card?.querySelector(".cc-approval-badge")?.textContent.trim() || null,
        run: card?.dataset.run,
        hasPause: !!card?.querySelector('[data-action="command-pause"]'),
      };
    });
    check("LEG D: Command Center child card (kind + running)", childCard.kind === "Swarm child" && childCard.status === "running", JSON.stringify(childCard.kind));
    check("LEG D: child card flags the waiting approval", /1 approval waiting/i.test(childCard.badge || ""), childCard.badge || "(no badge)");

    // Pause holds the run server-side; the badge survives (still waiting).
    check("LEG D: child card offers Pause", childCard.hasPause);
    await page.evaluate((id) => document.querySelector(`.cc-card[data-run="${id}"] [data-action="command-pause"]`)?.click(), childCard.run);
    await waitFor(page, async () => (await ccRow(childCard.run))?.status === "paused", "the child run paused server-side", 15000);
    check("LEG D: Pause holds the child run server-side", true);
    // The card must re-render to the Resume control before the click — a
    // silent `?.click()` on the still-rendered Pause button is a no-op.
    await waitFor(page, async () => (await page.locator(`.cc-card[data-run="${childCard.run}"] [data-action="command-resume"]`).count()) > 0, "the Resume control on the paused card", 15000);
    await page.evaluate((id) => document.querySelector(`.cc-card[data-run="${id}"] [data-action="command-resume"]`)?.click(), childCard.run);
    await waitFor(page, async () => (await ccRow(childCard.run))?.status === "running", "the child run resumed server-side", 15000);
    check("LEG D: Resume releases the child run", true);

    // Close the floating Command Center — it overlays the transcript and would
    // intercept the deny click below (the old in-flow Command tab did not).
    await page.evaluate(() => document.querySelector('[data-action="float-window-close"][data-window="command"]')?.click());
    await waitFor(page, async () => (await page.locator('#floatWindowHost .cc-hero-main').count()) === 0, "the Command Center window to close", 5000);

    // Back to chat; DENY the child's write.
    await page.evaluate(() => document.querySelector('[data-action="center-tab"][data-tab="chat"]')?.click());
    await expandActivity(page);
    await waitFor(page, async () => (await page.locator(".swarm-child-approval").count()) > 0, "the child approval card in the wave", 60000);
    await page.locator('[data-action="resolve-child-approval"][data-approved="false"]').first().click();
    const title = await waitSummary(page);
    check("LEG D: run completes after the deny", /Swarm completed/i.test(title), title.replace(/\s+/g, " "));

    // R30: the child row's honest terminal state — nothing captured, nothing
    // to integrate. It used to read pending_review forever. The summary card
    // (SSE finalize), the row write (a spawned sink task), and the DOM fold
    // are three parallel settles — poll-until, never one-shot.
    const run = await firstRun(sid);
    let child = null;
    await waitFor(page, async () => {
      const snap = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs/${run.swarm_run_id}`)).json();
      child = (snap?.children || [])[0];
      return child?.status === "completed" && child?.integration_state === "no_changes";
    }, "the denied child row to settle completed + no_changes (R30)", 15000);
    check("LEG D: child row reads no_changes (R30)", child?.status === "completed" && child?.integration_state === "no_changes",
      JSON.stringify({ status: child?.status, integration: child?.integration_state }));
    await waitFor(page, async () =>
      /no changes/i.test(await page.evaluate(() => document.querySelector(".swarm-child-nochanges")?.textContent || ""))
    , "the 'no changes' note on the denied child's card (R30)", 15000);
    const note = await page.evaluate(() => document.querySelector(".swarm-child-nochanges")?.textContent || "");
    check("LEG D: wave card states 'no changes' inline (R30)", /no changes/i.test(note), note || "(no note)");
    check("LEG D: no review button on the denied child (R30)", (await page.locator('[data-action="review-artifact"]').count()) === 0);
    let art = null;
    await waitFor(page, async () => {
      art = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs/${run.swarm_run_id}/children/1/artifact`)).json();
      return !art?.artifact_commit && art?.integration_state === "no_changes";
    }, "the artifact endpoint to agree (no commit, no_changes)", 15000);
    check("LEG D: artifact endpoint agrees (no commit, no_changes)", !art?.artifact_commit && art?.integration_state === "no_changes",
      JSON.stringify({ commit: art?.artifact_commit, integration: art?.integration_state }));

    await deleteSession(sid);
    await browser.close();
  }

  // ================= LEG E — conflict apply ================================
  {
    const sid = await createSession("swarm-conflict");
    console.log("[swarm-deny] LEG E conflict — session", sid);
    const { browser, page } = await launchApp(sid);
    await armAndLaunch(page, "swarm please delegate the note task", "unattended");
    const title = await waitSummary(page);
    check("LEG E: run completed", /Swarm completed/i.test(title), title.replace(/\s+/g, " "));
    const run = await firstRun(sid);
    const art = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs/${run.swarm_run_id}/children/1/artifact`)).json();
    check("LEG E: artifact carries a commit + the target head", /^[0-9a-f]{7,40}$/.test(art?.artifact_commit || "") && /^[0-9a-f]{40}$/.test(art?.head || ""),
      JSON.stringify({ commit: art?.artifact_commit, head: art?.head }));

    // A stale expected_head is refused with 409 naming both heads — the
    // review is stale, not the server broken.
    const stale = await gateway(`/api/v1/sessions/${sid}/swarm/runs/${run.swarm_run_id}/children/1/apply`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expected_head: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef" }),
    });
    const staleBody = await stale.text();
    check("LEG E: stale expected_head refused with 409", stale.status === 409, `HTTP ${stale.status}`);
    check("LEG E: the 409 names both heads (stale + current)", /does not match current HEAD/.test(staleBody), staleBody.slice(0, 140));

    // The UI apply (fresh head) succeeds.
    await expandActivity(page);
    await waitFor(page, async () => (await page.locator('[data-action="review-artifact"]').count()) > 0, "the Review button on the captured child");
    await clickWaveBoardButton(page, "review-artifact");
    await waitFor(page, async () => (await page.locator('[data-action="apply-artifact"]').count()) > 0, "the Apply changes button");
    await clickWaveBoardButton(page, "apply-artifact");
    await waitFor(page, async () => (await page.locator('#modal button:has-text("Apply changes")').count()) > 0, "the apply confirm");
    await page.locator('#modal button:has-text("Apply changes")').last().click();
    await waitFor(page, async () => {
      const t = await page.evaluate(() => document.querySelector(".artifact-result")?.textContent || "");
      return /applied/i.test(t);
    }, "the applied result", 30000);
    check("LEG E: UI apply with the fresh head succeeds", true);

    // The first apply moved HEAD — re-applying with the old head is the
    // realistic stale-inspector shape, and must 409 again.
    const restale = await gateway(`/api/v1/sessions/${sid}/swarm/runs/${run.swarm_run_id}/children/1/apply`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expected_head: art.head }),
    });
    check("LEG E: re-apply with the moved-from head 409s", restale.status === 409, `HTTP ${restale.status}`);
    const snap = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs/${run.swarm_run_id}`)).json();
    check("LEG E: snapshot flips to applied", snap?.children?.[0]?.integration_state === "applied", JSON.stringify(snap?.children?.[0]?.integration_state));

    check("LEG E: no drop card through the leg", await page.evaluate(() =>
      !/connection to the gateway dropped/i.test(document.body.textContent || "")));

    await deleteSession(sid);
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(`{"drill":"swarm-deny","checks":${results.length},"failed":${failed.length}}`);
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => { console.error(err); process.exit(1); });
