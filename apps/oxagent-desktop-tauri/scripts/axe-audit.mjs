#!/usr/bin/env node
// One-command accessibility audit for the rendered desktop UI.
//
// Runs axe-core (WCAG 2.x rule set) over the surface matrix (incl. the forced
// error-banner surface) — chat (empty transcript + populated session + forced error banner),
// benchmarks, analytics, and the providers modal, in dark and light themes —
// against the real rendered app served by the vite dev harness. Prints a
// per-surface violation table and exits 1 when any surface has violations, so
// it can gate an accessibility re-measure.
//
// Requirements:
//   - A gateway the harness can reach (default http://127.0.0.1:18900 — the
//     isolated-lane port make-isolated-config.sh derives, never the operator
//     default 18789; override OXAGENT_GATEWAY_URL — the same env vite.config.js
//     reads). For a true cold-start surface use an isolated config + fresh DB,
//     e.g. `oxagent gateway start -c /tmp/oxagent-audit/config.toml`.
//   - The gateway token via OXAGENT_GATEWAY_TOKEN (required; no default —
//     OXAGENT_GATEWAY_TOKEN).
//   - A chromium binary for playwright-core (`npx playwright-core install
//     chromium` — downloaded once to the ms-playwright cache; the script prints
//     the hint when it can't launch).
//
//   - The vite dev harness is auto-started on 127.0.0.1:5173 (OXMARK_HARNESS_PORT)
//     when it isn't already running, and killed when this script exits. Where it
//     lives is resolved from OXMARK_HARNESS_URL first, then OXMARK_HARNESS_PORT;
//     the run reports the resolved URL, its source, and the stylesheets the page
//     loaded, so "which worktree did this audit?" is answerable from the output. A throwaway
// session is created for the populated surface and deleted afterwards.
//
// Usage:
//   npm run audit:a11y            # human summary + exit code
//   npm run audit:a11y -- --json  # machine-readable JSON (ledger evidence)

import { readFileSync } from "node:fs";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { chromium } from "playwright-core";

const APP_ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const GATEWAY_URL = process.env.OXAGENT_GATEWAY_URL || "http://127.0.0.1:18900";
const TOKEN = process.env.OXAGENT_GATEWAY_TOKEN || (() => { throw new Error("OXAGENT_GATEWAY_TOKEN is required — the gateway no longer has a default token. Derive an isolated config with scripts/make-isolated-config.sh and export OXAGENT_GATEWAY_TOKEN from its output."); })();
// OXMARK_HARNESS_URL is accepted for parity with the drills' lib.mjs (which
// keys on URL, not port); OXMARK_HARNESS_PORT remains the CI-invoked form.
// PRECEDENCE: URL wins. Both are common in a shell that sources a lane env, and
// a stray URL then silently overrides a per-run PORT — which once made this
// gate audit ANOTHER worktree's stylesheet while reporting its own filename.
// The report therefore names the harness it used, where that came from, and the
// stylesheets the page actually loaded; a conflict between the two envs is
// printed to stderr rather than absorbed.
const HARNESS_PORT = process.env.OXMARK_HARNESS_PORT || "5173";
const HARNESS_URL_SOURCE = process.env.OXMARK_HARNESS_URL
  ? "OXMARK_HARNESS_URL"
  : process.env.OXMARK_HARNESS_PORT
    ? "OXMARK_HARNESS_PORT"
    : "default (5173)";
const HARNESS_URL = process.env.OXMARK_HARNESS_URL || `http://127.0.0.1:${HARNESS_PORT}/`;
if (process.env.OXMARK_HARNESS_URL && process.env.OXMARK_HARNESS_PORT
  && !HARNESS_URL.includes(`:${process.env.OXMARK_HARNESS_PORT}`)) {
  console.error(
    `axe-audit: OXMARK_HARNESS_PORT=${process.env.OXMARK_HARNESS_PORT} is IGNORED — `
    + `OXMARK_HARNESS_URL=${HARNESS_URL} wins. Auditing that harness; if you meant the port, unset the URL.`
  );
}
// Empty-benchmarks mode: audit the zero-benchmarks onboarding surface instead
// of the kebab/scorecard surfaces (which need a seeded benchmark). CI runs a
// second benchmark-less gateway for exactly this; the seeded run keeps its 21.
const EMPTY_MODE = process.env.OXMARK_AUDIT_MODE === "empty-benchmarks";
// Coverage contract: every surface the matrix intends to audit must actually
// be audited. The per-surface liveness guards catch a missing ELEMENT, but a
// DELETED audit block would shrink coverage without any failure — this set is
// the registration list. Add to the mode's list when adding a surface; the
// gate fails loudly when the audited set drifts either way.
// Accent families restyle every surface through [data-accent], and the
// Per-family primary fills derive their own contrast.
// The matrix audits only the active family on the base surfaces, so the two
// Settings-adjacent modals get a per-family sweep on top — the gate that
// keeps the derived fills honest. Light theme only: theme.test.js pins the
// dark-theme ratios at the token level.
const ACCENT_FAMILIES = ["blue", "purple", "pink", "red", "green", "graphite"];
const accentFamilySurfaces = () =>
  ACCENT_FAMILIES.flatMap((family) => [
    `connection form (${family}, light)`,
    `session-settings modal (${family}, light)`,
  ]);

const EXPECTED_SURFACES = {
  seeded: [
    "chat-empty (dark)", "chat-populated (dark)", "chat-populated (light)",
    "benchmarks (light)", "benchmark card kebab (light)", "benchmark scorecard (light)",
    "analytics (light)", "providers modal (light)", "connection form (light)",
    "session-settings modal (light)", "inspector (light)", "terminal (light)",
    "context menu (light)", "delete-confirm modal (light)", "gear menu (light)",
    "context menu (dark)", "gear menu (dark)",
    "error banner (dark)", "error banner (light)",
    "onboarding setup (dark)", "onboarding setup (light)",
    "error toast (dark)", "error toast (light)",
    ...accentFamilySurfaces(),
  ],
  empty: [
    "chat-empty (dark)", "chat-populated (dark)", "chat-populated (light)",
    "benchmarks (light)", "benchmark welcome (light)", "benchmark welcome (dark)",
    "analytics (light)", "providers modal (light)", "connection form (light)",
    "session-settings modal (light)", "inspector (light)", "terminal (light)",
    "context menu (light)", "delete-confirm modal (light)", "gear menu (light)",
    "context menu (dark)", "gear menu (dark)",
    "error banner (dark)", "error banner (light)",
    "onboarding setup (dark)", "onboarding setup (light)",
    "error toast (dark)", "error toast (light)",
    ...accentFamilySurfaces(),
  ],
};
const json = process.argv.includes("--json");
// The first audited page's stylesheet hrefs — the harness fingerprint the
// report prints (see audit()).
const loadedStylesheets = [];

// axe-core ships as an app devDependency; inject its source into the page.
const AXE_SOURCE = readFileSync(join(APP_ROOT, "node_modules", "axe-core", "axe.min.js"), "utf8");

async function waitFor(url, tries = 60) {
  for (let i = 0; i < tries; i++) {
    try {
      const res = await fetch(url);
      if (res.ok) return true;
    } catch {
      // not up yet
    }
    await new Promise((r) => setTimeout(r, 500));
  }
  return false;
}

// The harness proxies /__tauri_gateway → the gateway (vite.config.js), so the
// script talks to the gateway directly (API) and lets the page talk through the
// proxy. Both must be reachable before auditing.
async function probeGateway() {
  const res = await fetch(`${GATEWAY_URL}/health`).catch(() => null);
  if (!res || !res.ok) {
    throw new Error(
      `Gateway not reachable at ${GATEWAY_URL}. Start one first, e.g.\n` +
      `  oxagent gateway start -c <config>` +
      (process.env.OXAGENT_GATEWAY_URL ? "" : " (or set OXAGENT_GATEWAY_URL)")
    );
  }
}

function startHarness() {
  const child = spawn("npm", ["run", "web:dev"], {
    cwd: APP_ROOT,
    stdio: ["ignore", "pipe", "pipe"],
  });
  return child;
}

async function audit(page) {
  await page.addScriptTag({ content: AXE_SOURCE });
  // Record the stylesheets this page really loaded: the cheapest fingerprint of
  // WHICH harness (and therefore which worktree's CSS) is under audit.
  if (!loadedStylesheets.length) {
    loadedStylesheets.push(...(await page.evaluate(() =>
      [...document.styleSheets].map((sheet) => sheet.href || "(inline)"))));
  }
  return page.evaluate(async () => {
    const r = await axe.run(document, { resultTypes: ["violations"] });
    return r.violations.map((v) => ({
      id: v.id,
      impact: v.impact,
      help: v.help,
      nodes: v.nodes.length,
      samples: v.nodes.slice(0, 2).map((n) => n.html.slice(0, 140)),
    }));
  });
}

// Liveness guard: assert the surface's key element actually rendered before
// auditing — a surface that silently fails to render would report 0
// violations forever (pattern introduced with the delete-confirm surface).
async function assertSurface(page, selector, label) {
  const found = await page.evaluate((sel) => !!document.querySelector(sel), selector);
  if (!found) {
    throw new Error(`axe-audit: ${label} did not render (missing ${selector}) — surface is not live`);
  }
}

// Wait for a surface to render before auditing it, requiring STABLE presence:
// the element must be there across consecutive polls, not just once. Auditing
// at the earliest render moment caught a transient pre-settle state in the
// chat-empty surface (a contrast pair that flipped 3/4 runs at first paint
// but is a steady 5.25:1 — the sidebar's --faint on the semi-transparent
// --panel over the shell background). Same stability pattern the sidebar-scale
// drill uses; also makes the gate robust on slow runners (fixed sleeps would
// false-fail instead).
async function waitForSurface(page, selector, label, { timeoutMs = 15000, intervalMs = 250, stablePolls = 3 } = {}) {
  const deadline = Date.now() + timeoutMs;
  let stable = 0;
  while (Date.now() < deadline) {
    const found = await page.evaluate((sel) => !!document.querySelector(sel), selector);
    stable = found ? stable + 1 : 0;
    if (stable >= stablePolls) return;
    await page.waitForTimeout(intervalMs);
  }
  throw new Error(`axe-audit: ${label} did not render stably within ${timeoutMs}ms (missing ${selector}) — surface is not live`);
}

// Theme toggle lives in the Settings modal (gear menu → Settings → Basic →
// Appearance segment control). The old path clicked a `[data-action="toggle-theme"]`
// element that no longer exists anywhere in the app (the gear menu was slimmed
// in #707) — every "(light)" surface since then actually audited DARK. This
// version drives the real control and LIVENESS-CHECKS the result: if the
// document theme did not flip, throw rather than silently auditing the wrong
// theme under a mislabeled surface.
async function setTheme(page, target) {
  await page.evaluate(() => {
    document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]')?.click();
  });
  await page.waitForTimeout(300);
  await page.evaluate(() => {
    const item = [...document.querySelectorAll('[data-action="settings"]')].find((b) => b.hasAttribute("data-menu-item"));
    item?.click();
  });
  await page.waitForTimeout(600);
  await page.evaluate(() => {
    // The Appearance card is on the Basic tab; a prior surface may have left
    // the modal on Advanced.
    document.querySelector('[data-action="settings-tab"][data-tab="basic"]')?.click();
  });
  await page.waitForTimeout(300);
  await page.evaluate((target) => {
    document.querySelector(`[data-action="set-theme"][data-theme="${target}"]`)?.click();
  }, target);
  await page.waitForTimeout(600);
  const theme = await page.evaluate(() => document.documentElement.dataset.theme);
  if (theme !== target) {
    throw new Error(`setTheme("${target}") failed — dataset.theme is "${theme}". The surfaces after this point would audit the wrong theme.`);
  }
  await page.evaluate(() => {
    document.querySelector('[data-action="close-modal"]')?.click();
  });
  await page.waitForTimeout(400);
}

async function toggleTheme(page) {
  await setTheme(page, "light");
}

async function main() {
  await probeGateway();
  let harness = null;
  // Pre-check window is 10s (was 3s): a harness that is still cold-booting
  // (npm run web:dev on a fresh CI checkout takes ~5-8s) answers nothing at
  // 3s, so the audit spawned a SECOND vite — which auto-increments to another
  // port and gets killed on exit while the real harness orphans itself on
  // 5173 with the audit's env baked into its proxy. Longer window = the
  // booting harness is detected and no duplicate is ever spawned.
  if (!(await waitFor(HARNESS_URL, 20))) {
    harness = startHarness();
    if (!(await waitFor(HARNESS_URL, 60))) {
      harness.kill();
      throw new Error(`Vite dev harness did not come up at ${HARNESS_URL}`);
    }
  }

  let browser;
  try {
    // Headed locally (a display exists) so failures can be screenshotted and
    // inspected; headless on CI where there is no X server — a headed launch
    // there hangs the job forever (first dispatch run, 31347411242, proved
    // it). Headless launches on the ubuntu runner additionally disable the
    // sandbox and shm to avoid the classic CI hang (dispatches 31351353501 +
    // 31356519953 both stalled on the audit step with the gateways green).
    const headless = !process.env.DISPLAY;
    browser = await chromium.launch({
      headless,
      ...(headless
        ? { chromiumSandbox: false, args: ["--disable-dev-shm-usage", "--disable-gpu"] }
        : {}),
    });
  } catch (e) {
    throw new Error(
      `Playwright could not launch chromium: ${e.message.split("\n")[0]}\n` +
      `Install the browser once: npx playwright-core install chromium`
    );
  }

  const surfaces = [];
  let throwawaySessionId = null;
  try {
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    await page.addInitScript((token) => {
      localStorage.setItem("oxagent.gatewayToken", token);
      localStorage.removeItem("oxagent.selectedSession");
    }, TOKEN);

    // Fail fast on a proxy targeting the wrong gateway (the drills' guard from
    // #331): the page's API calls flow through the vite /__tauri_gateway proxy
    // whose target is fixed at server start. Probe it with the audit token —
    // a stale OXAGENT_GATEWAY_URL 401s every app-side call while this script's
    // direct fetches succeed, which would otherwise audit an error-banner app
    // as clean.
    await page.goto(HARNESS_URL, { waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    const proxyCheck = await page.evaluate(async (token) => {
      try {
        const res = await fetch(location.origin + "/__tauri_gateway/api/v1/info", {
          headers: { Authorization: `Bearer ${token}` },
        });
        return { status: res.status, body: (await res.text()).slice(0, 200) };
      } catch (e) {
        return { status: 0, body: String(e) };
      }
    }, TOKEN);
    if (proxyCheck.status !== 200) {
      throw new Error(
        `axe-audit: harness proxy rejected the audit token (HTTP ${proxyCheck.status}): ${proxyCheck.body.slice(0, 120)} — ` +
        `the vite harness targets OXAGENT_GATEWAY_URL (fixed at server start); restart it without the override ` +
        `so /__tauri_gateway proxies ${GATEWAY_URL}, or set OXAGENT_GATEWAY_URL to match the harness.`
      );
    }

    // 1. Empty transcript, dark theme.
    await page.goto(HARNESS_URL, { waitUntil: "domcontentloaded" });
    await waitForSurface(page, ".rail-section-list.threads", "chat-empty");
    surfaces.push({ surface: "chat-empty (dark)", violations: await audit(page) });

    // 2. Populated session, dark theme: create a throwaway thread and select it.
    const created = await fetch(`${GATEWAY_URL}/api/v1/sessions`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}` },
      body: JSON.stringify({ title: "A11y audit session" }),
    }).then((r) => r.json());
    throwawaySessionId = created.session_id || null;
    await page.reload();
    await waitForSurface(page, ".thread-card", "chat-populated");
    await page.evaluate(() => {
      const cards = [...document.querySelectorAll('[data-action="select-session"]')];
      // The throwaway session is the newest; the sidebar sorts newest first.
      cards[0]?.click();
    });
    await page.waitForTimeout(1200);
    await assertSurface(page, ".thread-card", "chat-populated");
    surfaces.push({ surface: "chat-populated (dark)", violations: await audit(page) });

    // 3. Light theme: populated chat.
    await toggleTheme(page);
    await assertSurface(page, ".thread-card", "chat-populated (light)");
    surfaces.push({ surface: "chat-populated (light)", violations: await audit(page) });

    // 4. Benchmarks + analytics, light.
    await page.evaluate(() => {
      document.querySelector('[data-action="center-tab"][data-tab="benchmarks"]')?.click();
    });
    await page.waitForTimeout(800);
    await assertSurface(page, '[data-tab="benchmarks"][aria-pressed="true"]', "benchmarks");
    surfaces.push({ surface: "benchmarks (light)", violations: await audit(page) });

    // 4a. Benchmark welcome/onboarding, light — the zero-benchmarks state
    // ("Create your first benchmark" + the three starter CTAs). A seeded
    // gateway never renders it, so it only gets a gate when audited against a
    // benchmark-less gateway (OXMARK_AUDIT_MODE=empty-benchmarks; CI runs a
    // second gateway for exactly this).
    if (EMPTY_MODE) {
      await assertSurface(page, ".benchmark-welcome", "benchmark welcome");
      const welcomeLive = await page.evaluate(() => {
        const w = document.querySelector(".benchmark-welcome");
        return !!w && w.querySelectorAll("button").length >= 3;
      });
      if (!welcomeLive) throw new Error("benchmark welcome did not render its CTAs — surface is not live");
      surfaces.push({ surface: "benchmark welcome (light)", violations: await audit(page) });
      // Dark twin: the welcome cards invert button.primary's fill per theme,
      // so the ink contrast must be re-checked on dark's light capsule — the
      // Light-only matrix missed exactly that defect.
      await setTheme(page, "dark");
      await assertSurface(page, ".benchmark-welcome", "benchmark welcome (dark)");
      surfaces.push({ surface: "benchmark welcome (dark)", violations: await audit(page) });
      await setTheme(page, "light");
      if (!json) console.log("axe-audit: empty-benchmarks mode — skipping kebab/scorecard surfaces (no benchmarks seeded)");
    } else {
      // 4b. Benchmark card-kebab menu, light — the per-card overflow menu
      // (#344 gave it role=menu/menuitem) opens only on a kebab click, so the
      // matrix never audited it. Needs at least one benchmark definition in the
      // gateway DB (CI seeds oxmark-14); the liveness guard fails the gate if
      // the seed is missing instead of false-greening an empty panel.
      await page.evaluate(() => {
        document.querySelector('[data-action="toggle-card-menu"]')?.click();
      });
      await page.waitForTimeout(500);
      await assertSurface(page, '[data-action="toggle-card-menu"]', "benchmark kebab trigger");
      const kebabOpen = await page.evaluate(() => {
        const menu = document.querySelector('[data-action="toggle-card-menu"]')?.closest(".menu-wrap")?.querySelector('.overflow-menu[role="menu"]');
        return !!menu && menu.querySelectorAll("[data-menu-item]").length > 0;
      });
      if (!kebabOpen) throw new Error("card-kebab menu did not open — surface is not live");
      surfaces.push({ surface: "benchmark card kebab (light)", violations: await audit(page) });
      await page.keyboard.press("Escape");
      await page.waitForTimeout(300);

      // 4c. Benchmark scorecard, light — the per-run detail (14 task-result
      // rows, scoring, verification) opens only from a run card. Needs at least
      // one completed run in the gateway DB (CI runs oxmark-14 against the fake
      // provider); the liveness guard fails the gate if the seed is missing.
      // Assert the trigger before clicking — the detail view replaces the
      // panel, so the button disappears once the scorecard opens.
      await assertSurface(page, '[data-action="scorecard"]', "scorecard trigger");
      await page.evaluate(() => {
        document.querySelector('[data-action="scorecard"]')?.click();
      });
      await page.waitForTimeout(1000);
      const scorecardLive = await page.evaluate(() => document.querySelectorAll(".task-result").length > 0);
      if (!scorecardLive) throw new Error("scorecard did not render task results — surface is not live");
      surfaces.push({ surface: "benchmark scorecard (light)", violations: await audit(page) });
      await page.evaluate(() => {
        document.querySelector('[data-action="back-to-lab"]')?.click();
      });
      await page.waitForTimeout(600);
    }
    await page.evaluate(() => {
      document.querySelector('[data-action="center-tab"][data-tab="analytics"]')?.click();
    });
    await page.waitForTimeout(900);
    await assertSurface(page, '[data-tab="analytics"][aria-pressed="true"]', "analytics");
    surfaces.push({ surface: "analytics (light)", violations: await audit(page) });

    // 5. Providers modal, light.
    await page.evaluate(() => {
      const gear = document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]');
      gear?.click();
    });
    await page.waitForTimeout(300);
    await page.evaluate(() => {
      const item = [...document.querySelectorAll('[data-action="providers"]')].find((b) => b.hasAttribute("data-menu-item"));
      item?.click();
    });
    await page.waitForTimeout(800);
    await assertSurface(page, 'form[data-form="provider"], form[data-form="connection"]', "providers modal");
    surfaces.push({ surface: "providers modal (light)", violations: await audit(page) });

    // 5b. Add Shared Connection form, light — a distinct modal surface (name/
    // base URL/API key + Detect Models + datalist) the providers-modal audit
    // never opened. The new-connection button lives in the open modal.
    await page.evaluate(() => {
      document.querySelector('[data-action="new-connection"]')?.click();
    });
    await page.waitForTimeout(600);
    await assertSurface(page, 'form[data-form="connection"]', "connection form");
    const connLive = await page.evaluate(() => {
      const form = document.querySelector('form[data-form="connection"]');
      return !!form && !!form.querySelector('[name="base_url"]') && !!form.querySelector('[name="display_name"]');
    });
    if (!connLive) throw new Error("connection form did not render — surface is not live");
    surfaces.push({ surface: "connection form (light)", violations: await audit(page) });
    await page.keyboard.press("Escape");
    await page.waitForTimeout(400);

    // 6. Session Settings modal, light — opened from the active thread card's
    // kebab (the thread menu lives on the sidebar row).
    await page.evaluate(() => {
      document.querySelector('[data-action="center-tab"][data-tab="chat"]')?.click();
    });
    await page.waitForTimeout(700);
    await page.evaluate(() => {
      document.querySelector(".thread-card.active .thread-card-kebab [data-action='open-thread-menu']")?.click();
    });
    await page.waitForTimeout(300);
    await page.evaluate(() => {
      document.querySelector('#threadContextMenu [data-action="session-settings"]')?.click();
    });
    // The settings form loads per-session values over the gateway — give the
    // async fill time to land before auditing.
    await page.waitForTimeout(1200);
    await assertSurface(page, ".settings-list", "session-settings modal");
    surfaces.push({ surface: "session-settings modal (light)", violations: await audit(page) });
    await page.keyboard.press("Escape");
    await page.waitForTimeout(400);

    // 6b. Accent-family sweep, both Settings-adjacent modals, light — the
    // accent picker restyles everything through [data-accent] and the base
    // surfaces above audit only the active family. Stamp each family the way
    // applyAccent would and audit the connection form + session-settings
    // modal: the per-family primary fills derive their own contrast (cycle
    // 32) and this sweep is the gate that keeps them honest. Light only —
    // theme.test.js pins the dark ratios at the token level.
    for (const family of ACCENT_FAMILIES) {
      await page.evaluate((f) => {
        document.documentElement.dataset.accent = f;
      }, family);
      await page.waitForTimeout(200);
      await page.evaluate(() => {
        document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]')?.click();
      });
      await page.waitForTimeout(300);
      await page.evaluate(() => {
        [...document.querySelectorAll('[data-action="providers"]')]
          .find((b) => b.hasAttribute("data-menu-item"))?.click();
      });
      await page.waitForTimeout(600);
      await assertSurface(page, 'form[data-form="provider"], form[data-form="connection"]', `providers modal (${family})`);
      await page.evaluate(() => {
        document.querySelector('[data-action="new-connection"]')?.click();
      });
      await page.waitForTimeout(500);
      await assertSurface(page, 'form[data-form="connection"]', `connection form (${family})`);
      surfaces.push({ surface: `connection form (${family}, light)`, violations: await audit(page) });
      await page.keyboard.press("Escape");
      await page.waitForTimeout(300);
      await page.evaluate(() => {
        document.querySelector('[data-action="center-tab"][data-tab="chat"]')?.click();
      });
      await page.waitForTimeout(500);
      await page.evaluate(() => {
        document.querySelector(".thread-card.active .thread-card-kebab [data-action='open-thread-menu']")?.click();
      });
      await page.waitForTimeout(300);
      await page.evaluate(() => {
        document.querySelector('#threadContextMenu [data-action="session-settings"]')?.click();
      });
      await page.waitForTimeout(1200);
      await assertSurface(page, ".settings-list", `session-settings modal (${family})`);
      surfaces.push({ surface: `session-settings modal (${family}, light)`, violations: await audit(page) });
      await page.keyboard.press("Escape");
      await page.waitForTimeout(300);
    }
    // Later surfaces audit the base family — restore what the picker had.
    await page.evaluate(() => {
      document.documentElement.dataset.accent = "orange";
    });
    await page.waitForTimeout(200);

    // 7. Project Explorer (inspector), light. The explorer lives in the
    // right dock: the chat header's panel toggle opens the dock on its
    // launcher grid, and the Explorer card opens the tab (fetching the
    // tree on first open). The old sidebar-mode toggle is gone — the
    // sidebar is threads-only now.
    await page.evaluate(() => {
      document.querySelector('[data-action="toggle-side-panel"]')?.click();
    });
    await page.waitForTimeout(600);
    await page.evaluate(() => {
      document.querySelector('[data-action="open-panel-tab"][data-panel-type="explorer"]')?.click();
    });
    await page.waitForTimeout(1500);
    await assertSurface(page, ".explorer-tree, .explorer-empty", "inspector");
    surfaces.push({ surface: "inspector (light)", violations: await audit(page) });

    // 8. Terminal chrome, light. The xterm viewport itself is a canvas (out of
    // axe's text scope) — this audits the chrome around it.
    await page.evaluate(() => {
      document.querySelector('[data-action="toggle-terminal"]')?.click();
    });
    await page.waitForTimeout(1000);
    await assertSurface(page, ".terminal-chrome", "terminal");
    surfaces.push({ surface: "terminal (light)", violations: await audit(page) });

    // 9. Thread-card context menu, light — the right-click menu renders only
    // on a real right-click, so the matrix never saw it. It failed
    // aria-required-children (bare buttons under role=menu) + region (body-
    // appended, outside any landmark) — fixed with role=menuitem on the items
    // and mounting inside <main>. Step 7 left the explorer dock open, so
    // close it via the same header toggle — thread cards live in the
    // threads-only sidebar, and the dock would cover them.
    await page.evaluate(() => {
      document.querySelector('[data-action="toggle-side-panel"]')?.click();
    });
    await page.waitForTimeout(600);
    await page.evaluate(() => {
      const card = document.querySelector('[data-context="thread"] .thread-card-body');
      card?.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 120, clientY: 120 }));
    });
    await page.waitForTimeout(600);
    await assertSurface(page, '[role="menu"]', "context menu");
    surfaces.push({ surface: "context menu (light)", violations: await audit(page) });

    // 9b. Destructive-confirm modal, light — clicking Delete Thread closes the
    // menu and renders the confirmModal ("Delete thread?" with Cancel / Delete).
    // The context-menu surface was gated but the confirm it leads to never was.
    await page.evaluate(() => {
      document.querySelector('[data-action="delete-session"]')?.click();
    });
    await page.waitForTimeout(600);
    // Liveness guard: a surface that silently fails to render would report 0
    // violations forever — assert the confirm modal actually opened.
    const confirmOpen = await page.evaluate(() => !!document.querySelector('form[data-form="confirm"]'));
    if (!confirmOpen) throw new Error("delete-confirm modal did not open — surface is not live");
    surfaces.push({ surface: "delete-confirm modal (light)", violations: await audit(page) });
    // Cancel (never confirm) so the throwaway session survives for cleanup.
    await page.evaluate(() => {
      document.querySelector('[data-action="close-modal"]')?.click();
    });
    await page.waitForTimeout(300);
    await page.keyboard.press("Escape");
    await page.waitForTimeout(300);

    // 9c. Gear menu, light — the click-triggered app menu (menuOpen) renders
    // through the same #threadContextMenu machinery as the thread context
    // menu (#322) but with its own item set (Settings/Providers/theme/
    // shortcuts) that the thread-menu surface never audited.
    await page.evaluate(() => {
      document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]')?.click();
    });
    await page.waitForTimeout(600);
    // Distinguish from the thread menu: the gear set always carries the
    // settings item.
    await assertSurface(page, '[data-action="settings"][data-menu-item]', "gear menu");
    surfaces.push({ surface: "gear menu (light)", violations: await audit(page) });
    await page.keyboard.press("Escape");
    await page.waitForTimeout(300);

    // 9d. Context menu + gear menu, DARK — both menus previously only ever
    // got light coverage; the soak run audited them dark only by accident
    // (via the broken theme toggle) and they failed there. Audit both themes
    // deliberately so a dark-only contrast regression can't hide again.
    await setTheme(page, "dark");
    await page.evaluate(() => {
      const card = document.querySelector('[data-context="thread"] .thread-card-body');
      card?.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 120, clientY: 120 }));
    });
    await page.waitForTimeout(600);
    await assertSurface(page, '[role="menu"]', "context menu (dark)");
    surfaces.push({ surface: "context menu (dark)", violations: await audit(page) });
    await page.keyboard.press("Escape");
    await page.waitForTimeout(300);
    await page.evaluate(() => {
      document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]')?.click();
    });
    await page.waitForTimeout(600);
    await assertSurface(page, '[data-action="settings"][data-menu-item]', "gear menu (dark)");
    surfaces.push({ surface: "gear menu (dark)", violations: await audit(page) });
    await page.keyboard.press("Escape");
    await page.waitForTimeout(300);

    // 10. Error banner, both themes — the run-status error surface (#311). It
    // renders only when a gateway call fails, so no normal surface ever
    // exercised it; force it by failing the app's gateway calls at the proxy
    // boundary (every call 401s and the banner renders over the chat). Its
    // --bad ink failed AA against the banner's red tint (4.17:1 dark / 3.35:1
    // light on the retry button) and is fixed via the --bad-ink token.
    // A wrong localStorage token can no longer force the failure: the vite
    // shim's token self-heal re-reads the published token file per request and
    // only falls back to localStorage, so the seeded wrong token never wins.
    for (const theme of ["dark", "light"]) {
      const errPage = await browser.newPage({ viewport: { width: 1440, height: 900 } });
      await errPage.addInitScript((theme) => {
        localStorage.setItem("oxagent.theme", theme);
        localStorage.removeItem("oxagent.selectedSession");
      }, theme);
      await errPage.route("**/__tauri_gateway/**", (route) =>
        route.fulfill({ status: 401, contentType: "application/json", body: JSON.stringify({ error: "invalid token" }) }));
      await errPage.goto(HARNESS_URL, { waitUntil: "domcontentloaded" });
      await errPage.waitForTimeout(3500);
      await assertSurface(errPage, ".error-banner", "error banner");
    surfaces.push({ surface: `error banner (${theme})`, violations: await audit(errPage) });
      await errPage.close();
    }

    // 11. Cold-start onboarding setup modal, both themes — the "Connect a
    // Model Provider" modal renders only when the app boots with an empty
    // provider list. That state is NOT reachable in a real lane: the config
    // schema requires at least one profile (crates/config/src/validate.rs,
    // "multi_agent.agents must define at least one provider profile") AND the
    // gateway refuses to delete the last one — measured 2026-11-18 on a fresh
    // isolated lane: `DELETE /api/v1/provider-config/providers/local` →
    // 400 "Cannot delete the last provider profile; keep at least one
    // configured model". So this surface audits a DEFENSIVE render of a state
    // the product prevents, not a user journey — do not cite it as first-run
    // evidence. The page route-mocks /api/v1/provider-config to an empty
    // providers array and the startup condition fires the real setup modal.
    // Its note sat on --accent-soft where light --muted reached 4.26:1 —
    // fixed with the light --faint override (same pattern as #320/#324).
    for (const theme of ["dark", "light"]) {
      const setupPage = await browser.newPage({ viewport: { width: 1440, height: 900 } });
      await setupPage.addInitScript(({ token, theme }) => {
        localStorage.setItem("oxagent.gatewayToken", token);
        localStorage.setItem("oxagent.theme", theme);
        localStorage.removeItem("oxagent.selectedSession");
      }, { token: TOKEN, theme });
      await setupPage.route("**/api/v1/provider-config", (route) => {
        route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ agent_choices: [], providers: [], connections: [], auto_agent_id: "auto", default_agent_id: "local", routing: {} }) });
      });
      await setupPage.goto(HARNESS_URL, { waitUntil: "domcontentloaded" });
      await setupPage.waitForTimeout(4000);
      await assertSurface(setupPage, ".setup-note", "onboarding setup");
    surfaces.push({ surface: `onboarding setup (${theme})`, violations: await audit(setupPage) });
      await setupPage.close();
    }

    // 12. Error toast, both themes — validation toasts render only when an
    // action fails. Trigger via the connection modal's URL validation
    // (malformed base URL -> "…is not a valid URL." toast). Measured in the
    // #327 drill: --bad on the neutral card passes AA in both themes (~5.3:1
    // dark / ~4.9:1 light) — the banner's failure mode was its red-tinted
    // background, not the ink — so no fix was needed, only the gate.
    for (const theme of ["dark", "light"]) {
      const toastPage = await browser.newPage({ viewport: { width: 1440, height: 900 } });
      await toastPage.addInitScript(({ token, theme }) => {
        localStorage.setItem("oxagent.gatewayToken", token);
        localStorage.setItem("oxagent.theme", theme);
        localStorage.removeItem("oxagent.selectedSession");
      }, { token: TOKEN, theme });
      await toastPage.goto(HARNESS_URL, { waitUntil: "domcontentloaded" });
      await toastPage.waitForTimeout(3500);
      await toastPage.evaluate(() => {
        document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]')?.click();
      });
      await toastPage.waitForTimeout(300);
      await toastPage.evaluate(() => {
        [...document.querySelectorAll('[data-action="providers"]')].find((b) => b.hasAttribute("data-menu-item"))?.click();
      });
      await toastPage.waitForTimeout(800);
      await toastPage.evaluate(() => {
        document.querySelector('[data-action="new-connection"]')?.click();
      });
      await toastPage.waitForTimeout(500);
      await toastPage.evaluate(() => {
        const form = document.querySelector('[data-form="connection"]');
        form.querySelector('[name="display_name"]').value = "x";
        form.querySelector('[name="base_url"]').value = "not-a-url";
        form.requestSubmit();
      });
      await toastPage.waitForTimeout(800);
      await assertSurface(toastPage, "#toastContainer .toast", "error toast");
    surfaces.push({ surface: `error toast (${theme})`, violations: await audit(toastPage) });
      await toastPage.close();
    }
  } finally {
    await browser.close();
    if (throwawaySessionId) {
      await fetch(`${GATEWAY_URL}/api/v1/sessions/${throwawaySessionId}`, {
        method: "DELETE",
        headers: { Authorization: `Bearer ${TOKEN}` },
      }).catch(() => {});
    }
    if (harness) harness.kill();
  }

  // Coverage contract check (after the finally: browser + harness already
  // closed, so a throw here is a clean gate failure, not a leak).
  const expected = EMPTY_MODE ? EXPECTED_SURFACES.empty : EXPECTED_SURFACES.seeded;
  const audited = surfaces.map((s) => s.surface);
  const missing = expected.filter((name) => !audited.includes(name));
  const extra = audited.filter((name) => !expected.includes(name));
  if (missing.length || extra.length) {
    throw new Error(
      `coverage contract violated — ${[
        ...missing.map((name) => `missing surface: ${name}`),
        ...extra.map((name) => `unregistered surface: ${name}`),
      ].join("; ")} — update EXPECTED_SURFACES to acknowledge the change`
    );
  }

  const total = surfaces.reduce((n, s) => n + s.violations.length, 0);
  const harnessInfo = {
    url: HARNESS_URL,
    source: HARNESS_URL_SOURCE,
    local_app_root: APP_ROOT,
    stylesheets: loadedStylesheets,
  };
  if (json) {
    console.log(JSON.stringify({ gateway: GATEWAY_URL, harness: harnessInfo, surfaces, total }, null, 2));
  } else {
    console.log(`Axe audit — gateway ${GATEWAY_URL}`);
    console.log(`  harness: ${harnessInfo.url} (from ${harnessInfo.source})`);
    console.log(`  local app root: ${harnessInfo.local_app_root}`);
    for (const sheet of harnessInfo.stylesheets) console.log(`  stylesheet: ${sheet}`);
    for (const s of surfaces) {
      const marker = s.violations.length ? "✗" : "✓";
      console.log(`  ${marker} ${s.surface}: ${s.violations.length} violation(s)`);
      for (const v of s.violations) {
        console.log(`      [${v.impact}] ${v.id} (${v.nodes} node(s)) — ${v.help}`);
        // Print the offending node HTML so the failing selector/color can be
        // fixed without re-running under a debugger.
        for (const sample of v.samples || []) {
          console.log(`        · ${sample}`);
        }
      }
    }
    console.log(total === 0 ? "PASS — no violations on any surface" : `FAIL — ${total} violation(s)`);
  }
  process.exitCode = total === 0 ? 0 : 1;
}

main().catch((e) => {
  console.error(`axe-audit: ${e.message}`);
  process.exitCode = 2;
});
