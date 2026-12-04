#!/usr/bin/env node
// Drill: Settings modal capture + a11y contract (the settings-ux loop's
// durable evidence gate). Drives the real rendered app and asserts, in-page:
//
//  - the settingsCard tip primitive is keyboard-reachable: focusing the info
//    button reveals its tooltip (native title= never shows on focus), and
//    hover reveals it for mouse users;
//  - the tooltips survive a morphdom re-render round-trip with their
//    aria-describedby wiring intact;
//  - axe reports no violations on the open Settings modal (the committed
//    axe matrix audits session-settings, not this surface);
//  - the re-tiered Advanced cards (Rich blur, Verbose/Group tool rows,
//    Canvas panel, Progress HUD) render there with their preserved truths;
//  - the swept form hints respect their word ceiling with mechanism prose
//    verbatim behind the Why disclosures;
//  - every Why summary is Tab-reachable, Enter opens it, and Space closes it.
//
// Captures land in SETTINGS_UX_EVIDENCE_DIR (default: the repo's gitignored
// .oxagent/settings-ux-evidence/) as kebab-case PNGs.
//
// Usage:
//   npm run drill:settings-capture
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      SETTINGS_UX_EVIDENCE_DIR (optional).

import { mkdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { launchApp } from "./lib.mjs";
import { drillEngine } from "./engine.mjs";

const APP_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const REPO_ROOT = resolve(APP_ROOT, "../..");
const EVIDENCE = process.env.SETTINGS_UX_EVIDENCE_DIR
  || resolve(REPO_ROOT, ".oxagent/settings-ux-evidence");
// axe-core ships as an app devDependency; the drills that audit inject it.
const AXE_SOURCE = readFileSync(resolve(APP_ROOT, "node_modules", "axe-core", "axe.min.js"), "utf8");
mkdirSync(EVIDENCE, { recursive: true });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const tipVisible = (page, id) => page.evaluate((tipId) => {
  const tip = document.querySelector(`#${tipId}`);
  return tip ? getComputedStyle(tip).visibility : "missing";
}, id);

const capture = async (page, name) => {
  const modal = await page.$("#modal[open]");
  await modal.screenshot({ path: resolve(EVIDENCE, `${name}.png`) });
  console.log(`captured ${name}.png`);
};

async function openSettings(page) {
  await page.evaluate(() => document.querySelector(".sidebar-settings-trigger")?.click());
  await sleep(300);
  await page.evaluate(() => document.querySelector('[data-menu-item][data-action="settings"]')?.click());
  await page.waitForFunction(() => !!document.querySelector("#modal[open] .setting-info"), null, { timeout: 10000 });
}

const main = async () => {
  const { browser, page } = await launchApp(null);
  const failures = [];
  const check = (name, ok, detail = "") => {
    console.log(`${ok ? "✓" : "✗"} ${name}${detail ? ` — ${detail}` : ""}`);
    if (!ok) failures.push(name);
  };

  try {
    await page.waitForFunction(() => !!document.querySelector(".sidebar-settings-trigger"), null, { timeout: 30000 });

    // Dark (default) — keyboard focus reveals the Text-size tip: no pointer
    // event has happened this session, so programmatic focus is keyboard
    // modality for :focus-visible.
    await openSettings(page);
    await page.evaluate(() => document.querySelector('[aria-describedby="setting-tip-text-size"]')?.focus());
    await sleep(200);
    let vis = await tipVisible(page, "setting-tip-text-size");
    check("dark: keyboard focus reveals the tip", vis === "visible", `visibility=${vis}`);
    check("dark: info button holds focus", await page.evaluate(() => document.activeElement?.getAttribute("aria-describedby") === "setting-tip-text-size"));
    const ringOf = () => page.evaluate(() => {
      const cs = getComputedStyle(document.activeElement);
      return { style: cs.outlineStyle, width: cs.outlineWidth, color: cs.outlineColor, offset: cs.outlineOffset };
    });
    const ringDrawn = (ring) => ring.style === "solid" && parseFloat(ring.width) >= 2 && !/rgba?\([\d.\s]+,\s*0\)/.test(ring.color);
    const darkRing = await ringOf();
    check("dark: focus-visible ring is drawn on the info button", ringDrawn(darkRing), JSON.stringify(darkRing));
    await capture(page, "settings-tip-dark-focus");

    // Escape dismisses a keyboard-focused tip so it never traps the view.
    await page.keyboard.press("Escape");
    await sleep(100);
    vis = await tipVisible(page, "setting-tip-text-size");
    check("dark: Escape dismisses the keyboard-focused tip", vis !== "visible", `visibility=${vis}`);

    await page.hover('[aria-describedby="setting-tip-text-size"]');
    await sleep(200);
    vis = await tipVisible(page, "setting-tip-text-size");
    check("dark: hover reveals the tip", vis === "visible", `visibility=${vis}`);
    console.log(`hover reveal timing: transition-duration=${await page.evaluate(() => getComputedStyle(document.querySelector("#setting-tip-text-size")).transitionDuration)} (instant reveal by design — recorded, not asserted)`);
    await capture(page, "settings-tip-dark-hover");

    // Narrow window: the tip stays inside the modal's scrollport.
    await page.setViewportSize({ width: 920, height: 720 });
    await sleep(300);
    await page.hover('[aria-describedby="setting-tip-text-size"]');
    await sleep(200);
    vis = await tipVisible(page, "setting-tip-text-size");
    check("narrow 920px: hover still reveals the tip", vis === "visible", `visibility=${vis}`);
    await capture(page, "settings-tip-narrow-hover");

    // Light appearance: reveal + resolved colors.
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.evaluate(() => document.querySelector('[data-action="set-theme"][data-theme="light"]')?.click());
    await sleep(300);
    await page.hover('[aria-describedby="setting-tip-text-size"]');
    await sleep(200);
    vis = await tipVisible(page, "setting-tip-text-size");
    check("light: hover reveals the tip", vis === "visible", `visibility=${vis}`);
    const colors = await page.evaluate(() => {
      const tip = document.querySelector("#setting-tip-text-size");
      const cs = getComputedStyle(tip);
      return { color: cs.color, background: cs.backgroundColor, border: cs.borderColor };
    });
    check("light: tip carries explicit colors", Boolean(colors.color && colors.background && colors.border), JSON.stringify(colors));
    await capture(page, "settings-tip-light-hover");

    // Contrast floors: the card tip and the muted card copy hold
    // WCAG AA (4.5:1) against their resolved backgrounds in both themes.
    // Computed styles, not token arithmetic — a future theme edit that slips
    // fails here instead of shipping.
    const contrastOf = (fgSelector) => page.evaluate((selector) => {
      const parse = (value) => {
        const m = value.match(/rgba?\(([\d.]+),\s*([\d.]+),\s*([\d.]+)(?:,\s*([\d.]+))?\)/);
        if (!m) return null;
        // "transparent" computes to rgba(0, 0, 0, 0) — alpha 0 is no
        // background at all; keep walking to the nearest opaque ancestor.
        if (m[4] !== undefined && Number(m[4]) < 1) return null;
        return [Number(m[1]), Number(m[2]), Number(m[3])];
      };
      const linear = (channel) => {
        const v = channel / 255;
        return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
      };
      const luminance = (rgb) => 0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2]);
      const fg = document.querySelector(selector);
      if (!fg) return null;
      const fgColor = parse(getComputedStyle(fg).color);
      let node = fg;
      let bgColor = null;
      while (node && !bgColor) {
        bgColor = parse(getComputedStyle(node).backgroundColor);
        node = node.parentElement;
      }
      if (!fgColor || !bgColor) return null;
      const l1 = luminance(fgColor);
      const l2 = luminance(bgColor);
      return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
    }, fgSelector);
    const tipSel = "#setting-tip-text-size";
    const mutedSel = "#modal[open] .settings-card .setting-meta small";
    const lightTip = await contrastOf(tipSel);
    const lightMuted = await contrastOf(mutedSel);
    check("light: tip text contrast meets AA", lightTip !== null && lightTip >= 4.5, `ratio=${lightTip?.toFixed(2)}`);
    check("light: muted card copy contrast meets AA", lightMuted !== null && lightMuted >= 4.5, `ratio=${lightMuted?.toFixed(2)}`);

    // Light theme, real keyboard path: pointer events have happened by now,
    // so programmatic focus would no longer be :focus-visible modality —
    // walk with real Tab presses (which always are) until the info button
    // is focused, then assert the ring and the focus-within reveal.
    // Engine scope: Playwright WebKit's sequential focus inside
    // an open <dialog> skips buttons entirely — a bare-dialog repro with no
    // app code walks dialog → input → input → body and never lands on a
    // button. The
    // shipped desktop runs WKWebView, not this bundled build, so the walk
    // is asserted on Chromium and skipped with that citation on WebKit.
    if (drillEngine() === "webkit") {
      console.log("skip: light real-Tab walk — parity engine skips buttons inside open dialogs (bare-dialog repro: tabwalk-probe3.mjs); shipped desktop uses WKWebView");
    } else {
      await page.evaluate(() => document.activeElement?.blur?.());
      await sleep(100);
      const infoSel = '[aria-describedby="setting-tip-text-size"]';
      let ringReached = false;
      for (let step = 0; step < 150; step += 1) {
        await page.keyboard.press("Tab");
        ringReached = await page.evaluate((sel) => document.activeElement?.matches(sel), infoSel);
        if (ringReached) break;
      }
      check("light: Tab walk reaches the info button", ringReached, ringReached ? "" : "unreachable within 150 presses");
      if (ringReached) {
        const lightRing = await ringOf();
        check("light: focus-visible ring is drawn on the info button", ringDrawn(lightRing), JSON.stringify(lightRing));
        vis = await tipVisible(page, "setting-tip-text-size");
        check("light: real keyboard focus reveals the tip", vis === "visible", `visibility=${vis}`);
        await capture(page, "settings-tip-light-focus-ring");
        await page.evaluate(() => document.activeElement?.blur?.());
        await sleep(100);
      }
    }

    // Dark theme: same floors. The theme click re-renders, so re-hover.
    await page.evaluate(() => document.querySelector('[data-action="set-theme"][data-theme="dark"]')?.click());
    await sleep(300);
    await page.hover('[aria-describedby="setting-tip-text-size"]');
    await sleep(200);
    const darkTip = await contrastOf(tipSel);
    const darkMuted = await contrastOf(mutedSel);
    check("dark: tip text contrast meets AA", darkTip !== null && darkTip >= 4.5, `ratio=${darkTip?.toFixed(2)}`);
    check("dark: muted card copy contrast meets AA", darkMuted !== null && darkMuted >= 4.5, `ratio=${darkMuted?.toFixed(2)}`);
    await capture(page, "settings-contrast-dark-hover");

    // Restore light so the downstream sections keep their historical
    // capture appearance.
    await page.evaluate(() => document.querySelector('[data-action="set-theme"][data-theme="light"]')?.click());
    await sleep(300);

    // The wiring survives a re-render round-trip.
    await page.evaluate(() => document.querySelector('.animations-segment [data-enabled="off"]')?.click());
    await sleep(300);
    const wired = await page.evaluate(() => {
      const button = document.querySelector('[aria-describedby="setting-tip-text-size"]');
      const tip = document.querySelector("#setting-tip-text-size");
      return Boolean(button && tip && button.getAttribute("aria-describedby") === tip.id);
    });
    check("aria-describedby survives a re-render round-trip", wired);
    await page.evaluate(() => document.querySelector('.animations-segment [data-enabled="on"]')?.click());
    await sleep(300);

    // axe over the open modal — the committed matrix never audits this
    // surface directly.
    await page.addScriptTag({ content: AXE_SOURCE });
    const violations = await page.evaluate(async () => {
      const modal = document.querySelector("#modal[open]");
      const r = await axe.run(modal, { resultTypes: ["violations"] });
      return r.violations.map((v) => `${v.id} (${v.impact}) ×${v.nodes.length}: ${v.help}`);
    });
    check("axe: open Settings modal has no violations", violations.length === 0, violations.join(" | ") || "clean");

    // Advanced tab: the re-tiered cards' tips carry their preserved truths.
    await page.evaluate(() => document.querySelector('[data-action="settings-tab"][data-tab="advanced"]')?.click());
    await page.waitForFunction(() => !!document.querySelector("#setting-tip-rich-blur"), null, { timeout: 10000 });
    for (const [tipId, marker] of [
      ["setting-tip-rich-blur", /20px/],
      ["setting-tip-verbose-tool-rows", /badge/],
      ["setting-tip-group-tool-rows", /never hides a failure/],
      ["setting-tip-canvas-panel", /panel toggle/],
      ["setting-tip-progress-hud", /unpinned/],
    ]) {
      await page.hover(`[aria-describedby="${tipId}"]`);
      await sleep(150);
      const state = await tipVisible(page, tipId);
      const text = await page.evaluate((id) => document.querySelector(`#${id}`)?.textContent || "", tipId);
      check(`advanced: ${tipId.replace("setting-tip-", "")} tip reveals + preserves truth`, state === "visible" && marker.test(text), `visibility=${state}`);
    }
    await page.hover('[aria-describedby="setting-tip-rich-blur"]');
    await sleep(200);
    await capture(page, "settings-advanced-richblur-hover");

    // The swept form hints: Why disclosures carry the verbatim mechanism
    // prose, and no visible hint exceeds the sweep's ceiling among the
    // swept rows.
    await page.waitForFunction(() => document.querySelectorAll("#modal[open] .hint-details").length >= 14, null, { timeout: 10000 });
    const summaries = page.locator('#modal[open] .hint-details > summary');
    const disclosureCount = await summaries.count();
    await page.locator('[data-action="settings-tab"][data-tab="advanced"]').focus();
    for (let index = 0; index < disclosureCount; index += 1) {
      let reached = false;
      for (let step = 0; step < 150; step += 1) {
        await page.keyboard.press("Tab");
        reached = await summaries.nth(index).evaluate((summary) => summary === document.activeElement);
        if (reached) break;
      }
      check(`advanced: Tab reaches Why ${index + 1}`, reached);
      if (!reached) throw new Error(`Why ${index + 1} is unreachable within 150 Tab presses`);
      const disclosure = summaries.nth(index).locator("..");
      check(`advanced: Why ${index + 1} starts collapsed`, !(await disclosure.evaluate((details) => details.open)));
      await page.keyboard.press("Enter");
      check(`advanced: Enter opens Why ${index + 1}`, await disclosure.evaluate((details) => details.open));
      if (index === 0) await capture(page, "settings-advanced-why-keyboard");
      await page.keyboard.press("Space");
      check(`advanced: Space closes Why ${index + 1}`, !(await disclosure.evaluate((details) => details.open)));
    }
    await page.evaluate(() => document.querySelectorAll("#modal[open] .hint-details").forEach((d) => d.setAttribute("open", "")));
    await sleep(200);
    const hints = await page.evaluate(() => {
      const all = [...document.querySelectorAll("#modal[open] .hint-details[open]")];
      const bodies = all.map((d) => d.textContent);
      const visible = [...document.querySelectorAll("#modal[open] span.hint")].map((el) => el.textContent.trim().split(/\s+/).length);
      return {
        openCount: all.length,
        hasCompaction: bodies.some((t) => t.includes("deterministic and lossy")),
        hasBudget: bodies.some((t) => t.includes("a backstop sized above an ordinary repo")),
        longestVisible: Math.max(...visible),
      };
    });
    check("advanced: Why disclosures render for the swept hints", hints.openCount >= 10, `${hints.openCount} disclosures`);
    check("advanced: disclosures carry the verbatim mechanism prose", hints.hasCompaction && hints.hasBudget, JSON.stringify({ hasCompaction: hints.hasCompaction, hasBudget: hints.hasBudget }));
    check("advanced: no visible hint exceeds the pass-2 ceiling among the swept ten", hints.longestVisible <= 34, `longest visible hint = ${hints.longestVisible}w`);

    // Native-scale parity: CSS zoom stands in for the desktop's
    // native webview scale. The Settings modal and its cards must not gain
    // horizontal overflow at 2x. The Text-size card's tip promises "zooms
    // text, spacing, and icons together" — so the spacing ladder must
    // Literally double (measures list gap, card padding, and the
    // card meta gap at 1x vs 2x).
    const spacingProbe = () => page.evaluate(() => {
      // Rect-based, not getComputedStyle: computed lengths stay unscaled
      // under CSS zoom (the first probe returned identical values at 1x
      // and 2x), while rendered geometry is what the zoom promise is
      // about. cardPad includes the card's own border — consistent at
      // both scales, so the ratio contract still holds.
      const cards = [...document.querySelectorAll("#modal[open] .settings-card")];
      const card = cards[0];
      const meta = card.querySelector(":scope > span:first-child");
      const label = meta.firstElementChild;
      const small = meta.querySelector("small");
      const cardRect = card.getBoundingClientRect();
      const listGap = cards[1] ? cards[1].getBoundingClientRect().top - cardRect.bottom : null;
      return {
        listGap,
        cardPad: label.getBoundingClientRect().top - cardRect.top,
        metaGap: small.getBoundingClientRect().top - label.getBoundingClientRect().bottom,
      };
    });
    const spacingBase = await spacingProbe();
    await page.evaluate(() => { document.documentElement.style.zoom = "2"; });
    await sleep(200);
    // (DECK-22 gate, selector fixed in the tab buttons are
    // `[data-action="settings-tab"][data-tab=…]`; the old
    // `[data-settings-tab=…]` matched nothing, so the basic leg silently
    // re-measured the advanced tab it was already on.)
    await page.evaluate(() => document.querySelector('[data-action="settings-tab"][data-tab="basic"]')?.click());
    await sleep(200);
    const zoomBasic = await page.evaluate(() => {
      const m = document.querySelector("#modal[open]");
      const cards = [...m.querySelectorAll(".settings-card")];
      return { modal: m.scrollWidth - m.clientWidth, maxCard: cards.reduce((a, c) => Math.max(a, c.scrollWidth - c.clientWidth), 0) };
    });
    check("basic: no horizontal overflow at 2x scale", zoomBasic.modal === 0 && zoomBasic.maxCard === 0, JSON.stringify(zoomBasic));
    const spacingZoom = await spacingProbe();
    await page.evaluate(() => document.querySelector('[data-action="settings-tab"][data-tab="advanced"]')?.click());
    await sleep(200);
    const zoomAdvanced = await page.evaluate(() => {
      const m = document.querySelector("#modal[open]");
      const cards = [...m.querySelectorAll(".settings-card")];
      return { modal: m.scrollWidth - m.clientWidth, maxCard: cards.reduce((a, c) => Math.max(a, c.scrollWidth - c.clientWidth), 0) };
    });
    check("advanced: no horizontal overflow at 2x scale", zoomAdvanced.modal === 0 && zoomAdvanced.maxCard === 0, JSON.stringify(zoomAdvanced));
    await page.evaluate(() => { document.documentElement.style.zoom = ""; });

    // The spacing promise: every measured gap/padding doubles at 2x,
    // within a pixel of rounding. Values land in the ledger each cycle.
    const spacingScales = (base, zoomed) => Math.abs(zoomed - base * 2) <= 1;
    const spacingDetail = JSON.stringify({
      base: spacingBase,
      zoomed: spacingZoom,
      ratios: {
        listGap: (spacingZoom.listGap / spacingBase.listGap).toFixed(2),
        cardPad: (spacingZoom.cardPad / spacingBase.cardPad).toFixed(2),
        metaGap: (spacingZoom.metaGap / spacingBase.metaGap).toFixed(2),
      },
    });
    check("basic: spacing doubles at 2x (list gap, card padding, meta gap)",
      spacingScales(spacingBase.listGap, spacingZoom.listGap)
      && spacingScales(spacingBase.cardPad, spacingZoom.cardPad)
      && spacingScales(spacingBase.metaGap, spacingZoom.metaGap),
      spacingDetail);

    // Narrow window (640px): the modal is min(820px, 100vw - 48px) = 592px
    // wide here. Nothing inside — the tab row, head, hint rows, button rows,
    // the config path — may force horizontal overflow, and the two tabs
    // must share one row.
    await page.setViewportSize({ width: 640, height: 900 });
    await sleep(300);
    const narrowProbe = () => page.evaluate(() => {
      const modal = document.querySelector("#modal[open]");
      const sheet = modal.querySelector(".modal-sheet");
      const tabs = [...modal.querySelectorAll(".settings-tabs button")];
      const rows = [...modal.querySelectorAll(".button-row")];
      return {
        sheet: sheet.scrollWidth - sheet.clientWidth,
        tabsSharedRow: tabs.length < 2 || Math.abs(tabs[0].getBoundingClientRect().top - tabs[1].getBoundingClientRect().top) < 2,
        maxRowOverflow: rows.reduce((a, row) => Math.max(a, row.scrollWidth - row.clientWidth), 0),
      };
    });
    await page.evaluate(() => document.querySelector('[data-action="settings-tab"][data-tab="basic"]')?.click());
    await sleep(200);
    const narrowBasic = await narrowProbe();
    check("basic: no overflow at 640px, tabs share a row", narrowBasic.sheet === 0 && narrowBasic.tabsSharedRow && narrowBasic.maxRowOverflow === 0, JSON.stringify(narrowBasic));
    await capture(page, "settings-basic-narrow-640");
    await page.evaluate(() => document.querySelector('[data-action="settings-tab"][data-tab="advanced"]')?.click());
    await sleep(200);
    const narrowAdvanced = await narrowProbe();
    check("advanced: no overflow at 640px, tabs share a row", narrowAdvanced.sheet === 0 && narrowAdvanced.tabsSharedRow && narrowAdvanced.maxRowOverflow === 0, JSON.stringify(narrowAdvanced));
    await capture(page, "settings-advanced-narrow-640");
    await page.setViewportSize({ width: 1440, height: 900 });
    await sleep(300);

    const advModal = await page.$("#modal[open]");
    await advModal.screenshot({ path: resolve(EVIDENCE, "settings-advanced-hint-details.png") });
    console.log("captured settings-advanced-hint-details.png");
  } finally {
    await browser.close();
  }

  if (failures.length) {
    console.error(`LIVE VALIDATION FAILED: ${failures.join(", ")}`);
    process.exit(1);
  }
  console.log("LIVE VALIDATION PASSED");
};

main();
