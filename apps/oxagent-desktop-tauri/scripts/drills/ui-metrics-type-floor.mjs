#!/usr/bin/env node
// Probe: the type floor in the RENDERED app (ui-metrics loop).
//
// `src/test/ui-metrics.test.js` proves the sheet declares no `font-size` under
// the ramp's floor, but happy-dom has no layout and no real CSS: it reads the
// source, not the pixels. This probe closes that gap the same way the loop doc
// requires — a rule reading `font-size: 9px` in the file is a hypothesis until
// the rendered box is measured.
//
// It drives the real app against a real gateway with the fake provider, waits
// for a live swarm child card so `.cc-role` (the weighted, letter-spaced role
// chip that sat below the floor) is on screen, then measures the computed
// `font-size` and the rendered box of every chip it can find. `.cc-role` is a
// flex item inside `.cc-card-head` (align-items: center), so lifting it a pixel
// grows the card head by a pixel — the probe asserts the growth stays inside a
// hair, which is what makes "it fits" a measurement rather than a hope.
//
// It also visits Analytics and measures the trend-axis labels when the seeded
// usage rollup renders any; an empty rollup SKIPs those rather than failing,
// because "no data" is a fixture state, not a defect.
//
// Ports are its own (provider/gateway/harness), so it never shares a lane with
// a running app gateway — 18789 stays untouched.

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12794);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18794);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5194);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;

const DRILLS = new URL(".", import.meta.url).pathname;
const APP_ROOT = new URL("../../", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;

// Evidence lives in the MAIN checkout's state dir, never in a cycle worktree:
// the worktree is deleted on merge proof and must not take the evidence with it.
const EVIDENCE =
  process.env.UI_METRICS_EVIDENCE_DIR ||
  join(REPO_ROOT, ".oxagent", "ui-metrics-evidence", "run-2");

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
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

const dir = mkdtempSync(join(tmpdir(), "oxagent-typefloor-"));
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
  check("fake provider is up", providerUp);
  if (!providerUp) throw new Error("own fake provider did not come up");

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
  check("isolated gateway is up", gatewayUp, gatewayErr.slice(-300));
  if (!gatewayUp) throw new Error("gateway did not come up");

  // The swarm roster needs a Small Brain for the child cards to name a role.
  const put = await api(
    "/api/v1/provider-config/providers/grug",
    {
      method: "PUT",
      body: JSON.stringify({
        name: "Grug",
        role: "small",
        base_url: `http://localhost:${PROVIDER_PORT}/v1`,
        model: "auto",
        provider_type: "local",
        api_mode: "chat_completions",
      }),
    },
    token,
  );
  check("grug small-brain profile upserted", put.ok, `HTTP ${put.status}`);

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
  check("dedicated harness is up", viteUp);
  if (!viteUp) throw new Error("vite harness did not come up");

  const create = await api(
    "/api/v1/sessions",
    { method: "POST", body: JSON.stringify({ title: "type-floor-probe" }) },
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
  await sleep(800);

  // ── Arm swarm, bootstrap the workspace, set the unattended child policy.
  await page.locator(".agents-pill > summary").click();
  await page.locator('.agents-pill [data-action="set-agents-mode"][data-value="swarm"]').click();
  await page.waitForSelector(".swarm-hint--warning", { timeout: 20000 }).catch(() => {});
  const bootstrapBtn = page.locator('[data-action="git-bootstrap"]');
  if (await bootstrapBtn.count()) {
    await bootstrapBtn.click();
    await page.waitForSelector('#modal button:has-text("Initialize Git")', { timeout: 15000 });
    await page.locator('#modal button:has-text("Initialize Git")').last().click();
    await sleep(1500);
  }
  await page.waitForSelector(".swarm-launch-bar", { timeout: 45000 });
  await page.locator('[data-action="swarm-settings"]').first().click();
  await page.waitForSelector('#modal[open] [data-action="swarm-approval-policy"]', { timeout: 15000 });
  await page.locator("#modal [data-action=\"swarm-approval-policy\"]").selectOption("unattended");
  await page.locator('#modal button[type="submit"]').click();
  await page.waitForSelector("#modal[open]", { state: "detached", timeout: 15000 });

  const draft = page.locator('textarea[data-input="draft"]');
  await draft.click();
  await draft.fill("swarm please delegate the patch note slow task");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();

  // ── Open the Command Center mid-wave and wait for the role chip to render.
  await page.locator('[data-action="command-window"]').first().click();
  await page.waitForSelector("#floatWindow-command", { timeout: 10000 });

  let measured = null;
  for (let i = 0; i < 60 && !measured; i += 1) {
    await sleep(500);
    measured = await page.evaluate(() => {
      const chip = document.querySelector("#floatWindow-command .cc-card--child .cc-role");
      if (!chip) return null;
      const head = chip.closest(".cc-card-head");
      const style = getComputedStyle(chip);
      const rect = chip.getBoundingClientRect();
      const headRect = head ? head.getBoundingClientRect() : null;
      return {
        text: chip.textContent.trim(),
        fontSize: style.fontSize,
        fontWeight: style.fontWeight,
        letterSpacing: style.letterSpacing,
        renderedWidth: Number(rect.width.toFixed(2)),
        renderedHeight: Number(rect.height.toFixed(2)),
        headHeight: headRect ? Number(headRect.height.toFixed(2)) : null,
        controlSm: getComputedStyle(document.documentElement)
          .getPropertyValue("--control-sm")
          .trim(),
      };
    });
    if (!measured) {
      await page
        .evaluate(() => document.querySelector('[data-action="command-refresh"]')?.click())
        .catch(() => {});
    }
  }

  check("a live swarm child card rendered its role chip", Boolean(measured), JSON.stringify(measured));
  if (measured) {
    console.log(`  measured .cc-role → ${JSON.stringify(measured)}`);
    check(
      ".cc-role renders at the ramp's floor, not below it",
      measured.fontSize === "10px",
      `computed font-size ${measured.fontSize}`,
    );
    check(
      "the chip fits inside its card-head row instead of inflating it",
      // The real contract, measured rather than guessed. A first pass here
      // asserted an absolute chip height and the probe caught the guess: the
      // chip renders 18.5px (a 10px face on the sheet's ~1.45 line box, plus
      // its declared 2px padding), not the ~15px the number assumed. What
      // actually matters is that the chip does not push its row taller than
      // the control ladder's own step — so that is what is asserted, with the
      // ladder value read live off :root so the two can never drift apart.
      measured.renderedHeight <= measured.headHeight &&
        measured.headHeight <= Number.parseFloat(measured.controlSm) + 0.5,
      `chip ${measured.renderedHeight}px in a ${measured.headHeight}px head, --control-sm ${measured.controlSm}`,
    );
    await page.screenshot({ path: join(EVIDENCE, "after-cc-role-command-center.png") });
    console.log(`  screenshot: ${join(EVIDENCE, "after-cc-role-command-center.png")}`);
  }

  // ── Analytics trend-axis labels, when the rollup has any to draw.
  await page.evaluate(() => {
    const tab = document.querySelector('[data-tab="analytics"], .rail-item[data-target="analytics"]');
    tab?.click();
  });
  await sleep(2500);
  const axes = await page.evaluate(() =>
    [...document.querySelectorAll(".usage-trend-axis")]
      .slice(0, 12)
      .map((el) => ({
        text: el.textContent.trim().slice(0, 12),
        fontSize: getComputedStyle(el).fontSize,
      })),
  );
  if (axes.length > 0) {
    console.log(`  measured .usage-trend-axis (${axes.length}) → ${JSON.stringify(axes.slice(0, 3))}`);
    check(
      "every trend-axis label renders at or above the floor",
      axes.every((axis) => Number.parseFloat(axis.fontSize) >= 10),
      JSON.stringify(axes.filter((a) => Number.parseFloat(a.fontSize) < 10)),
    );
    await page.screenshot({ path: join(EVIDENCE, "after-usage-trend-axis.png") });
  } else {
    console.log("  .usage-trend-axis SKIP — the isolated rollup drew no axis labels (fixture state, not a defect)");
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

const failed = results.filter((r) => !r.ok).length;
console.log(JSON.stringify({ probe: "ui-metrics-type-floor", checks: results.length, failed }));
if (failed) {
  console.error("LIVE VALIDATION FAILED");
  process.exit(1);
}
console.log("LIVE VALIDATION PASSED");