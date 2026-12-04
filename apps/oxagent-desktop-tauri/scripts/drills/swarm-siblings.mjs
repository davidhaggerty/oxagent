#!/usr/bin/env node
// Drill: the Swarm siblings — the three operator interventions around a
// running/finished swarm that the journey drill doesn't cover, each locked to
// A merged defect from
//
//   LEG A — discard confirm. The child's artifact is discarded through the
//   confirm modal, the snapshot + artifact endpoints agree on `discarded`,
//   and a raw apply-after-discard is refused with 409 — the durable ref is
//   deleted by discard, but the commit object survives, so without the gate a
//   stale inspector could cherry-pick discarded work back onto the workspace
//   (R25).
//
//   LEG B — mid-run Stop. A slow child (the fake provider's non-stream path
//   delays 8s) gives the Stop button a real window; the confirm modal fires,
//   the banner reads "Swarm cancelled" (a cancelled run used to render as
//   "Swarm completed" — R26), and the server's run row says `cancelled`.
//
//   LEG C — prompt-policy child approval. Launched under `prompt`, the
//   child's `workspace_patch` parks at the broker. The per-run SSE is
//   live-only, so the card is surfaced by the 3s snapshot poll from the
//   server-derived broker row (R27): the collapsed banner flags "1 approval
//   waiting", the expanded wave card carries the full write preview with
//   Approve/Deny, and approving completes the run with a captured artifact.
//   The snapshot stays HTTP 200 while carrying an `error` field (R28).
//
// The fake provider (fake-provider.mjs) drives the round-trips: "swarm
// please" makes the Big Brain call `swarm_spawn`; the delegated "patch note"
// task makes the child perform a real `workspace_patch` create in its
// worktree; "slow" delays the child's non-stream response so Stop has a
// window.
//
// Usage:
//   npm run drill:swarm-siblings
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

/// Arm Swarm mode + bootstrap git + select the approval policy + launch the
/// goal. Shared prefix of all three legs.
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

  // ================= LEG A — discard confirm + apply-after-discard ==========
  {
    const sid = await createSession("swarm-sibs-discard");
    console.log("[swarm-siblings] LEG A discard — session", sid);
    const { browser, page } = await launchApp(sid);
    await armAndLaunch(page, "swarm please delegate the note task", "unattended");
    const title = await waitSummary(page);
    check("LEG A: summary card reads Swarm completed", /Swarm completed/i.test(title), title.replace(/\s+/g, " "));
    const run = await firstRun(sid);
    check("LEG A: run row completed on the server", run?.status === "completed", JSON.stringify(run?.status));

    await expandActivity(page);
    await waitFor(page, async () => (await page.locator("[data-action=\"review-artifact\"]").count()) > 0, "the Review button on the child card");
    await clickWaveBoardButton(page, "review-artifact");
    await waitFor(page, async () => (await page.locator('[data-action="discard-artifact"]').count()) > 0, "the Discard button in the inspector");
    await clickWaveBoardButton(page, "discard-artifact");
    await waitFor(page, async () => (await page.locator('#modal button:has-text("Discard")').count()) > 0, "the Discard confirm modal");
    await page.locator('#modal button:has-text("Discard")').last().click();
    await waitFor(page, async () => {
      const t = await page.evaluate(() => document.querySelector(".artifact-result")?.textContent || "");
      return /discard/i.test(t);
    }, "the discarded result in the inspector", 30000);

    const snap = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs/${run.swarm_run_id}`)).json();
    check("LEG A: snapshot integration_state flips to discarded", snap?.children?.[0]?.integration_state === "discarded", JSON.stringify(snap?.children?.[0]?.integration_state));
    const art = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs/${run.swarm_run_id}/children/1/artifact`)).json();
    check("LEG A: artifact endpoint agrees on discarded", art?.integration_state === "discarded", JSON.stringify(art?.integration_state));

    // R25: the raw apply-after-discard must 409 BEFORE any git operation —
    // discard deleted the durable ref, but the commit object survives, so a
    // gateless apply would resurrect discarded work onto the workspace.
    const applyRes = await gateway(`/api/v1/sessions/${sid}/swarm/runs/${run.swarm_run_id}/children/1/apply`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expected_head: art.head || art.base_revision || "abc" }),
    });
    const applyBody = await applyRes.text();
    check("LEG A: apply-after-discard refused with 409 (R25)", applyRes.status === 409, `HTTP ${applyRes.status} ${applyBody.slice(0, 100)}`);
    check("LEG A: the 409 names the discarded state (R25)", /discarded/i.test(applyBody), applyBody.slice(0, 140));

    await deleteSession(sid);
    await browser.close();
  }

  // ================= LEG B — mid-run Stop ==================================
  {
    const sid = await createSession("swarm-sibs-stop");
    console.log("[swarm-siblings] LEG B stop — session", sid);
    const { browser, page } = await launchApp(sid);
    // "slow" makes the fake provider delay the child's non-stream response
    // (swarm children never take the streaming path), so Stop has a window.
    await armAndLaunch(page, "swarm please delegate the slow note task", "unattended");
    await waitFor(page, async () => (await page.locator('[data-action="stop-swarm"]').count()) > 0, "the Stop button on the live banner", 30000);
    await sleep(1500); // let the child get into its slow turn
    await clickWaveBoardButton(page, "stop-swarm");
    await waitFor(page, async () => (await page.locator('#modal button:has-text("Stop swarm")').count()) > 0, "the Stop swarm confirm modal");
    await page.locator('#modal button:has-text("Stop swarm")').last().click();
    const title = await waitSummary(page);
    // R26: a cancelled run used to finalize its banner as "Swarm completed".
    check("LEG B: banner reads Swarm cancelled (R26)", /Swarm cancelled/i.test(title), title.replace(/\s+/g, " "));
    const run = await firstRun(sid);
    check("LEG B: server run status cancelled", run?.status === "cancelled", JSON.stringify(run?.status));

    await deleteSession(sid);
    await browser.close();
  }

  // ================= LEG C — prompt-policy child approval ==================
  {
    const sid = await createSession("swarm-sibs-approval");
    console.log("[swarm-siblings] LEG C child approval — session", sid);
    const { browser, page } = await launchApp(sid);
    await armAndLaunch(page, "swarm please delegate the note task", "prompt");

    // R27 leg 1: the collapsed banner must flag the blocked-on-operator state
    // — surfaced by the 3s snapshot poll from the server-derived broker row
    // (the live-only per-run SSE may have lost the approval event entirely).
    await waitFor(page, async () => (await page.locator(".swarm-approval-wait").count()) > 0, "the collapsed waiting-approval chip", 60000);
    const chip = await page.evaluate(() => document.querySelector(".swarm-approval-wait")?.textContent || "");
    check("LEG C: collapsed banner flags the waiting approval (R27)", /1 approval waiting/i.test(chip), chip.trim());

    // R28: the snapshot that carries the derived approval must be a 200 —
    // the run row's `error` field must not poison the response status.
    const runWhileWaiting = await firstRun(sid);
    const snapRes = await gateway(`/api/v1/sessions/${sid}/swarm/runs/${runWhileWaiting.swarm_run_id}`);
    check("LEG C: run snapshot is HTTP 200 while waiting (R28)", snapRes.status === 200, `HTTP ${snapRes.status}`);
    const snapWaiting = await snapRes.json();
    const derived = snapWaiting?.children?.find((c) => c.status === "started")?.pending_approval;
    check("LEG C: snapshot derives the pending approval from the broker row (R27)",
      Boolean(derived?.approvalId) && derived?.toolName === "workspace_patch",
      JSON.stringify(derived?.toolName));

    // R27 leg 2: the expanded wave card carries the actionable approval —
    // the tool, the write preview, and Approve/Deny bound to the child's
    // session.
    await expandActivity(page);
    await waitFor(page, async () => (await page.locator(".swarm-child-approval").count()) > 0, "the child approval card in the wave", 60000);
    const card = await page.evaluate(() => document.querySelector(".swarm-child-approval")?.textContent || "");
    check("LEG C: card names the gated tool and its write", /workspace_patch/i.test(card) && /swarm-child-note\.txt/i.test(card), card.replace(/\s+/g, " ").slice(0, 120));
    const approveBtn = page.locator('[data-action="resolve-child-approval"][data-approved="true"]').first();
    check("LEG C: Approve is bound to the child session", (await approveBtn.count()) > 0);

    // Approve → the child's broker row resolves → the run completes with a
    // captured artifact (the approved write is real work, kept).
    await approveBtn.click();
    const title = await waitSummary(page);
    check("LEG C: summary card reads Swarm completed after approval", /Swarm completed/i.test(title), title.replace(/\s+/g, " "));
    const run = await firstRun(sid);
    check("LEG C: server run status completed", run?.status === "completed", JSON.stringify(run?.status));
    const art = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs/${run.swarm_run_id}/children/1/artifact`)).json();
    check("LEG C: approved write captured as an artifact commit", /^[0-9a-f]{7,40}$/.test(art?.artifact_commit || ""), JSON.stringify(art?.artifact_commit));
    // Terminal run: the snapshot stops deriving (no dead cards) and still 200.
    const snapFinalRes = await gateway(`/api/v1/sessions/${sid}/swarm/runs/${run.swarm_run_id}`);
    const snapFinal = await snapFinalRes.json();
    check("LEG C: terminal snapshot is 200 with no derived approvals (R27+R28)",
      snapFinalRes.status === 200 && (snapFinal?.children || []).every((c) => !c.pending_approval),
      `HTTP ${snapFinalRes.status}`);

    check("LEG C: no drop card through the leg", await page.evaluate(() =>
      !/connection to the gateway dropped/i.test(document.body.textContent || "")));

    await deleteSession(sid);
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(`{"drill":"swarm-siblings","checks":${results.length},"failed":${failed.length}}`);
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => { console.error(err); process.exit(1); });
