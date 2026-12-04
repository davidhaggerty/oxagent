#!/usr/bin/env node
// ui-size-audit — the ui-metrics loop's live geometry probe.
//
// src/test/ui-metrics.test.js proves the control ladder exists in the SOURCE.
// This drill proves it survives into the RENDERED app: it boots the real UI
// against a real gateway and checks two separate things per control.
//
//   1. The computed `min-height` resolves to exactly the ladder step. This is
//      the contract, and it is exact.
//   2. The rendered box is never SHORTER than that step. A control whose
//      content out-sizes its floor legitimately renders taller — the sidebar
//      search capsule lands at 28.84px on a 28px floor, `.composer-menu >
//      summary` at 23px on a 22px one — so the probe reports rendered heights
//      instead of pretending the floor is the height. Getting this distinction
//      wrong is how a sizing loop ends up "fixing" a row that was never wrong.
//
// It also re-measures the region the ladder deliberately does NOT govern (the
// composer textarea under each density), so a control-ladder change can never
// quietly resize a region on its way through.
//
// Screenshots land in $OXMARK_UI_METRICS_EVIDENCE across both themes, both
// densities and 1120/1440/1920 — a PNG nobody opened is not evidence — and a
// machine-readable report lands beside them for before/after diffing.
//
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL (the
// shared drill contract), OXMARK_UI_METRICS_EVIDENCE, --engine=webkit.

import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { launchApp } from "./lib.mjs";

const LADDER = { sm: 22, md: 28, lg: 32 };
const TOLERANCE = 0.5;

// Every control the probe looks for, and the step its floor must come to.
// mustExist marks the ones that render on a bare boot — if those go, the probe
// is measuring nothing and must say so rather than quietly pass.
// `.composer-overflow > summary` is deliberately NOT mustExist: the ⋯ overflow
// is native-only chrome that the plain web harness does not mount, so its
// absence here is a coverage limit of this lane, not an app defect. The source
// pin still covers it.
const CONTROLS = [
  { selector: ".sidebar-nav-item", step: "sm", mustExist: true },
  { selector: '#threadSidebar input[data-input="search"]', step: "md", mustExist: true },
  { selector: ".rail-section-label", step: "md" },
  { selector: ".sidebar-tool", step: "md" },
  { selector: ".thread-card", step: "lg" },
  { selector: ".composer-attach", step: "sm", mustExist: true },
  { selector: ".composer-menu > summary", step: "sm", mustExist: true },
  { selector: ".composer-overflow > summary", step: "sm" },
  { selector: ".pill", step: "sm" },
  { selector: ".toast-action", step: "sm" },
];

const WIDTHS = [1120, 1440, 1920];
const THEMES = ["dark", "light"];
const DENSITIES = ["terminal", "classic"];

const EVIDENCE = resolve(
  process.env.OXMARK_UI_METRICS_EVIDENCE || ".oxagent/ui-metrics-evidence/ui-size-audit",
);

const failures = [];
const floors = new Map();
const rendered = new Map();
const rows = [];
let screenshots = 0;

const note = (key, sample) => {
  if (!floors.has(key)) floors.set(key, []);
  if (!rendered.has(key)) rendered.set(key, []);
  floors.get(key).push(sample.floor);
  rendered.get(key).push(sample.height);
};

/** Heights and computed floors of every probed control, plus the textarea region. */
const probe = (page) =>
  page.evaluate((controls) => {
    const round = (n) => Math.round(n * 100) / 100;
    const found = controls.map(({ selector, step }) => {
      const element = document.querySelector(selector);
      if (!element) return { selector, step, present: false };
      const style = getComputedStyle(element);
      return {
        selector,
        step,
        present: true,
        floor: style.minHeight,
        height: round(element.getBoundingClientRect().height),
      };
    });
    const textarea = document.querySelector(".composer textarea");
    return {
      found,
      textarea: textarea
        ? {
            floor: getComputedStyle(textarea).minHeight,
            height: round(textarea.getBoundingClientRect().height),
          }
        : null,
    };
  }, CONTROLS);

/** Buttons inside an opened composer popover — the md-sized menu family. */
const measureMenuRows = (page) =>
  page.evaluate(() =>
    [...document.querySelectorAll(".composer-menu button")].map((row) => ({
      label: (row.textContent || "").trim().replace(/\s+/g, " ").slice(0, 30),
      floor: getComputedStyle(row).minHeight,
      height: Math.round(row.getBoundingClientRect().height * 100) / 100,
    })),
  );

const { browser, page } = await launchApp(null);

for (const width of WIDTHS) {
  await page.setViewportSize({ width, height: 900 });
  for (const theme of THEMES) {
    for (const density of DENSITIES) {
      const label = `${width}/${theme}/${density}`;
      await page.evaluate(
        ({ t, d }) => {
          document.documentElement.dataset.theme = t;
          document.documentElement.dataset.density = d;
        },
        { t: theme, d: density },
      );
      await page.waitForTimeout(250);

      const result = await probe(page);
      for (const entry of result.found) {
        if (!entry.present) continue;
        const expectedFloor = `${LADDER[entry.step]}px`;
        note(entry.selector, { floor: entry.floor, height: entry.height });
        rows.push({ label, selector: entry.selector, ...entry });
        if (entry.floor !== expectedFloor) {
          failures.push(
            `${label}: ${entry.selector} computed min-height ${entry.floor}, expected ${expectedFloor} (--control-${entry.step})`,
          );
        }
        if (entry.height < LADDER[entry.step] - TOLERANCE) {
          failures.push(
            `${label}: ${entry.selector} rendered ${entry.height}px — shorter than its ${LADDER[entry.step]}px floor`,
          );
        }
      }

      // The composer textarea is a REGION, not a control: its floor must keep
      // its own per-density value no matter where the ladder moved.
      if (result.textarea) {
        const expectedRegion = density === "terminal" ? "28px" : "56px";
        rows.push({
          label,
          selector: ".composer textarea (region)",
          present: true,
          floor: result.textarea.floor,
          height: result.textarea.height,
        });
        if (result.textarea.floor !== expectedRegion) {
          failures.push(
            `${label}: .composer textarea is a region, not a control — computed min-height ${result.textarea.floor}, expected ${expectedRegion} for ${density}`,
          );
        }
      }

      // Open a popover so the md menu family is exercised live, not just closed.
      await page.locator(".composer-menu > summary").first().click().catch(() => {});
      await page.waitForTimeout(200);
      for (const row of await measureMenuRows(page)) {
        rows.push({ label, selector: `.composer-menu button "${row.label}"`, ...row, present: true });
        if (row.floor !== "28px") {
          failures.push(`${label}: menu row "${row.label}" computed min-height ${row.floor}, expected 28px (--control-md)`);
        }
        if (row.height < LADDER.md - TOLERANCE) {
          failures.push(`${label}: menu row "${row.label}" rendered ${row.height}px — shorter than its 28px floor`);
        }
      }
      await page.keyboard.press("Escape").catch(() => {});
      await page.waitForTimeout(150);

      mkdirSync(EVIDENCE, { recursive: true });
      await page.screenshot({ path: resolve(EVIDENCE, `${width}-${theme}-${density}.png`) });
      screenshots += 1;
    }
  }
}

// A control that vanished entirely would leave the probe measuring nothing and
// still reporting success — require the bare-boot set to have been seen.
const seen = new Set(rendered.keys());
for (const control of CONTROLS) {
  if (control.mustExist && !seen.has(control.selector)) {
    failures.push(`${control.selector} never rendered — the probe lost coverage, not the app`);
  }
}

await browser.close();

writeFileSync(resolve(EVIDENCE, "report.json"), `${JSON.stringify(rows, null, 2)}\n`);

console.log(`measured ${rendered.size} distinct controls across ${WIDTHS.length * THEMES.length * DENSITIES.length} view states\n`);
for (const [selector, samples] of rendered) {
  const unique = (values) => [...new Set(values)].sort((a, b) => Number(a) - Number(b)).join(", ");
  console.log(`  ${selector.padEnd(44)} floor=${unique(floors.get(selector)).padEnd(12)} rendered=${unique(samples)}px`);
}
console.log(`\nscreenshots: ${screenshots} → ${EVIDENCE}`);

if (failures.length > 0) {
  console.error(`\nUI SIZE AUDIT FAILED (${failures.length})`);
  for (const failure of [...new Set(failures)]) console.error(`  - ${failure}`);
  process.exit(1);
}
console.log("\nLIVE VALIDATION PASSED — every control's floor came from the ladder, none rendered under it");
