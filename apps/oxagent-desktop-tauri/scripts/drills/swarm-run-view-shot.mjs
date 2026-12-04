#!/usr/bin/env node
// Drill (capture): the run view — the surface a thread wears while several
// delegated children are working. The transcript is demoted to a tab and the
// pane becomes the wave grid (one live card per child) beside the parent's
// live turn (`state/run-view.js`).
//
// This is a RECORD drill: it drives the real app to the exact state the README
// documents and writes `assets/screenshots/swarm-run-view.png`. It asserts the
// surface's load-bearing pieces on the way (run view, one card per child, each
// card's live tool row, the parent column, the sidebar's active-children
// badge), so a regression that breaks the run view fails here instead of
// silently shipping a stale or empty capture.
//
// The frame needs every child LIVE at once: the fake provider's "crew" beat
// (fake-provider.mjs) delegates three READ-ONLY investigations, gives each one
// planned tool call, and holds all four turns (three children + the planner's
// wrap-up) so the wave cannot settle mid-capture.
//
// Usage (an isolated lane, never the operator's 18789):
//   scripts/make-isolated-config.sh --dir /tmp/oxagent-shots --token "$TOKEN"
//   oxagent gateway start -c /tmp/oxagent-shots/config.toml &
//   npm run drill:fake-provider &
//   OXAGENT_GATEWAY_URL=http://127.0.0.1:18900 npm run web:dev &
//   OXAGENT_GATEWAY_URL=http://127.0.0.1:18900 OXAGENT_GATEWAY_TOKEN="$TOKEN" \
//     node scripts/drills/swarm-run-view-shot.mjs --engine=webkit
//
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_PROVIDER_PORT (the fake provider's port, default 1234),
//      OXMARK_SAMPLE_PROJECT (sample repo dir; default under the OS temp dir).

import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync, existsSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { deleteSession, ensureGrugProfile, gateway, launchApp } from "./lib.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(here, "../../../..");
const OUT = path.join(REPO, "assets/screenshots/swarm-run-view.png");
// The default desktop window, and the size every image in this set is shot at.
const VIEWPORT = { width: 1480, height: 940 };
const SAMPLE = process.env.OXMARK_SAMPLE_PROJECT || path.join(os.tmpdir(), "oxagent-run-view-sample");

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (...args) => console.log("[swarm-run-view]", ...args);

async function waitFor(page, predicate, label, timeoutMs = 60000) {
  for (let i = 0; i < timeoutMs / 250; i++) {
    if (await predicate()) return;
    await sleep(250);
  }
  // Dump the raw DOM BEFORE theorizing about the app.
  const dump = await page.evaluate(() => document.body.textContent?.replace(/\s+/g, " ").slice(0, 400));
  throw new Error(`timed out waiting for ${label} — body: ${dump}`);
}

/// The sample project the capture shows: a small, plausible repo the three
/// children actually read, so the cards' tool rows name real files instead of
/// rendering empty reads in a scratch folder. Committed so the app treats it
/// as a project (Explorer tree, Review, swarm worktrees).
function writeSampleProject() {
  const files = {
    "README.md": [
      "# Trail guide",
      "",
      "A small static site for the ridge trail: route cards, elevation notes, and",
      "the printable map. Build with `npm run build`; open `dist/map.html`.",
      "",
      "## Quick start",
      "",
      "1. `npm install`",
      "2. `npm run dev` and open http://localhost:4173",
      "3. Edit `docs/trail-notes.md` for copy changes",
      "",
    ].join("\n"),
    "docs/trail-notes.md": [
      "# Trail notes",
      "",
      "## Open questions",
      "",
      "- Which season opens the north loop? The sign at the gate says April.",
      "- Is the creek crossing walkable after rain?",
      "- Do we need a permit for the ridge camp?",
      "",
    ].join("\n"),
    "docs/route-cards.md": [
      "# Route cards",
      "",
      "| Route | Distance | Climb |",
      "|---|---|---|",
      "| North loop | 6.2 km | 310 m |",
      "| Creek spur | 2.8 km | 90 m |",
      "| Ridge camp | 11.4 km | 780 m |",
      "",
    ].join("\n"),
    "src/map.js": [
      "export function routeCard(route) {",
      "  return `${route.name} · ${route.km} km · ${route.climb} m`;",
      "}",
      "",
    ].join("\n"),
  };
  for (const [rel, body] of Object.entries(files)) {
    const abs = path.join(SAMPLE, rel);
    mkdirSync(path.dirname(abs), { recursive: true });
    writeFileSync(abs, body);
  }
  if (!existsSync(path.join(SAMPLE, ".git"))) {
    execFileSync("git", ["init", "-q"], { cwd: SAMPLE });
  }
  // Idempotent: a re-run rewrites the same files, so only a dirty tree commits
  // (git exits 1 on "nothing to commit", which would fail the drill).
  if (!execFileSync("git", ["status", "--porcelain"], { cwd: SAMPLE }).toString().trim()) return;
  execFileSync("git", ["add", "-A"], { cwd: SAMPLE });
  execFileSync(
    "git",
    ["-c", "user.name=OxAgent Drill", "-c", "user.email=drill@oxagent.local", "commit", "-q", "-m", "Sample trail guide"],
    { cwd: SAMPLE },
  );
}

async function createProjectSession(title) {
  mkdirSync(SAMPLE, { recursive: true });
  const res = await gateway("/api/v1/sessions", {
    method: "POST",
    body: JSON.stringify({ title, project_root: SAMPLE }),
  });
  if (!res.ok) throw new Error(`create session ${title}: HTTP ${res.status} — ${await res.text()}`);
  return (await res.json()).session_id;
}

/// The sample project's other threads: the sidebar in a demo capture reads as
/// a workspace someone is working in, not as a one-row test fixture. They are
/// created and deleted with the run — no content, no runs.
const SAMPLE_THREADS = ["Trail guide polish", "Route cards export"];

const main = async () => {
  await ensureGrugProfile();
  writeSampleProject();
  log(`sample project ${SAMPLE}`);

  const extras = [];
  for (const title of SAMPLE_THREADS) extras.push(await createProjectSession(title));
  const sid = await createProjectSession("Three-way read pass");
  log(`session ${sid} (+${extras.length} sample threads)`);
  const { browser, page } = await launchApp(sid);
  try {
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.setViewportSize(VIEWPORT);

    // Grug swarm On (the ordinary chat path): the model decides to delegate,
    // and the fake provider's "swarm please crew" beat is what it decides.
    await page.locator(".agents-pill > summary").click();
    await page.locator('.agents-pill [data-action="set-agents-mode"][data-value="on"]').click();
    await page.keyboard.press("Escape");

    const ta = page.locator('textarea[data-input="draft"]');
    await ta.click();
    await ta.fill("swarm please crew");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();

    // The run view replaces the transcript while children are live — no tab
    // click: this is the surface's own entry condition.
    await waitFor(page, async () => (await page.locator(".run-view").count()) > 0, "the run view to take the pane");
    check("run view took the chat pane", true);
    const tabs = await page.evaluate(() => [...document.querySelectorAll(".run-view-tab")].map((t) => t.textContent.trim()));
    check("the transcript is demoted to a tab", tabs.some((t) => /transcript/i.test(t)), JSON.stringify(tabs));

    await waitFor(page, async () => (await page.locator(".swarm-child").count()) >= 3, "three wave cards", 90000);
    const waveHead = await page.evaluate(() => document.querySelector(".swarm-wave-head")?.textContent.replace(/\s+/g, " ").trim() || "");
    check("the wave header names wave 1 and its progress", /Wave 1/.test(waveHead) && /\d+\s*\/\s*3/.test(waveHead), waveHead);

    // Each live card carries its own tool rows (the timeline only renders
    // while the child is live), so three timelines = three working cards.
    await waitFor(page, async () => (await page.locator(".swarm-child-timeline").count()) >= 3, "a live tool row on every card", 60000);
    const rows = await page.evaluate(() =>
      [...document.querySelectorAll(".swarm-child-timeline")].map((t) => t.textContent.replace(/\s+/g, " ").trim().slice(0, 80)));
    check("every card shows its own tool row", rows.length >= 3 && rows.every((r) => r.length > 0), JSON.stringify(rows));

    const parent = await page.evaluate(() => document.querySelector(".run-view-parent-head")?.textContent.trim() || "");
    check("the parent's live turn keeps its column", /parent/i.test(parent) && /live/i.test(parent), parent);

    const specialists = await page.evaluate(() =>
      [...document.querySelectorAll(".swarm-child-specialist")].map((t) => t.textContent.trim()));
    check("every card names the worker model that took the task", specialists.length === 3 && specialists.every((t) => t.length > 0), JSON.stringify(specialists));
    check("every card is live (no settled card in the frame)",
      (await page.locator(".swarm-child--completed, .swarm-child--failed, .swarm-child--cancelled").count()) === 0);

    // Settled theme + fonts before the shot: the run view mounts mid-stream
    // and the display face swaps in on the first later paint.
    await sleep(1200);
    await page.screenshot({ path: OUT });
    log(`wrote ${OUT}`);
    log(`viewport ${VIEWPORT.width}x${VIEWPORT.height}`);

    check("no drop card through the run", await page.evaluate(() =>
      !/connection to the gateway dropped/i.test(document.body.textContent || "")));
  } finally {
    for (const id of [sid, ...extras]) await deleteSession(id);
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(`{"drill":"swarm-run-view-shot","checks":${results.length},"failed":${failed.length}}`);
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => { console.error(err); process.exit(1); });
