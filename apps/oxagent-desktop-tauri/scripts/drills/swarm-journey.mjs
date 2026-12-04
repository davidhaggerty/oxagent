#!/usr/bin/env node
// Drill: the Grug Swarm journey (multi-agent lens) — the whole operator arc
// in one real browser run: arm Swarm mode, bootstrap git through the confirm
// flow, launch under the unattended policy, watch the completed summary card,
// expand the wave, review the child's captured artifact (inspector: badge +
// diff), apply it through the confirm modal, and verify server truth (run
// snapshot + artifact + the cherry-picked file).
//
// Two merged defects are locked here as regression assertions:
// - R23: `.oxagent` harness state (the continuous-checkpoint
//     shadow repo) was captured into the artifact as a mode-160000 gitlink —
//     the diff/changed-files/apply legs all carried it, and applying planted
//     a dangling gitlink in the workspace. The artifact diff must contain the
//     child's real write and no `.oxagent` path.
// - R24: apply/discard updated only the flight receipt, so the
//     run snapshot's `integration_state` (and the wave grid behind it) read
//     `pending_review` forever after an apply. The snapshot must flip to
//     `applied` after the operator integrates the child.
//
// The fake provider (fake-provider.mjs) drives the round-trip: a "swarm
// please" user message makes the Big Brain call `swarm_spawn`, and the
// delegated "patch note" task makes the child perform a real
// `workspace_patch` create in its worktree — the only mutation surface a
// child has (write/edit are not in the child allowlist and would be dropped
// as undeclared).
//
// Usage:
//   npm run drill:swarm-journey
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_PROVIDER_PORT (the fake provider's port, default 1234).

import { launchApp, createSession, deleteSession, gateway } from "./lib.mjs";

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

const main = async () => {
  // ---- 0. Fixture: the swarm roster needs a Small Brain. Upsert the grug
  // profile against the fake provider (idempotent — roster reads SQLite, so a
  // fresh fixture DB needs this even when the TOML lists the agent).
  const providerPort = process.env.OXAGENT_PROVIDER_PORT || "1234";
  const putRes = await gateway(`/api/v1/provider-config/providers/grug`, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      display_name: "Grug",
      role: "small",
      base_url: `http://localhost:${providerPort}/v1`,
      model: "auto",
      provider_type: "local",
      api_mode: "chat_completions",
    }),
  });
  check("grug small-brain profile upserted (idempotent fixture)", putRes.ok, `HTTP ${putRes.status}`);

  const sid = await createSession("swarm-journey");
  console.log("[swarm-journey] session", sid);
  const { browser, page } = await launchApp(sid);

  // ---- 1. Arm Swarm through the composer footer's Agents pill (the one
  // delegation control — Solo / Subagents / Swarm); the fresh session
  // workspace is not a git repo, so the arming probe must surface the git
  // hint with its in-band fix.
await page.locator(".agents-pill > summary").click();
  // Grug is Off/On; a deliberate launch is the popover's quick action.
  await page.locator('.agents-pill [data-action="arm-swarm-launch"]').click();
  await waitFor(page, async () => (await page.locator(".swarm-hint--warning").count()) > 0, "the git hint after arming swarm mode");
  const hint = await page.evaluate(() => document.querySelector(".swarm-hint--warning")?.textContent || "");
  check("git hint explains the worktree requirement", /isn't a Git repository/i.test(hint));

  // ---- 2. Bootstrap through the confirm flow (the destructive-feeling
  // action is confirmed, never fired on the bare hint click).
  await page.locator('[data-action="git-bootstrap"]').click();
  await waitFor(page, async () => (await page.locator('#modal button:has-text("Initialize Git")').count()) > 0, "the Initialize Git confirm");
  await page.locator('#modal button:has-text("Initialize Git")').last().click();
  await waitFor(page, async () => {
    const t = await page.evaluate(() => document.querySelector(".swarm-hint--warning")?.textContent || "");
    return !/isn't a Git repository/i.test(t);
  }, "the git hint to clear after bootstrap", 45000);

  // ---- 3. The ready launch bar is a status line; the launch knobs (worker
  // roster, worker slots, policy select) live behind its "Configure workers…"
  // button (the Workers modal). Open it and set the unattended policy so the
  // child's workspace_patch executes without an approval floater.
  await waitFor(page, async () => (await page.locator(".swarm-launch-bar").count()) > 0, "the ready launch bar");
  await page.locator('[data-action="swarm-settings"]').first().click();
  await waitFor(page, async () => (await page.locator('#modal[open] [data-action="swarm-approval-policy"]').count()) > 0, "the Workers modal");
  const rosterModal = await page.evaluate(() => document.querySelector("#modal[open]")?.textContent || "");
  check("Workers modal names the planner and the grug worker", /Planner:/.test(rosterModal) && /grug/i.test(rosterModal), rosterModal.replace(/\s+/g, " ").slice(0, 120));
  await page.locator('#modal [data-action="swarm-approval-policy"]').selectOption("unattended");
  await page.locator('#modal button[type="submit"]').click();
  await waitFor(page, async () => (await page.locator("#modal[open]").count()) === 0, "the modal to close on Save");
  const barText = await page.evaluate(() => document.querySelector(".swarm-launch-bar")?.textContent || "");
  check("launch bar reflects the unattended policy (YOLO mode)", /yolo/i.test(barText), barText.replace(/\s+/g, " ").slice(0, 120));

  // ---- 4. Launch: the composer doubles as the goal box in swarm mode.
  const ta = page.locator('textarea[data-input="draft"]');
  await ta.click();
  await ta.fill("swarm please delegate the note task");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();

  // ---- 5. The completed summary card (the harness has no Tauri bridge, so
  // finalization rides the 3s snapshot poll — allow for it).
  await waitFor(page, async () => {
    const t = await page.evaluate(() => document.querySelector(".swarm-summary-title")?.textContent || "");
    return /completed|failed|cancelled/i.test(t);
  }, "the swarm summary card", 90000);
  const summaryTitle = await page.evaluate(() => document.querySelector(".swarm-summary-title")?.textContent || "");
  check("summary card reads Swarm completed", /Swarm completed/i.test(summaryTitle), summaryTitle.replace(/\s+/g, " "));

  // ---- 6. Server truth: the run + child rows exist and completed.
  const runsBody = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs`)).json();
  const run = (runsBody?.runs || [])[0];
  check("run row completed on the server", run?.status === "completed", JSON.stringify(run?.status));
  const runId = run?.swarm_run_id;
  const snap = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs/${runId}`)).json();
  const child = (snap?.children || [])[0];
  check("child row completed (specialist grug)", child?.status === "completed" && child?.specialist === "grug", JSON.stringify(child?.status));
  check("child carries the delegated patch task", /patch note/i.test(child?.task || ""), child?.task || "");

  // ---- 7. Expand the wave and inspect the child card.
  const toggle = page.locator('[data-action="toggle-swarm-activity"]');
  if ((await toggle.count()) && /show activity/i.test(await toggle.textContent())) {
    await toggle.click();
    await sleep(400);
  }
  await waitFor(page, async () => (await page.locator(".swarm-child").count()) > 0, "the child card in the wave grid");
  const childCardText = await page.evaluate(() => document.querySelector(".swarm-child")?.textContent || "");
  check("child card shows the specialist and its task", /grug/i.test(childCardText) && /patch note/i.test(childCardText));

  // ---- 8. Review the artifact — the inspector opens with the badge and the
  // apply affordances.
  await page.locator('[data-action="review-artifact"]').first().click();
  await waitFor(page, async () => (await page.locator(".artifact-review").count()) > 0, "the artifact review inspector");
  const badge = await page.evaluate(() => document.querySelector(".artifact-badge")?.textContent || "");
  check("artifact badge starts at pending review", /pending review/i.test(badge), badge);

  // ---- 9. The artifact diff renders INLINE in the review inspector (the
  // old file/diff tab switcher is gone): the child's real write, and NO
  // `.oxagent` harness state (R23).
  await waitFor(page, async () => {
    const t = await page.evaluate(() => document.body.textContent || "");
    return /swarm-child-note/.test(t);
  }, "the artifact diff to render");
  const diffText = await page.evaluate(() => document.body.textContent || "");
  check("artifact diff shows the child's write (R23)", /swarm-child-note\.txt/.test(diffText) && /written by the swarm child/.test(diffText));
  check("artifact diff carries no .oxagent harness state (R23)", !/\.oxagent/.test(diffText));

  // ---- 10. Apply through the confirm modal.
  await waitFor(page, async () => (await page.locator('[data-action="apply-artifact"]').count()) > 0, "the Apply changes button");
  await page.locator('[data-action="apply-artifact"]').first().click();
  await waitFor(page, async () => (await page.locator('#modal button:has-text("Apply changes")').count()) > 0, "the apply confirm");
  await page.locator('#modal button:has-text("Apply changes")').last().click();
  await waitFor(page, async () => {
    const t = await page.evaluate(() => document.querySelector(".artifact-result")?.textContent || "");
    return /applied/i.test(t);
  }, "the applied result in the inspector", 30000);
  const resultText = await page.evaluate(() => document.querySelector(".artifact-result")?.textContent || "");
  check("inspector reports the apply succeeded", /applied successfully/i.test(resultText), resultText);

  // ---- 11. Server truth after apply: the snapshot's integration_state must
  // flip (R24) — it used to read pending_review forever because only the
  // flight receipt was updated.
  const snapAfter = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs/${runId}`)).json();
  const childAfter = (snapAfter?.children || [])[0];
  check("snapshot integration_state flips to applied (R24)", childAfter?.integration_state === "applied", JSON.stringify(childAfter?.integration_state));

  // ---- 12. The artifact endpoints stay truthful: commit + ref + clean diff.
  const artifact = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs/${runId}/children/1/artifact`)).json();
  check("artifact endpoint carries commit + durable ref", /^[0-9a-f]{7,40}$/.test(artifact?.artifact_commit || "") && /refs\/oxagent\/swarm\//.test(artifact?.artifact_ref || ""));
  const diffBody = await (await gateway(`/api/v1/sessions/${sid}/swarm/runs/${runId}/children/1/diff`)).json();
  check("diff endpoint: real write, no .oxagent (R23)", /swarm-child-note\.txt/.test(diffBody?.diff || "") && !/\.oxagent/.test(diffBody?.diff || ""));

  // ---- 13. No error surfaces leaked.
  check("no drop card through the journey", await page.evaluate(() =>
    !/connection to the gateway dropped/i.test(document.body.textContent || "")));

  const failed = results.filter((r) => !r.ok);
  console.log(`{"drill":"swarm-journey","checks":${results.length},"failed":${failed.length}}`);
  await deleteSession(sid);
  await browser.close();
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => { console.error(err); process.exit(1); });
