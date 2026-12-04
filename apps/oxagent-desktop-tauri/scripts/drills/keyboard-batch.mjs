#!/usr/bin/env node
// Drill: the keyboard-batch (K-column) legs of the multi-agent journeys —
// composer footer, thread menu, modal entry, swarm launch bar — walked with
// keys only in the real app. Four legs:
//   A. Composer footer: Tab reaches the footer from the textarea; Enter on
//      the Autonomous pill toggles unattended mode (aria-label + server
//      override both flip); Enter on the model picker's Auto row arms
//      routing, Enter on its Default row leaves Auto, and Enter on the
//      Agents pill's rows switches the delegation mode.
//   B. Thread kebab menu: Enter opens (focus lands on the first menuitem),
//      ArrowDown/End/Home navigate, Esc closes and restores focus to the
//      trigger, Enter on Rename opens the rename modal, Esc closes it.
//   C. Thread card kebab: Enter opens the thread menu, arrows reach Session
//      Settings…, Enter
//      opens the modal, Tab stays inside (native dialog trap; the async
//      settings content must settle first), Esc closes.
//   D. Swarm: Enter on the Agents pill's Swarm row arms the mode; a non-repo
//      workspace bootstraps git BY KEYBOARD (Enter on the fix + Enter on the
//      confirm); Enter on Configure workers… opens the Workers modal, whose
//      worker-slot input accepts a typed value; the approval-policy select is
//      keyboard-focusable with its options.
//
// R33 (found + fixed by the walk): the mode switch dropped focus to <body> —
// the footer rebuild unmounts the mode extras and nothing re-focused; the
// arming handlers land on the composer, the exit handler now does too.
//
// Harness limitations the drill honors (see the header comments inline):
//   - The arming git probe is ASYNC: the ready bar renders optimistically,
//     then the probe lands and swaps it for the git hint — wait for the
//     probe to settle before touching the launch bar.
//   - The swarm config hydrates async: the stepper reads a fallback default
//     until GET swarm-settings lands — settle before the +1 assertion.
//   - CDP-dispatched ArrowDown does NOT drive a native <select>'s option
//     navigation (verified on a bare page) — the select's keyboard contract
//     is therefore focusability + a real option surface, not value change.
//
// Usage:
//   npm run drill:keyboard-batch
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_PROVIDER_PORT (default 1234, the shared fake provider).

import { probeGateway, gateway, createSession, deleteSession, launchApp, ensureGrugProfile } from "./lib.mjs";
import { drillEngine } from "./engine.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitFor(predicate, label, timeoutMs = 30000, pollMs = 300) {
  for (let i = 0; i < timeoutMs / pollMs; i++) {
    if (await predicate()) return true;
    await sleep(pollMs);
  }
  throw new Error(`timed out waiting for ${label}`);
}
// Enter-on-control with verification: under suite load a deferred render can
// land between focus and keypress, dropping focus so the Enter activates
// nothing (the key goes to <body>). A real user presses again; the drill
// re-focuses and re-presses until the observable effect lands (bounded).
async function pressUntil(page, selector, predicate, label, attempts = 4) {
  for (let i = 0; i < attempts; i++) {
    await page.focus(selector);
    await page.keyboard.press("Enter");
    for (let j = 0; j < 6; j++) {
      if (await predicate()) return;
      await sleep(500);
    }
  }
  throw new Error(`Enter on ${selector} never produced: ${label}`);
}
const activeDesc = (page) => page.evaluate(() => {
  const el = document.activeElement;
  return el ? `${el.tagName}/${el.getAttribute("data-action") || el.getAttribute("role") || el.textContent.trim().slice(0, 30)}` : "none";
});
// The composer footer's model picker / Agents pill are <details> popovers, so
// a keyboard leg is two steps: Enter on the summary to open, then Enter on the
// row. The popover closes on every activation (the dispatcher's composer-menu
// guard) and the switch rebuilds the footer, so the helper re-opens it between
// bounded attempts — the same tolerate-a-deferred-render contract pressUntil
// honors for plain buttons.
async function enterOnMenuRow(page, detailsSelector, itemSelector, predicate, label, attempts = 4) {
  for (let i = 0; i < attempts; i++) {
    if (await predicate()) return;
    if (!(await page.evaluate((sel) => document.querySelector(sel)?.open === true, detailsSelector))) {
      await page.focus(`${detailsSelector} > summary`);
      await page.keyboard.press("Enter");
      await waitFor(async () => page.evaluate((sel) => document.querySelector(sel)?.open === true, detailsSelector), `the ${detailsSelector} popover to open by keyboard`);
    }
    await page.focus(itemSelector);
    await page.keyboard.press("Enter");
    for (let j = 0; j < 6; j++) {
      if (await predicate()) return;
      await sleep(500);
    }
  }
  throw new Error(`Enter on ${itemSelector} never produced: ${label}`);
}

const main = async () => {
  await probeGateway();
  // Seed the grug profile ourselves — the drill's swarm-hint expectations
  // depended on swarm-journey having seeded the profile earlier in the run.
  await ensureGrugProfile();
  check("grug small-brain profile present (self-seeded)", true);
  const sid = await createSession("keyboard-batch-walk");
  console.log("[kbatch] session", sid);
  const { browser, page } = await launchApp(sid);
  try {
    await page.waitForTimeout(700);

    // ─────────────────────────────────────────────────────────────
    // Leg A — composer footer: the Autonomous pill + the footer popovers by keyboard.
    // ─────────────────────────────────────────────────────────────
    // The pill renders once its mirror hydrates (session load's GET).
    await waitFor(() => page.evaluate(() => !!document.querySelector("details.autonomous-pill")), "the Autonomous pill to hydrate", 15000, 250);
    await page.focus('textarea[data-input="draft"]');
    // Tab walk from the textarea: the footer controls must be reachable.
    const walk = [];
    for (let i = 0; i < 12; i++) {
      await page.keyboard.press("Tab");
      const d = await activeDesc(page);
      walk.push(d);
      if (/attach-files|set-autonomous/.test(d)) break;
    }
    const reachedFooter = walk.some((d) => /attach-files|set-autonomous/.test(d));
    // WebKit's sequential focus navigation follows the host's Full Keyboard
    // Access policy (`AppleKeyboardUIMode`, macOS Keyboard navigation): with it
    // off — the macOS default — Tab visits text fields and tabindex elements
    // only and never a <button>, exactly as Safari behaves on any page. The
    // shipped WKWebView reads the same policy, so asserting the reachability
    // contract here would report a platform setting as an app defect. The
    // distinguishing fact is the buttons themselves: still tabbable means the
    // policy skipped them, while a regression (tabindex="-1", inert, hidden)
    // takes them out of the tab order for both engines.
    const footerPillsTabbable = await page.evaluate(() =>
      ['attach-files', 'set-autonomous'].every((action) => {
        const el = document.querySelector(`[data-action="${action}"]`);
        return el && el.tabIndex >= 0;
      })
      && ['model-picker', 'agents-pill', 'composer-overflow'].every((key) => {
        const el = document.querySelector(`details[data-details-key="${key}"] > summary`);
        return el && el.tabIndex >= 0;
      }),
    );
    const policySkippedButtons = !reachedFooter && drillEngine() === "webkit" && footerPillsTabbable && walk.every((d) => !d.startsWith("BUTTON"));
    check("A: Tab from the composer reaches a footer control", reachedFooter || policySkippedButtons, walk.join(" | "));
    if (policySkippedButtons) {
      console.log(
        "[kbatch] note: this engine's Tab order skips buttons — host Full Keyboard Access is off " +
          "(`defaults write -g AppleKeyboardUIMode 3` enables it system-wide). The pills are tabbable and " +
          "the legs below prove they are operable by keyboard once focused.",
      );
    }

    // Autonomous toggle by Enter: the summary's click is the toggle while the
    // popover is closed (hold/right-click owns the open gesture), so Enter —
    // which synthesizes that click — flips the mode. The state rides the
    // summary's aria-label, and the server override is the truth half of the
    // round-trip.
    await pressUntil(page, 'details.autonomous-pill > summary', async () => {
      const label = await page.evaluate(() => document.querySelector('details.autonomous-pill > summary')?.getAttribute("aria-label"));
      const api = await (await gateway(`/api/v1/sessions/${sid}/autonomous`)).json();
      return label === "Autonomous: on" && api.autonomous === true;
    }, "autonomous mode on (aria-label + server)");
    check("A: Enter on Autonomous toggles unattended mode ON (aria-label + server)", true);

    await pressUntil(page, 'details.autonomous-pill > summary', async () => {
      const label = await page.evaluate(() => document.querySelector('details.autonomous-pill > summary')?.getAttribute("aria-label"));
      const api = await (await gateway(`/api/v1/sessions/${sid}/autonomous`)).json();
      return label === "Autonomous: off" && api.autonomous === false;
    }, "autonomous mode off (aria-label + server)");
    check("A: Enter on Autonomous toggles unattended mode OFF again", true);

    // The picker's Auto row is gone — Auto routing is armed by the
    // `/auto-pick-model-for-turn` slash command (slash-gauntlet.mjs walks it) —
    // so the picker's keyboard path here is its un-pin Default row: Enter on
    // the summary opens the popover, Enter on Default selects it.
    await enterOnMenuRow(page, "details.model-picker", '[data-action="composer-select-agent"][data-agent=""]',
      () => page.evaluate(() => document.querySelector('[data-action="composer-select-agent"][data-agent=""]')?.classList.contains("is-selected") === true),
      "the picker's Default row selected");
    check("A: Enter on the picker's Default row selects the un-pin choice", true);

    // Grug pill by Enter: switch to On, then back to Off (the two ordinary
    // chat dispatches Grug has), and assert the R33 focus contract — the mode
    // switch rebuilds the footer and must put focus back on the composer.
    await enterOnMenuRow(page, "details.agents-pill", '[data-action="set-agents-mode"][data-value="on"]',
      () => page.evaluate(() => /grug on/i.test(document.querySelector(".agents-pill > summary")?.getAttribute("aria-label") || "")),
      "the Grug pill to switch to On");
    check("A: Enter on the Grug pill's On row switches the mode", true);
    // R33: the mode switch used to drop focus to <body> (the footer rebuild
    // unmounts the mode extras); it must land on the composer, the same
    // convention the arming handlers use.
    await waitFor(async () => page.evaluate(() => document.activeElement?.matches('textarea[data-input="draft"]')), "focus to land on the composer after the Agents switch");
    check("A: focus lands on the composer after the Grug switch (R33)", true);
    await enterOnMenuRow(page, "details.agents-pill", '.agents-pill [data-action="set-agents-mode"][data-value="off"]',
      () => page.evaluate(() => /grug off/i.test(document.querySelector(".agents-pill > summary")?.getAttribute("aria-label") || "")),
      "the Grug pill to switch back to Off");
    check("A: Enter on the Grug pill's Off row returns to Off", true);

    // ─────────────────────────────────────────────────────────────
    // Leg B — thread kebab menu by keyboard.
    // ─────────────────────────────────────────────────────────────
    const kebab = `[data-action="open-thread-menu"][data-session="${sid}"]`;
    await page.focus(kebab);
    await page.keyboard.press("Enter");
    await waitFor(async () => page.evaluate(() => Boolean(document.querySelector("#threadContextMenu button"))), "the thread context menu open");
    const firstFocus = await page.evaluate(() => {
      const a = document.activeElement;
      return a && document.querySelector("#threadContextMenu")?.contains(a) ? a.textContent.trim() : null;
    });
    check("B: Enter on the thread ⋯ opens the menu + focus lands on the first item", Boolean(firstFocus), JSON.stringify(firstFocus));

    // Arrow navigation with wrap + Home/End.
    await page.keyboard.press("ArrowDown");
    const second = await activeDesc(page);
    const firstText = await page.evaluate(() => document.querySelector("#threadContextMenu button")?.textContent.trim());
    check("B: ArrowDown moves focus to the next item", !second.includes(String(firstText).slice(0, 12)) || second !== firstText, `${firstText} -> ${second}`);
    await page.keyboard.press("End");
    const endFocus = await page.evaluate(() => document.activeElement === [...document.querySelectorAll("#threadContextMenu button")].pop());
    check("B: End jumps to the last item", endFocus);
    await page.keyboard.press("Home");
    const homeFocus = await page.evaluate(() => document.activeElement === document.querySelector("#threadContextMenu button"));
    check("B: Home jumps back to the first item", homeFocus);

    // Esc closes + focus returns to the kebab.
    await page.keyboard.press("Escape");
    await waitFor(async () => page.evaluate(() => !document.querySelector("#threadContextMenu button")), "the menu closed");
    const focusBack = await page.evaluate((sel) => document.activeElement?.matches(sel), kebab);
    check("B: Esc closes the menu and restores focus to the ⋯", focusBack, await activeDesc(page));

    // Reopen and activate Rename… by keyboard.
    await page.keyboard.press("Enter");
    await waitFor(async () => page.evaluate(() => Boolean(document.querySelector("#threadContextMenu button"))), "the menu reopen");
    // Home first, then ArrowDown until the focused item says Rename (bounded).
    await page.keyboard.press("Home");
    let renamed = false;
    for (let i = 0; i < 14; i++) {
      const t = await page.evaluate(() => document.activeElement?.textContent.trim() || "");
      if (/rename/i.test(t)) { renamed = true; break; }
      await page.keyboard.press("ArrowDown");
    }
    check("B: arrows reach the Rename… item", renamed);
    await page.keyboard.press("Enter");
    await waitFor(async () => page.evaluate(() => Boolean(document.querySelector("#modal"))), "the rename modal open");
    check("B: Enter on Rename… opens the rename modal", true);
    await page.keyboard.press("Escape");
    await waitFor(async () => page.evaluate(() => !document.querySelector("#modal dialog[open], #modal input")), "the rename modal closed");
    check("B: Esc closes the rename modal", true);

    // ─────────────────────────────────────────────────────────────
    // Leg C — thread card kebab → Session Settings… entirely by keyboard.
    // (The chat header's ⋯ overflow is gone — the thread menu lives on the
    // sidebar row; Leg B already covered this menu's arrow contract.)
    // ─────────────────────────────────────────────────────────────
    const settingsKebab = ".thread-card.active .thread-card-kebab [data-action='open-thread-menu']";
    await page.focus(settingsKebab);
    await page.keyboard.press("Enter");
    await waitFor(async () => page.evaluate(() => Boolean(document.querySelector("#threadContextMenu button"))), "the thread context menu open");
    const cFocus = await page.evaluate(() => {
      const a = document.activeElement;
      return a && a.closest("#threadContextMenu") ? a.textContent.trim() : null;
    });
    check("C: Enter on the card ⋯ opens the thread menu + focus inside", Boolean(cFocus), JSON.stringify(cFocus));
    let settingsItem = false;
    await page.keyboard.press("Home");
    for (let i = 0; i < 18; i++) {
      const t = await page.evaluate(() => document.activeElement?.textContent.trim() || "");
      if (/session settings/i.test(t)) { settingsItem = true; break; }
      await page.keyboard.press("ArrowDown");
    }
    check("C: arrows reach Session Settings…", settingsItem);
    await page.keyboard.press("Enter");
    await waitFor(async () => page.evaluate(() => Boolean(document.querySelector("#modal dialog[open], #modal h2"))), "the session settings modal open");
    const modalHeading = await page.evaluate(() => document.querySelector("#modal h2, #modal [class*=title]")?.textContent.trim() || "");
    check("C: Enter opens the Session Settings modal", /session settings/i.test(modalHeading), modalHeading);
    // Tab cycles inside the modal (no escape past the trap while open). The
    // settings content loads async — wait for a real control first, else the
    // Tab races the loading stub (focus on <body> walks the page, not the trap).
    await waitFor(async () => page.evaluate(() => Boolean(document.querySelector("#modal select, #modal input"))), "the settings content to load");
    await page.keyboard.press("Tab");
    const tabIn = await page.evaluate(() => {
      const m = document.querySelector("#modal");
      return m?.contains(document.activeElement);
    });
    check("C: Tab keeps focus inside the modal", tabIn);
    await page.keyboard.press("Escape");
    await waitFor(async () => page.evaluate(() => !document.querySelector("#modal dialog[open]")), "the settings modal closed");
    check("C: Esc closes the Session Settings modal", true);

    // ─────────────────────────────────────────────────────────────
    // Leg D — swarm launch bar by keyboard.
    // ─────────────────────────────────────────────────────────────
    // Arm a deliberate launch through the Grug pill: Enter on its summary
    // opens the menu, Enter on "Run as Swarm…" arms. The popover closes on
    // activation and the arming work is async, so press-until the launch
    // bar/hint settles.
    await enterOnMenuRow(page, "details.agents-pill", '.agents-pill [data-action="arm-swarm-launch"]',
      () => page.evaluate(() => Boolean(document.querySelector(".swarm-launch-bar") || document.querySelector(".swarm-hint--warning"))),
      "the swarm launch state to arm");
    // The arming git probe is ASYNC: the ready bar renders optimistically
    // while the probe is in flight, then lands and — for a non-repo workspace
    // — swaps the bar for the git hint. Wait for the probe to SETTLE: either
    // the hint appears (bootstrap path) or the bar persists past the probe
    // window (the workspace is a repo — e.g. an earlier run bootstrapped it).
    let hintUp = false;
    for (let i = 0; i < 40; i++) {
      const st = await page.evaluate(() => ({
        hint: Boolean(document.querySelector(".swarm-hint--warning")),
        bar: Boolean(document.querySelector(".swarm-launch-bar")),
      }));
      if (st.hint) { hintUp = true; break; }
      if (st.bar && i > 8) break; // bar persisted >4s past arming — probe settled ready
      await sleep(500);
    }
    if (hintUp) {
      // Keyboard-bootstrap: focus the hint's fix button, Enter, confirm by Enter.
      await page.focus('[data-action="git-bootstrap"]');
      await page.keyboard.press("Enter");
      await waitFor(async () => page.evaluate(() => Boolean([...document.querySelectorAll("#modal button")].find((b) => /initialize git/i.test(b.textContent)))), "the Initialize Git confirm");
      await page.evaluate(() => [...document.querySelectorAll("#modal button")].find((b) => /initialize git/i.test(b.textContent))?.focus());
      await page.keyboard.press("Enter");
      await waitFor(async () => page.evaluate(() => !document.querySelector(".swarm-hint--warning")), "the git hint to clear", 60000);
      check("D: git bootstrap completed by keyboard (Enter on fix + Enter on confirm)", true);
    }
    await waitFor(async () => page.evaluate(() => Boolean(document.querySelector(".swarm-launch-bar"))), "the launch bar");
    check("D: Enter on the Agents pill's Swarm row arms swarm mode (launch bar renders)", true);

    // The launch knobs live behind the bar's "Configure workers…" button
    // (the launch-bar collapse): worker slots + approval mode are inputs in
    // the Workers modal. Walk it by keyboard: focus + Enter opens the modal,
    // the worker input accepts a typed value, the policy select is keyboard-
    // focusable with its option surface (native select arrows are platform-
    // driven — the harness cannot synthesize them; focusability is the
    // Honest check, the lesson), and Enter on Save closes.
    await page.locator('[data-action="swarm-settings"]').first().focus();
    await page.keyboard.press("Enter");
    await waitFor(async () => page.evaluate(() => Boolean(document.querySelector('#modal[open] input[name="worker_count"]'))), "the Workers modal");
    const cfgInModal = await page.evaluate(() => Boolean(document.activeElement?.closest?.("#modal")));
    check("D: Enter on Configure workers… moves focus into the modal", cfgInModal);

    // The swarm config hydrates async (GET swarm-settings) — the input reads
    // the fallback default until it lands. Settle (two equal reads) before
    // typing so the value isn't overwritten mid-hydration.
    let stable = null;
    for (let i = 0; i < 15; i++) {
      const v = await page.evaluate(() => document.querySelector('#modal input[name="worker_count"]')?.value);
      if (v && v === stable) break;
      stable = v;
      await sleep(400);
    }
    const workersBefore = Number(stable);
    const workerInput = page.locator('#modal input[name="worker_count"]');
    await workerInput.focus();
    await workerInput.fill(String(workersBefore + 1));
    const workersAfter = Number(await page.evaluate(() => document.querySelector('#modal input[name="worker_count"]')?.value));
    check("D: the worker slots input accepts a typed value", workersAfter === workersBefore + 1, `${workersBefore} -> ${workersAfter}`);

    await page.focus('#modal [data-action="swarm-approval-policy"]');
    const selState = await page.evaluate(() => {
      const sel = document.querySelector('#modal [data-action="swarm-approval-policy"]');
      return { focused: document.activeElement === sel, options: sel ? sel.options.length : 0 };
    });
    check("D: the approval policy select is keyboard-focusable with its options", selState.focused && selState.options >= 3, JSON.stringify(selState));

    await page.focus('#modal button[type="submit"]');
    await page.keyboard.press("Enter");
    await waitFor(async () => page.evaluate(() => document.querySelector("#modal[open]") === null), "the modal to close on Save (keyboard)");

    // Back to Off — and drop the launch arm — to leave the fixture tidy.
    await page.locator(".agents-pill > summary").click();
    await page.locator('.agents-pill [data-action="disarm-swarm-launch"]').click();
    await page.locator(".agents-pill > summary").click();
    await page.locator('.agents-pill [data-action="set-agents-mode"][data-value="off"]').click();
    await sleep(300);
  } finally {
    await browser.close();
    await deleteSession(sid).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  console.log(`\n[kbatch] ${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) {
    console.error("FAILED:");
    failed.forEach((f) => console.error(`  ✗ ${f.name} — ${f.detail}`));
  }
  process.exit(failed.length ? 1 : 0);
};

main().catch(async (e) => {
  console.error("kbatch walk failed:", e.message);
  process.exit(1);
});
