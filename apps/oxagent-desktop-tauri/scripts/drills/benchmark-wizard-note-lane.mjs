#!/usr/bin/env node
// Drill: the run wizard's explainer notes render in a real lane (bench-ux
//). The human-review note used to sit INSIDE `.wizard-settings` — a
// flex row of narrow settings — so the prose block was squeezed into a
// ~10-char column and read one word per line (operator screenshot,
// 2026-10-29). This drill opens the wizard on a human-reviewed suite and
// measures the RENDERED geometry: the note lives outside the settings row,
// spans a readable width, and holds its facts in ≤ 3 lines; the dieted
// helper smalls each render one line.
//
// happy-dom asserts the structure (the unit pins); only a real engine can
// assert the geometry, so this drill is the lane's gate — run it on chromium
// AND webkit (the rendering-parity engines).
//
// Usage:
//   npm run drill:benchmark-wizard-note-lane [-- --engine=webkit]
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL
// (the drill seeds and deletes its own throwaway suite).

import { launchApp, probeGateway, GATEWAY, TOKEN } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[wizard-note-lane]", ...a);

const SUITE = "bench-ux-note-lane-probe";
const TASK = `${SUITE}:lane-task`;
const stamp = (minutesAgo) => new Date(Date.now() - minutesAgo * 60 * 1000).toISOString();

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

// A human-reviewed suite with the card's own budget numbers (150 turns, a
// 67-minute cap) so the composed note carries the facts the metric reads.
const definition = {
  benchmark_id: SUITE,
  name: "Note-lane probe",
  description: "A suite whose explainer note the wizard must lane.",
  version: 1,
  created_at: stamp(120),
  updated_at: stamp(120),
  tasks: [
    {
      task_id: TASK,
      benchmark_id: SUITE,
      name: "lane task",
      ordinal: 1,
      prompt: "Say READY.",
      fixture_kind: "workspace",
      fixture_ref: "fixtures/python-coding-project",
      allowed_tools: ["read"],
      allowed_skills: [],
      verification_commands: [],
      scoring_rules: { human_review: true, expected_contains: "READY" },
      max_iterations: 150,
      timeout_seconds: 4020,
      protected_paths: [],
      command_policy: [],
      network_policy: { enabled: false },
      created_at: stamp(120),
      updated_at: stamp(120),
    },
  ],
};

const dropSuite = async () => {
  await api(`/api/v1/benchmarks/${SUITE}`, { method: "DELETE" }).catch(() => null);
};

const seedSuite = async () => {
  const created = await api("/api/v1/benchmarks", { method: "POST", body: JSON.stringify({ benchmark: definition }) });
  if (!created.ok) throw new Error(`seeding ${SUITE} failed: HTTP ${created.status} — ${await created.text().catch(() => "")}`);
};

const main = async () => {
  await probeGateway();
  await dropSuite();
  await seedSuite();

  const { browser, page } = await launchApp();
  try {
    await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
    await page.waitForTimeout(2200);

    const card = page.locator(`[data-context="benchmark-definition"][data-benchmark="${SUITE}"]`);
    check("the human-reviewed suite's card is on the Benchmarks tab", (await card.count()) > 0);
    await card.locator('[data-action="run-benchmark"]').first().click();
    await page.waitForSelector('[data-input="wizard-run-name"]', { timeout: 10000 });

    // The rendered geometry of the note lane, measured in the live engine.
    const measured = await page.evaluate(() => {
      const lines = (el) => {
        const style = getComputedStyle(el);
        const lh = parseFloat(style.lineHeight);
        const lineHeight = Number.isFinite(lh) ? lh : parseFloat(style.fontSize) * 1.25;
        return Math.max(1, Math.round(el.getBoundingClientRect().height / lineHeight));
      };
      const note = document.querySelector(".wizard-setting-note");
      const smallText = (inputName) =>
        [...document.querySelectorAll("label.wizard-setting")]
          .find((label) => label.querySelector(`[data-input="${inputName}"]`))
          ?.querySelector("small")?.textContent ?? "";
      return {
        noteFound: Boolean(note),
        noteInsideSettings: Boolean(note?.closest(".wizard-settings")),
        noteInLane: Boolean(note?.closest(".wizard-note-lane")),
        noteText: (note?.textContent || "").replace(/\s+/g, " ").trim(),
        noteWidth: Math.round(note?.getBoundingClientRect().width ?? 0),
        noteLines: note ? lines(note) : -1,
        runNameSmall: smallText("wizard-run-name"),
        cellsSmall: smallText("wizard-cell-concurrency"),
        smallLines: [...document.querySelectorAll("label.wizard-setting small")].map(lines),
        // The first screen folds the dials. Count the footer
        // controls the operator can actually see and touch without opening
        // "more" — target: run name, Cancel, Launch. A closed <details>
        // hides its content via content-visibility (not display:none), so
        // visibility is structural: outside any closed details AND laid out.
        visibleFooterControls: [
          ...document.querySelectorAll(".wizard-settings input, .wizard-settings select, .wizard-footer .button-row button"),
        ].filter((el) => {
          const folded = el.closest("details");
          return el.offsetParent !== null && !(folded && !folded.open);
        }).length,
        defaultsLine: (document.querySelector("[data-wizard-more-summary]")?.textContent || "").replace(/\s+/g, " ").trim(),
        temperatureHiddenWhileFolded: (() => {
          const temp = document.querySelector('[data-input="wizard-temperature"]');
          if (!temp) return null;
          const folded = temp.closest("details");
          return Boolean(folded && !folded.open) || temp.offsetParent === null;
        })(),
      };
    });

    check("the wizard renders the explainer note", measured.noteFound);
    check("the note is NOT a child of the settings flex row", measured.noteFound && !measured.noteInsideSettings,
      `insideSettings=${measured.noteInsideSettings}`);
    check("the note rides the full-width lane", measured.noteInLane === true);
    check("the note spans a readable lane (≥ 280px, not the ~10-char column)", measured.noteWidth >= 280,
      `width=${measured.noteWidth}px`);
    check("the note holds its facts in ≤ 3 lines (was one word per line)", measured.noteLines > 0 && measured.noteLines <= 3,
      `lines=${measured.noteLines}`);
    check("the note names the per-cell budget facts", /turn budget 150\/cell/.test(measured.noteText) && /time cap 67 min\/cell/.test(measured.noteText),
      `text="${measured.noteText.slice(0, 120)}"`);
    check("the run-name helper kept its diet (one short line)", measured.runNameSmall === "Optional — names this run on every surface.",
      `text="${measured.runNameSmall}"`);
    check("the cells helper kept its diet (one short line)", measured.cellsSmall === "1–4 — the definition's default, else the gateway setting.",
      `text="${measured.cellsSmall}"`);
    // (directive 4): the first screen is run name + models + launch.
    check("the first screen folds the dials — 3 visible footer controls (run name + Cancel + Launch)",
      measured.visibleFooterControls === 3, `visible=${measured.visibleFooterControls}`);
    check("the folded summary states the active values",
      /temperature \d/.test(measured.defaultsLine)
      && /max turns (task default|\d+)/.test(measured.defaultsLine)
      && /cells \d/.test(measured.defaultsLine)
      && /samples \d/.test(measured.defaultsLine),
      `line="${measured.defaultsLine}"`);
    check("the temperature dial is hidden until the disclosure opens", measured.temperatureHiddenWhileFolded === true);
  } finally {
    await dropSuite();
    await browser.close().catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  if (failed.length) {
    console.error(`\n${failed.length} check(s) failed`);
    process.exit(1);
  }
  log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("benchmark-wizard-note-lane drill failed:", err.message);
  process.exit(1);
});
