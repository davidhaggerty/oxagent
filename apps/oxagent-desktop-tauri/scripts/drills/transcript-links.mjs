#!/usr/bin/env node
// Drill: transcript links — the click an operator makes on a link the model
// wrote (the dead-link report: "I click the link and nothing opens").
//
// The webview IS the app shell, so neither link shape has native behavior to
// fall back on: an absolute web link needs the shell's browser command, and a
// workspace-relative link (`[README](README.md)`) needs the in-app viewer.
// Built on the fake provider's "links please" beat, a real run, and a real
// workspace seeded on disk — nothing mocked at the browser level.
//
// Walked:
//   1. an assistant reply's relative link renders as an anchor with no
//      `target` (it is not an external navigation) and the web link renders
//      with `target="_blank"` (the renderer's external contract);
//   2. a click on the relative link opens the file in the Explorer viewer —
//      the file's own content, the viewer's meta row naming the path;
//   3. the shell never navigates: the page URL and the transcript are
//      untouched by the click;
//   4. a second relative link with a `#fragment` opens the file the fragment
//      belongs to (the fragment is not part of the path);
//   5. right-clicking the web link opens the link menu (Open in Browser /
//      Copy Link) instead of dying on a `_blank` navigation (a plain click
//      goes straight to the browser).
//
// Usage:
//   npm run drill:transcript-links
//   npm run drill:transcript-links -- --engine=webkit
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXMARK_DRILL_EVIDENCE_DIR (default /tmp/oxagent-transcript-links).

import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createSession, deleteSession, gateway, launchApp, probeGateway } from "./lib.mjs";

const EVIDENCE_DIR = process.env.OXMARK_DRILL_EVIDENCE_DIR || "/tmp/oxagent-transcript-links";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[transcript-links]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/// The two files the reply links to. The markers are what the viewer asserts
/// on, so a viewer showing the wrong file cannot pass.
function seedWorkspace(root) {
  mkdirSync(join(root, "docs"), { recursive: true });
  writeFileSync(join(root, "README.md"), "# drill workspace\n\nroot readme marker LNK7\n");
  writeFileSync(join(root, "docs", "release.md"), "# release\n\nchecklist marker LNKD3\n");
}

async function main() {
  await probeGateway();
  const sid = await createSession("transcript-links drill");
  log("session", sid);
  const session = await (await gateway(`/api/v1/sessions/${sid}`)).json();
  seedWorkspace(session.project_root);
  log("seeded", session.project_root);

  const { browser, page } = await launchApp(sid);
  try {
    // ── A real run: the fake provider answers "links please" with a reply
    // carrying both link shapes.
    const btn = page.locator('form[data-form="send-message"] button[type="submit"]');
    const ta = page.locator('textarea[data-input="draft"]');
    await ta.click();
    await page.keyboard.type("links please", { delay: 20 });
    await page.waitForTimeout(300);
    await btn.click();
    await page.waitForSelector('#transcript a[href="README.md"]', { timeout: 30000 });
    await page.waitForSelector('#transcript a[href="https://example.com/guide"]', { timeout: 30000 });

    const anchors = await page.evaluate(() =>
      [...document.querySelectorAll("#transcript a[href]")].map((a) => ({
        href: a.getAttribute("href"),
        target: a.getAttribute("target"),
        text: a.textContent.trim(),
      })));
    log("anchors", JSON.stringify(anchors));

    // ── 1. The renderer's contract: external links carry the `_blank`
    // contract, workspace links do not pretend to be one.
    const readme = anchors.find((a) => a.href === "README.md");
    const web = anchors.find((a) => a.href === "https://example.com/guide");
    check("the relative link renders as a schemeless anchor", readme && !readme.target,
      JSON.stringify(readme));
    check("the web link renders with the external target", web?.target === "_blank",
      JSON.stringify(web));

    // ── 2. The relative click opens the file in the Explorer viewer.
    const urlBefore = page.url();
    await page.evaluate(() => {
      document.querySelector('#transcript a[href="README.md"]')?.click();
    });
    await page.waitForFunction(
      () => /LNK7/.test(document.querySelector("#inspectorPane")?.innerText || ""),
      { timeout: 20000 },
    );
    const viewer = await page.evaluate(() => ({
      text: document.querySelector("#inspectorPane")?.innerText || "",
      meta: [...document.querySelectorAll("#inspectorPane .inspector-meta-item")]
        .map((n) => n.textContent.trim()),
      explorerTab: [...document.querySelectorAll('[data-action="activate-panel-tab"]')]
        .some((b) => b.dataset.tabId === "explorer" && b.getAttribute("aria-pressed") === "true"),
      tree: Boolean(document.querySelector("#inspectorPane .explorer-tree")),
    }));
    check("the clicked relative link opens its file in the viewer",
      viewer.text.includes("LNK7"), viewer.text.slice(0, 200));
    check("the viewer's meta row names the linked path",
      viewer.meta.some((m) => m.includes("README.md")), JSON.stringify(viewer.meta));
    check("the Explorer tab is the one that opened", viewer.explorerTab, JSON.stringify(viewer));
    check("the tree rides beside the viewer (the file's own dock surface)",
      viewer.tree, JSON.stringify({ tree: viewer.tree }));
    mkdirSync(EVIDENCE_DIR, { recursive: true });
    await page.screenshot({ path: join(EVIDENCE_DIR, "transcript-link-opened.png") });

    // ── 3. The click never navigated the shell.
    check("the click does not navigate the app shell", page.url() === urlBefore,
      `${urlBefore} -> ${page.url()}`);
    check("the transcript is still rendered after the click",
      await page.evaluate(() =>
        (document.querySelector("#transcript")?.innerText || "").includes("checklist")),
      "transcript text missing");

    // ── 4. A `#fragment` link opens its file, fragment and all.
    await page.evaluate(() => {
      document.querySelector('#transcript a[href="docs/release.md#steps"]')?.click();
    });
    await page.waitForFunction(
      () => /LNKD3/.test(document.querySelector("#inspectorPane")?.innerText || ""),
      { timeout: 20000 },
    );
    check("a fragment link opens the file the fragment belongs to",
      await page.evaluate(() =>
        (document.querySelector("#inspectorPane")?.innerText || "").includes("LNKD3")));
    check("the path it opened carries no fragment",
      await page.evaluate(() =>
        [...document.querySelectorAll("#inspectorPane .inspector-meta-item")]
          .some((n) => n.textContent.includes("docs/release.md") && !n.textContent.includes("#"))));

    // ── 5. Right-clicking the web link opens the link menu, not a dead
    // `_blank` click; the plain click goes straight to the browser.
    await page.evaluate(() => {
      const anchor = document.querySelector('#transcript a[href="https://example.com/guide"]');
      anchor?.dispatchEvent(
        new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 60, clientY: 80 }),
      );
    });
    await page.waitForSelector("#threadContextMenu", { timeout: 10000 });
    const menu = await page.evaluate(() =>
      [...document.querySelectorAll('#threadContextMenu [role="menuitem"]')]
        .map((b) => b.dataset.action));
    check("the web link opens the link menu with the browser destination",
      menu.includes("link-open-browser"), JSON.stringify(menu));
    check("a public link offers no Canvas destination",
      !menu.includes("link-open-canvas"), JSON.stringify(menu));
    await page.screenshot({ path: join(EVIDENCE_DIR, "transcript-web-link-menu.png") });

    // Cleanup.
    log("cleanup DELETE", await deleteSession(sid));
    const failed = results.filter((r) => !r.ok);
    if (failed.length) {
      console.error(`\n${failed.length} of ${results.length} checks failed`);
      process.exitCode = 1;
      return;
    }
    log(`all ${results.length} checks passed (evidence: ${EVIDENCE_DIR})`);
    log("LIVE VALIDATION PASSED");
  } finally {
    await sleep(100);
    await browser.close();
  }
}

await main();
