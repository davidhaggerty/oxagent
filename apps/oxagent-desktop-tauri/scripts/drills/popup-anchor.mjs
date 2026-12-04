#!/usr/bin/env node
// Drill: popup GEOMETRY, census rows POP-3..POP-15 — the menu-anchor drill
// (legs A-E) owns the context menu's cursor/keyboard/kebab anchors and the
// slash autocomplete's viewport fit; this drill owns the REST of the census:
// the CSS-positioned dropdowns (app-settings gear, composer
// pill popovers), the floating-dropdown family (file-mention + prompt-draft),
// the overlay stack (approval/question floaters, run banner, toasts), the
// float windows, and the canvas viewport host.
//
// Every leg measures getBoundingClientRect pairs against the anchor the
// surface's POSITIONER is supposed to honour, and prints both rects on
// failure. A surface whose positioner is CSS-static is asserted against the
// CSS rule it ships (below/above the trigger, aligned to a named edge) plus
// an occlusion probe (`elementFromPoint` at the popup's centre must resolve
// INSIDE the popup — the only instrument that catches "rendered, but covered
// by another layer").
//
// INSTRUMENT NOTE — entry animations: every popup family here enters through
// `fade-in-up` (opacity 0 + translateY(8px) → 0 over 150ms), so a rect read
// the instant the node appears is 8px low. `rectOf` awaits the element's own
// animations (bounded) before reading; without that, every "opens Npx off"
// assert measures the animation, not the positioner.
//
// Census map (loop doc §3):
//   POP-3 project-group kebab (thread kebab lives in menu-anchor leg D)
//   POP-4 app-settings dropdown — above the pill, right-aligned, uncovered
//   POP-5 app-settings gear (sidebar footer, upward) + collapsed-rail variant
//   POP-6 slash autocomplete flip contract (fit-side assert; viewport leg in A-E)
//   POP-7 file-mention autocomplete (@) — caret anchor, clamped, no overflow
//   POP-8 prompt-draft autocomplete (#) — both branches of
//          placeFloatingDropdown (below-if-it-fits, flipped + capped)
//   POP-9 composer pill popovers (model / permission / agents / ⋯ overflow —
//          the overflow popover now carries the temperature slider the old
//          temp pill owned)
//   POP-10 model picker with a long profile name (F-VIS-11 re-verify)
//   POP-11 canvas viewport host mirrors the pane's client rect
//   POP-12 float windows — inside the viewport at open, after a shrink, and
//          after a persisted-geometry restore
//   POP-13 approval + question floaters — stacked above the composer, centred
//   POP-14 run banner sits on the header's bottom edge (+8px gap), also at 1120
//   POP-15 toasts stack top-centre, growing inward, never off-screen
//
// The shipped Tauri window declares minWidth 1120 / minHeight 720
// (src-tauri/tauri.conf.json), so 1120x720 is the smallest OPERATOR-reachable
// window; the loop census's 520px-height stress state is measured and reported
// as an out-of-range observation, never asserted as an operator-visible defect.
//
// Usage:
//   npm run drill:popup-anchor
//   OXMARK_DRILL_ENGINE=webkit npm run drill:popup-anchor   # WKWebView-faithful rotation
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXMARK_DRILL_ENGINE (chromium | webkit; webkit needs
//      `npx playwright-core install webkit`).
// Fixture note: the benchmark-kind legs need a definition seeded into the
// scratch gateway (`oxagent benchmark create --template oxmark-14 -c <cfg>`);
// without one they SKIP rather than fail.

import { probeGateway, gateway, TOKEN, createSession, deleteSession, launchApp } from "./lib.mjs";
import { mkdirSync, writeFileSync } from "node:fs";

const APP_MIN = { width: 1120, height: 720 };

// Session-hygiene tag (loop doc §2): every session this drill seeds is titled
// `popup-audit:C<N>:*` so a leak is self-identifying from the session id
// alone. The cycle number comes from OXMARK_POPUP_CYCLE (default C2) so a
// cycle bump is an env change at dispatch, not a code edit.
const CYCLE = `popup-audit:${process.env.OXMARK_POPUP_CYCLE || "C2"}`;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  console.log(`${ok ? "✓" : "✗"} ${name}${detail ? ` — ${detail}` : ""}`);
};
const skip = (name, why) => {
  results.push({ name, ok: true, skip: true, detail: why });
  console.log(`- ${name} — SKIP: ${why}`);
};
const note = (name, detail) => {
  results.push({ name, ok: true, note: true, detail });
  console.log(`· ${name} — ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitFor(predicate, label, timeoutMs = 20000, pollMs = 250) {
  for (let i = 0; i < timeoutMs / pollMs; i++) {
    if (await predicate()) return true;
    await sleep(pollMs);
  }
  throw new Error(`timed out waiting for ${label}`);
}
const present = (page, sel) => page.evaluate((s) => Boolean(document.querySelector(s)), sel);

// Rect + viewport + computed z-index + inline max-height, read in ONE evaluate
// (the drill resizes between legs; a cached innerHeight asserts the wrong
// window). Awaits the element's own entry animations first — bounded, so a
// looping spinner inside a surface can't hang the read.
const rectOf = async (page, sel) => {
  await page.evaluate(async (s) => {
    const el = document.querySelector(s);
    if (!el || typeof el.getAnimations !== "function") return;
    const anims = el.getAnimations({ subtree: true });
    await Promise.race([
      Promise.all(anims.map((a) => a.finished.catch(() => {}))),
      new Promise((r) => setTimeout(r, 400)),
    ]);
  }, sel);
  return page.evaluate((s) => {
    const el = document.querySelector(s);
    if (!el) return null;
    const r = el.getBoundingClientRect();
    const cs = getComputedStyle(el);
    return {
      left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height,
      vw: window.innerWidth, vh: window.innerHeight, z: cs.zIndex,
      maxHeight: el.style.maxHeight || "", position: cs.position,
    };
  }, sel);
};

// Occlusion: the popup's centre must hit-test to the popup itself (or a
// descendant). A menu painted at the right coordinates but under a pane's
// stacking context fails here and nowhere else.
const hitTest = async (page, sel) => page.evaluate((s) => {
  const el = document.querySelector(s);
  if (!el) return null;
  const r = el.getBoundingClientRect();
  const x = Math.round((r.left + r.right) / 2);
  const y = Math.round((r.top + r.bottom) / 2);
  const hit = document.elementFromPoint(x, y);
  const inside = Boolean(hit && (el === hit || el.contains(hit)));
  return { x, y, inside, hit: hit ? `${hit.tagName.toLowerCase()}.${String(hit.className).split(" ")[0]}` : "null" };
}, sel);

const insideViewport = (r, edge = 0) =>
  r.left >= edge && r.top >= edge && r.right <= r.vw - edge && r.bottom <= r.vh - edge;
const metric = (r) => `(${Math.round(r.left)},${Math.round(r.top)})..(${Math.round(r.right)},${Math.round(r.bottom)})`;
const visibleArea = (r) => {
  const w = Math.max(0, Math.min(r.right, r.vw) - Math.max(r.left, 0));
  const h = Math.max(0, Math.min(r.bottom, r.vh) - Math.max(r.top, 0));
  return { w: Math.round(w), h: Math.round(h) };
};

const closeDetails = async (page, sel) => {
  await page.evaluate((s) => {
    const d = document.querySelector(s);
    if (d) d.open = false;
  }, sel);
  await sleep(120);
};
const escape = async (page) => {
  await page.keyboard.press("Escape");
  await sleep(200);
};
const setViewport = async (page, vp) => {
  await page.setViewportSize(vp);
  await sleep(450);
};

// Menu rect + the "did it open below its trigger without overlapping it" pair.
const anchorGap = (popup, trigger, side) => side === "below"
  ? { got: popup.top - trigger.bottom, want: 6, detail: `trigger.bottom=${Math.round(trigger.bottom)} popup.top=${Math.round(popup.top)}` }
  : { got: trigger.top - popup.bottom, want: 6, detail: `trigger.top=${Math.round(trigger.top)} popup.bottom=${Math.round(popup.bottom)}` };

const main = async () => {
  await probeGateway();
  const info = await (await gateway("/api/v1/info")).json();
  const workspace = info.workspace;

  // ── Fixture staging ──────────────────────────────────────────────
  // A project-rooted session renders the rail's project group (POP-3) and
  // backs the file-mention index (POP-7); the workspace gets real files so
  // the @ picker has matches. The "popup-many" set is wide enough to push the
  // picker past the space below the caret (the flip branch).
  const projectRoot = `${workspace}/popup-anchor-fixture`;
  mkdirSync(`${projectRoot}/nested`, { recursive: true });
  writeFileSync(`${projectRoot}/alpha-popup-file.txt`, "alpha\n");
  writeFileSync(`${projectRoot}/beta-popup-file.txt`, "beta\n");
  writeFileSync(`${projectRoot}/nested/gamma-popup-file.txt`, "gamma\n");
  for (let i = 0; i < 14; i++) {
    writeFileSync(`${projectRoot}/popup-many-${String(i).padStart(2, "0")}.txt`, `many ${i}\n`);
  }

  const sid = await createSession(`${CYCLE}:chat`);
  // A throwaway thread for the archived-thread kind (POP-1): archived through
  // the real context-menu flow, then right-clicked inside the Archive modal.
  const archSid = await createSession(`${CYCLE}:archive`);
  // A workspace-scope skill so the skills view renders a card with a context
  // menu (POP-1 skill kind).
  mkdirSync(`${workspace}/.agents/skills/popup-anchor-drill`, { recursive: true });
  writeFileSync(
    `${workspace}/.agents/skills/popup-anchor-drill/SKILL.md`,
    "---\nname: popup-anchor-drill\ndescription: Geometry-drill fixture skill for the popup-anchor census.\n---\nFixture body.\n",
  );
  const projRes = await gateway("/api/v1/sessions", {
    method: "POST",
    body: JSON.stringify({ title: `${CYCLE}:project`, project_root: projectRoot }),
  });
  const projBody = await projRes.json();
  const projectSid = projBody?.session_id || projBody?.session?.session_id;
  check("staging: project session created with a root", projRes.ok && Boolean(projectSid), JSON.stringify(projBody).slice(0, 120));

  // Prompt drafts (POP-8): a wide matching set forces the flipped branch, a
  // single unique match exercises the below-the-anchor branch. The titles are
  // deliberately long so the picker row has to bound its label.
  const draftTitles = [];
  for (let i = 0; i < 12; i++) {
    const title = `popup-anchor draft ${String(i).padStart(2, "0")} — a deliberately long title that must stay inside the autocomplete row`;
    draftTitles.push(title);
    await gateway("/api/v1/prompt-drafts", {
      method: "POST",
      body: JSON.stringify({ title, body: "Draft body for the popup-anchor geometry drill.", tags: ["popup-anchor"] }),
    });
  }
  const soloTitle = "popup-anchor solo";
  draftTitles.push(soloTitle);
  const draftRes = await gateway("/api/v1/prompt-drafts", {
    method: "POST",
    body: JSON.stringify({ title: soloTitle, body: "The single-match draft.", tags: ["popup-anchor-solo"] }),
  });
  check("staging: prompt drafts created", draftRes.ok, `HTTP ${draftRes.status}`);

  // A very long profile name for POP-10 (the F-VIS-11 class).
  const longName = `Popup Anchor Extremely Long Profile Name For Width Guard Verification ${"X".repeat(40)}`;
  const profRes = await gateway("/api/v1/provider-config/providers/popup-longname", {
    method: "PUT",
    body: JSON.stringify({
      name: longName,
      role: "big",
      base_url: "http://localhost:1234/v1",
      model: "auto",
      provider_type: "local",
      api_mode: "chat_completions",
    }),
  });
  check("staging: long-name provider profile upserted", profRes.ok, `HTTP ${profRes.status}`);

  const { browser, page } = await launchApp(sid);
  try {
    await page.waitForTimeout(900);
    const ta = page.locator('textarea[data-input="draft"]');

    // ═══ POP-4: app-settings dropdown (sidebar footer) ═════════════
    // The chat header's overflow kebab is gone (header-calm); the dropdown
    // that opens DOWN from a header row no longer exists. The surviving
    // anchored dropdown of this family is the sidebar footer's Settings pill,
    // which opens UP: `.menu-wrap--up .overflow-menu { bottom: calc(100% + 6px) }`.
    const overflowTrigger = ".sidebar-footer [data-action='toggle-menu'][data-menu='app-settings']";
    const overflowWrap = ".sidebar-footer .menu-wrap";
    const overflowMenu = ".sidebar-footer .overflow-menu[data-menu]";
    await page.click(overflowTrigger);
    await waitFor(async () => present(page, overflowMenu), "the app-settings dropdown");
    const wrap = await rectOf(page, overflowWrap);
    let menu = await rectOf(page, overflowMenu);
    const gap4 = anchorGap(menu, wrap, "above");
    check(
      "POP-4: app-settings opens above its pill (+6px gap, no overlap)",
      Math.abs(gap4.got - gap4.want) <= 2,
      `${gap4.detail} gap=${Math.round(gap4.got)} want=${gap4.want}`,
    );
    check(
      "POP-4: app-settings is right-aligned to its wrapper",
      Math.abs(menu.right - wrap.right) <= 2,
      `wrap.right=${Math.round(wrap.right)} menu.right=${Math.round(menu.right)}`,
    );
    check(
      "POP-4: app-settings is fully inside the viewport",
      insideViewport(menu),
      `menu=${metric(menu)} viewport=${menu.vw}x${menu.vh}`,
    );
    let hit = await hitTest(page, overflowMenu);
    check("POP-4: app-settings is not covered by another layer", hit?.inside, `centre=(${hit?.x},${hit?.y}) hit=${hit?.hit}`);
    check("POP-4: app-settings sits above pane chrome (z ≥ 120)", Number(menu.z) >= 120, `z=${menu.z}`);
    await escape(page);
    await waitFor(async () => !(await present(page, overflowMenu)), "app-settings dropdown closed");

    // Adversarial (census §3.1): the app-minimum width and the app-minimum
    // height — the sidebar is docked at both (≥880) and the menu must fit.
    for (const vp of [{ width: 1120, height: 800 }, APP_MIN]) {
      await setViewport(page, vp);
      await page.click(overflowTrigger);
      await waitFor(async () => present(page, overflowMenu), `app-settings dropdown at ${vp.width}x${vp.height}`);
      menu = await rectOf(page, overflowMenu);
      const wrap2 = await rectOf(page, overflowWrap);
      const g2 = anchorGap(menu, wrap2, "above");
      check(
        `POP-4: app-settings honours its anchor at ${vp.width}x${vp.height}`,
        Math.abs(g2.got - g2.want) <= 2,
        `${g2.detail} gap=${Math.round(g2.got)} want=${g2.want}`,
      );
      check(
        `POP-4: app-settings fits the viewport at ${vp.width}x${vp.height}`,
        insideViewport(menu),
        `menu=${metric(menu)} viewport=${menu.vw}x${menu.vh}`,
      );
      hit = await hitTest(page, overflowMenu);
      check(`POP-4: app-settings uncovered at ${vp.width}x${vp.height}`, hit?.inside, `hit=${hit?.hit}`);
      await escape(page);
      await waitFor(async () => !(await present(page, overflowMenu)), "overflow menu closed");
      await setViewport(page, { width: 1440, height: 900 });
    }

    // Census stress state beyond the shipped window range (minHeight 720):
    // measured for the ledger, not asserted as an operator-visible defect.
    await setViewport(page, { width: 1440, height: 520 });
    await page.click(overflowTrigger);
    await waitFor(async () => present(page, overflowMenu), "overflow menu at 520 height");
    menu = await rectOf(page, overflowMenu);
    note(
      "POP-4 stress (1440x520, below the app's 720 minHeight): app-settings viewport fit",
      `menu=${metric(menu)} viewport=1440x520 overflowBottom=${Math.round(Math.max(0, menu.bottom - 520))}px height=${Math.round(menu.height)} (no clamp/scroll on .overflow-menu)`,
    );
    await escape(page);
    await setViewport(page, { width: 1440, height: 900 });

    // ═══ POP-5: app-settings gear (sidebar footer, upward) ═════════
    const gearTrigger = '.sidebar-footer [data-menu="app-settings"]';
    const gearWrap = ".sidebar-footer .menu-wrap--up";
    const gearMenu = ".sidebar-footer .overflow-menu[data-menu]";
    await page.click(gearTrigger);
    await waitFor(async () => present(page, gearMenu), "the app-settings menu");
    const gWrap = await rectOf(page, gearWrap);
    let gMenu = await rectOf(page, gearMenu);
    const gap5 = anchorGap(gMenu, gWrap, "above");
    check(
      "POP-5: footer gear opens upward (menu bottom on the trigger top − 6px)",
      Math.abs(gap5.got - gap5.want) <= 2,
      `${gap5.detail} gap=${Math.round(gap5.got)} want=${gap5.want}`,
    );
    check(
      "POP-5: footer gear menu is fully inside the viewport",
      insideViewport(gMenu),
      `menu=${metric(gMenu)} viewport=${gMenu.vw}x${gMenu.vh}`,
    );
    hit = await hitTest(page, gearMenu);
    check("POP-5: footer gear menu is not covered by another layer", hit?.inside, `hit=${hit?.hit}`);
    await escape(page);
    await waitFor(async () => !(await present(page, gearMenu)), "gear menu closed");

    // The app-minimum window: the settings menu is the tallest static dropdown
    // in the app and its positioner does no measurement.
    await setViewport(page, APP_MIN);
    await page.click(gearTrigger);
    await waitFor(async () => present(page, gearMenu), "the gear menu at the app minimum");
    gMenu = await rectOf(page, gearMenu);
    const gWrap3 = await rectOf(page, gearWrap);
    const gap5b = anchorGap(gMenu, gWrap3, "above");
    check(
      "POP-5: footer gear holds its upward anchor at the app minimum (1120x720)",
      Math.abs(gap5b.got - gap5b.want) <= 2,
      `${gap5b.detail}`,
    );
    check(
      "POP-5: footer gear menu fits the app-minimum viewport",
      insideViewport(gMenu),
      `menu=${metric(gMenu)} viewport=${gMenu.vw}x${gMenu.vh} height=${Math.round(gMenu.height)}`,
    );
    await escape(page);
    await waitFor(async () => !(await present(page, gearMenu)), "gear menu closed");

    // Census stress state (see POP-4 note).
    await setViewport(page, { width: 1120, height: 520 });
    await page.click(gearTrigger);
    await waitFor(async () => present(page, gearMenu), "the gear menu at 520 height");
    gMenu = await rectOf(page, gearMenu);
    note(
      "POP-5 stress (1120x520, below the app's 720 minHeight): gear menu viewport fit",
      `menu=${metric(gMenu)} viewport=${gMenu.vw}x${gMenu.vh} height=${Math.round(gMenu.height)}`,
    );
    await escape(page);

    // Collapsed-rail variant: the rail is the only route to settings while the
    // sidebar is collapsed, and it is the one dropdown in the app anchored to
    // the viewport's LEFT edge (`left: 0` override).
    await page.click('[data-action="hide-sidebar"]');
    await sleep(500);
    if (await present(page, '.activity-rail [data-menu="app-settings"]')) {
      const railWrap = ".activity-rail .menu-wrap--up";
      const railMenu = ".activity-rail .overflow-menu[data-menu]";
      await page.click('.activity-rail [data-menu="app-settings"]');
      await waitFor(async () => present(page, railMenu), "the compact rail gear menu");
      const rWrap = await rectOf(page, railWrap);
      const rMenu = await rectOf(page, railMenu);
      const gap5c = anchorGap(rMenu, rWrap, "above");
      check(
        "POP-5: collapsed-rail gear opens upward from the rail",
        Math.abs(gap5c.got - gap5c.want) <= 2,
        `${gap5c.detail} gap=${Math.round(gap5c.got)} want=${gap5c.want}`,
      );
      check(
        "POP-5: collapsed-rail gear menu is fully inside the viewport (left-edge anchor)",
        insideViewport(rMenu) && rMenu.left >= 0,
        `menu=${metric(rMenu)} viewport=${rMenu.vw}x${rMenu.vh}`,
      );
      hit = await hitTest(page, railMenu);
      check("POP-5: collapsed-rail gear menu is not covered", hit?.inside, `hit=${hit?.hit}`);
      await escape(page);
    } else {
      skip("POP-5: collapsed-rail gear variant", "no app-settings trigger rendered in the activity rail");
    }
    await setViewport(page, { width: 1440, height: 900 });
    if (await present(page, '[data-action="toggle-sidebar"]')) {
      await page.click('[data-action="toggle-sidebar"]');
      await sleep(400);
    }

    // ═══ POP-9: composer pill popovers ═════════════════════════════
    // Pure CSS positioners (`bottom: calc(100% + 8px)` off the <details>),
    // no measurement — the assert is the rule plus viewport fit.
    const pills = [
      // Anchors follow the one-row footer's geometry: the model/thinking/
      // Agents pills sit at the footer's left (left anchor, extending into
      // the center pane — a right anchor would reach under the sidebar);
      // the permission pill and the ⋯ overflow are the trailing right menus.
      { id: "model", details: "details.composer-menu.model-picker", popover: ".model-picker .composer-menu-popover", align: "left" },
      { id: "permission", details: "details.composer-menu.perm-pill", popover: ".perm-pill .composer-menu-popover", align: "right" },
      { id: "agents", details: "details.composer-menu.agents-pill", popover: ".agents-pill .composer-menu-popover", align: "left" },
      { id: "overflow", details: "details.composer-menu.composer-overflow", popover: ".composer-overflow .composer-menu-popover", align: "right" },
      { id: "effort", details: "details.composer-menu.thinking-picker", popover: ".thinking-picker .composer-menu-popover", align: "left" },
    ];
    for (const p of pills) {
      if (!(await present(page, p.details))) {
        skip(`POP-9: ${p.id} pill popover`, `no ${p.details} in this boot (profile/thinking-control gate)`);
        continue;
      }
      await page.click(`${p.details} > summary`);
      await waitFor(async () => present(page, p.popover), `the ${p.id} popover`);
      const d = await rectOf(page, p.details);
      const pop = await rectOf(page, p.popover);
      check(
        `POP-9: ${p.id} popover opens above its pill (pill top − 8px)`,
        Math.abs(pop.bottom - (d.top - 8)) <= 2,
        `pill.top=${Math.round(d.top)} popover.bottom=${Math.round(pop.bottom)} (want ${Math.round(d.top - 8)})`,
      );
      const aligned = p.align === "right"
        ? Math.abs(pop.right - d.right) <= 2
        : Math.abs(pop.left - d.left) <= 2;
      check(
        `POP-9: ${p.id} popover is ${p.align}-aligned to its pill`,
        aligned,
        `pill=${metric(d)} popover=${metric(pop)} (want ${p.align} edge)`,
      );
      check(
        `POP-9: ${p.id} popover is fully inside the viewport`,
        insideViewport(pop),
        `popover=${metric(pop)} viewport=${pop.vw}x${pop.vh}`,
      );
      hit = await hitTest(page, p.popover);
      check(`POP-9: ${p.id} popover is not covered`, hit?.inside, `hit=${hit?.hit}`);
      await closeDetails(page, p.details);
    }

    // Census §3.1: the pill popovers at the app-minimum window.
    await setViewport(page, APP_MIN);
    for (const p of [
      { id: "model", details: "details.composer-menu.model-picker", popover: ".model-picker .composer-menu-popover" },
      { id: "permission", details: "details.composer-menu.perm-pill", popover: ".perm-pill .composer-menu-popover" },
    ]) {
      if (!(await present(page, p.details))) {
        skip(`POP-9: ${p.id} popover at the app minimum`, "pill absent in this boot");
        continue;
      }
      await page.click(`${p.details} > summary`);
      await waitFor(async () => present(page, p.popover), `the ${p.id} popover at 1120`);
      const d = await rectOf(page, p.details);
      const pop = await rectOf(page, p.popover);
      check(
        `POP-9: ${p.id} popover holds its anchor and viewport fit at the app minimum`,
        Math.abs(pop.bottom - (d.top - 8)) <= 2 && insideViewport(pop),
        `pill=${metric(d)} popover=${metric(pop)} viewport=${pop.vw}x${pop.vh}`,
      );
      await closeDetails(page, p.details);
    }
    await setViewport(page, { width: 1440, height: 900 });

    // ═══ POP-10: model picker with a long profile name (F-VIS-11) ══
    await page.click("details.composer-menu.model-picker > summary");
    await waitFor(async () => present(page, ".model-picker .composer-menu-popover"), "the model popover");
    const pop10 = await rectOf(page, ".model-picker .composer-menu-popover");
    const cap = Math.min(420, pop10.vw * 0.9);
    check(
      "POP-10: model popover honours the 420px / 90vw width cap with a long profile name",
      pop10.width <= cap + 1,
      `popover.width=${Math.round(pop10.width)} cap=${Math.round(cap)}`,
    );
    check(
      "POP-10: model popover does not overflow the viewport (long profile name)",
      insideViewport(pop10),
      `popover=${metric(pop10)} viewport=${pop10.vw}x${pop10.vh}`,
    );
    const inner = await page.evaluate(() => {
      const pop = document.querySelector(".model-picker .composer-menu-popover");
      const rows = [...pop.querySelectorAll(".composer-menu-name, .composer-menu-item-name")];
      const overflow = rows
        .filter((r) => r.scrollWidth > r.clientWidth + 1)
        .map((r) => ({ text: r.textContent.trim().slice(0, 40), scroll: r.scrollWidth, client: r.clientWidth }));
      return { popScroll: pop.scrollWidth, popClient: pop.clientWidth, overflow: overflow.slice(0, 4) };
    });
    check(
      "POP-10: long profile name is bounded inside its row (no horizontal bleed)",
      inner.overflow.length === 0 && inner.popScroll <= inner.popClient + 1,
      `popover scrollWidth=${inner.popScroll} clientWidth=${inner.popClient} overflowingRows=${JSON.stringify(inner.overflow)}`,
    );
    await closeDetails(page, "details.composer-menu.model-picker");

    // ═══ POP-3: project-group kebab ════════════════════════════════
    const groupSel = `[data-context="project-group"][data-project-root="${projectRoot}"]`;
    if (await present(page, groupSel)) {
      const kebabSel = `${groupSel} [data-action="open-project-menu"]`;
      if (await present(page, kebabSel)) {
        await page.locator(kebabSel).scrollIntoViewIfNeeded();
        const kb = await rectOf(page, kebabSel);
        await page.click(kebabSel);
        await waitFor(async () => present(page, "#threadContextMenu"), "the project kebab menu");
        const pm = await rectOf(page, "#threadContextMenu");
        check(
          "POP-3: project kebab menu opens just below its button, left aligned",
          Math.abs(pm.left - kb.left) <= 2 && Math.abs(pm.top - (kb.bottom + 4)) <= 2,
          `kebab=(left ${Math.round(kb.left)}, bottom ${Math.round(kb.bottom)}) menu=${metric(pm)}`,
        );
        check("POP-3: project kebab menu stays inside the viewport", insideViewport(pm), `menu=${metric(pm)} viewport=${pm.vw}x${pm.vh}`);
        await escape(page);

        // The clamp-forcing position: the group pushed to the rail's bottom
        // edge (the menu is taller than the space below the kebab).
        await page.evaluate(() => {
          const rail = document.querySelector(".sidebar-scroll, .thread-list, #sessionList, nav");
          if (rail) rail.scrollTop = rail.scrollHeight;
        });
        await sleep(300);
        await page.locator(kebabSel).scrollIntoViewIfNeeded().catch(() => {});
        const kb2 = await rectOf(page, kebabSel);
        if (kb2 && kb2.bottom > kb2.vh * 0.5) {
          await page.click(kebabSel);
          await waitFor(async () => present(page, "#threadContextMenu"), "the low project kebab menu");
          const pm2 = await rectOf(page, "#threadContextMenu");
          check(
            "POP-3: low project kebab menu clamps fully inside the viewport",
            insideViewport(pm2, 7),
            `kebab.bottom=${Math.round(kb2.bottom)} menu=${metric(pm2)} viewport=${pm2.vw}x${pm2.vh}`,
          );
          await escape(page);
        } else {
          skip("POP-3: low project kebab clamp", `kebab did not land in the lower half (bottom=${Math.round(kb2?.bottom ?? -1)})`);
        }
      } else {
        skip("POP-3: project-group kebab", "no open-project-menu button on the group head");
      }
    } else {
      skip("POP-3: project-group kebab", `no project group for ${projectRoot} in the rail`);
    }

    // ═══ POP-1 kinds beyond thread: message + scrolled rail + edges ══
    await ta.click();
    await ta.fill("hello from the popup anchor drill");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(
      async () => /the stream is alive/.test(await page.evaluate(() => document.querySelector("#transcript")?.textContent || "")),
      "the fake-provider reply",
    );
    const msgSel = 'article.message.assistant[data-context="message"]';
    const msgReady = await waitFor(async () => present(page, msgSel), "the assistant message article", 10000).catch(() => false);
    if (msgReady) {
      await page.locator(msgSel).first().scrollIntoViewIfNeeded();
      await ta.click(); // stale focus: the composer, not the message
      const mb = await page.locator(msgSel).first().boundingBox();
      const mx = Math.round(mb.x + Math.min(40, mb.width / 2));
      const my = Math.round(mb.y + mb.height / 2);
      await page.mouse.click(mx, my, { button: "right" });
      await waitFor(async () => present(page, "#threadContextMenu"), "the message menu");
      const mm = await rectOf(page, "#threadContextMenu");
      check(
        "POP-1: right-click on a message anchors to the cursor (stale focus on the composer)",
        Math.abs(mm.left - mx) <= 2 && Math.abs(mm.top - my) <= 2,
        `cursor=(${mx},${my}) menu=${metric(mm)}`,
      );
      await escape(page);
    } else {
      skip("POP-1: message kind", "no assistant message article rendered");
    }

    // Scrolled rail + the rail's right edge: a viewport-coords/fixed-element
    // mismatch only shows once the rail has scrolled.
    const cardSel = `[data-context="thread"][data-session="${sid}"]`;
    await page.evaluate(() => {
      const rail = document.querySelector(".sidebar-scroll, .thread-list, #sessionList, nav");
      if (rail) rail.scrollTop = rail.scrollHeight;
    });
    await sleep(300);
    await page.locator(cardSel).scrollIntoViewIfNeeded().catch(() => {});
    const cb = await page.locator(cardSel).boundingBox();
    const cx = Math.round(cb.x + cb.width - 12);
    const cy = Math.round(cb.y + cb.height / 2);
    await page.mouse.click(cx, cy, { button: "right" });
    await waitFor(async () => present(page, "#threadContextMenu"), "the edge menu");
    const em = await rectOf(page, "#threadContextMenu");
    check(
      "POP-1: right-click near the rail's right edge still anchors to the cursor",
      Math.abs(em.left - cx) <= 2 && Math.abs(em.top - cy) <= 2,
      `cursor=(${cx},${cy}) menu=${metric(em)}`,
    );
    await escape(page);

    // The x-clamp: right-click at the viewport's right edge; the unclamped
    // menu would overhang, so the clamp must engage (right edge ≤ vw − 8).
    const railBox = await page.evaluate(() => {
      const el = document.querySelector('[data-context="thread"]');
      const r = el.getBoundingClientRect();
      return { x: r.right - 6, y: r.top + r.height / 2 };
    });
    await page.mouse.click(Math.round(railBox.x), Math.round(railBox.y), { button: "right" });
    await waitFor(async () => present(page, "#threadContextMenu"), "the x-clamp menu");
    const xm = await rectOf(page, "#threadContextMenu");
    check(
      "POP-1: menu near the viewport's right edge clamps fully inside",
      xm.right <= xm.vw - 7 && xm.left >= 7,
      `menu=${metric(xm)} viewport=${xm.vw}x${xm.vh}`,
    );
    await escape(page);

    // ═══ POP-6: slash autocomplete flip contract ═══════════════════
    await ta.click();
    await ta.fill("");
    await ta.type("/");
    await waitFor(async () => present(page, "#slashAutocomplete"), "the slash autocomplete");
    const slash = await rectOf(page, "#slashAutocomplete");
    const taRect = await rectOf(page, 'textarea[data-input="draft"]');
    if (slash.bottom <= taRect.top + 2) {
      check(
        "POP-6: flipped slash autocomplete sits its bottom on the anchor top − 4px",
        Math.abs(slash.bottom - (taRect.top - 4)) <= 2,
        `textarea.top=${Math.round(taRect.top)} slash.bottom=${Math.round(slash.bottom)} (want ${Math.round(taRect.top - 4)})`,
      );
      check(
        "POP-6: flipped slash autocomplete caps its height to the space above",
        Boolean(slash.maxHeight) && slash.top >= 8,
        `maxHeight=${slash.maxHeight} top=${Math.round(slash.top)}`,
      );
    } else {
      check(
        "POP-6: slash autocomplete below the anchor sits at anchor bottom + 4px",
        Math.abs(slash.top - (taRect.bottom + 4)) <= 2,
        `textarea.bottom=${Math.round(taRect.bottom)} slash.top=${Math.round(slash.top)}`,
      );
    }
    check("POP-6: slash autocomplete is fully inside the viewport", insideViewport(slash), `slash=${metric(slash)} viewport=${slash.vw}x${slash.vh}`);
    check(
      "POP-6: slash autocomplete keeps an 8px right-edge margin (F-POP-2)",
      slash.vw - slash.right >= 8,
      `slash=${metric(slash)} viewport=${slash.vw} margin=${Math.round(slash.vw - slash.right)}px`,
    );

    // Census §3.1: the same dropdown at the app-minimum window, plus a wide
    // window. The panel carries no CSS width (shrink-to-fit), so the
    // interesting measurement is how close its right edge lands to the
    // viewport edge — at a wide window the content-size is the binding
    // constraint, at a narrow one the available space is.
    await setViewport(page, APP_MIN);
    await ta.fill("");
    await ta.type("/");
    await waitFor(async () => present(page, "#slashAutocomplete"), "the slash autocomplete at 1120");
    const slashNarrow = await rectOf(page, "#slashAutocomplete");
    check(
      "POP-6: slash autocomplete fits the app-minimum viewport (1120x720)",
      insideViewport(slashNarrow),
      `slash=${metric(slashNarrow)} viewport=${slashNarrow.vw}x${slashNarrow.vh} rightMargin=${Math.round(slashNarrow.vw - slashNarrow.right)}px`,
    );
    note(
      "POP-6 evidence: slash right-edge margin at the app minimum",
      `slash=${metric(slashNarrow)} margin=${Math.round(slashNarrow.vw - slashNarrow.right)}px`,
    );
    await setViewport(page, { width: 1800, height: 900 });
    await ta.fill("");
    await ta.type("/");
    await waitFor(async () => present(page, "#slashAutocomplete"), "the slash autocomplete at 1800");
    const slashWide = await rectOf(page, "#slashAutocomplete");
    note(
      "POP-6 evidence: slash width at a wide window (content-sized or always flush?)",
      `slash=${metric(slashWide)} width=${Math.round(slashWide.width)} margin=${Math.round(slashWide.vw - slashWide.right)}px`,
    );
    await setViewport(page, { width: 1440, height: 900 });
    await ta.fill("");
    await page.keyboard.press("Escape");

    // ═══ POP-7: file-mention autocomplete (@) ══════════════════════
    // Needs the project-rooted session so the workspace file index has entries.
    const { browser: b7, page: p7 } = await launchApp(projectSid);
    try {
      await p7.waitForTimeout(900);
      const ta7 = p7.locator('textarea[data-input="draft"]');
      // Branch 1: a narrow query (3 matches) — the picker fits under the caret.
      await ta7.click();
      await ta7.type(" @alpha");
      const opened = await waitFor(async () => present(p7, "#fileMentionAutocomplete"), "the file-mention autocomplete", 8000).catch(() => false);
      if (!opened) {
        skip("POP-7: file-mention autocomplete", "the @ picker did not open (no matching workspace entries or index unavailable)");
      } else {
        const fm = await rectOf(p7, "#fileMentionAutocomplete");
        const ta7Rect = await rectOf(p7, 'textarea[data-input="draft"]');
        check(
          "POP-7: file-mention picker stays in the composer's band (below-or-above the caret, no detachment)",
          fm.bottom <= ta7Rect.bottom + 24 || fm.top <= ta7Rect.top + 4,
          `picker=${metric(fm)} textarea=${metric(ta7Rect)}`,
        );
        check(
          "POP-7: file-mention picker is fully inside the viewport",
          insideViewport(fm),
          `picker=${metric(fm)} viewport=${fm.vw}x${fm.vh} maxHeight=${fm.maxHeight}`,
        );
        hit = await hitTest(p7, "#fileMentionAutocomplete");
        check("POP-7: file-mention picker is not covered", hit?.inside, `hit=${hit?.hit}`);
        check(
          "POP-7: file-mention picker starts at the caret, never left of the composer",
          fm.left >= ta7Rect.left - 2,
          `picker.left=${Math.round(fm.left)} textarea.left=${Math.round(ta7Rect.left)}`,
        );

        // Branch 2: a wide query (17 matches) — the list no longer fits below
        // the caret, so placeFloatingDropdown flips it above and caps it.
        await ta7.fill("");
        await ta7.type(" @popup");
        const wide = await waitFor(async () => present(p7, "#fileMentionAutocomplete"), "the wide mention picker", 8000).catch(() => false);
        if (wide) {
          await sleep(250);
          const fm2 = await rectOf(p7, "#fileMentionAutocomplete");
          check(
            "POP-7: wide mention picker flips above the composer or caps its height",
            fm2.bottom <= ta7Rect.bottom + 2 || fm2.height <= ta7Rect.top,
            `picker=${metric(fm2)} height=${Math.round(fm2.height)} textarea.top=${Math.round(ta7Rect.top)} maxHeight=${fm2.maxHeight}`,
          );
          check(
            "POP-7: wide mention picker is fully inside the viewport",
            insideViewport(fm2),
            `picker=${metric(fm2)} viewport=${fm2.vw}x${fm2.vh} maxHeight=${fm2.maxHeight}`,
          );
          // Narrow window + a caret pushed right: the horizontal clamp
          // (`innerWidth − 388`) has to engage, or the picker leaves the edge.
          await p7.setViewportSize({ width: 1120, height: 720 });
          await sleep(450);
          await ta7.fill("");
          await ta7.type(` ${"wide ".repeat(40)}@popup`);
          await sleep(500);
          const fm3 = await rectOf(p7, "#fileMentionAutocomplete");
          if (fm3) {
            check(
              "POP-7: mention picker clamps inside a narrow viewport (1120px)",
              fm3.right <= fm3.vw - 8 && fm3.left >= 8,
              `picker=${metric(fm3)} viewport=${fm3.vw}x${fm3.vh}`,
            );
          } else {
            skip("POP-7: narrow-viewport clamp", "the picker closed on the long-line caret move");
          }
        } else {
          skip("POP-7: wide mention picker (flip branch)", "the wide query closed the picker");
        }
      }
    } finally {
      await b7.close();
    }

    // ═══ POP-8: prompt-draft autocomplete (#), both helper branches ═
    const taRect8 = await rectOf(page, 'textarea[data-input="draft"]');
    await ta.click();
    await ta.fill("");
    await ta.type(" #popup");
    const tallOpened = await waitFor(async () => present(page, "#promptDraftAutocomplete"), "the prompt-draft autocomplete", 8000).catch(() => false);
    if (!tallOpened) {
      skip("POP-8: prompt-draft autocomplete", "the # picker did not open (no matching drafts)");
    } else {
      await sleep(250);
      const pd = await rectOf(page, "#promptDraftAutocomplete");
      const taNow = await rectOf(page, 'textarea[data-input="draft"]');
      if (pd.bottom <= taNow.top + 2) {
        check(
          "POP-8: tall draft picker flips above the textarea (bottom on the anchor top − 4px)",
          Math.abs(pd.bottom - (taNow.top - 4)) <= 2,
          `textarea.top=${Math.round(taNow.top)} picker.bottom=${Math.round(pd.bottom)} (want ${Math.round(taNow.top - 4)})`,
        );
        check(
          "POP-8: flipped draft picker caps its height to the space above",
          Boolean(pd.maxHeight) && pd.top >= 8,
          `maxHeight=${pd.maxHeight} top=${Math.round(pd.top)}`,
        );
      } else {
        check(
          "POP-8: draft picker below the textarea sits at anchor bottom + 4px",
          Math.abs(pd.top - (taNow.bottom + 4)) <= 2,
          `textarea.bottom=${Math.round(taNow.bottom)} picker.top=${Math.round(pd.top)} (want ${Math.round(taNow.bottom + 4)})`,
        );
      }
    check(
      "POP-8: draft picker is left-aligned to the composer and inside the viewport",
      Math.abs(pd.left - taNow.left) <= 2 && insideViewport(pd),
      `picker=${metric(pd)} textarea.left=${Math.round(taNow.left)} viewport=${pd.vw}x${pd.vh}`,
    );
    check(
      "POP-8: draft picker keeps an 8px right-edge margin (F-POP-2)",
      pd.vw - pd.right >= 8,
      `picker=${metric(pd)} viewport=${pd.vw} margin=${Math.round(pd.vw - pd.right)}px`,
    );
      const row = await page.evaluate(() => {
        const pop = document.querySelector("#promptDraftAutocomplete");
        const el = pop?.querySelector('[role="option"], .file-mention-item, .prompt-draft-item');
        return el ? { scroll: el.scrollWidth, client: el.clientWidth, text: el.textContent.trim().slice(0, 40) } : null;
      });
      if (row) {
        check(
          "POP-8: long draft title is bounded inside its row",
          row.scroll <= row.client + 1,
          `row scrollWidth=${row.scroll} clientWidth=${row.client} text="${row.text}"`,
        );
      }
      // Branch 2: a single-match query — the picker fits below the anchor.
      await ta.fill("");
      await ta.type(" #solo");
      await sleep(500);
      const pd2 = await rectOf(page, "#promptDraftAutocomplete");
      if (pd2) {
        const ta2 = await rectOf(page, 'textarea[data-input="draft"]');
        const below = Math.abs(pd2.top - (ta2.bottom + 4)) <= 2;
        const above = Math.abs(pd2.bottom - (ta2.top - 4)) <= 2;
        check(
          "POP-8: single-match draft picker honours the below-if-it-fits branch",
          below || above,
          `picker=${metric(pd2)} textarea=${metric(ta2)} belowΔ=${Math.round(pd2.top - ta2.bottom)} aboveΔ=${Math.round(ta2.top - pd2.bottom)}`,
        );
      } else {
        skip("POP-8: single-match branch", "the picker closed on the solo query");
      }

      // Census §3.1: the picker at the app-minimum window.
      await setViewport(page, APP_MIN);
      await ta.fill("");
      await ta.type(" #popup");
      await sleep(600);
      const pd3 = await rectOf(page, "#promptDraftAutocomplete");
      if (pd3) {
        check(
          "POP-8: draft picker fits the app-minimum viewport (1120x720)",
          insideViewport(pd3),
          `picker=${metric(pd3)} viewport=${pd3.vw}x${pd3.vh} rightMargin=${Math.round(pd3.vw - pd3.right)}px`,
        );
        note(
          "POP-8 evidence: draft picker right-edge margin at the app minimum",
          `picker=${metric(pd3)} margin=${Math.round(pd3.vw - pd3.right)}px`,
        );
      } else {
        skip("POP-8: app-minimum viewport", "the picker closed on the app-minimum re-query");
      }
      await setViewport(page, { width: 1440, height: 900 });
    }
    await ta.fill("");
    await page.keyboard.press("Escape");

    // ═══ POP-13: approval + question floaters ══════════════════════
    await ta.fill("approval drill please");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(async () => present(page, ".approval-floater"), "the approval floater");
    const composer = await rectOf(page, 'form[data-form="send-message"]');
    const floater = await rectOf(page, ".approval-floater-stack");
    check(
      "POP-13: approval floater stack sits above the composer",
      floater !== null && floater.bottom <= composer.top + 1,
      `stack=${floater ? metric(floater) : "null"} composer.top=${Math.round(composer.top)}`,
    );
    check(
      "POP-13: approval floater stack is centred on the composer",
      Math.abs((floater.left + floater.right) / 2 - (composer.left + composer.right) / 2) <= 2,
      `stackCentre=${Math.round((floater.left + floater.right) / 2)} composerCentre=${Math.round((composer.left + composer.right) / 2)}`,
    );
    check(
      "POP-13: approval floater is inside the viewport (never below the bottom)",
      insideViewport(floater, 0) && floater.bottom <= floater.vh,
      `stack=${metric(floater)} viewport=${floater.vw}x${floater.vh}`,
    );
    hit = await hitTest(page, ".approval-floater");
    check("POP-13: approval floater is not covered by another layer", hit?.inside, `hit=${hit?.hit}`);
    const cardRect = await rectOf(page, ".approval-floater");
    check("POP-13: approval floater sits above the pane chrome (z ≥ 200)", Number(cardRect.z) >= 200, `z=${cardRect.z}`);
    // Resolve it (Deny) so the next legs start from a clean run.
    const deny = page.locator('.approval-floater [data-action="resolve-oxloop"][data-approved="false"], .approval-floater [data-action="deny-oxloop"]').first();
    if (await deny.count()) {
      await deny.click();
      await waitFor(async () => !(await present(page, ".approval-floater")), "the approval floater cleared", 20000);
    }

    // Two cards at once ("questions please") — the stacking contract.
    await ta.fill("questions please");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(async () => present(page, ".approval-floater--question"), "the question floaters", 25000);
    await sleep(700);
    const cards = await page.evaluate(() => {
      const els = [...document.querySelectorAll(".approval-floater")];
      return els.map((el) => {
        const r = el.getBoundingClientRect();
        return { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
      });
    });
    if (cards.length >= 2) {
      const sorted = [...cards].sort((a, b) => a.top - b.top);
      const overlaps = sorted.slice(1).filter((c, i) => c.top < sorted[i].bottom - 1);
      check(
        "POP-13: stacked floaters do not overlap each other",
        overlaps.length === 0,
        `cards=${JSON.stringify(sorted.map((c) => ({ top: Math.round(c.top), bottom: Math.round(c.bottom) })))}`,
      );
      check(
        "POP-13: every stacked floater is inside the viewport",
        sorted.every((c) => c.left >= 0 && c.right <= 1440 && c.top >= 0 && c.bottom <= 900),
        JSON.stringify(sorted.map((c) => ({ l: Math.round(c.left), t: Math.round(c.top), r: Math.round(c.right), b: Math.round(c.bottom) }))),
      );
      // The app-minimum window: floaters anchored to the composer cannot leave
      // the BOTTOM (they grow upward) but can leave the top.
      await setViewport(page, APP_MIN);
      const tall = await page.evaluate(() => {
        const els = [...document.querySelectorAll(".approval-floater")];
        return els.map((el) => {
          const r = el.getBoundingClientRect();
          return { top: Math.round(r.top), left: Math.round(r.left), right: Math.round(r.right) };
        });
      });
      check(
        "POP-13: floaters stay reachable at the app-minimum window (top ≥ 0)",
        tall.every((c) => c.top >= 0),
        `cards=${JSON.stringify(tall)} viewport=${APP_MIN.width}x${APP_MIN.height}`,
      );
      await setViewport(page, { width: 1440, height: 900 });
    } else {
      skip("POP-13: stacked question floaters", `expected 2 cards, rendered ${cards.length}`);
    }
    // Answer the questions to clear the run.
    for (let i = 0; i < 5; i++) {
      const answer = page.locator('.approval-floater--question [data-action="resolve-oxloop"]').first();
      if (!(await answer.count())) break;
      await answer.click();
      await sleep(500);
    }
    await waitFor(async () => !(await present(page, ".approval-floater")), "the question floaters cleared", 25000).catch(() => {});

    // ═══ POP-15: toasts ════════════════════════════════════════════
    // Toast 1: copy a message (good). Toast 2: a forced settings-load failure
    // (bad). Two distinct rows prove the stack's growth + its bound.
    const msg = page.locator(msgSel).first();
    if (await msg.count()) {
      await msg.scrollIntoViewIfNeeded();
      const mb2 = await msg.boundingBox();
      await page.mouse.click(Math.round(mb2.x + 30), Math.round(mb2.y + mb2.height / 2), { button: "right" });
      await waitFor(async () => present(page, "#threadContextMenu"), "the message menu");
      await page.evaluate(() => {
        const item = [...document.querySelectorAll("#threadContextMenu button")].find((b) => b.textContent.trim() === "Copy message");
        item?.click();
      });
      await waitFor(async () => present(page, "#toastContainer .toast"), "the toast");
      await page.route("**/api/v1/recovery-settings", (route) => route.fulfill({ status: 500, body: "boom" }));
      await page.click(overflowTrigger);
      await page.evaluate(() => {
        const item = [...document.querySelectorAll(".chat-controls .overflow-menu button")].find((b) => /Session settings/i.test(b.textContent));
        item?.click();
      });
      await sleep(1400);
      const toasts = await page.evaluate(() => {
        const container = document.querySelector("#toastContainer");
        if (!container) return null;
        const cs = getComputedStyle(container);
        const rows = [...container.querySelectorAll(".toast")].map((el) => {
          const r = el.getBoundingClientRect();
          return { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
        });
        return { position: cs.position, z: cs.zIndex, rows, vw: window.innerWidth, vh: window.innerHeight };
      });
      if (toasts && toasts.rows.length >= 2) {
        const sorted = [...toasts.rows].sort((a, b) => a.top - b.top);
        check(
          "POP-15: toast stack is fixed to the viewport's top-centre",
          toasts.position === "fixed" && Math.abs(sorted[0].top - 16) <= 2 &&
            Math.abs((sorted[0].left + sorted[0].right) / 2 - toasts.vw / 2) <= 2,
          `rows=${JSON.stringify(sorted.map((r) => ({ top: Math.round(r.top), centre: Math.round((r.left + r.right) / 2) })))} vw=${toasts.vw} wantTop=16`,
        );
        check(
          "POP-15: toast rows stack inward (downward) without overlapping",
          sorted.slice(1).every((r, i) => r.top >= sorted[i].bottom - 1),
          JSON.stringify(sorted.map((r) => ({ top: Math.round(r.top), bottom: Math.round(r.bottom) }))),
        );
        check(
          "POP-15: no toast row is off-screen",
          sorted.every((r) => r.top >= 0 && r.bottom <= toasts.vh && r.left >= 0 && r.right <= toasts.vw),
          `rows=${JSON.stringify(sorted.map((r) => ({ l: Math.round(r.left), t: Math.round(r.top), r: Math.round(r.right), b: Math.round(r.bottom) })))} viewport=${toasts.vw}x${toasts.vh}`,
        );
        check("POP-15: toast layer sits above every pane (z ≥ 9999)", Number(toasts.z) >= 9999, `z=${toasts.z}`);
        // Census §3.1: the same stack at the app-minimum window.
        await setViewport(page, APP_MIN);
        const narrowRows = await page.evaluate(() => {
          const c = document.querySelector("#toastContainer");
          if (!c) return null;
          return [...c.querySelectorAll(".toast")].map((el) => {
            const r = el.getBoundingClientRect();
            return { left: Math.round(r.left), right: Math.round(r.right), top: Math.round(r.top), bottom: Math.round(r.bottom) };
          });
        });
        if (narrowRows && narrowRows.length) {
          check(
            "POP-15: toast rows stay inside the app-minimum viewport",
            narrowRows.every((r) => r.left >= 0 && r.right <= APP_MIN.width && r.top >= 0),
            `rows=${JSON.stringify(narrowRows)} viewport=${APP_MIN.width}x${APP_MIN.height}`,
          );
        } else {
          skip("POP-15: app-minimum viewport", "no toast rows left on screen at the resize");
        }
        await setViewport(page, { width: 1440, height: 900 });
      } else {
        skip("POP-15: toast stack", `expected 2+ toast rows, rendered ${toasts ? toasts.rows.length : 0}`);
      }
      await page.unroute("**/api/v1/recovery-settings");
    } else {
      skip("POP-15: toasts", "no message to copy");
    }

    // ═══ POP-12: float windows ═════════════════════════════════════
    await page.click('[data-action="command-window"]');
    await waitFor(async () => present(page, "#floatWindow-command"), "the command float window");
    let fw = await rectOf(page, "#floatWindow-command");
    check(
      "POP-12: float window opens fully inside the viewport",
      insideViewport(fw, 8),
      `window=${metric(fw)} viewport=${fw.vw}x${fw.vh}`,
    );
    check(
      "POP-12: float window opens at its configured gutter (right 24 / top 24)",
      Math.abs(fw.right - (fw.vw - 24)) <= 2 && Math.abs(fw.top - 24) <= 2,
      `window.right=${Math.round(fw.right)} (want ${Math.round(fw.vw - 24)}) window.top=${Math.round(fw.top)} want 24`,
    );

    // The gesture clamp: drag to the bottom-right corner; the clamp must hold
    // the window inside (8px gutter) and persist the landing geometry.
    const bar = await rectOf(page, "#floatWindow-command .float-window-bar");
    await page.mouse.move(Math.round((bar.left + bar.right) / 2), Math.round((bar.top + bar.bottom) / 2));
    await page.mouse.down();
    await page.mouse.move(bar.left + 900, bar.top + 900, { steps: 12 });
    await page.mouse.up();
    await sleep(400);
    const dragged = await rectOf(page, "#floatWindow-command");
    check(
      "POP-12: drag clamp keeps the window inside the viewport (8px gutter)",
      dragged.right <= dragged.vw - 7 && dragged.bottom <= dragged.vh - 7 && dragged.left >= 7 && dragged.top >= 7,
      `window=${metric(dragged)} viewport=${dragged.vw}x${dragged.vh}`,
    );
    const persisted = await page.evaluate(() => localStorage.getItem("oxagent.floatWindow.command"));
    note("POP-12 evidence: persisted geometry after the drag", String(persisted).slice(0, 160));

    // Adversarial: the operator narrows the window after the drag. The gesture
    // clamp cached the viewport at drag start and no resize handler re-clamps.
    await setViewport(page, APP_MIN);
    fw = await rectOf(page, "#floatWindow-command");
    const vis = visibleArea(fw);
    check(
      "POP-12: an open float window stays reachable after narrowing to the app minimum",
      vis.w >= 40 && vis.h >= 24,
      `window=${metric(fw)} viewport=${fw.vw}x${fw.vh} visible=${vis.w}x${vis.h}`,
    );
    // The remembered-position path: reload (fresh page, persisted geometry)
    // and reopen at the same narrowed viewport.
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1600);
    await page.click('[data-action="command-window"]');
    await waitFor(async () => present(page, "#floatWindow-command"), "the restored float window");
    fw = await rectOf(page, "#floatWindow-command");
    const vis2 = visibleArea(fw);
    check(
      "POP-12: a restored float window is not off-screen at the narrowed viewport",
      vis2.w >= 40 && vis2.h >= 24,
      `window=${metric(fw)} viewport=${fw.vw}x${fw.vh} visible=${vis2.w}x${vis2.h}`,
    );
    if (vis2.w < 40 || vis2.h < 24) {
      note("POP-12 evidence: restored geometry vs narrowed viewport", `persisted=${String(persisted).slice(0, 120)} window=${metric(fw)} viewport=${fw.vw}x${fw.vh}`);
    }
    await setViewport(page, { width: 1440, height: 900 });
    await page.evaluate(() => {
      document.querySelector('[data-action="float-window-close"][data-window="command"]')?.click();
      localStorage.removeItem("oxagent.floatWindow.command");
    });

    // ═══ POP-11: canvas viewport host ══════════════════════════════
    // Push a loopback browser tab through the operator route, then open the
    // panel's Canvas tab through the app's own state module (the launcher path
    // does not re-fetch the tab snapshot) and assert the overlay host mirrors
    // the pane's client rect — then re-assert after a viewport resize.
    const push = await gateway(`/api/v1/sessions/${sid}/canvas`, {
      method: "POST",
      body: JSON.stringify({ action: "show_url", url: "http://127.0.0.1:1234/", title: "Popup anchor geometry" }),
    });
    if (!push.ok) {
      skip("POP-11: canvas viewport host", `canvas push failed: HTTP ${push.status} ${(await push.text()).slice(0, 100)}`);
    } else {
      await page.evaluate(async () => {
        const mod = await import("/src/state.js");
        mod.openCanvas?.();
      });
      await sleep(1200);
      const placeholderUp = await waitFor(async () => present(page, "[data-panel-viewport]"), "the canvas pane placeholder", 10000).catch(() => false);
      if (!placeholderUp) {
        skip("POP-11: canvas viewport host", "no canvas pane placeholder rendered (panel tab did not mount)");
      } else {
        const host = await rectOf(page, "#panelViewportHost");
        const pane = await rectOf(page, "[data-panel-viewport]");
        check(
          "POP-11: canvas host covers the pane's client rect at open",
          host !== null && Math.abs(host.left - pane.left) <= 2 && Math.abs(host.top - pane.top) <= 2 &&
            Math.abs(host.width - pane.width) <= 2 && Math.abs(host.height - pane.height) <= 2,
          `host=${host ? metric(host) : "null"} pane=${metric(pane)}`,
        );
        check(
          "POP-11: canvas host layer is the dock rung (inline z 90)",
          host !== null && Number(host.z) === 90,
          `host.z=${host?.z} position=${host?.position}`,
        );
        // Z-order with the pane open: the header dropdown (z 120) must still
        // win over the canvas host (z 90) — "no clip by any pane".
        await page.click(overflowTrigger);
        await waitFor(async () => present(page, overflowMenu), "the overflow menu over the canvas pane");
        const hitOverCanvas = await hitTest(page, overflowMenu);
        check(
          "POP-4: app-settings still wins over an open canvas pane (z 120 > 90)",
          hitOverCanvas?.inside,
          `hit=${hitOverCanvas?.hit} menu=${metric(await rectOf(page, overflowMenu))}`,
        );
        await escape(page);
        await setViewport(page, APP_MIN);
        const host2 = await rectOf(page, "#panelViewportHost");
        const pane2 = await rectOf(page, "[data-panel-viewport]");
        check(
          "POP-11: canvas host re-syncs to the pane after a viewport resize",
          host2 !== null && pane2 !== null && Math.abs(host2.left - pane2.left) <= 2 &&
            Math.abs(host2.top - pane2.top) <= 2 && Math.abs(host2.width - pane2.width) <= 2 &&
            Math.abs(host2.height - pane2.height) <= 2,
          `host=${host2 ? metric(host2) : "null"} pane=${pane2 ? metric(pane2) : "null"}`,
        );
        await setViewport(page, { width: 1440, height: 900 });
      }
    }

    // ═══ POP-14: run banner overlay ════════════════════════════════
    // Last: it leaves the session with a non-nominal lastRun (the banner stays
    // up), which would pollute the overlay-adjacent legs above.
    await ta.fill("error please");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    const bannerUp = await waitFor(async () => present(page, ".run-banner"), "the run banner", 30000).catch(() => false);
    if (!bannerUp) {
      skip("POP-14: run banner overlay", "no run banner after a failed run");
    } else {
      await sleep(500);
      const bannerPair = await page.evaluate(() => {
        const workspace = document.querySelector(".chat-workspace");
        const header = workspace?.querySelector(".chat-header");
        const banner = workspace?.querySelector(".run-banner");
        if (!header || !banner) return null;
        const h = header.getBoundingClientRect();
        const b = banner.getBoundingClientRect();
        return {
          headerBottom: h.bottom, bannerTop: b.top, bannerLeft: b.left, bannerRight: b.right,
          vw: window.innerWidth, vh: window.innerHeight,
        };
      });
      check(
        "POP-14: run banner top sits on the header's bottom edge + 8px",
        bannerPair !== null && Math.abs(bannerPair.bannerTop - (bannerPair.headerBottom + 8)) <= 2,
        bannerPair ? `header.bottom=${Math.round(bannerPair.headerBottom)} banner.top=${Math.round(bannerPair.bannerTop)} (want ${Math.round(bannerPair.headerBottom + 8)})` : "banner/header missing",
      );
      check(
        "POP-14: run banner does not overlap or clip the header",
        bannerPair !== null && bannerPair.bannerTop >= bannerPair.headerBottom,
        bannerPair ? `banner.top=${Math.round(bannerPair.bannerTop)} header.bottom=${Math.round(bannerPair.headerBottom)}` : "banner/header missing",
      );
      check(
        "POP-14: run banner is horizontally inside the viewport",
        bannerPair !== null && bannerPair.bannerLeft >= 0 && bannerPair.bannerRight <= bannerPair.vw,
        bannerPair ? `banner=[${Math.round(bannerPair.bannerLeft)},${Math.round(bannerPair.bannerRight)}] vw=${bannerPair.vw}` : "banner missing",
      );
      // F-VIS-13 re-verify at the app-minimum width: the header wraps (folds),
      // which is exactly when the measured offset used to under-shoot.
      await setViewport(page, { width: 1120, height: 800 });
      const bannerPair2 = await page.evaluate(() => {
        const workspace = document.querySelector(".chat-workspace");
        const header = workspace?.querySelector(".chat-header");
        const banner = workspace?.querySelector(".run-banner");
        if (!header || !banner) return null;
        const h = header.getBoundingClientRect();
        const b = banner.getBoundingClientRect();
        return { headerBottom: h.bottom, bannerTop: b.top };
      });
      check(
        "POP-14: run banner re-anchors at 1120px width (F-VIS-13 re-verify)",
        bannerPair2 !== null && Math.abs(bannerPair2.bannerTop - (bannerPair2.headerBottom + 8)) <= 2,
        bannerPair2 ? `header.bottom=${Math.round(bannerPair2.headerBottom)} banner.top=${Math.round(bannerPair2.bannerTop)} (want ${Math.round(bannerPair2.headerBottom + 8)})` : "banner/header missing",
      );
      await setViewport(page, { width: 1440, height: 900 });
    }

    // ═══ POP-1 kinds: benchmark-definition + benchmark-run ═════════
    // The last two data-context kinds. Same cursor positioner as the kinds
    // above, but the anchor lives in the Benchmarks center tab, whose card
    // list scrolls independently of the rail. Requires the definition seeded
    // by the caller (`oxagent benchmark create --template oxmark-14`).
    //
    // The run is created BEFORE the tab opens and cancelled immediately: the
    // lab panel renders the run list it fetched on mount, and an ACTIVE run
    // lives in the queue strip rather than as a `[data-context="benchmark-run"]`
    // card — only a terminal one gets the card this leg anchors on (probed
    // live: create → cancel → card renders; create → still running → no card).
    const defs = await (await gateway("/api/v1/benchmarks")).json();
    const benchId = (defs?.benchmarks || defs)?.[0]?.benchmark_id;
    let runId = null;
    if (benchId) {
      const runRes = await gateway(`/api/v1/benchmarks/${benchId}/runs`, {
        method: "POST",
        body: JSON.stringify({ agents: ["auto"], samples: 1 }),
      });
      const runBody = await runRes.json().catch(() => ({}));
      runId = runBody?.run_id || runBody?.run?.run_id || runBody?.benchmark_run_id || null;
      if (runId) {
        await gateway(`/api/v1/benchmark-runs/${runId}/cancel`, { method: "POST", body: "{}" }).catch(() => {});
        await sleep(800);
      } else {
        note("POP-1 evidence: benchmark run create", `HTTP ${runRes.status} ${JSON.stringify(runBody).slice(0, 120)}`);
      }
    }
    // Reload before opening the tab: the lab panel renders the run list from
    // the snapshot it fetched when it mounted, and a tab re-activation does
    // not refetch — a run created after that fetch never grows a card.
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1600);
    await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
    await sleep(1800);
    const defSel = '[data-context="benchmark-definition"]';
    if (await present(page, defSel)) {
      await page.locator(defSel).first().scrollIntoViewIfNeeded();
      const db = await page.locator(defSel).first().boundingBox();
      const dx = Math.round(db.x + Math.min(60, db.width / 2));
      const dy = Math.round(db.y + db.height / 2);
      await page.mouse.click(dx, dy, { button: "right" });
      await waitFor(async () => present(page, "#threadContextMenu"), "the definition menu");
      const dm = await rectOf(page, "#threadContextMenu");
      check(
        "POP-1: right-click on a benchmark definition anchors to the cursor",
        Math.abs(dm.left - dx) <= 2 && Math.abs(dm.top - dy) <= 2,
        `cursor=(${dx},${dy}) menu=${metric(dm)}`,
      );
      check("POP-1: definition menu stays inside the viewport", insideViewport(dm), `menu=${metric(dm)} viewport=${dm.vw}x${dm.vh}`);
      await escape(page);
    } else {
      skip("POP-1: benchmark-definition kind", "no benchmark definition card in the Benchmarks tab");
    }
    if (!runId) {
      skip("POP-1: benchmark-run kind", `could not create a run against ${benchId ?? "no definition"}`);
    } else {
      const runSel = `[data-context="benchmark-run"][data-run="${runId}"]`;
      let runReady = await waitFor(async () => present(page, runSel), "the benchmark run card", 12000).catch(() => false);
      if (!runReady) {
        // The card list is a fetch-on-mount view: a run created moments
        // before the tab opened can land after that fetch.
        await page.locator('[data-action="center-tab"][data-tab="chat"]').click();
        await sleep(500);
        await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
        runReady = await waitFor(async () => present(page, runSel), "the benchmark run card after a tab reload", 15000).catch(() => false);
      }
      if (!runReady) {
        skip("POP-1: benchmark-run kind", "the run card did not render");
      } else {
        await page.locator(runSel).first().scrollIntoViewIfNeeded();
        const rb = await page.locator(runSel).first().boundingBox();
        const rx = Math.round(rb.x + Math.min(60, rb.width / 2));
        const ry = Math.round(rb.y + rb.height / 2);
        await page.mouse.click(rx, ry, { button: "right" });
        await waitFor(async () => present(page, "#threadContextMenu"), "the run menu");
        const rm = await rectOf(page, "#threadContextMenu");
        check(
          "POP-1: right-click on a benchmark run anchors to the cursor",
          Math.abs(rm.left - rx) <= 2 && Math.abs(rm.top - ry) <= 2,
          `cursor=(${rx},${ry}) menu=${metric(rm)}`,
        );
        check("POP-1: run menu stays inside the viewport", insideViewport(rm), `menu=${metric(rm)} viewport=${rm.vw}x${rm.vh}`);
        await escape(page);
      }
    }
    // Cleanup: cancel then delete the run this leg created. The DEFINITION is
    // the fixture's (seeded by the caller, shared with the other benchmark
    // drills) — a drill never deletes state it did not create.
    if (runId) {
      await gateway(`/api/v1/benchmark-runs/${runId}/cancel`, { method: "POST", body: "{}" }).catch(() => {});
      await sleep(600);
      await gateway(`/api/v1/benchmark-runs/${runId}`, { method: "DELETE" }).catch(() => {});
    }

    // ═══ POP-1 kinds: skill + archived-thread ══════════════════════
    // Both are cursor-anchored through renderContextMenu like the thread and
    // message kinds above; the interesting part is the ANCHOR's container —
    // the skills view (a different center tab) and the Archive modal (a
    // scrolled modal), where a viewport-coords mistake would surface.
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1600);
    await page.click('.sidebar-footer [data-menu="app-settings"]');
    await sleep(400);
    const skillsItem = await page.evaluate(() => {
      const b = [...document.querySelectorAll('[data-menu-item][data-action="show-skills"]')].find((x) => x.offsetParent);
      if (!b) return false;
      b.click();
      return true;
    });
    if (!skillsItem) {
      skip("POP-1: skill kind", "no Agent Skills entry in the settings menu");
    } else {
      await sleep(1200);
      const skillSel = '[data-context="skill"]';
      const skillReady = await waitFor(async () => present(page, skillSel), "the skills view card", 8000).catch(() => false);
      if (!skillReady) {
        skip("POP-1: skill kind", "no skill card rendered in the skills view");
      } else {
        await page.locator(skillSel).first().scrollIntoViewIfNeeded();
        const sb = await page.locator(skillSel).first().boundingBox();
        const sx = Math.round(sb.x + Math.min(60, sb.width / 2));
        const sy = Math.round(sb.y + sb.height / 2);
        await page.mouse.click(sx, sy, { button: "right" });
        await waitFor(async () => present(page, "#threadContextMenu"), "the skill menu");
        const sm = await rectOf(page, "#threadContextMenu");
        check(
          "POP-1: right-click on a skill card anchors to the cursor",
          Math.abs(sm.left - sx) <= 2 && Math.abs(sm.top - sy) <= 2,
          `cursor=(${sx},${sy}) menu=${metric(sm)}`,
        );
        check("POP-1: skill menu stays inside the viewport", insideViewport(sm), `menu=${metric(sm)} viewport=${sm.vw}x${sm.vh}`);
        await escape(page);
      }
    }

    // Archived-thread kind: archive the throwaway thread through its own
    // context menu (the real pipeline), then right-click the row inside the
    // Archive modal — a SCROLLED modal container is the adversarial state.
    await page.click('[data-action="select-session"][data-session="' + sid + '"]').catch(() => {});
    await sleep(300);
    const archCard = `[data-context="thread"][data-session="${archSid}"]`;
    await page.locator(archCard).scrollIntoViewIfNeeded().catch(() => {});
    if (await present(page, archCard)) {
      const ab = await page.locator(archCard).boundingBox();
      await page.mouse.click(Math.round(ab.x + ab.width / 2), Math.round(ab.y + ab.height / 2), { button: "right" });
      await waitFor(async () => present(page, "#threadContextMenu"), "the archive-target menu");
      const archived = await page.evaluate(() => {
        const item = [...document.querySelectorAll("#threadContextMenu button")].find((b) => /archive thread/i.test(b.textContent || ""));
        if (!item) return false;
        item.click();
        return true;
      });
      if (archived) {
        await waitFor(async () => present(page, "#modal[open]"), "the archive confirm");
        await page.locator("#modal button").filter({ hasText: /^Archive$/ }).first().click();
        await waitFor(
          async () => !(await present(page, archCard)),
          "the archived thread to leave the rail",
          20000,
        ).catch(() => {});
      } else {
        skip("POP-1: archived-thread kind", "no Archive thread item on the rail card menu");
      }
    } else {
      skip("POP-1: archived-thread kind", "the throwaway rail card did not render");
    }
    await page.evaluate(() => document.querySelector(".sidebar-settings-trigger")?.click());
    await sleep(400);
    await page.evaluate(() => document.querySelector('[data-menu-item][data-action="settings"]')?.click());
    await sleep(900);
    await page.evaluate(() => document.querySelector('[data-action="settings-tab"][data-tab="advanced"]')?.click());
    await sleep(600);
    if (await present(page, '[data-action="show-archive"]')) {
      await page.evaluate(() => document.querySelector('[data-action="show-archive"]')?.click());
      const archRow = `#modal[open] [data-context="archived-thread"][data-session="${archSid}"]`;
      const rowReady = await waitFor(async () => present(page, archRow), "the archived row in the modal", 15000).catch(() => false);
      if (rowReady) {
        await page.locator(archRow).scrollIntoViewIfNeeded();
        const rb = await page.locator(archRow).boundingBox();
        const rx = Math.round(rb.x + 40);
        const ry = Math.round(rb.y + rb.height / 2);
        await page.mouse.click(rx, ry, { button: "right" });
        await waitFor(async () => present(page, "#threadContextMenu"), "the archived-thread menu");
        const rm = await rectOf(page, "#threadContextMenu");
        check(
          "POP-1: right-click on an archived row inside the modal anchors to the cursor",
          Math.abs(rm.left - rx) <= 2 && Math.abs(rm.top - ry) <= 2,
          `cursor=(${rx},${ry}) menu=${metric(rm)}`,
        );
        check("POP-1: archived-thread menu stays inside the viewport", insideViewport(rm), `menu=${metric(rm)} viewport=${rm.vw}x${rm.vh}`);
        await escape(page);
      } else {
        skip("POP-1: archived-thread kind", "the archived row did not render in the Archive modal");
      }
    } else {
      skip("POP-1: archived-thread kind", "no Archived Threads entry in Settings → Advanced");
    }
  } finally {
    await browser.close();
    await gateway(`/api/v1/sessions/${sid}/canvas`, { method: "DELETE" }).catch(() => {});
    await deleteSession(sid).catch(() => {});
    await deleteSession(projectSid).catch(() => {});
    await deleteSession(archSid).catch(() => {});
    await gateway("/api/v1/provider-config/providers/popup-longname", { method: "DELETE" }).catch(() => {});
    const drafts = await (await gateway("/api/v1/prompt-drafts")).json().catch(() => ({ drafts: [] }));
    for (const d of drafts.drafts || drafts.items || []) {
      if (String(d.title || "").startsWith("popup-anchor")) {
        await gateway(`/api/v1/prompt-drafts/${d.id}`, { method: "DELETE" }).catch(() => {});
      }
    }
  }

  const failed = results.filter((r) => !r.ok);
  const skipped = results.filter((r) => r.skip);
  const passed = results.filter((r) => r.ok && !r.skip && !r.note);
  const noted = results.filter((r) => r.note);
  console.log(`\n[popup-anchor] ${passed.length}/${results.length - skipped.length - noted.length} checks passed, ${skipped.length} skipped, ${noted.length} out-of-range notes`);
  if (failed.length) {
    console.error("FAILED:");
    failed.forEach((f) => console.error(`  ✗ ${f.name} — ${f.detail}`));
  }
  process.exit(failed.length ? 1 : 0);
};

main().catch((e) => { console.error("popup-anchor drill failed:", e.stack || e.message); process.exit(1); });
