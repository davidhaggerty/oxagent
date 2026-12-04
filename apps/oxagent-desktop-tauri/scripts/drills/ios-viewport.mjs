#!/usr/bin/env node
// Live validation — the phone web view (the ≤880px drawer+rail shell) fits its
// viewport and stays interactive.
//
// The gateway's browser build IS the phone UI (the desktop frontend served to
// paired phones), and its failure modes there are viewport-shaped: a shell
// taller than the visible viewport (iOS sizes 100vh to the largest viewport),
// a stale scrollLeft on an overflow-clipped ancestor after the keyboard's
// focus walk (every pane paints shifted with controls clipped mid-glyph and
// nothing restores it — read as a frozen app), and header/footer content
// whose min-content overflows a ~390px pane. This drill drives the real app
// at iPhone portrait + landscape under touch emulation (pointer: coarse,
// which must also lift the composer to the 16px input floor that suppresses
// iOS focus zoom) and asserts those invariants; a desktop pass pins the
// surfaces the phone rules must not touch (13px composer, 100vh shell).
//
// The Settings and Providers sheets hit both failure modes at once — a
// label/control pair whose control is min-content wide, and an 11px field
// metric that trips the zoom — so they get their own legs on every pass.
//
// Screenshots land in OXMARK_IOS_SHOTS (default /tmp/oxagent-ios-shots) for
// eyeballing; the assertions are the gate.

import { chromium, devices } from "playwright-core";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { HARNESS, TOKEN, GATEWAY, authHeaders, createSession, deleteSession, probeGateway } from "./lib.mjs";

function log(...args) { console.log("[ios-viewport]", ...args); }

// A deliberately long provider/model label: the model pill is the one
// composer control whose min-content a real provider id can blow past a
// phone pane (a 30-char id overflowed the composer and pinned the workspace
// wide). The pill must ellipsize, not overflow.
const LONG_PROFILE_ID = "stealth-ultra-long-space-bunny-alpha-extended";

async function seedLongModelProfile() {
  const providerPort = process.env.OXAGENT_PROVIDER_PORT || "1234";
  const res = await fetch(`${GATEWAY}/api/v1/provider-config/providers/${LONG_PROFILE_ID}`, {
    method: "PUT",
    headers: authHeaders(),
    body: JSON.stringify({
      name: "Stealth long-label fixture",
      role: "small",
      base_url: `http://localhost:${providerPort}/v1`,
      // The picker's summary renders the profile's MODEL id, not its display
      // name — this field is what a real provider path overflows with.
      model: LONG_PROFILE_ID,
      provider_type: "local",
      api_mode: "chat_completions",
    }),
  });
  if (!res.ok) throw new Error(`long profile upsert failed: HTTP ${res.status} — ${await res.text()}`);
}

const SHOTS = process.env.OXMARK_IOS_SHOTS || "/tmp/oxagent-ios-shots";
mkdirSync(SHOTS, { recursive: true });

const ip15 = devices["iPhone 13"]; // 390×844, isMobile + hasTouch → pointer: coarse

// The Settings and Providers sheets are the surfaces a phone operator cannot
// use at all when they fail: a settings row is a label/control pair whose
// control is min-content wide, and a provider form is a column of fields. Both
// failed in the field the same way — the pair outran the sheet, so it panned
// horizontally with headings clipped mid-word, and the 11px field metric
// tripped iOS's focus zoom (which lands ~1.45x on top of that, pushing the
// right edge of every row off-screen and never restoring). This asserts the
// three invariants that make the sheets usable — nothing outside the viewport,
// no horizontal scrollport, every field on the 16px anti-zoom floor — and the
// desktop pass pins the metric the phone rules must not touch.
const MODAL_FIELDS = "input, select, textarea";

async function openProvidersModal(page) {
  await page.evaluate(() => document.querySelector('.composer-menu-popover [data-action="providers"]')?.click());
  await page.waitForSelector('#modal[open] form[data-form="provider"]', { timeout: 10000 });
  await page.waitForTimeout(400); // fade-in-up settle before any rect is read
}

async function openSettingsModal(page) {
  await page.evaluate(() => document.querySelector('[data-action="toggle-menu"][aria-label="Settings"]')?.click());
  await page.waitForSelector('.overflow-menu [data-action="settings"]', { timeout: 5000 });
  await page.evaluate(() => document.querySelector('.overflow-menu [data-action="settings"]').click());
  await page.waitForSelector("#modal[open] .settings-card", { timeout: 10000 });
  await page.waitForTimeout(400);
}

async function assertSheetFits(page, label) {
  const metrics = await page.evaluate((fieldSelector) => {
    const modal = document.querySelector("#modal");
    const sheet = modal?.querySelector(".modal-sheet");
    const outside = [];
    for (const el of modal?.querySelectorAll("*") || []) {
      const rect = el.getBoundingClientRect();
      if (rect.right > window.innerWidth + 1 || rect.left < -1) {
        const text = el.textContent.replace(/\s+/g, " ").trim().slice(0, 30);
        outside.push(`${el.tagName.toLowerCase()}.${el.className} ${Math.round(rect.left)}→${Math.round(rect.right)}${text ? ` "${text}"` : ""}`);
      }
    }
    const fields = {};
    for (const el of modal?.querySelectorAll(fieldSelector) || []) {
      const kind = el.type || el.tagName.toLowerCase();
      fields[kind] = getComputedStyle(el).fontSize;
    }
    const rect = modal?.getBoundingClientRect();
    return {
      open: Boolean(modal?.open),
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      top: Math.round(rect?.top ?? 0),
      bottom: Math.round(rect?.bottom ?? 0),
      sheetScrollWidth: sheet?.scrollWidth ?? 0,
      sheetClientWidth: sheet?.clientWidth ?? 0,
      sheetScrollLeft: sheet?.scrollLeft ?? 0,
      cardDirection: getComputedStyle(modal?.querySelector(".settings-card") || modal).flexDirection,
      fields,
      outside: outside.slice(0, 6),
      outsideCount: outside.length,
    };
  }, MODAL_FIELDS);

  if (!metrics.open) throw new Error(`${label}: the modal never opened`);
  if (metrics.outsideCount) {
    throw new Error(`${label}: ${metrics.outsideCount} element(s) render outside the ${metrics.innerWidth}px viewport (${metrics.outside.join(", ")}) — the sheet overflows its pane`);
  }
  if (metrics.sheetScrollWidth > metrics.sheetClientWidth + 1) {
    throw new Error(`${label}: sheet content is ${metrics.sheetScrollWidth}px in a ${metrics.sheetClientWidth}px scrollport — the sheet scrolls sideways`);
  }
  if (metrics.sheetScrollLeft !== 0) {
    throw new Error(`${label}: sheet holds a stray scrollLeft ${metrics.sheetScrollLeft}`);
  }
  if (metrics.top < -1 || metrics.bottom > metrics.innerHeight + 1) {
    throw new Error(`${label}: sheet spans ${metrics.top}→${metrics.bottom} in a ${metrics.innerHeight}px viewport`);
  }
  for (const [kind, size] of Object.entries(metrics.fields)) {
    if (size !== "16px") throw new Error(`${label}: ${kind} field is ${size}, expected the 16px iOS focus-zoom floor`);
  }
  log(`${label}: fits, ${Object.keys(metrics.fields).length} field kind(s) at 16px`);
  return metrics;
}

// Desktop pass: the phone tier must not leak into a pointer:fine window. No
// zoom risk exists there, so the 11-13px field metric and the side-by-side
// settings row are the desktop contract.
async function assertDesktopSheet(page) {
  const metrics = await page.evaluate((fieldSelector) => {
    const modal = document.querySelector("#modal");
    const sizes = [];
    for (const el of modal?.querySelectorAll(fieldSelector) || []) {
      sizes.push(getComputedStyle(el).fontSize);
    }
    return {
      cardDirection: getComputedStyle(modal?.querySelector(".settings-card") || modal).flexDirection,
      widestField: sizes.sort((a, b) => parseFloat(b) - parseFloat(a))[0] || "none",
    };
  }, MODAL_FIELDS);
  if (metrics.cardDirection !== "row") {
    throw new Error(`desktop: settings rows lay out as ${metrics.cardDirection} — the phone stack leaked into the pointer:fine sheet`);
  }
  if (parseFloat(metrics.widestField) >= 16) {
    throw new Error(`desktop: a settings field is ${metrics.widestField} — the phone anti-zoom floor leaked into the desktop metric`);
  }
  return metrics;
}

// Overflow invariants shared by every viewport pass. The +1 slack admits
// fractional-px rounding; anything past that is a real min-content leak.
async function assertFits(page, label) {
  const metrics = await page.evaluate(() => {
    const doc = document.scrollingElement;
    const shell = {};
    for (const sel of [".app-shell", ".chat-workspace", ".transcript-chat", ".message-list", ".chat-header", ".composer", ".app-footer"]) {
      const el = document.querySelector(sel);
      if (el) shell[sel] = { scrollWidth: el.scrollWidth, clientWidth: el.clientWidth, scrollLeft: el.scrollLeft };
    }
    return {
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      docScrollWidth: doc.scrollWidth,
      docScrollHeight: doc.scrollHeight,
      docScrollLeft: doc.scrollLeft,
      shell,
      shellHeight: document.querySelector(".app-shell")?.getBoundingClientRect().height,
      innerHeight: window.innerHeight,
    };
  });
  if (metrics.docScrollWidth > metrics.innerWidth + 1) {
    throw new Error(`${label}: document is ${metrics.docScrollWidth}px wide in a ${metrics.innerWidth}px viewport — something's min-content overflows`);
  }
  for (const [sel, box] of Object.entries(metrics.shell)) {
    if (box.scrollWidth > box.clientWidth + 1) {
      throw new Error(`${label}: ${sel} content is ${box.scrollWidth}px in a ${box.clientWidth}px box — horizontal min-content overflow`);
    }
    if (box.scrollLeft !== 0) {
      throw new Error(`${label}: ${sel} holds a stray scrollLeft ${box.scrollLeft} (the clipped-shell guard should have zeroed it)`);
    }
  }
  log(`${label}: document fits (${metrics.docScrollWidth} ≤ ${metrics.innerWidth}), no shell overflow, no stray scroll`);
  return metrics;
}

await probeGateway();
const sid = await createSession("ios-viewport-validation");
log("session", sid);
await seedLongModelProfile();

const browser = await chromium.launch({ headless: true });
try {
  // ── Portrait: the phone pass. Touch emulation is load-bearing (pointer:
  //    coarse decides the 16px composer floor). ──
  const portrait = await browser.newContext({ ...ip15 });
  await portrait.addInitScript(({ token, sid }) => {
    localStorage.setItem("oxagent.gatewayToken", token);
    localStorage.setItem("oxagent.selectedSession", sid);
  }, { token: TOKEN, sid });
  const page = await portrait.newPage();
  await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".composer textarea", { timeout: 15000 });
  await page.waitForTimeout(800);

  // Pin the long-named profile through the real picker so the pill carries it
  // through the send/busy/completed states below.
  await page.click(".model-picker summary");
  await page.click(`[data-action="composer-select-agent"][data-agent="${LONG_PROFILE_ID}"]`);
  await page.waitForFunction((id) => document.querySelector(".model-picker-name")?.textContent?.includes(id.slice(0, 12)), LONG_PROFILE_ID, { timeout: 5000 });
  const pillFits = await page.evaluate(() => {
    const picker = document.querySelector(".model-picker");
    return picker ? picker.scrollWidth <= picker.clientWidth + 1 : true;
  });
  if (!pillFits) throw new Error("model picker pill overflows its box with a long provider id — the name must ellipsize, not set min-content");
  log("portrait: long model id ellipsizes inside the picker pill");

  // A real send: the composer renders its live pills (model id, permission,
  // busy-state Queue/Steer/Stop) only around real state, and the pills are
  // the overflow suspects.
  await page.fill('textarea[data-input="draft"]', "Phone viewport check — reply briefly.");
  await page.click('form[data-form="send-message"] button[type="submit"]');
  await page.waitForFunction(() => (document.querySelector("#transcript")?.textContent || "").includes("fake provider"), null, { timeout: 30000 });
  await page.waitForTimeout(600);

  const font = await page.evaluate(() => getComputedStyle(document.querySelector(".composer textarea")).fontSize);
  if (font !== "16px") throw new Error(`composer font-size under touch emulation is ${font}, expected 16px (iOS focus-zoom floor)`);
  log("portrait: composer textarea is 16px under pointer:coarse");

  const portraitMetrics = await assertFits(page, "portrait");
  if (Math.abs(portraitMetrics.shellHeight - portraitMetrics.innerHeight) > 2) {
    throw new Error(`portrait: shell height ${portraitMetrics.shellHeight} ≠ viewport ${portraitMetrics.innerHeight} — 100dvh is not tracking the visible viewport`);
  }
  await page.screenshot({ path: join(SHOTS, "portrait-chat.png") });

  // The guard, live: force the corruption the keyboard walk produces and
  // expect the guard to zero it without any render passing.
  await page.evaluate(() => { document.querySelector(".chat-workspace").scrollLeft = 90; });
  await page.waitForFunction(() => document.querySelector(".chat-workspace").scrollLeft === 0, null, { timeout: 2000 });
  log("portrait: clipped-workspace scrollLeft self-heals to 0");

  // The drawer: the rail's expand control must open the thread list over the
  // shell (the mobile shell's only nav), and selecting the thread steps it
  // aside again.
  await page.click('[data-action="toggle-sidebar"]');
  await page.waitForSelector(".app-shell.sidebar-open .thread-sidebar", { state: "visible", timeout: 5000 });
  // The drawer fades in over 0.18s; `visible` flips at the START of that
  // transition, so a screenshot taken now would catch a translucent panel
  // mid-fade and read as bleed-through. Wait for the settled state.
  await page.waitForFunction(() => getComputedStyle(document.querySelector(".thread-sidebar")).opacity === "1", null, { timeout: 5000 });
  await page.screenshot({ path: join(SHOTS, "portrait-drawer.png") });
  await page.click(`[data-action="select-session"][data-session="${sid}"]`);
  await page.waitForFunction(() => !document.querySelector(".app-shell").classList.contains("sidebar-open"), null, { timeout: 5000 });
  log("portrait: drawer opens from the rail and closes on thread select");

  // The settings + provider sheets: the two surfaces the phone bug report
  // named. Both must fit the pane and hold the anti-zoom field floor.
  await openProvidersModal(page);
  await assertSheetFits(page, "portrait providers sheet");
  await page.screenshot({ path: join(SHOTS, "portrait-providers.png") });
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector("#modal")?.open, null, { timeout: 5000 });
  await openSettingsModal(page);
  const settingsSheet = await assertSheetFits(page, "portrait settings sheet");
  if (settingsSheet.cardDirection !== "column") {
    throw new Error(`portrait: settings rows still lay out as a ${settingsSheet.cardDirection} — the label/control pair overflows a phone sheet`);
  }
  await page.screenshot({ path: join(SHOTS, "portrait-settings.png") });
  // Advanced is the denser tab — model selects, numeric knobs, drill-down
  // links — and it shares the row shape, so it carries the same invariants.
  await page.click('[data-action="settings-tab"][data-tab="advanced"]');
  await page.waitForTimeout(500);
  await assertSheetFits(page, "portrait settings sheet (advanced)");
  await page.screenshot({ path: join(SHOTS, "portrait-settings-advanced.png") });
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector("#modal")?.open, null, { timeout: 5000 });
  log("portrait: settings and providers sheets fit and sit on the 16px field floor");
  await portrait.close();

  // ── Landscape: the 620px desktop floor would force document scroll past
  //    the dynamic viewport here; min-height must be 0 below the breakpoint. ──
  const landscape = await browser.newContext({ ...ip15, viewport: { width: 844, height: 390 }, isMobile: true, hasTouch: true });
  await landscape.addInitScript(({ token, sid }) => {
    localStorage.setItem("oxagent.gatewayToken", token);
    localStorage.setItem("oxagent.selectedSession", sid);
  }, { token: TOKEN, sid });
  const landPage = await landscape.newPage();
  await landPage.goto(HARNESS, { waitUntil: "domcontentloaded" });
  await landPage.waitForSelector(".composer textarea", { timeout: 15000 });
  await landPage.waitForTimeout(800);
  const landMetrics = await assertFits(landPage, "landscape");
  if (landMetrics.docScrollHeight > landMetrics.innerHeight + 2) {
    throw new Error(`landscape: document is ${landMetrics.docScrollHeight}px tall in a ${landMetrics.innerHeight}px viewport — the 620px min-height is leaking through`);
  }
  await landPage.screenshot({ path: join(SHOTS, "landscape-chat.png") });
  // A landscape phone is 390px TALL: the sheet's height cap (dvh, not the
  // browser's largest-viewport vh) is what keeps its Save row on screen here.
  await openSettingsModal(landPage);
  await assertSheetFits(landPage, "landscape settings sheet");
  await landPage.keyboard.press("Escape");
  await landPage.waitForFunction(() => !document.querySelector("#modal")?.open, null, { timeout: 5000 });
  await landscape.close();

  // ── Desktop sanity: the phone rules must not touch the pointer:fine shell. ──
  const desktop = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  await desktop.addInitScript(({ token, sid }) => {
    localStorage.setItem("oxagent.gatewayToken", token);
    localStorage.setItem("oxagent.selectedSession", sid);
  }, { token: TOKEN, sid });
  const deskPage = await desktop.newPage();
  await deskPage.goto(HARNESS, { waitUntil: "domcontentloaded" });
  await deskPage.waitForSelector(".composer textarea", { timeout: 15000 });
  await deskPage.waitForTimeout(800);
  const deskFont = await deskPage.evaluate(() => getComputedStyle(document.querySelector(".composer textarea")).fontSize);
  if (deskFont !== "13px") throw new Error(`desktop composer font-size is ${deskFont}, expected the untouched 13px`);
  const deskMetrics = await assertFits(deskPage, "desktop");
  if (Math.abs(deskMetrics.shellHeight - 900) > 2) {
    throw new Error(`desktop: shell height ${deskMetrics.shellHeight} ≠ window 900`);
  }
  // The sheet rules are phone-tier: a pointer:fine window keeps the 11-13px
  // field metric and the side-by-side settings row.
  await openSettingsModal(deskPage);
  const deskSheet = await assertDesktopSheet(deskPage);
  await deskPage.keyboard.press("Escape");
  await deskPage.waitForFunction(() => !document.querySelector("#modal")?.open, null, { timeout: 5000 });
  log(`desktop: settings sheet keeps a ${deskSheet.cardDirection} row and ${deskSheet.widestField} fields`);
  await desktop.close();

  log("PASS");
  await deleteSession(sid);
  await browser.close();
} catch (error) {
  console.error("[ios-viewport] FAIL:", error.message);
  await deleteSession(sid).catch(() => {});
  await browser.close().catch(() => {});
  process.exit(1);
}
