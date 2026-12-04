#!/usr/bin/env node
// Drill: the Explorer tab's browse-and-open journey — the right dock's core
// reading surface, driven end to end against a real gateway and a real
// workspace. Nothing mocked at the browser level; the workspace is seeded on
// disk before the app boots.
//
// Walked:
//   1. the chat header's panel toggle opens the dock on the launcher grid and
//      the grid lists every registered SIDE_PANEL_TYPES entry;
//   2. the Explorer tab renders the workspace tree;
//   3. expanding a directory lazy-loads its children, indented, aria-expanded;
//   4. a nested directory expands recursively (two levels);
//   5. clicking a file loads it into the viewer beneath the tree: meta path,
//      seeded content, selected row;
//   6. switching to another dock tab and back keeps the open file, the
//      selection, and the expansion (in-memory fidelity across re-renders);
//   7. Refresh re-reads the tree AND re-fetches the expanded dirs' children —
//      an already-expanded dir must not strand on its "Loading…" placeholder
//      (the children cache was cleared; only the toggle handler ever fetched);
//   8. the expansion persists across a full page reload (localStorage
//      oxagent.explorerExpanded) and the restored dirs load their children;
//   9. collapsing a directory removes its children and persists the collapse;
//  10. a binary file renders the honest "Binary file" fallback (no crash,
//      no <img>/<audio>);
//  11. a file past the gateway's 512 KB cap renders with the truncation
//      notice and its head content;
//  12. a file deleted on disk disappears from the tree after Refresh;
//  13. a file written on disk after boot appears after Refresh and opens
//      with its content (the agent-write discovery loop);
//  14. a pending tree fetch paints the loading skeleton (bounded paint);
//  15. a failed tree fetch surfaces the error card with the failure's
//      message and a Retry — no spinner, no stale tree;
//  16. Retry recovers once the gateway does (route interception makes the
//      gateway's timing deterministic — the syntax-census dist-lane timeout
//      this pins against was two lanes on one gateway, not an app blocker);
//  17. a transcript chip to a file that is GONE opens the viewer on the
//      missing-path copy — the recovery note, and NO Retry for a path that
//      cannot come back (U-12; fake-provider run, the files-image pattern);
//  18. expanding a genuinely empty directory renders the disabled "Empty"
//      row (a real mkdir in the seed) and collapsing drops it;
//  19. switching to a session whose workspace root has no files closes the
//      dock (thread switches close the panel by design); reopening the
//      Explorer loads the new session's tree — "No files in this project.";
//  20. archiving the VIEWED thread falls back to the next remaining thread
//      (applySessionsList) and the open explorer follows with its tree;
//      archiving the LAST one drops to "Select a session to browse its
//      project." with the stored key cleared (U-16; the no-selection state,
//      live).
//
// Usage:
//   npm run drill:explorer-journey
//   npm run drill:explorer-journey -- --engine=webkit
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXMARK_DRILL_EVIDENCE_DIR (default /tmp/oxagent-explorer-journey).

import { execFileSync } from "node:child_process";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  GATEWAY,
  TOKEN,
  createSession,
  deleteSession,
  launchApp,
  gateway,
  probeGateway,
  openSidePanelTab,
} from "./lib.mjs";

const EVIDENCE_DIR = process.env.OXMARK_DRILL_EVIDENCE_DIR || "/tmp/oxagent-explorer-journey";

/// A plain (non-git) workspace: the gateway's filesystem walk lists it, and
/// the tree carries no status badges. Nested two deep so the drill exercises
/// recursive expansion; markers in file bodies are what the viewer asserts on.
function seedWorkspace(root) {
  mkdirSync(join(root, "src", "deep"), { recursive: true });
  // A genuinely empty directory — the expanded+fetched+empty render path.
  mkdirSync(join(root, "empty-dir"), { recursive: true });
  writeFileSync(join(root, "README.md"), "# drill workspace\n\nroot readme marker XQ9\n");
  writeFileSync(join(root, "notes.md"), "- journey note N4\n");
  writeFileSync(join(root, "src", "main.rs"), "// explorer-journey marker MAIN7\nfn main() {}\n");
  writeFileSync(join(root, "src", "lib.rs"), "pub fn drill() {}\n");
  writeFileSync(join(root, "src", "deep", "util.rs"), "// DEEP9 marker\n");
  // Edge-case fixtures: a real binary (null bytes → the text route reports
  // binary:true) and a text file well past the gateway's 512 KB cap.
  writeFileSync(join(root, "archive.bin"), Buffer.from([0x00, 0x01, 0x00, 0x02, 0x00]));
  writeFileSync(join(root, "big.txt"), "lorem ipsum drill line\n".repeat(40000));
}

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[explorer-journey]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/// Wait until the session has no active run (the run registers
/// asynchronously after the send returns — poll for idle).
async function waitForRunIdle(sessionId, timeoutSeconds = 120) {
  for (let i = 0; i < 30; i++) {
    const runs = await (await gateway(`/api/v1/sessions/${sessionId}/oxloop`))
      .json().catch(() => null);
    if (runs?.active_run) break;
    await sleep(500);
  }
  for (let i = 0; i < timeoutSeconds; i++) {
    const runs = await (await gateway(`/api/v1/sessions/${sessionId}/oxloop`))
      .json().catch(() => null);
    if (!runs?.active_run) return;
    await sleep(1000);
  }
  throw new Error(`run still active after ${timeoutSeconds}s`);
}

const treeRows = (page) => page.evaluate(() =>
  [...document.querySelectorAll("#inspectorPane .explorer-entry")].map((row) => ({
    path: row.dataset.path || "",
    expanded: row.getAttribute("aria-expanded"),
    level: row.getAttribute("aria-level") || "",
    selected: row.classList.contains("explorer-entry--selected"),
    name: row.querySelector(".explorer-entry-name")?.textContent?.trim() || "",
  })));

async function selectSession(page, sid) {
  await page.evaluate((id) => {
    const rows = [...document.querySelectorAll('[data-action="select-session"]')];
    (rows.find((b) => b.dataset.session === id) || rows[0])?.click();
  }, sid);
  await page.waitForSelector('[data-action="toggle-side-panel"]', { timeout: 15000 });
}

async function main() {
  await probeGateway();
  const sid = await createSession("explorer-journey drill");
  log("session", sid);
  // The empty-root session exists BEFORE boot so its sidebar card is
  // rendered from the first list fetch (no live-refresh dependency).
  const sidEmpty = await createSession("explorer-journey empty root");
  log("empty-root session", sidEmpty);
  const session = await (await gateway(`/api/v1/sessions/${sid}`)).json();
  seedWorkspace(session.project_root);
  log("seeded", session.project_root);
  const { browser, page } = await launchApp(sid);
  try {
    // ── 1. The launcher grid lists every registered panel type.
    await page.evaluate(() => document.querySelector('[data-action="toggle-side-panel"]')?.click());
    await page.waitForSelector(".panel-launcher", { timeout: 10000 });
    const launched = await page.evaluate(() =>
      [...document.querySelectorAll('[data-action="open-panel-tab"]')].map((b) => b.dataset.panelType));
    for (const type of ["canvas", "review", "activity", "explorer"]) {
      check(`the launcher grid lists the registered "${type}" tab`, launched.includes(type), JSON.stringify(launched));
    }

    // ── 2. The Explorer tab renders the workspace tree.
    await page.evaluate(() => {
      [...document.querySelectorAll('[data-action="open-panel-tab"]')]
        .find((b) => b.dataset.panelType === "explorer")?.click();
    });
    await page.waitForSelector("#inspectorPane .explorer-tree", { timeout: 15000 });
    await page.waitForFunction(() =>
      [...document.querySelectorAll("#inspectorPane .explorer-entry-name")]
        .some((n) => n.textContent === "README.md"), { timeout: 15000 });
    let rows = await treeRows(page);
    for (const path of ["README.md", "notes.md", "src"]) {
      check(`the tree lists root entry "${path}"`, rows.some((r) => r.path === path), JSON.stringify(rows.map((r) => r.path)));
    }
    check("the root src entry is a collapsed directory", rows.find((r) => r.path === "src")?.expanded === "false",
      JSON.stringify(rows.find((r) => r.path === "src")));

    // ── 3. Expanding src lazy-loads its children, indented, aria-expanded.
    await page.evaluate(() => {
      document.querySelector('[data-action="toggle-explorer-dir"][data-path="src"]')?.click();
    });
    await page.waitForSelector('#inspectorPane [data-action="select-explorer-file"][data-path="src/lib.rs"]', { timeout: 15000 });
    rows = await treeRows(page);
    const srcRow = rows.find((r) => r.path === "src");
    check("the expanded src row carries aria-expanded=true", srcRow?.expanded === "true", JSON.stringify(srcRow));
    check("src children lazy-loaded", rows.some((r) => r.path === "src/main.rs") && rows.some((r) => r.path === "src/lib.rs"),
      JSON.stringify(rows.map((r) => r.path)));
    check("src children render one level deeper", rows.filter((r) => r.path.startsWith("src/")).every((r) => r.level === "2"),
      JSON.stringify(rows.filter((r) => r.path.startsWith("src/"))));

    // ── 4. A nested directory expands recursively.
    await page.evaluate(() => {
      document.querySelector('[data-action="toggle-explorer-dir"][data-path="src/deep"]')?.click();
    });
    await page.waitForSelector('#inspectorPane [data-action="select-explorer-file"][data-path="src/deep/util.rs"]', { timeout: 15000 });
    rows = await treeRows(page);
    check("the nested src/deep expands to util.rs", rows.some((r) => r.path === "src/deep/util.rs"),
      JSON.stringify(rows.map((r) => r.path)));
    check("the deep child renders two levels down", rows.find((r) => r.path === "src/deep/util.rs")?.level === "3",
      JSON.stringify(rows.find((r) => r.path === "src/deep/util.rs")));

    // ── 5. Clicking a file loads it into the viewer beneath the tree.
    await page.evaluate(() => {
      document.querySelector('[data-action="select-explorer-file"][data-path="src/main.rs"]')?.click();
    });
    await page.waitForFunction(() => /MAIN7/.test(document.querySelector("#inspectorPane")?.innerText || ""), { timeout: 15000 });
    const viewer = await page.evaluate(() => ({
      text: document.querySelector("#inspectorPane")?.innerText || "",
      meta: [...document.querySelectorAll("#inspectorPane .inspector-file-meta .inspector-meta-item")]
        .map((n) => n.textContent.trim()),
      selectedRow: document.querySelector("#inspectorPane .explorer-entry--selected")?.dataset.path || "",
    }));
    check("the viewer shows the file's path in its meta row", viewer.meta.some((m) => m.includes("src/main.rs")),
      JSON.stringify(viewer.meta));
    check("the viewer renders the file's seeded content", viewer.text.includes("MAIN7"), viewer.text.slice(0, 200));
    check("the opened file's row is the selected one", viewer.selectedRow === "src/main.rs", viewer.selectedRow);
    mkdirSync(EVIDENCE_DIR, { recursive: true });
    await page.screenshot({ path: join(EVIDENCE_DIR, "explorer-open-file.png") });

    // ── 6. Tab switch away and back keeps file, selection, and expansion.
    // Review opens through the panel's Open-tab menu (the tab strip only
    // lists open tabs); the Explorer tab stays open behind it.
    await page.evaluate(() => document.querySelector('[data-action="toggle-panel-launcher"]')?.click());
    await page.waitForSelector('[data-action="open-panel-tab"][data-panel-type="review"]', { timeout: 10000 });
    await page.evaluate(() => {
      [...document.querySelectorAll('[data-action="open-panel-tab"]')]
        .find((b) => b.dataset.panelType === "review")?.click();
    });
    await page.waitForFunction(() => !document.querySelector("#inspectorPane .explorer-tree"), { timeout: 10000 });
    await page.evaluate(() => {
      [...document.querySelectorAll('[data-action="activate-panel-tab"]')]
        .find((b) => b.dataset.tabId === "explorer")?.click();
    });
    await page.waitForSelector("#inspectorPane .explorer-tree", { timeout: 10000 });
    const back = await page.evaluate(() => ({
      text: document.querySelector("#inspectorPane")?.innerText || "",
      selectedRow: document.querySelector("#inspectorPane .explorer-entry--selected")?.dataset.path || "",
      expanded: [...document.querySelectorAll("#inspectorPane .explorer-entry[aria-expanded='true']")]
        .map((r) => r.dataset.path),
    }));
    check("the open file survives the tab round-trip", back.text.includes("MAIN7"), back.text.slice(0, 160));
    check("the selection survives the tab round-trip", back.selectedRow === "src/main.rs", back.selectedRow);
    check("both expansions survive the tab round-trip",
      back.expanded.includes("src") && back.expanded.includes("src/deep"), JSON.stringify(back.expanded));

    // ── 7. Refresh re-reads the tree AND the expanded dirs' children.
    // refresh-project-tree clears the children cache; before the fix only the
    // toggle handler ever fetched, so an already-expanded dir sat on its
    // "Loading…" placeholder with nothing pending.
    await page.evaluate(() => document.querySelector('[data-action="refresh-project-tree"]')?.click());
    let refreshed = null;
    for (let i = 0; i < 24; i++) {
      await sleep(500);
      refreshed = await treeRows(page);
      if (refreshed.some((r) => r.path === "src/deep/util.rs")) break;
    }
    check("refresh keeps the tree listing", refreshed.some((r) => r.path === "README.md"), JSON.stringify(refreshed?.map((r) => r.path)));
    check("refresh re-fetches the expanded dirs' children (no stranded Loading…)",
      refreshed.some((r) => r.path === "src/deep/util.rs"),
      JSON.stringify(refreshed.filter((r) => r.name === "Loading…" || r.name === "Error loading")));

    // ── 8. The expansion persists across a full page reload.
    const persisted = await page.evaluate(() => {
      try { return JSON.parse(localStorage.getItem("oxagent.explorerExpanded")) || []; } catch { return []; }
    });
    check("the expansion is persisted to localStorage",
      persisted.includes("src") && persisted.includes("src/deep"), JSON.stringify(persisted));
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector('[data-action="select-session"]', { timeout: 15000 });
    await selectSession(page, sid);
    await openSidePanelTab(page, "explorer");
    let restored = null;
    for (let i = 0; i < 24; i++) {
      await sleep(500);
      restored = await treeRows(page);
      if (restored.some((r) => r.path === "src/deep/util.rs")) break;
    }
    check("the reload restores the expansion from localStorage",
      restored.some((r) => r.path === "src" && r.expanded === "true")
        && restored.some((r) => r.path === "src/deep" && r.expanded === "true"),
      JSON.stringify(restored.filter((r) => r.path.startsWith("src"))));
    check("the restored expanded dirs load their children",
      restored.some((r) => r.path === "src/deep/util.rs"),
      JSON.stringify(restored.filter((r) => r.name === "Loading…" || r.name === "Error loading")));
    await page.screenshot({ path: join(EVIDENCE_DIR, "explorer-restored-after-reload.png") });

    // ── 9. Collapsing removes the children and persists the collapse.
    await page.evaluate(() => {
      document.querySelector('[data-action="toggle-explorer-dir"][data-path="src"]')?.click();
    });
    await sleep(600);
    const collapsed = await treeRows(page);
    check("collapse removes the subtree from the tree",
      !collapsed.some((r) => r.path === "src/main.rs") && !collapsed.some((r) => r.path === "src/deep/util.rs"),
      JSON.stringify(collapsed.map((r) => r.path)));
    check("the collapsed row reads aria-expanded=false", collapsed.find((r) => r.path === "src")?.expanded === "false",
      JSON.stringify(collapsed.find((r) => r.path === "src")));
    const afterCollapse = await page.evaluate(() => {
      try { return JSON.parse(localStorage.getItem("oxagent.explorerExpanded")) || []; } catch { return []; }
    });
    check("the collapse is persisted too", !afterCollapse.includes("src"), JSON.stringify(afterCollapse));

    // ── 10. A binary file renders the honest fallback.
    await page.evaluate(() => {
      document.querySelector('[data-action="select-explorer-file"][data-path="archive.bin"]')?.click();
    });
    await page.waitForFunction(() =>
      /Binary file/.test(document.querySelector("#inspectorPane")?.innerText || ""), { timeout: 15000 });
    const binary = await page.evaluate(() => ({
      text: document.querySelector("#inspectorPane")?.innerText || "",
      hasMedia: Boolean(document.querySelector("#inspectorPane img.inspector-image, #inspectorPane audio.inspector-audio")),
    }));
    check("a binary file renders the honest fallback, not a broken frame",
      binary.text.includes("Binary file — preview not available.") && !binary.hasMedia,
      binary.text.slice(0, 160));

    // ── 11. A file past the 512 KB cap renders truncated, with content.
    await page.evaluate(() => {
      document.querySelector('[data-action="select-explorer-file"][data-path="big.txt"]')?.click();
    });
    await page.waitForFunction(() =>
      /big\.txt/.test(document.querySelector("#inspectorPane .inspector-file-meta")?.innerText || ""),
      { timeout: 15000 });
    const truncated = await page.evaluate(() => ({
      notice: document.querySelector("#inspectorPane .inspector-truncation")?.innerText?.trim() || "",
      text: document.querySelector("#inspectorPane")?.innerText || "",
    }));
    check("a file past the cap carries the truncation notice",
      /512 KB/.test(truncated.notice), truncated.notice || "(no notice)");
    check("the truncated file still renders its head content",
      truncated.text.includes("lorem ipsum drill line"), truncated.text.slice(0, 120));
    await page.screenshot({ path: join(EVIDENCE_DIR, "explorer-truncation.png") });

    // ── 12. A file deleted on disk leaves the tree after Refresh.
    rmSync(join(session.project_root, "notes.md"));
    await page.evaluate(() => document.querySelector('[data-action="refresh-project-tree"]')?.click());
    let afterDelete = null;
    for (let i = 0; i < 24; i++) {
      await sleep(500);
      afterDelete = await treeRows(page);
      if (afterDelete.length && !afterDelete.some((r) => r.path === "notes.md")) break;
    }
    check("a deleted file disappears from the tree after Refresh",
      !afterDelete.some((r) => r.path === "notes.md"),
      JSON.stringify(afterDelete.map((r) => r.path)));

    // ── 13. A file written after boot appears after Refresh and opens.
    writeFileSync(join(session.project_root, "fresh.md"), "# fresh agent write FQ3\n");
    await page.evaluate(() => document.querySelector('[data-action="refresh-project-tree"]')?.click());
    await page.waitForSelector('[data-action="select-explorer-file"][data-path="fresh.md"]', { timeout: 15000 });
    await page.evaluate(() => {
      document.querySelector('[data-action="select-explorer-file"][data-path="fresh.md"]')?.click();
    });
    await page.waitForFunction(() =>
      /FQ3/.test(document.querySelector("#inspectorPane")?.innerText || ""), { timeout: 15000 });
    check("a freshly written file appears after Refresh and opens with its content",
      (await page.evaluate(() =>
        document.querySelector("#inspectorPane .explorer-entry--selected")?.dataset.path)) === "fresh.md");

    // ── 14. A pending tree fetch paints the loading skeleton.
    // The syntax-census ledger's dist-lane timeout was two lanes driving one
    // gateway (their own note; it passed 85/85 alone), NOT an app-side
    // blocker — but the bounded-failure contract around the tree load is
    // worth pinning: pending → skeleton, failed → error + Retry, Retry →
    // recovery. Route interception makes the gateway's timing deterministic.
    const TREE_ROUTE = "**/project/tree*";
    await page.route(TREE_ROUTE, async (route) => {
      await new Promise((r) => setTimeout(r, 1500));
      // The delay can outlast page-level route retirement (a re-request
      // retires the first route); the skeleton contract is the waitForFunction
      // below, not the continue itself.
      await route.continue().catch(() => {});
    });
    await page.evaluate(() => document.querySelector('[data-action="refresh-project-tree"]')?.click());
    await page.waitForFunction(() =>
      /Loading project tree/.test(document.querySelector("#inspectorPane")?.innerText || ""),
      { timeout: 10000 });
    check("a pending tree fetch paints the loading skeleton, not a blank panel",
      await page.evaluate(() =>
        /Loading project tree/.test(
          document.querySelector("#inspectorPane .explorer-empty")?.innerText || "")));
    await page.unroute(TREE_ROUTE);
    await page.waitForSelector('[data-action="select-explorer-file"][data-path="fresh.md"]', { timeout: 15000 });

    // ── 15. A failed tree fetch surfaces the error card with its message.
    await page.route(TREE_ROUTE, (route) =>
      route.fulfill({
        status: 500,
        contentType: "application/json",
        body: JSON.stringify({ error: "tree exploded" }),
      }));
    await page.evaluate(() => document.querySelector('[data-action="refresh-project-tree"]')?.click());
    await page.waitForFunction(() =>
      document.querySelector("#inspectorPane .explorer-error") !== null, { timeout: 10000 });
    const errCard = await page.evaluate(() => ({
      text: document.querySelector("#inspectorPane")?.innerText || "",
      hasRetry: Boolean(document.querySelector('#inspectorPane [data-action="refresh-project-tree"]')),
      hasTree: Boolean(document.querySelector("#inspectorPane .explorer-tree")),
    }));
    check("a failed tree fetch surfaces the error card with the failure's message",
      errCard.text.includes("tree exploded"), errCard.text.slice(0, 160));
    check("the error card offers Retry — no spinner, no stale tree",
      errCard.hasRetry && !errCard.hasTree && !/Loading project tree/.test(errCard.text),
      JSON.stringify({ hasRetry: errCard.hasRetry, hasTree: errCard.hasTree }));
    mkdirSync(EVIDENCE_DIR, { recursive: true });
    await page.screenshot({ path: join(EVIDENCE_DIR, "explorer-tree-error.png") });

    // ── 16. Retry recovers once the gateway does.
    await page.unroute(TREE_ROUTE);
    await page.evaluate(() => document.querySelector('#inspectorPane [data-action="refresh-project-tree"]')?.click());
    await page.waitForSelector('[data-action="select-explorer-file"][data-path="fresh.md"]', { timeout: 15000 });
    check("Retry recovers: the tree renders again and the error card is gone",
      !(await page.evaluate(() =>
        Boolean(document.querySelector("#inspectorPane .explorer-error")))),
      "error card still present");

    // ── 17. A transcript chip to a file that is GONE recovers (U-12).
    // The fake provider's view_image run leaves a chip behind; delete the
    // target on disk, click the stale chip, and the viewer must show the
    // missing-path copy with the "Pick another file" note and NO Retry —
    // a Retry re-asks a question whose answer cannot change.
    await page.locator('textarea[data-input="draft"]').fill("view image please fresh.md");
    for (let i = 0; i < 80; i++) {
      const enabled = await page.evaluate(() => {
        const button = document.querySelector('form[data-form="send-message"] button[type="submit"]');
        return !!button && !button.disabled;
      });
      if (enabled) break;
      await sleep(250);
    }
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitForRunIdle(sid);
    // The transcript renderer lowercases path chips (probed live: a
    // README.md view lands as data-path="readme.md") — a lowercase target
    // keeps the selector honest. fresh.md was opened in leg 13, but the
    // page reload below clears projectFileCache, so the chip click still
    // drives a fresh fetch → the missing-path copy.
    rmSync(join(session.project_root, "fresh.md"));
    log("deleted fresh.md — its transcript chip is now stale");
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector('[data-action="select-session"]', { timeout: 15000 });
    await selectSession(page, sid);
    await page.waitForSelector(
      `[data-action="open-workspace-path"][data-path="fresh.md"]`, { timeout: 20000 });
    await page.evaluate(() => {
      [...document.querySelectorAll('[data-action="open-workspace-path"]')]
        .find((b) => b.dataset.path === "fresh.md")?.click();
    });
    await page.waitForFunction(() =>
      /Pick another file in the explorer/.test(
        document.querySelector("#inspectorPane")?.innerText || ""), { timeout: 15000 });
    const gone = await page.evaluate(() => ({
      text: document.querySelector("#inspectorPane")?.innerText || "",
      hasRetry: Boolean(document.querySelector('#inspectorPane [data-action="retry-load-file"]')),
    }));
    check("a chip to a gone file shows the missing-path copy",
      /not in the workspace|not found|no longer/i.test(gone.text), gone.text.slice(0, 160));
    check("the recovery note tells the operator to pick another file",
      gone.text.includes("Pick another file in the explorer"), gone.text.slice(0, 160));
    check("no Retry is offered for a path that cannot come back", !gone.hasRetry,
      JSON.stringify({ hasRetry: gone.hasRetry }));
    await page.screenshot({ path: join(EVIDENCE_DIR, "explorer-missing-path.png") });

    // ── 18. A genuinely empty directory renders the "Empty" row (U-16).
    // empty-dir is a real mkdir in the seed; expanded + fetched + empty is
    // its own render contract (project.test.js pins the string — this is
    // the live transition). Wait for the dir's row FIRST: leg 17 re-selected
    // the session after a reload and opened the panel through the chip path,
    // which pre-fix could land on a never-loaded tree ("No files in this
    // project." over seeded files — fixed in open-workspace-path), and a
    // silent ?.click() on a missing row would no-op forever.
    await page.waitForSelector(
      '#inspectorPane [data-action="toggle-explorer-dir"][data-path="empty-dir"]',
      { timeout: 20000 });
    rows = await treeRows(page);
    check("the tree lists the genuinely empty dir as a root entry",
      rows.some((r) => r.path === "empty-dir" && r.expanded === "false"),
      JSON.stringify(rows.map((r) => r.path)));
    await page.locator('[data-action="toggle-explorer-dir"][data-path="empty-dir"]').click();
    await page.waitForSelector("#inspectorPane .explorer-entry--empty", { timeout: 15000 });
    rows = await treeRows(page);
    check("expanding a genuinely empty directory renders the 'Empty' row",
      rows.some((r) => r.name === "Empty")
        && rows.find((r) => r.path === "empty-dir")?.expanded === "true",
      JSON.stringify(rows));
    check("the 'Empty' row is a disabled treeitem one level below the dir",
      await page.evaluate(() => {
        const row = document.querySelector("#inspectorPane .explorer-entry--empty");
        return row?.getAttribute("aria-level") === "2"
          && row.querySelector("button")?.disabled === true;
      }));
    await page.locator('[data-action="toggle-explorer-dir"][data-path="empty-dir"]').click();
    await page.waitForFunction(() =>
      !document.querySelector("#inspectorPane .explorer-entry--empty"), { timeout: 10000 });
    rows = await treeRows(page);
    check("collapsing the empty directory removes the 'Empty' row",
      rows.find((r) => r.path === "empty-dir")?.expanded === "false"
        && !rows.some((r) => r.name === "Empty"),
      JSON.stringify(rows));

    // ── 19. A session whose workspace root has no files (U-16).
    // Switching threads CLOSES the dock by design (resetExplorerState ends in
    // closeSidePanel — the panel's open-ness is session-scoped), so the
    // operator path is: select the empty-root session, reopen the Explorer,
    // and the tree loads for the new session's root — which is empty.
    await selectSession(page, sidEmpty);
    await page.waitForFunction(
      () => !document.querySelector('[data-action="close-side-panel"]'),
      undefined, { timeout: 10000 });
    await openSidePanelTab(page, "explorer");
    await page.waitForFunction(
      () => /No files in this project\./.test(
        document.querySelector("#inspectorPane")?.innerText || ""),
      undefined, { timeout: 20000 });
    check("an empty-root session renders 'No files in this project.' with no tree",
      await page.evaluate(() => {
        const pane = document.querySelector("#inspectorPane");
        return /No files in this project\./.test(pane?.innerText || "")
          && !pane.querySelector(".explorer-tree");
      }));
    // Guard against the vacuous pass: the no-files copy also renders for a
    // session whose tree merely never loaded (a stale-selection click), so
    // assert the empty-root session IS the one on screen.
    check("the empty-root session is the viewed thread",
      await page.evaluate((id) =>
        /active/.test(
          document.querySelector(`.thread-card[data-session="${id}"]`)?.className || "")
        && localStorage.getItem("oxagent.selectedSession") === id, sidEmpty));

    // ── 20. Archiving the VIEWED thread moves the selection (U-16).
    // applySessionsList is the fallback contract: a selection that left the
    // list falls back to the FIRST REMAINING thread, or null when the list is
    // empty. The open Explorer must follow — the fallback's tree loads (no
    // stale "No files" over files that exist) — and archiving the LAST viewed
    // thread leaves the true no-selection empty state.
    const archiveViaKebab = async (id) => {
      await page.evaluate((sid) => {
        document
          .querySelector(`.thread-card[data-session="${sid}"] .thread-card-kebab [data-action="open-thread-menu"]`)
          ?.click();
      }, id);
      await page.waitForSelector("#threadContextMenu", { timeout: 10000 });
      await page.evaluate(() =>
        document.querySelector('#threadContextMenu button[data-action="archive-session"]')?.click());
      await page.waitForSelector('form[data-form="confirm"]', { timeout: 10000 });
      await page.evaluate(() =>
        document.querySelector('form[data-form="confirm"] button[type="submit"]')?.click());
      await page.waitForFunction(() =>
        !document.querySelector('form[data-form="confirm"]'), undefined, { timeout: 10000 });
    };
    await archiveViaKebab(sidEmpty);
    await page.waitForFunction(
      (id) => localStorage.getItem("oxagent.selectedSession") === id,
      sid, { timeout: 15000 });
    check("archiving the viewed thread falls back to the first remaining one",
      await page.evaluate(([keep, gone]) =>
        localStorage.getItem("oxagent.selectedSession") === keep
        && !document.querySelector(`.thread-card[data-session="${gone}"]`)
        && Boolean(document.querySelector(`.thread-card[data-session="${keep}"]`)),
      [sid, sidEmpty]));
    await page.waitForSelector(
      '#inspectorPane [data-action="select-explorer-file"][data-path="README.md"]',
      { timeout: 20000 });
    check("the open explorer follows the fallback with the next thread's tree",
      await page.evaluate(() => {
        const pane = document.querySelector("#inspectorPane");
        return !pane.querySelector(".explorer-empty")
          && Boolean(pane.querySelector('.explorer-entry[data-path="README.md"]'));
      }));

    // The list is empty now — the fallback has nothing to fall back TO, and
    // the true no-selection empty state finally paints.
    await archiveViaKebab(sid);
    await page.waitForFunction(
      () => /Select a session to browse its project\./.test(
        document.querySelector("#inspectorPane")?.innerText || ""),
      undefined, { timeout: 20000 });
    check("archiving the LAST viewed thread drops the explorer to the select-a-session copy",
      await page.evaluate(() => {
        const pane = document.querySelector("#inspectorPane");
        return /Select a session to browse its project\./.test(pane?.innerText || "")
          && !pane.querySelector(".explorer-tree");
      }));
    check("the empty list leaves the stored selection key empty",
      await page.evaluate(() => localStorage.getItem("oxagent.selectedSession") === ""));
    await page.screenshot({ path: join(EVIDENCE_DIR, "explorer-empty-states.png") });
  } finally {
    await browser.close();
    await deleteSession(sidEmpty).catch(() => {});
    await deleteSession(sid).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  log(`${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) process.exit(1);
}

main().catch((error) => {
  console.error("[explorer-journey] FAILED:", error.message);
  process.exit(1);
});
