#!/usr/bin/env node
// Shared bootstrap for the live-validation drills (scripts/drills/*.mjs).
//
// Every drill drives the REAL rendered app (vite dev harness) against a REAL
// gateway with the fake OpenAI-compatible provider (scripts/drills/fake-provider.mjs)
// wired in — the same conditions the smoke journey checks. Nothing here is
// mocked at the browser level except the
// throwaway session the drill creates and deletes.
//
// Env contract (same names axe-audit.mjs uses where they overlap):
//   OXAGENT_GATEWAY_URL gateway base (default http://127.0.0.1:18900 —
//                         the isolated-lane port make-isolated-config.sh
//                         derives; never 18789, the operator-default port a
//                         running app gateway holds)
//   OXAGENT_GATEWAY_TOKEN gateway token (required — the isolated config prints one)
//   OXMARK_HARNESS_URL vite harness (default http://127.0.0.1:5173)
//   OXAGENT_DB_PATH sqlite DB for row-level asserts (optional)
//   OXAGENT_GATEWAY_LOG gateway log file for FK-WARN counts (optional)
//   OXAGENT_PROVIDER_PORT fake provider port (default 1234)

import { drillEngine, launchDrillBrowser } from "./engine.mjs";
import { execSync } from "node:child_process";
import { readFileSync } from "node:fs";

export const GATEWAY = process.env.OXAGENT_GATEWAY_URL || "http://127.0.0.1:18900";
export const TOKEN = process.env.OXAGENT_GATEWAY_TOKEN || (() => { throw new Error("OXAGENT_GATEWAY_TOKEN is required — the gateway no longer has a default token. Derive an isolated config with scripts/make-isolated-config.sh and export OXAGENT_GATEWAY_TOKEN from its output."); })();
export const HARNESS = process.env.OXMARK_HARNESS_URL || "http://127.0.0.1:5173";
export const DB_PATH = process.env.OXAGENT_DB_PATH || "";
export const GATEWAY_LOG = process.env.OXAGENT_GATEWAY_LOG || "";
export const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 1234);
// The census's parity target (census boundary 5, "the repo is green
// while the app renders plain"): `harness` (default) boots the vite dev harness,
// `dist` boots the PRODUCTION bundle the gateway embeds (`include_dir!` over
// apps/…/dist, so the gateway has to be rebuilt after `npm run web:build`). The
// two lanes differ only in which bundle serves the app, so a rendering
// difference between them IS shipped-pipeline drift.
export const CENSUS_TARGET = process.env.OXMARK_CENSUS_TARGET || "harness";
const SERVE = CENSUS_TARGET === "dist" ? GATEWAY : HARNESS;

export const authHeaders = () => ({ "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}` });

// Fail fast on a misconfigured or dead gateway BEFORE any browser or seed
// work: a drill that boots against the wrong target measures error renders
// instead of the app (the #351 lesson — the flush samples that "succeeded"
// at 122-134ms were error banners). Checks, in order:
//   - /health answers at all (connection; the port serves something)
//   - the body is the gateway's health JSON (a vite server or other service
//     on the port would 200 with HTML)
//   - /api/v1/info accepts the drill token (an unset/mismatched
//     OXAGENT_GATEWAY_TOKEN 401s — the classic default-env footgun)
// Called by createSession and launchApp so every drill path gets the clear
// message instead of a raw mid-run HTTP 401 or "fetch failed".
export async function probeGateway() {
  const health = await fetch(`${GATEWAY}/health`).catch(() => null);
  if (!health) {
    throw new Error(`gateway not reachable at ${GATEWAY} — start it (oxagent gateway start -c <config>) or fix OXAGENT_GATEWAY_URL`);
  }
  let body = null;
  try { body = await health.json(); } catch { /* non-JSON body */ }
  if (health.status !== 200 || body?.status !== "ok") {
    throw new Error(`something else is listening at ${GATEWAY} (HTTP ${health.status}, body is not the gateway's health JSON) — check OXAGENT_GATEWAY_URL`);
  }
  const info = await fetch(`${GATEWAY}/api/v1/info`, { headers: authHeaders() }).catch(() => null);
  if (!info) throw new Error(`gateway at ${GATEWAY} died between probes — restart it`);
  if (info.status === 401 || info.status === 403) {
    throw new Error(`gateway at ${GATEWAY} rejected the drill token — OXAGENT_GATEWAY_TOKEN must match the gateway's [gateway.auth] token`);
  }
  if (!info.ok) {
    throw new Error(`gateway at ${GATEWAY} returned HTTP ${info.status} on /api/v1/info — not a healthy oxagent gateway`);
  }
}

export async function gateway(path, options = {}) {
  const res = await fetch(`${GATEWAY}${path}`, { ...options, headers: { ...authHeaders(), ...(options.headers || {}) } });
  return res;
}

export async function createSession(title) {
  await probeGateway();
  const res = await gateway("/api/v1/sessions", {
    method: "POST",
    body: JSON.stringify({ title }),
  });
  if (!res.ok) throw new Error(`create session ${title}: HTTP ${res.status} — ${await res.text()}`);
  return (await res.json()).session_id;
}

export async function deleteSession(sid) {
  const res = await gateway(`/api/v1/sessions/${sid}`, { method: "DELETE" });
  return res.status;
}

/// Upsert the `grug` small-brain profile (idempotent). Several drills pin
/// their session to `grug` to exercise Small-Brain surfaces, but only the
/// swarm drills seeded it — alphabetical run order decided whether the
/// profile existed (consult-journey / keyboard-batch / sidebar-scale passed
/// only after swarm-journey ran first). Every consumer now seeds its own
/// dependency; the PUT is a no-op when the profile already matches.
export async function ensureGrugProfile() {
  const providerPort = process.env.OXAGENT_PROVIDER_PORT || "1234";
  const res = await gateway("/api/v1/provider-config/providers/grug", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      name: "Grug",
      role: "small",
      base_url: `http://localhost:${providerPort}/v1`,
      model: "auto",
      provider_type: "local",
      api_mode: "chat_completions",
    }),
  });
  if (!res.ok) throw new Error(`grug profile upsert failed: HTTP ${res.status} — ${await res.text()}`);
  return res;
}

// Boot the app and select (or clear) a session. The browser comes from
// engine.mjs, so a drill's engine is chosen the same way here and in the
// drills that launch their own. Mirrors the deterministic
// selection path the axe-audit harness uses. Pass { navigate: false } to get
// the seeded page without navigating (drills that measure boot time do their
// own goto so the timer starts before the load).
//
// Sanity check: the app talks to the gateway through the harness's
// /__tauri_gateway proxy, whose target is fixed at server start
// (OXAGENT_GATEWAY_URL). If it points at a DIFFERENT gateway than the drill's
// direct fetches (the classic footgun), every app-side call fails while the
// drill's own API calls succeed — so launchApp probes the proxy path with the
// drill token and fails fast with a clear message.
export async function launchApp(sid, { navigate = true, engine = drillEngine() } = {}) {
  await probeGateway();
  const { browser } = await launchDrillBrowser({ engine });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  // Headless chromium denies clipboard writes without an explicit grant, so
  // every copy-path drill would time out on its success toast and read as an
  // app regression. The drills drive the browser transport, where the write
  // rides the web API — the packaged app instead writes through the shell's
  // `write_clipboard` (the app's own WKWebView refuses the web API).
  // WebKit's support for the permission name varies by build — a rejection
  // must not sink the whole run, since only the copy-path legs need it.
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"], { origin: SERVE }).catch(() => {});
  // The app boots ONE calm UI — every footer control (model picker, Agents
  // pill, context gauge, the ⋯ overflow) renders for any drill, so there is
  // no interface-level opt-in to seed here.
  await page.addInitScript(({ token, sid }) => {
    localStorage.setItem("oxagent.gatewayToken", token);
    if (sid) localStorage.setItem("oxagent.selectedSession", sid);
    else localStorage.removeItem("oxagent.selectedSession");
  }, { token: TOKEN, sid: sid || null });
  // sidebar-scale (navigate: false) does its own measured goto — a cold boot —
  // and self-reveals a wrong gateway as "0 cards / 15s timeout", so it skips
  // the sanity check below.
  if (!navigate) return { browser, page };
  await page.goto(SERVE, { waitUntil: "domcontentloaded" });
  await page.waitForTimeout(1500);
  // The harness reaches the gateway through a vite dev-server proxy route; the
  // shipped bundle (dist) IS served by the gateway, so it asks its own origin.
  const proxyPath = CENSUS_TARGET === "dist" ? "/api/v1/info" : "/__tauri_gateway/api/v1/info";
  const proxyCheck = await page.evaluate(async ({ token, path }) => {
    try {
      const res = await fetch(location.origin + path, {
        headers: { Authorization: `Bearer ${token}` },
      });
      return { status: res.status, body: (await res.text()).slice(0, 200) };
    } catch (e) {
      return { status: 0, body: String(e) };
    }
  }, { token: TOKEN, path: proxyPath });
  if (proxyCheck.status !== 200) {
    await browser.close();
    throw new Error(
      `${CENSUS_TARGET} target rejected the drill token (HTTP ${proxyCheck.status} on ${proxyPath}): ` +
      `${proxyCheck.body.slice(0, 120)} — the harness lane needs the vite dev server pointed at ` +
      `OXAGENT_GATEWAY_URL (fixed at server start); the dist lane needs a gateway built AFTER ` +
      `npm run web:build (the bundle is embedded at compile time).`
    );
  }
  if (sid) {
    await page.evaluate((sid) => {
      const cards = [...document.querySelectorAll('[data-action="select-session"]')];
      (cards.find((c) => c.dataset.session === sid) || cards[0])?.click();
    }, sid);
    await page.waitForTimeout(800);
  }
  return { browser, page };
}

// Optional row-level asserts — an isolated gateway keeps the DB at a
// known path; without OXAGENT_DB_PATH these return null and the caller skips.
export function dbRowCount(sid) {
  if (!DB_PATH) return null;
  return execSync(`sqlite3 "${DB_PATH}" "SELECT COUNT(*) FROM sessions WHERE id='${sid}'"`).toString().trim();
}

export function fkWarnCount() {
  if (!GATEWAY_LOG) return null;
  try {
    const log = readFileSync(GATEWAY_LOG, "utf8");
    return (log.match(/FOREIGN KEY constraint failed/g) || []).length;
  } catch {
    return null;
  }
}


/// Open (or focus) a registered side-panel tab through the dock path —
/// the shared version of the openExplorerTab copies the explorer/files
/// drills each carried (U-11 dedupe). Handles the three states: the tab
/// already active (no-op), the panel open on another tab (the Open-tab
/// menu lists every registered type), the panel closed (the header toggle
/// opens it on the launcher grid). Resolves once the panel chrome is
/// mounted — each drill waits for its own body content afterwards.
export async function openSidePanelTab(page, type) {
  const where = await page.evaluate((t) => ({
    active: [...document.querySelectorAll(".panel-tab.active .panel-tab-btn")]
      .some((b) => b.dataset.tabId === t),
    panelOpen: Boolean(document.querySelector('[data-action="close-side-panel"]')),
  }), type);
  if (where.active) return;
  if (!where.panelOpen) {
    await page.evaluate(() => document.querySelector('[data-action="toggle-side-panel"]')?.click());
  } else {
    await page.evaluate(() => document.querySelector('[data-action="toggle-panel-launcher"]')?.click());
  }
  const card = `[data-action="open-panel-tab"][data-panel-type="${type}"]`;
  await page.waitForSelector(card, { timeout: 10000 });
  await page.evaluate((t) => {
    [...document.querySelectorAll('[data-action="open-panel-tab"]')]
      .find((b) => b.dataset.panelType === t)?.click();
  }, type);
  await page.waitForSelector('[data-action="close-side-panel"]', { timeout: 10000 });
}

/// Click a wave-board action button wherever the board currently renders —
/// docked in the chat workspace, or inside the swarm float window. The float
/// auto-opens on swarm activity and can land on top of the docked copy
/// between locator resolution and the click's hit-test; playwright then
/// retries against ".float-window-body intercepts pointer events" until its
/// timeout (observed live in the swarm-siblings / swarm-deny drills).
/// Preferring the in-float copy sidesteps the race entirely.
export async function clickWaveBoardButton(page, action) {
  const inFloat = page.locator(`#floatWindow-swarm [data-action="${action}"]`);
  if (await inFloat.count()) {
    await inFloat.first().click();
    return;
  }
  await page.locator(`[data-action="${action}"]`).first().click();
}
