#!/usr/bin/env node
// Discovery probe: what do the composer's MENU surfaces actually measure?
// (ui-metrics loop, — the §1 Discover step, done in the rendered app.)
//
// This is a MEASUREMENT pass, not a gate. It opens each chrome menu the
// composer footers own, reads the computed geometry of its rows and their text,
// screenshots it, and prints the numbers. It asserts nothing on purpose: its
// job is to replace "that looks off" and "the file says 12px" with a table of
// rendered values, so the next card is chosen from evidence instead of from a
// grep. A discovery probe that fails on a hypothesis teaches nothing and stops
// the run.
//
// The surfaces are the operator's named priority ("text overlays in menus
// especially"), so this measures the exact selectors that own them:
//   .composer-menu-popover the menu card itself
//   .composer-menu-item one option row
//   .composer-menu-name the row's label (the text overlay)
//   .composer-menu-desc the row's secondary line
//   .composer-menu-badge a chip drawn on top of a row
//   .composer-menu-caption / .composer-menu-footer the menu's small print
//
// Screenshots land in the MAIN checkout's evidence dir, never the worktree.

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12795);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18795);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5195);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;

const DRILLS = new URL(".", import.meta.url).pathname;
const APP_ROOT = new URL("../../", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;
const EVIDENCE =
  process.env.UI_METRICS_EVIDENCE_DIR ||
  join(REPO_ROOT, ".oxagent", "ui-metrics-evidence", "run-3");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const api = (path, options = {}, token) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: {
      "Content-Type": "application/json",
      Authorization: `Bearer ${token}`,
      ...(options.headers || {}),
    },
  });
const killPort = (port) => {
  try {
    execSync(`lsof -t -i :${port} -sTCP:LISTEN | xargs kill -9 2>/dev/null`);
  } catch {
    /* nothing listening */
  }
};

// Reads one element's rendered geometry + the type on it. `box` is the element
// whose rect is reported; `text` is the element whose font is reported, so a
// row can be measured against the label inside it.
const MEASURE = `(rootSelector, boxSelector, textSelector) => {
  const root = document.querySelector(rootSelector);
  if (!root) return null;
  const box = root.querySelector(boxSelector) || (boxSelector === rootSelector ? root : null);
  if (!box) return null;
  const text = root.querySelector(textSelector) || box;
  const style = getComputedStyle(text);
  const boxStyle = getComputedStyle(box);
  const rect = box.getBoundingClientRect();
  return {
    fontSize: style.fontSize,
    lineHeight: style.lineHeight,
    fontWeight: style.fontWeight,
    letterSpacing: style.letterSpacing === "normal" ? "" : style.letterSpacing,
    padding: boxStyle.padding,
    gap: boxStyle.gap,
    radius: boxStyle.borderRadius,
    minHeight: boxStyle.minHeight,
    height: Number(rect.height.toFixed(2)),
    width: Number(rect.width.toFixed(2)),
    text: text.textContent.replace(/\\s+/g, " ").trim().slice(0, 34),
  };
}`;

const dir = mkdtempSync(join(tmpdir(), "oxagent-menusurface-"));
const config = join(dir, "config.toml");
execSync(
  `bash ${REPO_ROOT}scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`,
  { stdio: "ignore" },
);
const token = execSync(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`)
  .toString()
  .trim();

let provider = null;
let gateway = null;
let vite = null;
let providerUp = false;
let gatewayUp = false;
let viteUp = false;

const table = [];
try {
  mkdirSync(EVIDENCE, { recursive: true });

  provider = spawn("node", [join(DRILLS, "fake-provider.mjs")], {
    env: { ...process.env, OXAGENT_PROVIDER_PORT: String(PROVIDER_PORT) },
    stdio: ["ignore", "ignore", "pipe"],
  });
  for (let i = 0; i < 40 && !providerUp; i += 1) {
    providerUp = await fetch(`http://127.0.0.1:${PROVIDER_PORT}/v1/models`)
      .then((r) => r.ok)
      .catch(() => false);
    await sleep(250);
  }
  if (!providerUp) throw new Error("fake provider did not come up");

  gateway = spawn(BIN, ["gateway", "start", "-c", config], { stdio: ["ignore", "pipe", "pipe"] });
  for (let i = 0; i < 60 && !gatewayUp; i += 1) {
    gatewayUp = await fetch(`${GATEWAY}/health`)
      .then((r) => r.ok)
      .catch(() => false);
    await sleep(250);
  }
  if (!gatewayUp) throw new Error("gateway did not come up");

  vite = spawn(
    join(APP_ROOT, "node_modules", ".bin", "vite"),
    ["--host", "127.0.0.1", "--port", String(HARNESS_PORT), "--strictPort"],
    {
      cwd: APP_ROOT,
      env: { ...process.env, OXAGENT_GATEWAY_URL: GATEWAY },
      stdio: ["ignore", "ignore", "pipe"],
    },
  );
  for (let i = 0; i < 40 && !viteUp; i += 1) {
    viteUp = await fetch(`http://127.0.0.1:${HARNESS_PORT}/`)
      .then((r) => r.ok)
      .catch(() => false);
    await sleep(250);
  }
  if (!viteUp) throw new Error("vite harness did not come up");

  const create = await api(
    "/api/v1/sessions",
    { method: "POST", body: JSON.stringify({ title: "menu-surfaces" }) },
    token,
  );
  const { session_id: sid } = await create.json();

  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript(
    ({ token: drillToken, sessionId }) => {
      localStorage.setItem("oxagent.gatewayToken", drillToken);
      localStorage.setItem("oxagent.selectedSession", sessionId);
    },
    { token, sid },
  );
  await page.goto(`http://127.0.0.1:${HARNESS_PORT}/`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
  await sleep(1200);

  // Each menu is a <details> popover on the composer footer; open it, read the
  // surfaces it owns, screenshot it, close it.
  const menus = [
    { open: ".model-picker > summary", name: "model-picker", slug: "model-picker" },
    { open: ".agents-pill > summary", name: "agents-pill", slug: "agents-pill" },
    { open: ".composer-overflow > summary", name: "composer-overflow", slug: "composer-overflow" },
  ];

  for (const menu of menus) {
    const summary = page.locator(menu.open);
    if ((await summary.count()) === 0) {
      table.push({ menu: menu.name, surface: "(no summary found)", note: "not rendered" });
      continue;
    }
    // Every composer popover is a <details>; scoping the read to the OPEN one
    // is what makes the numbers per-menu. A bare `.composer-menu-popover`
    // query returns whichever popover is first in the DOM, so all three menus
    // silently reported the first one's geometry — a measurement bug that
    // looked exactly like three perfectly consistent menus.
    await page.evaluate(() => {
      for (const open of document.querySelectorAll("details[open]")) open.open = false;
    });
    await summary.first().click();
    await page
      .waitForSelector("details[open] .composer-menu-popover", { timeout: 8000 })
      .catch(() => {});
    await sleep(700); // let the fade-in-up entry settle before reading geometry

    const OPEN = "details[open] .composer-menu-popover";
    const surfaces = [
      [OPEN, OPEN, "menu card"],
      [".composer-menu-item", ".composer-menu-name", "option row / label"],
      [".composer-menu-desc", ".composer-menu-desc", "row description"],
      [".composer-menu-badge", ".composer-menu-badge", "badge on a row"],
      [".composer-menu-caption", ".composer-menu-caption", "menu caption"],
      [".composer-menu-footer", ".composer-menu-footer", "menu footer"],
    ];

    for (const [box, text, label] of surfaces) {
      const value = await page.evaluate(
        ([measureSource, rootSelector, boxSelector, textSelector]) =>
          // eslint-disable-next-line no-new-func
          new Function(`return ${measureSource}`)()(rootSelector, boxSelector, textSelector),
        [MEASURE, OPEN, box, text],
      );
      table.push({ menu: menu.name, surface: label, ...(value ?? { note: "absent" }) });
    }

    await page.screenshot({ path: join(EVIDENCE, `discovery-${menu.slug}.png`) });
    await page.keyboard.press("Escape").catch(() => {});
    await page.evaluate(() => {
      for (const open of document.querySelectorAll("details[open]")) open.open = false;
    });
    await sleep(400);
  }

  await browser.close();
  await api(`/api/v1/sessions/${encodeURIComponent(sid)}`, { method: "DELETE" }, token);
} finally {
  provider?.kill("SIGKILL");
  gateway?.kill("SIGKILL");
  vite?.kill("SIGKILL");
  if (providerUp) killPort(PROVIDER_PORT);
  if (gatewayUp) killPort(GATEWAY_PORT);
  if (viteUp) killPort(HARNESS_PORT);
  await sleep(300);
  rmSync(dir, { recursive: true, force: true });
}

const columns = ["menu", "surface", "fontSize", "lineHeight", "fontWeight", "letterSpacing", "padding", "gap", "radius", "minHeight", "height", "text"];
console.log("\n=== RENDERED MENU SURFACES (measured, not asserted) ===");
console.log(columns.join(" | "));
for (const row of table) {
  console.log(
    columns
      .map((column) => String(row[column] ?? (row.note ? `(${row.note})` : "-")))
      .join(" | "),
  );
}
console.log(`\nevidence: ${EVIDENCE}`);

// ── The ONE contract this probe gates.
//
// Everything above is discovery and asserts nothing on purpose. The exception
// Is the control-floor contract established for every control and that
// a menu row had escaped: the computed `min-height` must equal the ladder step
// exactly, and the RENDERED box must never fall below it.
//
// Both halves are needed. The first says the row declares the vocabulary; only
// the second catches the case that actually changes pixels — a row whose
// content later shrinks under the floor, where the floor silently grows it.
const FLOOR_STEP = 28;
const rows = table.filter((row) => row.surface === "option row / label" && row.minHeight);
const failures = [];
for (const row of rows) {
  if (row.minHeight !== `${FLOOR_STEP}px`) {
    failures.push(`${row.menu}: computed min-height ${row.minHeight}, expected ${FLOOR_STEP}px`);
  }
  if (row.height < FLOOR_STEP) {
    failures.push(`${row.menu}: rendered ${row.height}px is below the ${FLOOR_STEP}px floor`);
  }
}

if (rows.length === 0) {
  console.error("✗ no composer menu row was measured — the contract check found nothing");
  process.exit(1);
}
for (const row of rows) {
  console.log(`  ${row.menu}: computed min-height ${row.minHeight}, rendered ${row.height}px`);
}
if (failures.length > 0) {
  for (const failure of failures) console.error(`✗ ${failure}`);
  console.error("LIVE VALIDATION FAILED");
  process.exit(1);
}
console.log(`LIVE VALIDATION PASSED — ${rows.length} menu surfaces hold the ${FLOOR_STEP}px control floor`);