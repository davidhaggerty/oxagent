#!/usr/bin/env node
// Drill: checkpoints journey (workflow-coverage lens). The workspace-checkpoint
// surface is the operator's undo history (auto-snapshot before every mutation,
// CLI-parity surface #557/#558) and had no browser drill. Walked end to end
// against a real run in a FRESH session: an approval-gated `write` (the fake
// provider's approval mode) creates approval-drill.txt; the modal lists the
// snapshots; the ROOT baseline's diff shows the file; restore confirms
// explicitly and really rewinds the workspace (file-system truth + the project
// tree refreshes); a second mutation + `/undo` reverts it (the first edit in a
// fresh workspace is guarded only by the root baseline — the pre-mutation
// auto-snapshot skips clean worktrees, so /undo may need a second press when a
// raced follow-up snapshot sits on top); `/diff` answers in the transcript.
//
// The restore target is deliberately the ROOT row, not "auto: before write":
// in a fresh workspace the first write's pre-mutation snapshot is clean and
// commits nothing, so the only snapshot that predates the file is the root —
// restoring to it is the strongest demonstrable rewind ("files created after
// the snapshot are removed").
//
// Usage:
//   npm run drill:checkpoints-journey
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { chromium } from "playwright-core";
import { execSync } from "node:child_process";
import { probeGateway, GATEWAY, TOKEN, HARNESS, openSidePanelTab } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[checkpoints-journey]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, { ...options, headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) } });
const fileExists = (root, name) => {
  try { return execSync(`ls "${root}"`).toString().split("\n").includes(name); } catch { return false; }
};

/// Send "approval run" and approve the FIRST floater (the write is the
/// journey's subject). Waits for the FILE to land — not for an "auto: before
/// write" row: in a fresh workspace the first write's pre-mutation snapshot
/// finds a clean worktree and commits nothing, so no auto row may ever appear
/// (one can still appear later, from the follow-up tool call's pre-mutation
/// snapshot — timing-dependent, never asserted on). The fake provider's
/// approval mode matches the user message on every follow-up request too, so
/// an approved run re-emits the same tool call and would pend forever: cancel
/// as soon as the file lands, then let the caller await waitForRunIdle().
/// Wait until the composer's Send is actually clickable. The server can be
/// idle (active_run null) while the client is still retiring the previous
/// stream — a send in that window is routed to the desktop-owned queue or
/// bounces off the disabled button, and the slash exchange never happens.
async function waitForComposer(page, timeoutMs = 20000) {
  for (let i = 0; i < timeoutMs / 250; i++) {
    const enabled = await page.evaluate(() => {
      const button = document.querySelector('form[data-form="send-message"] button[type="submit"]');
      return !!button && !button.disabled;
    });
    if (enabled) return;
    await sleep(250);
  }
  throw new Error("composer Send never became enabled — client stuck busy after the previous run");
}

/// Reconnect after a cancelled run: reload the harness so the client state is
/// rebuilt from history. A run cancelled while an approval floater was up
/// leaves the floater stranded client-side (the composer then shows "Queue"
/// and silently swallows the next send into a queue nothing drains — R14 in
/// the ui ledger). A reload is the honest operator recovery and makes the
/// journey deterministic regardless of the cancel/floater race. The drill's
/// addInitScript clears the persisted session selection on every load, so the
/// drill's session is re-selected explicitly.
async function reconnect(page, sessionId) {
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForSelector("[data-action='select-session']", { timeout: 15000 });
  await page.evaluate((id) => {
    const row = [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id);
    (row || document.querySelectorAll("[data-action='select-session']")[0])?.click();
  }, sessionId);
  await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
  await page.waitForTimeout(1500);
}

async function approvalRun(page, sessionId, projectRoot) {
  await page.locator('textarea[data-input="draft"]').fill("approval run");
  await waitForComposer(page);
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  await page.waitForSelector(".approval-floater", { timeout: 30000 });
  await page.evaluate(() => {
    [...document.querySelectorAll('[data-action="resolve-oxloop"]')].find((b) => /approve/i.test(b.innerText))?.click();
  });
  for (let i = 0; i < 60 && !fileExists(projectRoot, "approval-drill.txt"); i++) await sleep(250);
  const runs = await (await api(`/api/v1/sessions/${sessionId}/oxloop`)).json().catch(() => null);
  if (runs?.active_run?.run_id) {
    await api(`/api/v1/runs/${encodeURIComponent(runs.active_run.run_id)}/cancel`, { method: "POST" }).catch(() => {});
  }
  await waitForRunIdle(sessionId);
  await reconnect(page, sessionId);
}

/// The composer's Send is a disabled "Queue" while a run is active — wait for
/// active_run to clear (the provider timeout gives a hard ceiling).
async function waitForRunIdle(sessionId, timeoutSeconds = 150) {
  for (let i = 0; i < timeoutSeconds; i++) {
    const runs = await (await api(`/api/v1/sessions/${sessionId}/oxloop`)).json().catch(() => null);
    if (!runs?.active_run) return;
    await sleep(1000);
  }
  throw new Error(`run still active after ${timeoutSeconds}s — composer would stay Queue-locked`);
}

async function openCheckpointsModal(page) {
  // Checkpoints lives in the thread menu's "More tools…" drill-down — open
  // the thread card's kebab (the thread menu lives on the sidebar row), enter
  // More tools, then the drill-down's button (its handler replaces the modal
  // with the checkpoints surface). The sidebar may sit in explorer mode at
  // this point in the drill (the restore legs walk the project tree), where
  // no thread card exists — the footer/rail mode control is a pure toggle
  // (actions/project.js), so one click lands on threads.
  await page.evaluate(() => {
    if (!document.querySelector('.thread-card-kebab [data-action="open-thread-menu"]')) {
      document.querySelector('[data-action="toggle-sidebar-mode"]')?.click();
    }
  });
  await page.waitForSelector('.thread-card-kebab [data-action="open-thread-menu"]', { timeout: 10000 });
  await page.evaluate(() => document.querySelector('.thread-card-kebab [data-action="open-thread-menu"]')?.click());
  // The thread menu folds its leaves into <details> disclosures that start
  // closed, and More tools… sits inside the Conversation group — expand it, or
  // the next wait resolves to a hidden button (the leg used to time out, then
  // click it through evaluate(), which is the forced-hidden-click the contract
  // forbids).
  await page.evaluate(() => {
    document.querySelector('#threadContextMenu details:has([data-action="open-more-tools"]) > summary')?.click();
  });
  await page.waitForSelector('#threadContextMenu [data-action="open-more-tools"]', { timeout: 10000 });
  await page.evaluate(() => document.querySelector('#threadContextMenu [data-action="open-more-tools"]')?.click());
  await page.waitForSelector('#modal[open] [data-action="checkpoints"]', { timeout: 10000 });
  await page.evaluate(() => document.querySelector('#modal [data-action="checkpoints"]')?.click());
  await page.waitForSelector("#modal[open]", { timeout: 10000 });
  await page.waitForTimeout(1200);
}

/// The checkpoint rows render newest-first, so the root baseline (the oldest
/// commit, subject "oxagent checkpoint root") is always the LAST row. Clicks
/// the row's action button and returns whether it was found.
const rootRowAction = (action) => `
  (() => {
    const rows = [...document.querySelectorAll(".checkpoint-row")];
    const root = rows.find((r) => /checkpoint root/i.test(r.innerText)) || rows[rows.length - 1];
    const button = root?.querySelector('[data-action="${action}"]');
    if (!button) return false;
    button.click();
    return true;
  })()`;

async function sendSlash(page, command) {
  await page.locator('textarea[data-input="draft"]').fill(command);
  await waitForComposer(page);
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  await sleep(4000);
}

const main = async () => {
  await probeGateway();

  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript((token) => {
    localStorage.setItem("oxagent.gatewayToken", token);
    localStorage.removeItem("oxagent.selectedSession");
  }, TOKEN);
  await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
  await page.waitForTimeout(1800);

  const sid = await (await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "checkpoints-drill" }) })).json();
  try {
    await page.reload();
    await page.waitForSelector("[data-action='select-session']", { timeout: 10000 });
    await page.evaluate(() => document.querySelectorAll("[data-action='select-session']")[0]?.click());
    await page.waitForTimeout(1500);

    // ── 1. Mutate: the approved write creates approval-drill.txt.
    await approvalRun(page, sid.session_id, sid.project_root);
    check("approval run wrote the file (workspace truth)", fileExists(sid.project_root, "approval-drill.txt"));
    const cps = await (await api(`/api/v1/sessions/${sid.session_id}/checkpoints`)).json();
    const subjects = (cps.checkpoints || []).map((c) => c.subject);
    check("checkpoint baseline persisted", subjects.includes("oxagent checkpoint root"), JSON.stringify(subjects));

    // ── 2. The modal lists the snapshots (the root baseline at minimum).
    await openCheckpointsModal(page);
    const listState = await page.evaluate(() => ({
      title: document.querySelector("#modalTitle")?.innerText || "",
      rows: [...document.querySelectorAll('[data-action="restore-checkpoint"]')].length,
      rootListed: /checkpoint root/i.test(document.querySelector("#modalContent")?.innerText || ""),
    }));
    check("Checkpoints… modal lists the snapshots", /checkpoint/i.test(listState.title) && listState.rows >= 1 && listState.rootListed,
      `title=${listState.title} rows=${listState.rows}`);

    // ── 3. The root baseline's diff shows the file (tracked +diff or the
    //      untracked list — both prove the snapshot sees the workspace).
    await page.evaluate(rootRowAction("view-checkpoint-diff"));
    await sleep(1200);
    const diffState = await page.evaluate(() => document.querySelector("#modalContent")?.innerText?.slice(0, 500) || "");
    check("root snapshot's View diff shows the file", /approval-drill\.txt/i.test(diffState), diffState.slice(0, 120).replace(/\n/g, " | "));

    // ── 4. Restore the root baseline: explicit confirm, the workspace really
    //      rewinds, and the project tree refreshes to match. Open the Explorer
    //      FIRST so the refresh is observable.
    await page.locator("#modal [data-action='close-modal'], #modal [data-action='back-to-lab']").first().click().catch(() => {});
    await sleep(600);
    // The sidebar's explorer mode was retired when Explorer became a dock tab
    // (the sidebar is threads-only), so the old `toggle-sidebar-mode` click was
    // a silent no-op and `.explorer-tree` was never on screen — the check read
    // an empty string for years. Open the real tab, then WAIT for the file: a
    // positive wait, because "absent after restore" alone passes over a tree
    // that never loaded.
    await openSidePanelTab(page, "explorer");
    await page.waitForFunction(
      () => /approval-drill\.txt/.test(document.querySelector(".explorer-tree")?.innerText || ""),
      { timeout: 15000 },
    ).catch(() => {});
    const treeBefore = await page.evaluate(() => document.querySelector(".explorer-tree")?.innerText || "");
    check("explorer tree lists the file before restore", /approval-drill\.txt/.test(treeBefore), treeBefore.slice(0, 100).replace(/\n/g, " | "));

    await openCheckpointsModal(page);
    await page.evaluate(rootRowAction("restore-checkpoint"));
    await sleep(800);
    // The confirm DIALOG must replace the list — the list's own explainer
    // prose mentions "removed", so match the dialog's title/warning instead.
    const confirmText = await page.evaluate(() => document.querySelector("#modalContent")?.innerText?.slice(0, 400) || "");
    check("restore asks for explicit confirmation (destructive warning)", /restore this checkpoint\?|cannot be undone/i.test(confirmText), confirmText.slice(0, 80).replace(/\n/g, " | "));
    await page.locator("#modal button").filter({ hasText: /^Restore$/ }).first().click();
    await sleep(2500);
    check("restore rewound the workspace (file gone, workspace truth)", fileExists(sid.project_root, "approval-drill.txt") === false);
    // The tree re-reads after a restore; wait for it to settle into the
    // post-restore listing instead of sampling once, then require BOTH that the
    // file is gone and that the listing is not empty — absence alone would pass
    // over a tree that never loaded.
    await page.waitForFunction(() => {
      const text = document.querySelector(".explorer-tree")?.innerText || "";
      return text.trim().length > 0 && !/approval-drill\.txt/.test(text);
    }, { timeout: 15000 }).catch(() => {});
    const treeAfter = await page.evaluate(() => document.querySelector(".explorer-tree")?.innerText || "");
    const afterDiag = await page.evaluate(() => {
      const pane = document.querySelector(".explorer-panel-tree");
      return {
        treeLen: (document.querySelector(".explorer-tree")?.innerText || "").trim().length,
        empty: (pane?.querySelector(".explorer-empty")?.innerText || "").trim(),
        loading: /Loading project tree/i.test(pane?.innerText || ""),
        error: Boolean(pane?.querySelector(".explorer-error")),
        entries: (document.querySelector(".explorer-tree")?.querySelectorAll(".explorer-row")?.length) || 0,
      };
    });
    // The fixture workspace holds only the run-written file, so the correct
    // post-restore state is the panel's own empty listing — not a stale row and
    // not a stuck spinner. Absence alone would pass over a tree that never
    // loaded, which is exactly how this check went wrong before.
    check("project tree refreshed after restore",
      !/approval-drill\.txt/.test(treeAfter) && !afterDiag.loading && !afterDiag.error,
      `${JSON.stringify(afterDiag)}`);
    // The restore flow keeps the (refreshed) list open — close it so the
    // composer is usable for the next mutation.
    await page.locator("#modal [data-action='close-modal']").first().click().catch(() => {});
    await sleep(600);

    // ── 5. Second mutation re-creates the file.
    await approvalRun(page, sid.session_id, sid.project_root);
    check("second mutation re-created the file", fileExists(sid.project_root, "approval-drill.txt"));

    // ── 6. /undo reverts it, walking back one edit at a time. Raced
    //      follow-up snapshots sit between the edit and the root baseline
    //      (their trees contain the file), so the walk can take several
    //      presses — each must answer, and the file MUST be gone at the end.
    let undoReplied = true;
    for (let press = 0; press < 5 && fileExists(sid.project_root, "approval-drill.txt"); press++) {
      await sendSlash(page, "/undo");
      undoReplied = undoReplied && await page.evaluate(() =>
        /undid the last edit|nothing to undo/i.test(document.querySelector("#transcript")?.textContent?.slice(-600) || ""));
    }
    check("/undo answered in the transcript", undoReplied);
    check("/undo reverted the mutation (workspace truth)", fileExists(sid.project_root, "approval-drill.txt") === false);

    // ── 7. /diff answers truthfully for a fresh edit. The raced follow-up
    //      snapshot may or may not absorb the file before the cancel: when it
    //      does, HEAD's tree contains the file and the correct answer is "No
    //      un-checkpointed changes"; when it doesn't, the file is untracked
    //      vs HEAD and the answer lists it. Both are truthful — the drill
    //      asserts the reply matches the workspace state either way.
    await approvalRun(page, sid.session_id, sid.project_root);
    check("third mutation re-created the file", fileExists(sid.project_root, "approval-drill.txt"));
    await sendSlash(page, "/diff");
    // Search the WHOLE transcript, not a tail window: a cancelled run's final
    // rows can persist after the slash exchange (idle-race between run
    // finalization and the next send), so on reload the reply may sit several
    // rows above the transcript's end.
    const diffReply = await page.evaluate(() => document.querySelector("#transcript")?.textContent || "");
    check(
      "/diff answers truthfully for the fresh edit",
      /untracked files?:[\s\S]{0,80}approval-drill\.txt|approval-drill\.txt[\s\S]{0,200}untracked files?:/i.test(diffReply) ||
        /no un-checkpointed changes/i.test(diffReply),
      diffReply.slice(-200).replace(/\n/g, " | "),
    );
  } finally {
    await api(`/api/v1/sessions/${sid.session_id}`, { method: "DELETE" }).catch(() => {});
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "checkpoints-journey", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("checkpoints-journey drill failed:", err.message);
  process.exit(1);
});
