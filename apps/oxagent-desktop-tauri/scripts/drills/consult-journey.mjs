#!/usr/bin/env node
// Drill: the consult reach-up journey (multi-agent lens) — a Small Brain
// escalates to the Big Brain mid-turn and the operator reads the reach-up
// back. Walked end to end against the real app: a session pinned to the
// grug Small Brain sends a "consult please" message, the run places a real
// `consult` tool call (the broker runs the Big-Brain child to completion on
// the shared workspace — non-streaming, its own child session), and the
// transcript renders the distinct default-open consult cell ("consulted
// Big Brain — <question>") carrying the Big Brain's answer and the per-turn
// budget footer. The read surfaces fold back: GET /sessions/:id/consults
// projects the completed consult (status, profile, answer, cost) and OMITS
// turn_budget when there is nothing to report (R32 — an explicit null used
// to defeat the DTO's skip_serializing_if), the /consult slash lists the
// consult inline without burning a model turn, and the child session's
// history proves the consult-task template ran there.
//
// Defects found + fixed by the walk that preceded this drill:
//   R31 — the consult child inherited the profile's
//         `required_for_workspace_tasks` policy; the consult-task template's
//         own text classifies as a workspace action, so any Big Brain that
//         answered a conceptual question without touching a tool first
//         hard-failed the run (`llm_error`) and the Small Brain got a failed
//         digest instead of guidance. The consult scoped config now forces
//         ToolUsePolicy::Auto (the template owns the answer contract); swarm
//         children keep the inherited policy (execution tasks must act).
//   R32 — the consults read emitted `"turn_budget": null` explicitly.
//
// The timeout path (max_turn_seconds) stays unit-covered (the F-23 broker
// tests prove the abort/finalize/row-flip chain): [consult] is not
// live-tunable through the gateway-settings surface, so walking it would
// mean restarting the shared fixture gateway mid-drill.
//
// Usage:
//   npm run drill:consult-journey
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_PROVIDER_PORT (default 1234, the shared fake provider).

import { probeGateway, gateway, createSession, deleteSession, launchApp, ensureGrugProfile } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitFor(predicate, label, timeoutMs = 60000, pollMs = 400) {
  for (let i = 0; i < timeoutMs / pollMs; i++) {
    if (await predicate()) return true;
    await sleep(pollMs);
  }
  throw new Error(`timed out waiting for ${label}`);
}

const main = async () => {
  await probeGateway();

  // Seed the grug profile ourselves — the drill used to depend on
  // swarm-journey having run first (alphabetical order broke it in isolation).
  await ensureGrugProfile();
  check("grug small-brain profile present (self-seeded)", true);
  // Pin the session to the Small Brain so the run carries the consult broker
  // regardless of how the default-chat `auto` heuristic scores the message.
  const sid = await createSession("consult-journey");
  console.log("[consult-journey] session", sid);
  const pin = await gateway(`/api/v1/sessions/${sid}/agent`, { method: "PATCH", body: JSON.stringify({ agent: "grug" }) });
  check("session pinned to the grug small brain", pin.ok, `HTTP ${pin.status}`);

  const { browser, page } = await launchApp(sid);
  try {
    await page.waitForTimeout(600);
    const transcriptText = () => page.evaluate(() => document.querySelector("#transcript")?.textContent || "");

    // ---- 1. The consult round-trip: the Small Brain reaches up mid-turn.
    const runsBefore = ((await (await gateway(`/api/v1/sessions/${sid}/oxloop`)).json()).runs || []).length;
    check("sanity: no runs before the message", runsBefore === 0, `runs=${runsBefore}`);
    const ta = page.locator('textarea[data-input="draft"]');
    await ta.click();
    await ta.fill("consult please: the retry loop keeps spinning on synchronized 429 bursts");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();

    // Three-way settle: the streamed small-brain turn, the non-streaming
    // Big-Brain child, and the transcript fold — poll until both the answer
    // and the final prose are visible.
    await waitFor(async () => {
      const t = await transcriptText();
      return /the stream is alive/.test(t) && /jittered exponential backoff/i.test(t);
    }, "the consult answer + the small brain's final prose", 90000);

    // The finalize path reloads history after the prose lands — wait for the
    // Cell instead of sampling the transcript mid-refold.
    await page.waitForSelector(".tool-call--consult", { timeout: 15000 });
    const consultCell = await page.evaluate(() => {
      const c = document.querySelector(".tool-call--consult");
      if (!c) return null;
      return {
        open: c.hasAttribute("open"),
        summary: c.querySelector("summary")?.textContent.replace(/\s+/g, " ").trim() || "",
        output: c.querySelector(".tc-output")?.textContent || "",
      };
    });
    check("consult cell renders (distinct modifier class)", Boolean(consultCell));
    check("consult cell is default-open (the answer is visible unburied)", consultCell?.open === true, JSON.stringify(consultCell?.open));
    check("consult cell reads 'consulted Big Brain' + the question", /consulted Big Brain/i.test(consultCell?.summary || "") && /jittered exponential backoff/i.test(consultCell?.summary || ""), consultCell?.summary);
    check("cell body leads with the Big Brain's answer", /Use jittered exponential backoff with a 30 second cap/i.test(consultCell?.output || ""), (consultCell?.output || "").slice(0, 200));
    check("cell body carries the per-turn budget footer", /\[consult budget: 1\/8 used this turn, 7 remaining\]/.test(consultCell?.output || ""), (consultCell?.output || "").match(/\[consult budget[^\]]*\]/)?.[0] || "");

    // ---- 2. The read surface: GET /sessions/:id/consults (R32 contract).
    let consultsBody = await (await gateway(`/api/v1/sessions/${sid}/consults`)).json();
    const consult = (consultsBody?.consults || [])[0];
    check("projection lists exactly one consult", (consultsBody?.consults || []).length === 1, JSON.stringify((consultsBody?.consults || []).length));
    check("consult status completed (R31: a direct answer no longer fails the run)", consult?.status === "completed", JSON.stringify(consult?.status));
    check("consult names the Big-Brain profile (local)", consult?.selected_agent === "local", JSON.stringify(consult?.selected_agent));
    check("consult carries the Big Brain's answer", /jittered exponential backoff/i.test(consult?.final_response || ""), (consult?.final_response || "").slice(0, 120));
    check("consult cost is non-zero", (consult?.total_tokens || 0) > 0, JSON.stringify(consult?.total_tokens));
    check("consult child is its own session", Boolean(consult?.session_id) && consult.session_id !== sid, JSON.stringify(consult?.session_id));
    // R32: the ledger drops at finalize — which lands AFTER the transcript
    // shows the final prose. Poll until it drops instead of sampling the
    // finalize window.
    for (let i = 0; i < 60 && "turn_budget" in (consultsBody || {}); i++) {
      await sleep(500);
      consultsBody = await (await gateway(`/api/v1/sessions/${sid}/consults`)).json();
    }
    check("turn_budget is ABSENT after the turn finished (R32)", !("turn_budget" in (consultsBody || {})), JSON.stringify(consultsBody?.turn_budget));

    // The child session's history proves the consult-task template ran there
    // (the broker's composed prompt, not the small brain's conversation).
    const childHistory = await (await gateway(`/api/v1/sessions/${consult?.session_id}/history`)).json();
    const childUser = JSON.stringify(childHistory);
    check("child history carries the consult-task template + question", /consulting you for guidance/.test(childUser) && /jittered exponential backoff/.test(childUser));

    // ---- 3. The /consult slash read: inline reply, no model turn.
    const runsMid = ((await (await gateway(`/api/v1/sessions/${sid}/oxloop`)).json()).runs || []).length;
    check("sanity: one run after the chat turn", runsMid === 1, `runs=${runsMid}`);
    await ta.click();
    await ta.fill("/consult");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(async () => /Consults \(newest first\)/.test(await transcriptText()), "the /consult reply", 30000);
    const slashReply = await page.evaluate(() => [...document.querySelectorAll("#transcript .msg, #transcript [class*=assistant], #transcript article")].map((m) => m.textContent).join("\n"));
    check("/consult reply lists the consult with status + profile", /\[completed\] Big Brain local/.test(slashReply), slashReply.slice(-400));
    check("/consult reply carries the answer line", /jittered exponential backoff/.test(slashReply));
    const runsAfter = ((await (await gateway(`/api/v1/sessions/${sid}/oxloop`)).json()).runs || []).length;
    check("/consult burned no model turn", runsAfter === runsMid, `mid=${runsMid} after=${runsAfter}`);
  } finally {
    await browser.close();
    await deleteSession(sid).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  console.log(`\n[consult-journey] ${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) process.exit(1);
};

main().catch((e) => { console.error("consult-journey drill failed:", e.message); process.exit(1); });
