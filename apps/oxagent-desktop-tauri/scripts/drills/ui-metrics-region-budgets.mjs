#!/usr/bin/env node
// Discovery probe: how big is each REGION, at each width?
// (ui-metrics loop, — the §2 Measure step for the area-budgets card.)
//
// Three cycles in, this repo has no documented region budget: nothing states
// how wide the sidebar may be, how long a transcript line should run, or what
// the composer owes the viewport. This probe MEASURES them, at the three widths
// the loop treats as real (1120 = the app's minimum window from
// tauri.conf.json, 1440 = the default, 1920 = a large display), and prints one
// row per region per width.
//
// It asserts nothing on purpose — a budget is a decision, and a probe that
// fails because a region is 236px wide teaches nothing and stops the run. Its
// output is the evidence a budget card cites.
//
// Region selectors are the ones the loop doc names: rail, sidebar, transcript,
// composer, dock/side panel, and the overlays (modal, popover, float window).
// A region that is absent at a given width is reported as absent rather than
// guessed at.

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12796);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18796);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5196);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;
const WIDTHS = [1120, 1440, 1920];

const DRILLS = new URL(".", import.meta.url).pathname;
const APP_ROOT = new URL("../../", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;
const EVIDENCE =
  process.env.UI_METRICS_EVIDENCE_DIR ||
  join(REPO_ROOT, ".oxagent", "ui-metrics-evidence", "run-4");

const REGIONS = [
  ["app shell", ".app-shell"],
  ["rail", ".rail, .sidebar-rail, nav.rail"],
  ["thread sidebar", "#threadSidebar, .thread-sidebar"],
  ["thread search", '#threadSidebar input[data-input="search"]'],
  ["transcript pane", "#transcript"],
  ["transcript bubble", "#transcript .bubble, #transcript article"],
  ["composer", ".composer, form[data-form='send-message']"],
  ["composer draft", 'textarea[data-input="draft"]'],
  ["composer footer", ".composer-footer, .composer .foot"],
  ["run activity strip", ".run-activity, [data-run-activity]"],
  ["side dock", ".side-panel, [data-side-panel], #sidePanel"],
  ["float window", '[data-float-window], .float-window'],
  ["modal", "#modal, .modal"],
  ["popover (open menu)", "details[open] .composer-menu-popover"],
];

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

// One measurement per selector: the first match wins, and the result carries
// which selector actually resolved so a stale selector shows up in the table
// instead of silently reading as "absent".
const MEASURE = `(selectors) => {
  for (const selector of selectors) {
    const element = document.querySelector(selector);
    if (!element) continue;
    const rect = element.getBoundingClientRect();
    if (rect.width === 0 && rect.height === 0) continue;
    return {
      selector,
      width: Math.round(rect.width),
      height: Math.round(rect.height),
      left: Math.round(rect.left),
    };
  }
  return null;
}`;

const dir = mkdtempSync(join(tmpdir(), "oxagent-regions-"));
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

const rows = [];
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
  let gatewayErr = "";
  gateway.stderr.on("data", (d) => {
    gatewayErr += d;
  });
  for (let i = 0; i < 60 && !gatewayUp; i += 1) {
    gatewayUp = await fetch(`${GATEWAY}/health`)
      .then((r) => r.ok)
      .catch(() => false);
    await sleep(250);
  }
  if (!gatewayUp) {
    // Carry the gateway's own stderr into the throw: "did not come up" alone
    // made a transient bind race indistinguishable from a real config fault,
    // and cost a cycle deciding which one it was.
    throw new Error(`gateway did not come up: ${gatewayErr.slice(-500) || "(no stderr)"}`);
  }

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
    { method: "POST", body: JSON.stringify({ title: "area-budgets" }) },
    token,
  );
  const { session_id: sid } = await create.json();

  const browser = await chromium.launch({ headless: true });

  for (const width of WIDTHS) {
    const page = await browser.newPage({ viewport: { width, height: 900 } });
    await page.addInitScript(
      ({ token: drillToken, sessionId }) => {
        localStorage.setItem("oxagent.gatewayToken", drillToken);
        localStorage.setItem("oxagent.selectedSession", sessionId);
      },
      { token, sid },
    );
    await page.goto(`http://127.0.0.1:${HARNESS_PORT}/`, { waitUntil: "domcontentloaded" });
    await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
    await sleep(900);

    // One popover open, so the overlay row has something to read at this width.
    await page
      .locator(".composer-overflow > summary")
      .first()
      .click()
      .catch(() => {});
    await sleep(600);

    for (const [label, selectorList] of REGIONS) {
      const selectors = selectorList.split(",").map((part) => part.trim());
      const value = await page.evaluate(
        ([measureSource, list]) =>
          // eslint-disable-next-line no-new-func
          new Function(`return ${measureSource}`)()(list),
        [MEASURE, selectors],
      );
      // The measured object also carries a `width` key, so the viewport width is
      // recorded under `viewport` — sharing the name made every ABSENT region
      // print the viewport width in the width column, which reads as a
      // measurement that never happened.
      rows.push({ viewport: width, region: label, ...(value ?? { note: "absent" }) });
    }

    await page.screenshot({ path: join(EVIDENCE, `regions-${width}.png`) });
    await page.close();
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

console.log("\n=== REGION SIZES (measured, not asserted) ===");
console.log("viewport | region | selector | w | h | left");
for (const row of rows) {
  console.log(
    [
      row.viewport,
      row.region,
      row.selector ?? "-",
      row.width ?? "-",
      row.height ?? "-",
      row.left ?? "-",
    ].join(" | "),
  );
}
console.log(`\nevidence: ${EVIDENCE}`);