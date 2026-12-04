#!/usr/bin/env node
// Drill: the Review tab's diff, and the file chips a transcript's tool cells
// carry. The panel rendered "No diff loaded." with no fetch behind it, so the
// tab looked broken to anyone who opened it outside the explorer's click path;
// and a patch call's file was plain text, so the change it made was only
// readable as escaped JSON in the expanded cell.
//
// Walked against a real gateway and a real workspace (a modified file is
// seeded in the isolated workspace before the run):
//   1. the Review tab opened from the panel launcher fetches the working-tree
//      diff on its own and lists the modified file;
//   2. its gutters match the file (the parser numbered every line a line late);
//   3. a `write` tool call's cell carries the call's own unified diff, in the
//      same renderer the panel uses;
//   4. the file chip in that cell opens the Review tab scoped to the path;
//   5. "All changes" returns the panel to the whole working tree.
//
// Usage:
//   npm run drill:review-diff
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { chromium } from "playwright-core";
import { execFileSync } from "node:child_process";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { GATEWAY, TOKEN, HARNESS, createSession, deleteSession, launchApp, gateway, probeGateway } from "./lib.mjs";

/// Seed the session's own workspace with a committed baseline plus one
/// uncommitted modification, so the working-tree diff has something to show
/// before any run happens. Each session gets its own subdirectory of the
/// gateway's workspace, and it starts empty — a diff endpoint over a
/// non-repository answers "Workspace is not a git repository".
///
/// `approval-drill.txt` is committed EMPTY on purpose: the agent's write then
/// lands as a tracked modification, which is what `git diff` reports. A brand
/// new untracked file has no diff at all, and this drill's "the file's own diff
/// is on screen" checks silently matched the scope label instead of content
/// until they were scoped to the panel.
const BASELINE = "alpha\nbeta\ngamma\n";
const MODIFIED = "alpha\nBETA\ngamma\ndelta\n";
function seedWorkspace(root) {
  mkdirSync(root, { recursive: true });
  const git = (...args) => execFileSync("git", args, { cwd: root, stdio: "pipe" });
  git("init", "-q");
  writeFileSync(join(root, "baseline.txt"), BASELINE);
  writeFileSync(join(root, "approval-drill.txt"), "");
  git("add", "-A");
  git("-c", "user.email=drill@example.com", "-c", "user.name=drill", "commit", "-qm", "baseline");
  writeFileSync(join(root, "baseline.txt"), MODIFIED);
}

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[review-diff]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitForComposer(page, timeoutMs = 20000) {
  for (let i = 0; i < timeoutMs / 250; i++) {
    const enabled = await page.evaluate(() => {
      const button = document.querySelector('form[data-form="send-message"] button[type="submit"]');
      return !!button && !button.disabled;
    });
    if (enabled) return;
    await sleep(250);
  }
  throw new Error("composer Send never became enabled");
}

async function waitForRunIdle(sessionId, timeoutSeconds = 150) {
  for (let i = 0; i < timeoutSeconds; i++) {
    const runs = await (await gateway(`/api/v1/sessions/${sessionId}/oxloop`)).json().catch(() => null);
    if (!runs?.active_run) return;
    await sleep(1000);
  }
  throw new Error(`run still active after ${timeoutSeconds}s`);
}

/// Open (or focus) the Review tab from the panel's launcher grid.
async function openReviewTab(page) {
  const open = await page.evaluate(() => {
    const toggle = document.querySelector('[data-action="toggle-side-panel"]');
    if (!toggle) return false;
    toggle.click();
    return true;
  });
  if (!open) throw new Error("no side-panel toggle in the chat header");
  await page.waitForTimeout(400);
  await page.evaluate(() => {
    [...document.querySelectorAll('[data-action="open-panel-tab"]')]
      .find((b) => b.dataset.panelType === "review")?.click();
  });
  await page.waitForTimeout(1200);
}

const panelText = (page) => page.evaluate(() =>
  document.querySelector("#inspectorPane")?.innerText || "");

async function main() {
  await probeGateway();
  const sid = await createSession("review-diff drill");
  log("session", sid);
  const session = await (await gateway(`/api/v1/sessions/${sid}`)).json();
  seedWorkspace(session.project_root);
  log("seeded", session.project_root);
  const { browser, page } = await launchApp(sid);
  try {
    // ── 1. The Review tab loads its own diff.
    await openReviewTab(page);
    await page.waitForSelector(".diff-toolbar", { timeout: 15000 });
    const scope = await page.evaluate(() => document.querySelector(".diff-scope-path")?.textContent?.trim());
    check("the panel opens onto the whole working tree", scope === "Working tree", scope);
    await page.waitForSelector(".diff-file-path", { timeout: 15000 });
    const files = await page.evaluate(() =>
      [...document.querySelectorAll(".diff-file-path")].map((n) => n.textContent.trim()));
    check("the seeded working-tree change is listed", files.includes("baseline.txt"), JSON.stringify(files));
    check("the empty-state dead end is gone", !(await panelText(page)).includes("No diff loaded"));

    // ── 2. Gutters are the file's own line numbers.
    // baseline.txt: `alpha\nBETA\ngamma\ndelta\n` against `alpha\nbeta\ngamma\n`
    // — so BETA is line 2 on the new side, not 3.
    const gutters = await page.evaluate(() => {
      const row = [...document.querySelectorAll(".diff-line")].find((r) =>
        /BETA/.test(r.querySelector(".diff-line-content")?.innerText || ""));
      if (!row) return null;
      return {
        old: row.querySelector(".diff-line-old")?.textContent?.trim(),
        new: row.querySelector(".diff-line-new")?.textContent?.trim(),
      };
    });
    check("the diff gutter numbers the changed line correctly", gutters?.new === "2", JSON.stringify(gutters));

    // ── 3. A write's tool cell carries the call's own diff.
    await page.locator('textarea[data-input="draft"]').fill("approval run");
    await waitForComposer(page);
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await page.waitForSelector(".approval-floater", { timeout: 30000 });
    await page.evaluate(() => {
      [...document.querySelectorAll('[data-action="resolve-oxloop"]')]
        .find((b) => /approve/i.test(b.innerText))?.click();
    });
    await waitForRunIdle(sid);
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector("[data-action='select-session']", { timeout: 15000 });
    await page.evaluate((id) => {
      const rows = [...document.querySelectorAll("[data-action='select-session']")];
      (rows.find((b) => b.dataset.session === id) || rows[0])?.click();
    }, sid);
    await page.waitForTimeout(2000);

    const cell = await page.evaluate(() => {
      const call = [...document.querySelectorAll(".tool-call")].find((c) =>
        /approval-drill\.txt/.test(c.innerText));
      if (!call) return null;
      call.querySelector("summary")?.click();
      return {
        html: call.innerHTML,
        // The renderer carries add/delete as row classes, not `+`/`-` text
        // (the tint is the marker), so the content is what to assert on.
        added: [...call.querySelectorAll(".diff-line--add .diff-line-content")].map((n) => n.innerText.trim()),
        chips: [...call.querySelectorAll('[data-action="open-workspace-path"]')].map((b) => ({
          path: b.dataset.path,
          mode: b.dataset.mode,
        })),
      };
    });
    check("the write's cell is in the transcript", cell !== null);
    check("the cell renders the call's own diff", Boolean(cell?.html?.includes("tc-diff")), cell?.html?.slice(0, 120));
    check("the diff body shows the written content", cell?.added?.includes("drill"), JSON.stringify(cell?.added));
    check(
      "the file is a chip that opens its diff",
      cell?.chips?.some((c) => c.path === "approval-drill.txt" && c.mode === "diff"),
      JSON.stringify(cell?.chips),
    );

    // ── 4. The chip scopes the Review tab to that path.
    await page.evaluate(() => {
      const chip = [...document.querySelectorAll('[data-action="open-workspace-path"]')]
        .find((b) => b.dataset.path === "approval-drill.txt");
      chip?.click();
    });
    await page.waitForTimeout(1500);
    const scoped = await page.evaluate(() => ({
      scope: document.querySelector(".diff-scope-path")?.textContent?.trim(),
      text: document.querySelector("#inspectorPane")?.innerText || "",
      back: Boolean(document.querySelector('[data-action="review-diff-scope"]')),
    }));
    check("the panel is scoped to the clicked file", scoped.scope === "approval-drill.txt", scoped.scope);
    // By CONTENT, not by a substring the scope label also carries: the row
    // classes are the add/delete markers (the tint, not a `+` prefix), so the
    // added line's text is what proves the panel rendered the file's hunk.
    const scopedHunk = await page.evaluate(() => ({
      hunks: document.querySelectorAll("#inspectorPane .diff-line").length,
      added: [...document.querySelectorAll("#inspectorPane .diff-line--add .diff-line-content")]
        .map((n) => n.innerText.trim()),
    }));
    check(
      "its diff is on screen (the file's own hunk, not just the scope label)",
      scopedHunk.hunks > 0 && scopedHunk.added.includes("drill"),
      JSON.stringify(scopedHunk),
    );
    check("the way back to the whole tree is offered", scoped.back);

    // ── 5. "All changes" returns to the working tree.
    await page.evaluate(() => document.querySelector('[data-action="review-diff-scope"]')?.click());
    await page.waitForTimeout(1200);
    const all = await page.evaluate(() => ({
      scope: document.querySelector(".diff-scope-path")?.textContent?.trim(),
      // Panel-scoped: the write call's cell renders the same diff block.
      files: [...document.querySelectorAll("#inspectorPane .diff-file-path")].map((n) => n.textContent.trim()),
    }));
    check("the scope returns to the whole working tree", all.scope === "Working tree", all.scope);
    check(
      "both changed files are listed again",
      all.files.includes("baseline.txt") && all.files.includes("approval-drill.txt"),
      JSON.stringify(all.files),
    );

    // ── 6. A chip to a file that is GONE recovers instead of offering Retry.
    // The live case: a run created `Scripts/last_crash.sh`, a later run removed
    // it, and the chip's scope left the panel on "Path not found in workspace:
    // …" with a Retry button that re-asked a question whose answer could not
    // change. The file is deleted here for real, then the same chip is clicked.
    rmSync(join(session.project_root, "approval-drill.txt"));
    await page.evaluate(() => {
      const chip = [...document.querySelectorAll('[data-action="open-workspace-path"]')]
        .find((b) => b.dataset.path === "approval-drill.txt");
      chip?.click();
    });
    // Poll rather than sleep: the recovery issues a second (whole-tree) fetch,
    // and the list it paints has to be the post-delete one.
    const panelState = () => page.evaluate(() => ({
      scope: document.querySelector(".diff-scope-path")?.textContent?.trim(),
      note: document.querySelector("#inspectorPane .inspector-note")?.innerText?.trim() || "",
      retry: Boolean(document.querySelector('[data-action="retry-load-diff"]')),
      // Scoped to the PANEL: the transcript's own tool cell renders the same
      // diff block, so an unscoped query counts the write call's copy too.
      files: [...document.querySelectorAll("#inspectorPane .diff-file-path")].map((n) => n.textContent.trim()),
      text: (document.querySelector("#inspectorPane")?.innerText || "").replace(/\s+/g, " ").slice(0, 160),
    }));
    await page.waitForTimeout(2000);
    let recovered = await panelState();
    for (let i = 0; i < 16 && recovered.files.includes("approval-drill.txt"); i++) {
      await page.waitForTimeout(500);
      recovered = await panelState();
    }
    log("recovered panel:", JSON.stringify(recovered));
    check(
      "a gone path drops the scope back to the working tree",
      recovered.scope === "Working tree",
      recovered.scope,
    );
    check(
      "the recovered panel is a real working-tree view",
      recovered.files.includes("baseline.txt"),
      JSON.stringify(recovered.files),
    );
    check(
      "the scope change says why",
      /approval-drill\.txt is not in the workspace any more/.test(recovered.note),
      recovered.note,
    );
    check("no Retry is offered for a path that cannot come back", !recovered.retry);

    await page.screenshot({ path: "/tmp/oxagent-review-drill/review-diff.png", fullPage: true });
    log("screenshot: /tmp/oxagent-review-drill/review-diff.png");
  } finally {
    await browser.close();
    await deleteSession(sid).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  log(`${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) process.exit(1);
}

main().catch((error) => {
  console.error("[review-diff] FAILED:", error.message);
  process.exit(1);
});
