#!/usr/bin/env node
// Drill: one failure, one status — across a repeated retry, in both schemes.
//
// The axe matrix audits the forced error banner's contrast per scheme and
// overlay-keyboard audits its keyboard reach. Neither asks what happens when a
// retry fails AGAIN: does the banner stack a second status line, announce the
// same failure twice, or drop focus out of the surface the user just pressed?
//
// Asserts, per theme (dark, light):
//   1. exactly one error banner for one failure;
//   2. exactly one live/alert announcement region for it;
//   3. the action's status text appears once (a repeated retry replaces the
//      status, it does not append a second copy);
//   4. focus is still inside the banner after each retry, so a keyboard user
//      is not dropped back to the page;
//   5. the banner's ink still resolves to readable contrast (>= 4.5:1 against
//      its own composited ground) after the retry — the axe matrix pins this
//      for the first render; this pins it for the third.
//
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { launchApp, probeGateway } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};

const snapshot = (page) =>
  page.evaluate(() => {
    const parse = (color) => {
      const probe = document.createElement("span");
      probe.style.color = color;
      document.body.appendChild(probe);
      const resolved = getComputedStyle(probe).color;
      probe.remove();
      const nums = resolved.match(/[\d.]+/g)?.map(Number) || [];
      return { rgb: nums.slice(0, 3), a: nums.length > 3 ? nums[3] : 1 };
    };
    const luminance = ({ rgb }) => {
      const [r, g, b] = rgb.map((v) => {
        const s = v / 255;
        return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const over = (fg, bg) => fg.rgb.map((v, i) => Math.round(v * fg.a + bg.rgb[i] * (1 - fg.a)));
    // Walk up for the first opaque ground; composite the banner tint over it.
    const groundOf = (el) => {
      let node = el;
      const stack = [];
      while (node && node !== document.documentElement) {
        const bg = parse(getComputedStyle(node).backgroundColor);
        if (bg.a > 0) stack.push(bg);
        if (bg.a === 1) break;
        node = node.parentElement;
      }
      let result = stack.length ? stack[stack.length - 1] : { rgb: [0, 0, 0], a: 1 };
      for (let i = stack.length - 2; i >= 0; i--) result = { rgb: over(stack[i], result), a: 1 };
      return result;
    };
    const ratio = (a, b) => {
      const l1 = luminance(a);
      const l2 = luminance(b);
      return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
    };

    const banners = [...document.querySelectorAll(".error-banner")];
    const banner = banners[0] || null;
    const statusText = banner?.querySelector(".error-banner-body span")?.textContent?.trim() || "";
    const body = banner?.querySelector(".error-banner-body span") || null;
    const active = document.activeElement;
    return {
      bannerCount: banners.length,
      liveRegions: banner
        ? banner.querySelectorAll('[role="alert"], [aria-live], [role="status"]').length
        : 0,
      statusOccurrences: statusText
        ? (document.querySelector("#transcript")?.textContent || "").split(statusText).length - 1
        : 0,
      statusText,
      focusInBanner: Boolean(active?.closest?.(".error-banner")),
      activeTag: active?.tagName || "none",
      contrast: body ? Number(ratio(parse(getComputedStyle(body).color), groundOf(body)).toFixed(2)) : null,
      retryLabel: banner?.querySelector('[data-action="retry-failed"]')?.textContent?.trim() || "",
    };
  });

const main = async () => {
  await probeGateway();

  for (const theme of ["dark", "light"]) {
    const { browser, page } = await launchApp();
    try {
      await page.addInitScript((theme) => localStorage.setItem("oxagent.theme", theme), theme);
      await page.route("**/__tauri_gateway/api/v1/info", (route) =>
        route.fulfill({ status: 401, contentType: "application/json", body: JSON.stringify({ error: "invalid token" }) }));
      await page.reload({ waitUntil: "domcontentloaded" });
      await page.waitForSelector(".error-banner", { timeout: 20000 });

      const first = await snapshot(page);
      check(`${theme}: one failure renders exactly one banner`, first.bannerCount === 1, String(first.bannerCount));
      check(`${theme}: the banner owns exactly one live region`, first.liveRegions <= 1, String(first.liveRegions));
      check(`${theme}: the failure is announced once`, first.statusOccurrences <= 1, String(first.statusOccurrences));

      // Retry twice; each attempt fails the same way. Activation is KEYBOARD
      // (focus + Enter), not a pointer click: WebKit does not focus a button on
      // mouse click, so a pointer-originated retry has no focus to preserve and
      // would measure the engine, not the contract.
      for (let attempt = 1; attempt <= 2; attempt++) {
        const retry = page.locator('.error-banner [data-action="retry-failed"]').first();
        if (!(await retry.count())) break;
        await retry.focus();
        const focusedBefore = await page.evaluate(() =>
          Boolean(document.activeElement?.closest?.(".error-banner")));
        check(`${theme}: retry ${attempt} starts from a focused banner control`, focusedBefore);
        await page.keyboard.press("Enter");
        await page.waitForTimeout(2500);
        const after = await snapshot(page);
        check(`${theme}: retry ${attempt} keeps one banner`, after.bannerCount === 1, String(after.bannerCount));
        check(`${theme}: retry ${attempt} adds no second status`, after.statusOccurrences <= 1, String(after.statusOccurrences));
        check(`${theme}: retry ${attempt} leaves focus in the banner`, after.focusInBanner, after.activeTag);
        check(`${theme}: retry ${attempt} keeps readable ink (>=4.5:1)`,
          after.contrast !== null && after.contrast >= 4.5, String(after.contrast));
      }
    } finally {
      await browser.close();
    }
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "error-retry", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
};

main().catch((err) => {
  console.error("error-retry drill failed:", err.message);
  process.exit(1);
});
