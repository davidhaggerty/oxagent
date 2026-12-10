#!/usr/bin/env node
// Drill: the right dock's Explorer reads the session ON SCREEN
// (state/panel-session.js), driven end to end against a real gateway and two
// real workspaces on disk.
//
// The failure this pins (live, 2026-12-08): the Bench pane's cell drill-in
// leaves `state.selectedSessionId` on the chat thread — deliberately, so the
// chat pane's composer and live bubble keep reading the thread — so every
// explorer read resolved the cell's workspace-RELATIVE path against the
// THREAD's repo. The dock painted the repo's tree beside a cell transcript and
// the viewer answered "Path not found in workspace:
// .oxagent/render/_diag26.png" about a screenshot the cell had just written
// into its own fixture copy.
//
// Walked:
//   1. booted on the thread, the Explorer lists the THREAD workspace;
//   2. a cell transcript takes the panel: the dock re-reads the cell's tree
//      (its rows appear, the thread's are gone);
//   3. a file clicked in that tree opens from the CELL workspace;
//   4. the cell's own `render_check` screenshot — a path that exists ONLY in
//      the cell workspace — renders as an image instead of the missing-path
//      copy (the exact live failure);
//   5. closing the cell hands the dock back: the thread's tree returns and its
//      file opens from the thread workspace again.
//
// Usage:
//   npm run drill:explorer-panel-scope
//   npm run drill:explorer-panel-scope -- --engine=webkit
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXMARK_DRILL_EVIDENCE_DIR (default /tmp/oxagent-explorer-panel-scope).

import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createSession, deleteSession, gateway, launchApp, probeGateway } from "./lib.mjs";

const EVIDENCE_DIR = process.env.OXMARK_DRILL_EVIDENCE_DIR
  || join(process.env.TMPDIR || "/tmp", "oxagent-explorer-panel-scope");

const log = (...args) => console.log("[explorer-panel-scope]", ...args);

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? ` — ${detail}` : ""}`);
};

/// A cell's `render_check` output: the path the live report named.
const CELL_SHOT = ".oxagent/render/_diag26.png";
// 1×1 transparent PNG — the raw route serves it by extension, and the viewer's
// `<img>` is what proves the bytes arrived rather than an error card.
const PNG_BASE64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

const THREAD_MARKER = "thread-workspace marker TH8";
const CELL_MARKER = "cell-workspace marker CL4";

function seedThread(root) {
  mkdirSync(root, { recursive: true });
  writeFileSync(join(root, "README.md"), `# thread workspace\n\n${THREAD_MARKER}\n`);
}

function seedCell(root) {
  mkdirSync(join(root, ".oxagent", "render"), { recursive: true });
  writeFileSync(join(root, "clockwork-cascade.html"), `<!doctype html>\n<!-- ${CELL_MARKER} -->\n`);
  writeFileSync(join(root, ".oxagent", "render", "_diag26.png"), Buffer.from(PNG_BASE64, "base64"));
  // Only in the cell's workspace: the signature the dock must NOT confuse with
  // the thread's copy of the same relative path.
  mkdirSync(join(root, "cellonly"), { recursive: true });
  writeFileSync(join(root, "cellonly", "notes.md"), `- ${CELL_MARKER}\n`);
}

const treePaths = (page) => page.evaluate(() =>
  [...document.querySelectorAll("#inspectorPane .explorer-entry")].map((row) => row.dataset.path || ""));

const paneText = (page) => page.evaluate(() =>
  document.querySelector("#inspectorPane")?.innerText || "");

/// Poll `fn` until it answers truthy — a fetch + paint lands a beat after the
/// click that asked for it, and a fixed wait would sample the skeleton.
async function waitFor(fn, timeoutMs = 20000, stepMs = 250) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    if (await fn()) return true;
    if (Date.now() > deadline) return false;
    await new Promise((resolve) => setTimeout(resolve, stepMs));
  }
}

async function main() {
  await probeGateway();
  mkdirSync(EVIDENCE_DIR, { recursive: true });

  const threadSid = await createSession("panel-scope thread");
  const cellSid = await createSession("panel-scope cell");
  log("thread session", threadSid, "cell session", cellSid);

  const thread = await (await gateway(`/api/v1/sessions/${threadSid}`)).json();
  seedThread(thread.project_root);
  log("thread workspace", thread.project_root);

  // The cell's workspace is its own directory — exactly what the benchmark
  // runner stamps on a `benchmark-task:<run>:<target>:<task>` session.
  const cellRoot = join(EVIDENCE_DIR, "cell-workspace");
  seedCell(cellRoot);
  const moved = await gateway(`/api/v1/sessions/${cellSid}/project`, {
    method: "PATCH",
    body: JSON.stringify({ project_root: cellRoot }),
  });
  if (!moved.ok) throw new Error(`move cell session root: HTTP ${moved.status} — ${await moved.text()}`);
  const cell = await (await gateway(`/api/v1/sessions/${cellSid}`)).json();
  if (cell.project_root !== cellRoot) {
    throw new Error(`cell workspace not rebound: ${cell.project_root} != ${cellRoot}`);
  }
  log("cell workspace", cellRoot);

  const { browser, page } = await launchApp(threadSid);
  try {
    // ── 1. Booted on the thread, the dock reads the THREAD workspace.
    await page.evaluate(() => document.querySelector('[data-action="toggle-side-panel"]')?.click());
    await page.waitForSelector('[data-action="open-panel-tab"][data-panel-type="explorer"]', { timeout: 10000 });
    await page.evaluate(() =>
      document.querySelector('[data-action="open-panel-tab"][data-panel-type="explorer"]')?.click());
    await page.waitForSelector('#inspectorPane [data-action="select-explorer-file"][data-path="README.md"]', { timeout: 20000 });
    check("the dock lists the threaded workspace", (await treePaths(page)).includes("README.md"));
    check("the cell's files are not in the thread's tree",
      !(await treePaths(page)).includes("clockwork-cascade.html"));

    // ── 2. A cell transcript takes the panel. `openBenchmarkCell` sets the view
    // mode before the open; the open is the same call the Bench pane makes.
    await page.evaluate(async (sid) => {
      const nav = await import("/src/state.js");
      nav.state.viewMode = "benchmark-cell";
      const transcript = await import("/src/state/bench-transcript.js");
      transcript.openBenchmarkTranscript({ sessionId: sid, title: "clockwork · drill" });
    }, cellSid);

    const cellTreePainted = await waitFor(async () =>
      (await treePaths(page)).includes("clockwork-cascade.html"));
    await page.screenshot({ path: join(EVIDENCE_DIR, "cell-tree.png") });
    check("the dock re-reads the cell's tree when its transcript opens", cellTreePainted,
      JSON.stringify(await treePaths(page)));
    check("the thread's files left with the thread", !(await treePaths(page)).includes("README.md"));

    // ── 3. A file clicked in that tree opens from the CELL workspace.
    await page.evaluate(() =>
      document.querySelector('#inspectorPane [data-action="select-explorer-file"][data-path="clockwork-cascade.html"]')?.click());
    const cellFileOpened = await waitFor(async () => (await paneText(page)).includes(CELL_MARKER));
    check("a cell file opens from the cell's workspace", cellFileOpened);

    // ── 4. The live failure itself: the cell's render_check screenshot, a path
    // that exists ONLY in the cell workspace, opened through the app's own
    // viewer loader (the call a transcript row's file chip makes).
    await page.evaluate(async (path) => {
      const api = await import("/src/api.js");
      await api.loadProjectFile(path);
    }, CELL_SHOT);
    const shotRendered = await waitFor(() => page.evaluate(() =>
      Boolean(document.querySelector('#inspectorPane img[src^="data:image/png"]'))));
    const shotText = await paneText(page);
    await page.screenshot({ path: join(EVIDENCE_DIR, "cell-screenshot.png") });
    check("the cell's screenshot renders as an image", shotRendered, shotText.slice(0, 120));
    check("the missing-path copy never paints for the cell's own screenshot",
      !/Path not found in workspace/i.test(shotText));

    // ── 5. Closing the cell hands the dock back to the thread.
    await page.evaluate(async () => {
      const nav = await import("/src/state.js");
      nav.state.viewMode = "chat";
      const transcript = await import("/src/state/bench-transcript.js");
      transcript.closeBenchmarkTranscript();
    });
    const threadTreeBack = await waitFor(async () =>
      (await treePaths(page)).includes("README.md"));
    check("the dock returns to the thread's tree when the cell closes", threadTreeBack,
      JSON.stringify(await treePaths(page)));

    await page.evaluate(async () => {
      const api = await import("/src/api.js");
      await api.loadProjectFile("README.md");
    });
    const threadFileOpened = await waitFor(async () => (await paneText(page)).includes(THREAD_MARKER));
    check("a thread file opens from the thread's workspace again", threadFileOpened);
    await page.screenshot({ path: join(EVIDENCE_DIR, "thread-restored.png") });
  } finally {
    await browser.close();
    await deleteSession(cellSid).catch(() => {});
    await deleteSession(threadSid).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  log(`${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) process.exit(1);
}

main().catch((error) => {
  console.error("[explorer-panel-scope] FAILED:", error.message);
  process.exit(1);
});
