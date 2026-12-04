#!/usr/bin/env node
// Drill: overlay keyboard reach (a11y lens).
//
// The error banner (dead/wrong-token gateway) and the error toast carry
// dismiss controls — axe covers their contrast, not their keyboard reach.
// Asserts:
//   1. Error banner: with a wrong token, the banner's Retry + × are
//      reachable by Tab with a visible focus ring.
//   2. Toast: a validation error toast's Dismiss button is reachable by
//      Tab with a ring, and activating it dismisses the toast.
//   3. Focus never strands on <body> while reaching either control.
//
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { chromium } from "playwright-core";
import { createSession, deleteSession, launchApp, probeGateway } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};

const walkTo = async (page, predicate, maxSteps = 25) => {
  let last = null;
  for (let i = 0; i < maxSteps; i++) {
    await page.keyboard.press("Tab");
    await page.waitForTimeout(40);
    last = await page.evaluate(() => {
      const el = document.activeElement;
      if (!el) return { tag: "none", isBody: true };
      return {
        tag: el.tagName,
        isBody: el === document.body,
        action: el.getAttribute?.("data-action") || "",
        text: (el.textContent || "").trim().replace(/\s+/g, " ").slice(0, 30),
        ring: getComputedStyle(el).outlineStyle !== "none",
        inBanner: Boolean(el.closest?.(".error-banner")),
        inToast: Boolean(el.closest?.("#toastContainer")),
      };
    });
    if (predicate(last)) return last;
    if (last.isBody && i > 1) return last; // stranded — report it
  }
  return last;
};

const main = async () => {
  await probeGateway();

  // ── 1. Error banner: gateway rejects auth → banner over the chat.
  {
    const browser = await chromium.launch({ headless: !process.env.DISPLAY });
    try {
      const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
      // The harness's token self-heal (vite.config.js) re-reads the gateway's
      // token file per request, so a wrong-token localStorage seed no longer
      // produces a 401 on any harness that sets OXAGENT_GATEWAY_TOKEN_FILE.
      // Intercept the boot call at the proxy boundary instead — the banner
      // and its keyboard contract are client-side and see the same 401 shape.
      await page.route("**/__tauri_gateway/api/v1/info", (route) =>
        route.fulfill({ status: 401, contentType: "application/json", body: JSON.stringify({ error: "invalid token" }) }));
      await page.addInitScript((token) => {
        localStorage.setItem("oxagent.gatewayToken", `wrong-token-${Date.now()}`);
        localStorage.removeItem("oxagent.selectedSession");
      }, "x");
      await page.goto(process.env.OXMARK_HARNESS_URL || "http://127.0.0.1:5173", { waitUntil: "domcontentloaded" });
      await page.waitForSelector(".error-banner", { timeout: 20000 });
      await page.evaluate(() => document.activeElement?.blur?.());

      const retry = await walkTo(page, (s) => s.action === "retry-failed");
      check("error banner Retry reachable by Tab", retry?.action === "retry-failed" && !retry.isBody,
        retry?.isBody ? "stranded on body" : retry?.action || retry?.tag);
      check("Retry has a visible focus ring", retry?.ring === true);

      await page.evaluate(() => document.activeElement?.blur?.());
      const dismiss = await walkTo(page, (s) => s.action === "dismiss-error");
      check("error banner × reachable by Tab", dismiss?.action === "dismiss-error" && !dismiss.isBody,
        dismiss?.isBody ? "stranded on body" : dismiss?.action || dismiss?.tag);
      check("× has a visible focus ring", dismiss?.ring === true);

      // Activating × dismisses the banner.
      if (dismiss?.action === "dismiss-error") {
        await page.keyboard.press("Enter");
        await page.waitForTimeout(300);
        const gone = await page.evaluate(() => !document.querySelector(".error-banner"));
        check("Enter on × dismisses the error banner", gone);
      }
    } finally {
      await browser.close();
    }
  }

  // ── 2. Toast: a validation error toast's Dismiss must be keyboard-reachable.
  // This leg walks the shell through a selected thread, so it seeds one: on a
  // fresh isolated lane the rail is empty and the drill used to time out
  // waiting for a session card. The seed is removed again below.
  let seeded = null;
  {
    seeded = await createSession("overlay-keyboard drill");
    const { browser, page } = await launchApp();
    try {
      await page.reload();
      await page.waitForSelector('[data-action="select-session"]', { timeout: 10000 });
      await page.evaluate(() => {
        const cards = [...document.querySelectorAll('[data-action="select-session"]')];
        cards[0]?.click();
      });
      await page.waitForTimeout(1200);
      // Open the global menu → Providers… → New Connection → submit a
      // malformed base URL (the audit's toast trigger, #327).
      await page.click('[data-action="toggle-menu"][data-menu="app-settings"]');
      await page.click('.overflow-menu [data-menu-item][data-action="providers"]');
      await page.waitForSelector('#modal[open]', { timeout: 10000 });
      await page.click('[data-action="new-connection"]');
      await page.waitForSelector('#modal[open] [data-form="connection"]', { timeout: 10000 });
      await page.evaluate(() => {
        const form = document.querySelector('[data-form="connection"]');
        form.querySelector('[name="base_url"]').value = "not-a-url";
        form.requestSubmit();
      });
      await page.waitForSelector("#toastContainer .toast", { timeout: 10000 });

      // Close the modal first (its focus trap owns Tab while open). The
      // connection form is a drill-down layer over the Providers list (#655:
      // Escape returns to the list instead of closing the dialog), so press
      // Escape until the whole dialog is gone — one press per layer.
      for (let esc = 0; esc < 3 && await page.locator("#modal[open]").count(); esc++) {
        await page.keyboard.press("Escape");
        await page.waitForTimeout(150);
      }
      if (await page.locator("#modal[open]").count()) {
        check("providers modal fully closed before the toast walk", false, "dialog still open after 3 Escapes");
      }
      // Seat focus on the composer explicitly — the post-close re-render can
      // strand it on a session card, and walking forward from the card must
      // traverse the whole (large) session list before the toast at the end
      // of <body>. Bad toasts live 5s — keep the walk tight.
      await page.evaluate(() => document.querySelector('textarea[data-input="draft"]')?.focus());

      let dismiss = null;
      for (let i = 0; i < 60; i++) {
        await page.keyboard.press("Tab");
        await page.waitForTimeout(15);
        dismiss = await page.evaluate(() => {
          const el = document.activeElement;
          if (!el) return null;
          return {
            tag: el.tagName,
            isBody: el === document.body,
            action: el.getAttribute?.("data-action") || "",
            ring: getComputedStyle(el).outlineStyle !== "none",
            inToast: Boolean(el.closest?.("#toastContainer")),
            dismissAttr: el.getAttribute?.("data-dismiss-toast") ?? null,
          };
        });
        if (dismiss?.dismissAttr !== null) break;
      }
      const toastStillThere = await page.evaluate(() => Boolean(document.querySelector("#toastContainer .toast")));
      check("toast still present when the walk ends", toastStillThere);
      check("toast Dismiss reachable by Tab", Boolean(dismiss?.dismissAttr !== null && dismiss?.inToast), dismiss?.isBody ? "stranded" : dismiss?.tag || "none");
      check("toast Dismiss has a visible focus ring", dismiss?.ring === true);

      if (dismiss?.dismissAttr !== null) {
        await page.keyboard.press("Enter");
        await page.waitForTimeout(300);
        const gone = await page.evaluate(() => !document.querySelector("#toastContainer .toast"));
        check("Enter on Dismiss clears the toast", gone);
      }
    } finally {
      await browser.close();
    }
  }

  if (seeded) {
    try {
      await deleteSession(seeded);
    } catch {
      // The drill's own thread is disposable; a failed cleanup must not fail
      // the keyboard assertions it already made.
    }
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "overlay-keyboard", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
};

main().catch((err) => {
  console.error("overlay-keyboard drill failed:", err.message);
  process.exit(1);
});
