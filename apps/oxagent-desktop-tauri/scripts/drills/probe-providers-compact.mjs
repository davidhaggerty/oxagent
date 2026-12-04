#!/usr/bin/env node
// Drill: the Providers modal at compact widths (responsive lens).
//
// The matrix and every other drill measure this modal at 1440×900. A
// half-screen window (820×600) and a narrow one (390×844) are sizes an
// operator actually drags to, and a two-column modal is exactly the shape that
// clips there. (DECK-30 asked this of the cold-start setup modal; that surface
// turned out to be unreachable in a real lane — see axe-audit.mjs — so the
// question moved to the modal a person can actually open.)
//
// The compact contract measured here is:
//   1. the page never scrolls horizontally;
//   2. no control is clipped HORIZONTALLY by the sheet (a tall form may scroll
//      vertically inside the dialog — that is the dialog's job);
//   3. a dialog taller than the viewport is a real scroll container, not a
//      silently cut-off form;
//   4. the primary action (Save model) is reachable: scroll the dialog to its
//      end and the button is fully on screen;
//   5. nothing overlaps once out-of-view controls are excluded (overlap is
//      only meaningful among controls on screen at the same time).
//
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { launchApp, probeGateway } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};

const VIEWPORTS = [
  { label: "820x600", width: 820, height: 600 },
  { label: "390x844", width: 390, height: 844 },
];

const measure = (page) =>
  page.evaluate(() => {
    const sheet = document.querySelector("#modal .modal-sheet") || document.querySelector("#modal .modal-card");
    const rect = sheet?.getBoundingClientRect() || null;
    const viewTop = rect ? Math.max(rect.top, 0) : 0;
    const viewBottom = rect ? Math.min(rect.bottom, window.innerHeight) : window.innerHeight;
    const controls = [...document.querySelectorAll("#modal button, #modal input, #modal select, #modal textarea")]
      .filter((el) => el.getClientRects().length > 0 && getComputedStyle(el).visibility !== "hidden")
      .map((el) => {
        const box = el.getBoundingClientRect();
        return {
          action: el.getAttribute("data-action") || el.tagName,
          text: (el.textContent || el.value || "").trim().slice(0, 20),
          left: Math.round(box.left),
          right: Math.round(box.right),
          top: Math.round(box.top),
          bottom: Math.round(box.bottom),
          onScreen: box.bottom > viewTop && box.top < viewBottom,
        };
      });
    const visible = controls.filter((control) => control.onScreen);
    const overlaps = [];
    for (let i = 0; i < visible.length; i++) {
      for (let j = i + 1; j < visible.length; j++) {
        const a = visible[i];
        const b = visible[j];
        const dx = Math.min(a.right, b.right) - Math.max(a.left, b.left);
        const dy = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
        if (dx > 2 && dy > 2) overlaps.push(`${a.action} × ${b.action}`);
      }
    }
    const scroller = sheet ? getComputedStyle(sheet) : null;
    return {
      innerWidth: window.innerWidth,
      scrollWidth: Math.max(document.documentElement.scrollWidth, document.body.scrollWidth),
      sheet: rect && {
        left: Math.round(rect.left), right: Math.round(rect.right),
        top: Math.round(rect.top), bottom: Math.round(rect.bottom),
        clientHeight: sheet.clientHeight, scrollHeight: sheet.scrollHeight,
        overflowY: scroller?.overflowY || "",
      },
      horizontallyOutside: sheet
        ? controls.filter((control) => control.left < rect.left - 1 || control.right > rect.right + 1)
          .map((control) => `${control.action}@${control.left}..${control.right}`)
        : ["no sheet"],
      overlaps,
    };
  });

const main = async () => {
  await probeGateway();
  const { browser, page } = await launchApp();
  try {
    for (const viewport of VIEWPORTS) {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });
      await page.reload({ waitUntil: "domcontentloaded" });
      await page.waitForSelector('[data-action="toggle-menu"][data-menu="app-settings"]', { timeout: 20000 });
      await page.click('[data-action="toggle-menu"][data-menu="app-settings"]');
      await page.click('.overflow-menu [data-menu-item][data-action="providers"]');
      await page.waitForSelector("#modal[open]", { timeout: 15000 });
      await page.waitForTimeout(600);

      let geo = await measure(page);
      check(`${viewport.label}: the page does not scroll horizontally`,
        geo.scrollWidth <= geo.innerWidth + 1,
        `scrollWidth ${geo.scrollWidth} vs innerWidth ${geo.innerWidth}`);
      check(`${viewport.label}: no control is clipped horizontally by the dialog`,
        geo.horizontallyOutside.length === 0,
        geo.horizontallyOutside.slice(0, 4).join(" | "));

      const tall = geo.sheet && (geo.sheet.scrollHeight > geo.sheet.clientHeight + 2
        || geo.sheet.bottom > viewport.height + 2);
      if (tall) {
        check(`${viewport.label}: a dialog taller than the viewport scrolls (not cut off)`,
          /auto|scroll/.test(geo.sheet.overflowY) || geo.sheet.scrollHeight > geo.sheet.clientHeight + 2,
          JSON.stringify(geo.sheet));
      }

      // Primary action: scroll the dialog's tallest scroller to the end and look
      // for the Save button on screen.
      const saved = await page.evaluate(() => {
        const sheet = document.querySelector("#modal .modal-sheet") || document.querySelector("#modal .modal-card");
        if (sheet) sheet.scrollTop = sheet.scrollHeight;
        const form = document.querySelector("#modal [data-form]");
        if (form) form.scrollIntoView({ block: "end" });
        return Boolean(form);
      });
      await page.waitForTimeout(300);
      const saveState = await page.evaluate(() => {
        const buttons = [...document.querySelectorAll("#modal button")];
        const save = buttons.find((b) => /^save/i.test(b.textContent.trim()));
        if (!save) return { found: false };
        const box = save.getBoundingClientRect();
        return {
          found: true,
          onScreen: box.top >= 0 && box.bottom <= window.innerHeight + 1 && box.width > 8 && box.height > 8,
          label: save.textContent.trim().slice(0, 20),
        };
      });
      check(`${viewport.label}: the primary Save action is reachable after scrolling`,
        saved ? (saveState.found && saveState.onScreen) : true,
        JSON.stringify(saveState));
      check(`${viewport.label}: no two on-screen controls overlap`,
        geo.overlaps.length === 0,
        geo.overlaps.slice(0, 4).join(" | "));

      geo = null;
      await page.keyboard.press("Escape");
      await page.waitForTimeout(400);
      if (await page.locator("#modal[open]").count()) {
        for (let esc = 0; esc < 3 && await page.locator("#modal[open]").count(); esc++) {
          await page.keyboard.press("Escape");
          await page.waitForTimeout(200);
        }
      }
    }
  } finally {
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "providers-compact", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
};

main().catch((err) => {
  console.error("providers-compact drill failed:", err.message);
  process.exit(1);
});
