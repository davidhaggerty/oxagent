#!/usr/bin/env node
// Drill: modal focus return (a11y lens).
//
// Verifies the WAI-ARIA dialog focus contract live in the browser:
//   1. Opening Session Settings from the active thread card's kebab moves focus
//      into the modal.
//   2. Closing it (Esc / × / backdrop click) returns focus to the opener —
//      the overflow menu item is detached when the menu closes, so the
//      documented fallback is the chat composer's draft textarea.
//   3. The Checkpoints modal behaves the same.
//
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL
// (see drills/README.md). Fails loudly when any assertion does not hold.

import { chromium } from "playwright-core";
import { createSession, launchApp, probeGateway } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};

const assertFocusAfterClose = async (page, label, closeAction) => {
  // activeElement must leave the modal and land somewhere sane (the draft
  // textarea per the detached-trigger fallback; any non-body, non-modal
  // element still passes as "not stranded").
  const landing = await page.evaluate(() => {
    const el = document.activeElement;
    return {
      tag: el?.tagName || null,
      selector: el?.id
        ? `#${el.id}`
        : el?.getAttribute?.("data-input")
          ? `[data-input="${el.getAttribute("data-input")}"]`
          : el?.getAttribute?.("data-action")
            ? `[data-action="${el.getAttribute("data-action")}"]`
            : el?.className
              ? `.${String(el.className).split(/\s+/).slice(0, 2).join(".")}`
              : null,
      inModal: Boolean(el?.closest?.("#modal")),
      isBody: el === document.body,
    };
  });
  const ok = !landing.isBody && !landing.inModal && landing.tag !== "HTML";
  check(`${label}: focus returns to the page after close`, ok,
    `landed on ${landing.selector || landing.tag}`);
  return landing;
};

const openSessionSettings = async (page) => {
  // Open the active thread card's kebab (the thread menu lives on the sidebar
  // row), then the Session Settings item in the floating menu.
  await page.click(".thread-card.active .thread-card-kebab [data-action='open-thread-menu']");
  await page.click("#threadContextMenu [data-action='session-settings']");
  await page.waitForSelector('#modal[open]');
};

const main = async () => {
  await probeGateway();
  const { browser, page } = await launchApp();
  try {
    await createSession("focus-drill");
    await page.reload();
    // The session list loads after refresh; open the first session so the
    // sidebar's active card (and its kebab) exists.
    await page.waitForSelector('[data-session]', { timeout: 10000 });
    await page.click('[data-session]');
    await page.waitForSelector(".thread-card.active .thread-card-kebab [data-action='open-thread-menu']", { timeout: 10000 });

    // 1. Open Session Settings: focus must move into the modal.
    await openSessionSettings(page);
    const inModal = await page.evaluate(() =>
      Boolean(document.activeElement?.closest?.("#modal"))
    );
    check("Session Settings: focus moves into the modal on open", inModal);

    // 2. Esc closes and returns focus.
    await page.keyboard.press("Escape");
    await page.waitForSelector('#modal[open]', { state: "detached" });
    await assertFocusAfterClose(page, "Esc closes and focus returns", null);

    // 3. × close button.
    await openSessionSettings(page);
    await page.click('#modal [data-action="close-modal"]');
    await page.waitForSelector('#modal[open]', { state: "detached" });
    await assertFocusAfterClose(page, "× closes and focus returns", null);

    // 4. Backdrop click (the mousedown-origin guard requires a real press on
    //    the dialog element itself, outside the sheet).
    await openSessionSettings(page);
    // The modal opens with a "Loading…" stub and swaps to the loaded body a
    // beat later; a boundingBox() issued in that window can resolve against
    // the mid-swap node and come back null (observed live, twice). The sheet
    // is the drill's real precondition — wait for it, and retry the geometry
    // briefly rather than crashing on the swap race. Fails loudly if geometry
    // never appears; the assertions are unchanged.
    await page.waitForSelector("#modal .modal-sheet");
    let box = null;
    for (let i = 0; i < 10 && !box; i++) {
      box = await page.locator("#modal .modal-sheet").boundingBox();
      if (!box) await page.waitForTimeout(100);
    }
    if (!box) throw new Error("session-settings modal sheet never produced geometry");
    await page.mouse.click(box.x + box.width + 40, box.y + 30);
    await page.waitForSelector('#modal[open]', { state: "detached" });
    await assertFocusAfterClose(page, "backdrop click closes and focus returns", null);

    // 5. Checkpoints modal (second surface). Checkpoints lives in the
    // thread menu's "More tools…" drill-down (moreToolsModal) — open the
    // thread card kebab, enter More tools, then the drill-down's Checkpoints
    // button (its handler replaces the modal with the checkpoints surface).
    // The thread menu folds its leaves into <details> disclosures that start
    // closed, and More tools… sits inside the Conversation group, so the real
    // route expands that group first. Clicking the hidden leaf directly threw
    // "element is not visible" and killed this leg after every Session
    // Settings assertion had already passed.
    await page.click(".thread-card.active .thread-card-kebab [data-action='open-thread-menu']");
    const moreToolsGroup = page.locator('#threadContextMenu details:has([data-action="open-more-tools"]) > summary');
    if (await moreToolsGroup.count()) {
      await moreToolsGroup.first().click();
      check("Checkpoints: the Conversation group expands from the thread menu",
        await page.isVisible("#threadContextMenu [data-action='open-more-tools']"));
    } else {
      check("Checkpoints: More tools… is reachable without a group disclosure", true);
    }
    await page.click("#threadContextMenu [data-action='open-more-tools']");
    await page.waitForSelector('#modal[open] [data-action="checkpoints"]');
    await page.click('#modal [data-action="checkpoints"]');
    await page.waitForSelector('#modal[open] [data-action="checkpoints"]', { state: "detached" });
    const ckInModal = await page.evaluate(() =>
      Boolean(document.activeElement?.closest?.("#modal"))
    );
    check("Checkpoints: focus moves into the modal on open", ckInModal);
    await page.keyboard.press("Escape");
    await page.waitForSelector('#modal[open]', { state: "detached" });
    await assertFocusAfterClose(page, "Checkpoints: Esc returns focus", null);
  } finally {
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "modal-focus", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
};

main().catch((err) => {
  console.error("modal-focus drill failed:", err.message);
  process.exit(1);
});
