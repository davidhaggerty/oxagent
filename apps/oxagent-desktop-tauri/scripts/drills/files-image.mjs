#!/usr/bin/env node
// Drill: viewing an image — the Explorer tab's viewer (the right dock tab
// over the workspace tree + file viewer) and the transcript chip that opens
// it.
//
// The panel answered "Binary file — preview not available." for every image
// (the text route reports `binary: true` and no content, and until the
// raw-bytes route existed there was nowhere to get the bytes), and a
// `view_image` call's target was plain code text rather than a way in.
//
// Walked against a real gateway and a real workspace (a real PNG and a real
// non-image binary are seeded in the session's workspace before the app
// boots):
//   1. the explorer tree lists them and a click opens the image in the dock
//      viewer — as a DECODED <img> (naturalWidth proves the bytes, MIME and
//      data URL all survived the round trip), with the path · size · mime
//      meta row;
//   2. a non-image binary keeps the plain "Binary file" fallback (no <img>);
//   3. a `view_image` tool call's transcript chip is a button that opens the
//      same viewer on the file the model looked at.
//
// Usage:
//   npm run drill:files-image
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createSession, deleteSession, gateway, launchApp, openSidePanelTab, probeGateway } from "./lib.mjs";

/// A real 96×96 RGBA PNG (red / green / blue / yellow quadrants, dark border).
/// Generated once and inlined so the drill has no image-encoding dependency:
/// the browser must DECODE what the raw route served, which is the whole
/// point — and it is large enough that the drill's screenshot shows a picture
/// rather than a 2-pixel speck.
const PNG_BASE64 =
  "iVBORw0KGgoAAAANSUhEUgAAAGAAAABgCAYAAADimHc4AAAA2ElEQVR42u3RMRHAIBQFQTRRI+LLoY6w1FFCHQdkooJ5M1vcGdjW+9g6V/u3qmKre8YGAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAGEAda3Y3mfEBgAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAABhADrXBw+hyLuZItzHAAAAAElFTkSuQmCC";
const PNG_BYTES = Buffer.from(PNG_BASE64, "base64");

const PNG_NAME = "diagram.png";
const BINARY_NAME = "archive.bin";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[files-image]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/// Seed the session's workspace: the decodable PNG the viewer must render, and
/// a non-image binary that must NOT be handed to an <img>. No git repo — the
/// explorer falls back to the filesystem walk, which lists root files.
function seedWorkspace(root) {
  mkdirSync(root, { recursive: true });
  writeFileSync(join(root, PNG_NAME), PNG_BYTES);
  writeFileSync(join(root, BINARY_NAME), Buffer.from([0x00, 0x01, 0x00, 0x02, 0x00]));
}

async function waitForRunIdle(sessionId, timeoutSeconds = 120) {
  // The run registers asynchronously after the send returns, so an idle
  // reading taken too early would be the truth about the WRONG moment — wait
  // for it to appear first.
  for (let i = 0; i < 30; i++) {
    const runs = await (await gateway(`/api/v1/sessions/${sessionId}/oxloop`))
      .json()
      .catch(() => null);
    if (runs?.active_run) break;
    await sleep(500);
  }
  for (let i = 0; i < timeoutSeconds; i++) {
    const runs = await (await gateway(`/api/v1/sessions/${sessionId}/oxloop`))
      .json()
      .catch(() => null);
    if (!runs?.active_run) return;
    await sleep(1000);
  }
  throw new Error(`run still active after ${timeoutSeconds}s`);
}

/// Open the dock's Explorer tab and click a file in the tree.
async function openFromExplorer(page, fileName) {
  await openSidePanelTab(page, "explorer");
  await page.waitForSelector(`[data-action="select-explorer-file"][data-path="${fileName}"]`, {
    timeout: 15000,
  });
  await page.evaluate((name) => {
    document.querySelector(`[data-action="select-explorer-file"][data-path="${name}"]`)?.click();
  }, fileName);
  await page.waitForTimeout(1200);
}

/// The dock viewer's current state for the image, read from the rendered
/// panel.
const filesPanelState = (page) =>
  page.evaluate(() => {
    const image = document.querySelector("#inspectorPane img.inspector-image");
    return {
      text: document.querySelector("#inspectorPane")?.innerText || "",
      hasImage: Boolean(image),
      src: image?.getAttribute("src") || "",
      alt: image?.getAttribute("alt") || "",
      // 0 until the browser has decoded the bytes — the assertion that the
      // route's base64 + MIME were actually usable.
      naturalWidth: image?.naturalWidth ?? 0,
    };
  });

const main = async () => {
  await probeGateway();
  const sid = await createSession("files-image drill");
  log("session", sid);
  const session = await (await gateway(`/api/v1/sessions/${sid}`)).json();
  const root = session.project_root;
  if (!existsSync(root)) throw new Error(`session project_root does not exist: ${root}`);
  seedWorkspace(root);
  log("seeded", root);

  const { browser, page } = await launchApp(sid);
  try {
    // ── 1. The image renders in the dock viewer (the Explorer tab).
    await openFromExplorer(page, PNG_NAME);
    let state = await filesPanelState(page);
    check("an image file opens the viewer instead of the binary fallback",
      state.hasImage && !state.text.includes("Binary file"), state.text.slice(0, 120));
    check("the viewer shows the file's meta row",
      state.text.includes(PNG_NAME) &&
        state.text.includes("image/png") &&
        state.text.includes(`${PNG_BYTES.length} B`),
      state.text);
    check("the <img> carries the route's data URL",
      state.src.startsWith("data:image/png;base64,"), state.src.slice(0, 40));
    check("the image decodes (bytes + MIME survived the raw route)", state.naturalWidth === 96,
      `naturalWidth=${state.naturalWidth}`);
    check("its alt names the file (screen readers and a broken load alike)", state.alt === PNG_NAME, state.alt);

    await page.screenshot({ path: "/tmp/oxagent-files-image/viewer.png", fullPage: true });
    log("screenshot: /tmp/oxagent-files-image/viewer.png");

    // ── 2. A non-image binary keeps the plain fallback.
    await openFromExplorer(page, BINARY_NAME);
    state = await filesPanelState(page);
    check("a non-image binary still reads as unavailable",
      !state.hasImage && state.text.includes("Binary file"), state.text);

    // ── 3. A `view_image` call's chip opens the viewer on what the model saw.
    await page.locator('textarea[data-input="draft"]').fill(`view image please ${PNG_NAME}`);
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
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector("[data-action='select-session']", { timeout: 15000 });
    await page.evaluate((id) => {
      const rows = [...document.querySelectorAll("[data-action='select-session']")];
      (rows.find((b) => b.dataset.session === id) || rows[0])?.click();
    }, sid);
    // Wait for the chip itself rather than a fixed pause: the transcript
    // paints after the reload's session load.
    await page.waitForSelector(
      `[data-action="open-workspace-path"][data-path="${PNG_NAME}"]`,
      { timeout: 20000 },
    );

    const chip = await page.evaluate((name) => {
      const button = [...document.querySelectorAll('[data-action="open-workspace-path"]')]
        .find((b) => b.dataset.path === name);
      if (!button) return null;
      return {
        path: button.dataset.path,
        mode: button.dataset.mode,
        tag: button.tagName,
        title: button.getAttribute("title") || "",
        // The row's prose line — the cell the chip lives in.
        text: (button.closest(".tool-call")?.innerText || "").slice(0, 120),
      };
    }, PNG_NAME);
    check("the view_image call's target is a button, not plain text",
      chip?.tag === "BUTTON" && chip?.mode === "file", JSON.stringify(chip));
    check("the row reads as prose over the viewed file",
      /viewed image/.test(chip?.text || "") && chip?.text.includes(PNG_NAME), chip?.text);
    check("the chip announces where it goes", chip?.title === `Open ${PNG_NAME}`, chip?.title);

    await page.evaluate((name) => {
      const button = [...document.querySelectorAll('[data-action="open-workspace-path"]')]
        .find((b) => b.dataset.path === name);
      button?.click();
    }, PNG_NAME);
    await page.waitForTimeout(1500);
    state = await filesPanelState(page);
    check("the chip opens the image in the viewer",
      state.hasImage && state.naturalWidth === 96, `naturalWidth=${state.naturalWidth}`);
  } finally {
    await browser.close();
    await deleteSession(sid).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  log(`${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) {
    console.error("LIVE VALIDATION FAILED");
    process.exit(1);
  }
  console.log("LIVE VALIDATION PASSED");
};

main().catch((error) => {
  console.error("[files-image] FAILED:", error?.message || error);
  process.exit(1);
});
