#!/usr/bin/env node
// Drill: popup GEOMETRY — every menu opens where it is supposed to open.
// menus-batch asserts what a context menu CONTAINS; nothing asserted WHERE it
// renders, which is how F-POP-1 shipped: the contextmenu listener keyed its
// keyboard-anchoring branch on event.detail === 0, but a real right-click
// also reports detail 0 (the click count only advances on the primary
// button), so every right-click anchored the menu to the stale focused
// element instead of the cursor — the "menu opens at some other row" report.
//
// Legs (all geometry, not content):
//   A. Right-click a thread row with a DIFFERENT element focused (the stale-
//      anchor scenario): the menu's top-left lands on the cursor (±2px).
//   B. Same right-click near the viewport bottom: the clamped menu stays
//      fully inside the viewport.
//   C. Keyboard invocation (Shift+F10 on a focused row): the menu anchors to
//      the row button's rect (left, bottom + 4) — coords 0,0 select the
//      keyboard branch, detail does not.
//   D. The thread kebab: the menu opens just below the button (left aligned).
//   E. The slash autocomplete: opens fully inside the viewport, above the
//      composer (placeFloatingDropdown's flipped placement).
//
// Usage:
//   npm run drill:menu-anchor
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { probeGateway, createSession, deleteSession, launchApp } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitFor(predicate, label, timeoutMs = 15000, pollMs = 250) {
  for (let i = 0; i < timeoutMs / pollMs; i++) {
    if (await predicate()) return true;
    await sleep(pollMs);
  }
  throw new Error(`timed out waiting for ${label}`);
}
const menuRect = (page) => page.evaluate(() => {
  const el = document.querySelector("#threadContextMenu");
  if (!el) return null;
  const r = el.getBoundingClientRect();
  return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
});
async function closeMenu(page) {
  await page.keyboard.press("Escape");
  await waitFor(async () => page.evaluate(() => !document.querySelector("#threadContextMenu")), "menu closed");
}

const main = async () => {
  await probeGateway();
  // Session-hygiene tag (loop doc §2): the session is titled
  // `popup-audit:C<N>:*` so a leak is self-identifying from the session id
  // alone. The cycle number comes from OXMARK_POPUP_CYCLE (default C2) so a
  // cycle bump is an env change at dispatch, not a code edit.
  const sid = await createSession(`popup-audit:${process.env.OXMARK_POPUP_CYCLE || "C2"}:menu-anchor`);
  const { browser, page } = await launchApp(sid);
  try {
    await page.waitForTimeout(700);
    const cardSel = `[data-context="thread"][data-session="${sid}"]`;
    await page.waitForSelector(cardSel, { timeout: 15000 });
    await page.locator(cardSel).scrollIntoViewIfNeeded();

    // ── Leg A: right-click anchors at the cursor, not the stale focus ──
    // Focus a DIFFERENT element first (the composer) — under the detail===0
    // bug the menu rendered at the focused element's rect instead of here.
    await page.click('textarea[data-input="draft"]');
    const card = page.locator(cardSel);
    const box = await card.boundingBox();
    const px = Math.round(box.x + box.width / 2);
    const py = Math.round(box.y + box.height / 2);
    await page.mouse.click(px, py, { button: "right" });
    await waitFor(async () => menuRect(page), "the right-click menu");
    let rect = await menuRect(page);
    check(
      "A: right-click menu top-left lands on the cursor",
      Math.abs(rect.left - px) <= 2 && Math.abs(rect.top - py) <= 2,
      `cursor=(${px},${py}) menu=(${Math.round(rect.left)},${Math.round(rect.top)})`,
    );
    await closeMenu(page);

    // ── Leg B: near the viewport bottom the menu clamps inside ──
    // Shrink the viewport so the row sits in what is now the lower third —
    // the unclamped menu (hundreds px tall) could not fit below the click.
    await page.setViewportSize({ width: 1440, height: 520 });
    await sleep(400);
    await page.locator(cardSel).scrollIntoViewIfNeeded();
    const smallBox = await card.boundingBox();
    const sx = Math.round(smallBox.x + smallBox.width / 2);
    const sy = Math.round(smallBox.y + smallBox.height / 2);
    await page.mouse.click(sx, sy, { button: "right" });
    await waitFor(async () => menuRect(page), "the clamped menu");
    rect = await menuRect(page);
    const vw = await page.evaluate(() => window.innerWidth);
    const vh = await page.evaluate(() => window.innerHeight);
    check(
      "B: bottom-clamped menu stays fully inside the viewport",
      rect.left >= 7 && rect.top >= 7 && rect.right <= vw - 7 && rect.bottom <= vh - 7,
      `menu=(${Math.round(rect.left)},${Math.round(rect.top)})..(${Math.round(rect.right)},${Math.round(rect.bottom)}) viewport=${vw}x${vh}`,
    );
    check(
      "B: the clamp actually engaged (menu bottom at the viewport edge)",
      vh - rect.bottom <= 12,
      `menuBottom=${Math.round(rect.bottom)} viewportH=${vh}`,
    );
    await closeMenu(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await sleep(400);

    // ── Leg C: keyboard invocation anchors to the focused row ──
    await page.evaluate((sel) => {
      document.querySelector(`${sel} button`)?.focus();
    }, cardSel);
    await page.keyboard.press("Shift+F10");
    const opened = await waitFor(async () => menuRect(page), "the keyboard menu").catch(() => false);
    if (!opened) {
      // Headless engines differ on whether Shift+F10 synthesizes the
      // contextmenu event; the synthetic pointerless shape (coords 0,0) is
      // the same contract and exercises the same listener branch.
      await page.evaluate((sel) => {
        document
          .querySelector(sel)
          ?.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 0, clientY: 0, detail: 0 }));
      }, cardSel);
      await waitFor(async () => menuRect(page), "the synthetic keyboard menu");
    }
    const rowRect = await page.evaluate((sel) => {
      const r = document.querySelector(`${sel} button`).getBoundingClientRect();
      return { left: r.left, bottom: r.bottom };
    }, cardSel);
    rect = await menuRect(page);
    check(
      "C: keyboard menu anchors at the focused row (left, bottom + 4)",
      Math.abs(rect.left - rowRect.left) <= 2 && Math.abs(rect.top - (rowRect.bottom + 4)) <= 2,
      `row=(left ${Math.round(rowRect.left)}, bottom ${Math.round(rowRect.bottom)}) menu=(${Math.round(rect.left)},${Math.round(rect.top)})`,
    );
    await closeMenu(page);

    // ── Leg D: the kebab opens the menu just below its button ──
    const kebab = page.locator(`${cardSel} [data-action="open-thread-menu"]`);
    if (await kebab.count()) {
      await kebab.click();
      await waitFor(async () => menuRect(page), "the kebab menu");
      const kebabRect = await page.evaluate((sel) => {
        const r = document.querySelector(`${sel} [data-action="open-thread-menu"]`).getBoundingClientRect();
        return { left: r.left, bottom: r.bottom };
      }, cardSel);
      rect = await menuRect(page);
      check(
        "D: kebab menu opens just below the button, left aligned",
        Math.abs(rect.left - kebabRect.left) <= 2 && Math.abs(rect.top - (kebabRect.bottom + 4)) <= 2,
        `kebab=(left ${Math.round(kebabRect.left)}, bottom ${Math.round(kebabRect.bottom)}) menu=(${Math.round(rect.left)},${Math.round(rect.top)})`,
      );
      await closeMenu(page);
    } else {
      check("D: kebab menu opens just below the button, left aligned", false, "no open-thread-menu button on the card");
    }

    // ── Leg E: the slash autocomplete renders inside the viewport ──
    const ta = page.locator('textarea[data-input="draft"]');
    await ta.click();
    await ta.type("/");
    await waitFor(async () => page.evaluate(() => Boolean(document.querySelector("#slashAutocomplete"))), "the slash autocomplete");
    const slash = await page.evaluate(() => {
      const r = document.querySelector("#slashAutocomplete").getBoundingClientRect();
      return { top: r.top, bottom: r.bottom, left: r.left, right: r.right, vw: window.innerWidth, vh: window.innerHeight };
    });
    check(
      "E: slash autocomplete is fully inside the viewport",
      slash.top >= 0 && slash.bottom <= slash.vh && slash.left >= 0 && slash.right <= slash.vw,
      JSON.stringify(slash),
    );
    const taBox = await ta.boundingBox();
    check(
      "E: slash autocomplete is left-aligned to the composer anchor",
      Math.abs(slash.left - taBox.x) <= 2,
      `slashLeft=${Math.round(slash.left)} composerLeft=${Math.round(taBox.x)}`,
    );
  } finally {
    await browser.close();
    await deleteSession(sid).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  console.log(`\n[menu-anchor] ${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) {
    console.error("FAILED:");
    failed.forEach((f) => console.error(`  ✗ ${f.name} — ${f.detail}`));
  }
  process.exit(failed.length ? 1 : 0);
};

main().catch((e) => { console.error("menu-anchor drill failed:", e.message); process.exit(1); });
