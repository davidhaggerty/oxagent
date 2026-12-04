#!/usr/bin/env node
// Drill: benchmark lifecycle journey (workflow-coverage lens — the ui loop's
// Keystone). The center Bench tab's core workflow, walked click-by-click
// in the rendered app against the fake provider (settles in seconds, no real
// quota): launch wizard → model select + gating → progress to terminal →
// scorecard detail → back to the lab → rename (label round-trip, row-level
// truth via OXAGENT_DB_PATH) → two-run comparison → back. Every step asserts an
// outcome the user can see; any break fails the drill.
//
// The run rows this drill creates are deleted on exit (the throwaway-session
// contract, benchmark flavor); the oxmark-14 definition is fixture state the
// drill requires (seed it per scripts/drills/README.md).
//
// Usage:
//   npm run drill:benchmark-journey
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (optional — enables the row-level label assert),
//      OXMARK_BENCH_ID (default oxmark-14).

import { chromium } from "playwright-core";
import { launchApp, probeGateway, GATEWAY, TOKEN, DB_PATH } from "./lib.mjs";
import { execSync } from "node:child_process";

const BENCH_ID = process.env.OXMARK_BENCH_ID || "oxmark-14";
const TASK_COUNT = 14;
const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (...a) => console.log("[benchmark-journey]", ...a);

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, { ...options, headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) } });

const createdRunIds = [];
async function cleanup() {
  for (const id of createdRunIds) {
    await api(`/api/v1/benchmark-runs/${id}`, { method: "DELETE" }).catch(() => {});
  }
  if (createdRunIds.length) log(`cleaned up ${createdRunIds.length} drill run(s)`);
}

const dbLabel = (runId) => {
  if (!DB_PATH) return null;
  try {
    return execSync(`sqlite3 "${DB_PATH}" "SELECT label FROM benchmark_runs WHERE run_id='${runId}';"`).toString().trim();
  } catch {
    return null;
  }
};

// Walk the launch wizard and return the launched run_id (from the gateway's
// run list — the newest row for this benchmark targeting the fake agent).
async function launchRun(page) {
  await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
  await page.waitForTimeout(900);
  // The benchmark BY NAME: a positional `.first()` addressed whichever
  // definition happened to render first, so a second definition in the lane
  // sent the drill's run to the wrong suite.
  await page.locator(`[data-action="run-benchmark"][data-benchmark="${BENCH_ID}"]`).first().click();
  await page.waitForSelector("#modal[open]", { timeout: 10000 });

  // Launch is gated until a model is selected — the gate is part of the journey.
  const gateBefore = await page.locator('[data-action="wizard-launch"]').isDisabled();
  await page.locator('[data-action="wizard-toggle-agent"]').first().click();
  await page.waitForTimeout(300);
  const gateAfter = await page.locator('[data-action="wizard-launch"]').isDisabled();
  // The samples field, by NAME: a positional selector (`input[type=number]`
  // .nth(2)) silently started addressing the cell-concurrency field when the
  // wizard gained it, and the run then executed the samples-3 standard — 42
  // cells instead of 14 — which outran the drill's own wait window and
  // failed the journey for a reason that had nothing to do with the journey.
  await page.locator('.modal input[data-input="wizard-samples"]').fill("1");
  await page.locator('[data-action="wizard-launch"]').click();
  await page.waitForTimeout(1500);
  return { gateBefore, gateAfter };
}

const main = async () => {
  await probeGateway();

  // Preconditions: the definition must exist (fail loud, like benchmark-temp).
  const defs = await (await api("/api/v1/benchmarks")).json();
  if (!(defs.benchmarks || []).some((b) => b.benchmark_id === BENCH_ID)) {
    throw new Error(`${BENCH_ID} not seeded — create it (oxagent benchmark create --template oxmark-14) or point at a gateway that has it`);
  }

  const { browser, page } = await launchApp();
  try {
    // ── 1. Launch wizard (run A — the journey's primary subject).
    const a = await launchRun(page);
    check("wizard: Launch disabled before a model is selected", a.gateBefore === true);
    check("wizard: Launch enabled after selecting Local", a.gateAfter === false);

    // The run card appears (queued or further along) for this benchmark.
    let cardA = null;
    for (let i = 0; i < 40 && !cardA; i++) {
      cardA = await page.evaluate((bench) => {
        const card = [...document.querySelectorAll("#transcript [class*='run-card'], #transcript .benchmark-run, #transcript section")]
          .find((el) => el.innerText?.includes("Details") || (el.querySelector?.('[data-action="scorecard"], [data-action="cancel-benchmark-run"], .chip') && el.innerText?.toLowerCase().includes(bench)));
        return card ? card.innerText.slice(0, 300) : null;
      }, BENCH_ID);
      if (!cardA) await sleep(500);
    }
    check("run card appears after launch", Boolean(cardA), cardA?.slice(0, 80) || "no card");

    // ── 2. Progress: the gateway's run list is the progress truth; the UI
    // card must catch up (the panel polls on its own; re-clicking the Bench
    // tab is the user-visible refresh nudge if the poll is slow).
    let apiTerminal = null;
    let runA = null;
    for (let i = 0; i < 60 && !apiTerminal; i++) {
      const runs = await (await api("/api/v1/benchmark-runs")).json();
      runA = (runs.runs || []).find((r) => r.benchmark_id === BENCH_ID);
      apiTerminal = ["complete", "partial", "cancelled", "failed"].includes(runA?.status) ? runA.status : null;
      if (!apiTerminal) {
        if (i > 0 && i % 5 === 0) {
          await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click().catch(() => {});
        }
        await sleep(2000);
      }
      if (i % 5 === 0) log(`progress t+${(i + 1) * 2}s: api=${runA?.status}`);
    }
    check("run reaches a terminal status (gateway)", apiTerminal === "complete" || apiTerminal === "partial", `status=${apiTerminal}`);
    // The UI's terminal-state rendering is proven by the scorecard step
    // below: View Scorecard buttons only exist on terminal cards (queued/
    // running cards render Details/Cancel), and the view renders its rows
    // from the completed run's data.

    // Row-level identity: the newest run for this benchmark is the drill's.
    if (!runA?.run_id) throw new Error("no runs listed after launch");
    createdRunIds.push(runA.run_id);
    check("run row persisted (gateway list)", runA.status === "complete" || runA.status === "partial", `status=${runA.status}`);

    // ── 3. Scorecard: 14 task rows, per-task outcomes. The rows hydrate
    // Progressively (a one-shot count read 13 of 14 under suite
    // load) — poll until the full set renders, don't read once.
    await page.locator(`[data-action="scorecard"][data-run="${runA.run_id}"]`).first().click();
    for (let i = 0; i < 30 && (await page.evaluate(() => document.querySelectorAll(".task-result").length)) < TASK_COUNT; i++) {
      await sleep(500);
    }
    const scorecard = await page.evaluate((bench) => ({
      rows: document.querySelectorAll(".task-result").length,
      header: document.querySelector("#transcript")?.innerText?.slice(0, 400) || "",
      mentionsBench: document.querySelector("#transcript")?.innerText?.includes(bench),
    }), BENCH_ID);
    check(`scorecard renders ${TASK_COUNT} task-result rows`, scorecard.rows === TASK_COUNT, `rows=${scorecard.rows}`);
    check("scorecard shows the benchmark", scorecard.mentionsBench === true);

    // ── 3a. The run's story: the hero states what failed and why, so the
    // operator never opens a row to learn it — and a run that DID score never
    // claims it "did not produce a valid score" (a cell's failure reason is
    // not a run-level fault).
    const story = await page.evaluate(() => {
      const hero = document.querySelector(".run-detail-hero");
      const text = hero?.innerText?.replace(/\s+/g, " ") || "";
      return { text, claimsNoScore: text.includes("did not produce a valid score") };
    });
    check("the scorecard states what failed, in one line", /\d+ of \d+ failed/.test(story.text), story.text.slice(0, 160));
    check("a scored run never claims it produced no valid score", story.claimsNoScore === false, story.text.slice(0, 160));

    // ── 3b. Scorecard story: every expandable row shows its evidence —
    // verifier results (per-command ✓/✗ + exit code) where the run recorded
    // verification, plus the task-definition block the failure reads against.
    const expanders = await page.locator('.task-result-copy[data-action="toggle-task-expand"]').count();
    for (let i = 0; i < expanders; i++) {
      await page.locator('.task-result-copy[data-action="toggle-task-expand"]').nth(i).click();
      await sleep(120);
    }
    await page.waitForTimeout(800);
    const evidence = await page.evaluate(() => {
      const rows = [...document.querySelectorAll(".verifier-commands .verifier-command")];
      return {
        panels: document.querySelectorAll(".task-output").length,
        verifierRows: rows.length,
        verdictMarks: rows.every((li) => /[✓✗]/.test(li.textContent)),
        verifierHead: [...document.querySelectorAll(".task-output-head strong")].some((el) => el.textContent === "Verifier results"),
        failureDetails: document.querySelectorAll(".task-failure-detail").length,
        failureDetailHead: [...document.querySelectorAll(".task-output-head strong")].some((el) => el.textContent === "Why it failed"),
      };
    });
    check("expanding task rows renders the evidence panels", evidence.panels > 0, JSON.stringify({ panels: evidence.panels }));
    check(
      "the expanded panel keeps the raw reason — what the harness saw",
      evidence.failureDetails > 0 && evidence.failureDetailHead,
      JSON.stringify({ details: evidence.failureDetails }),
    );

    // ── 3c. The run story's buckets ARE the task list's filter: the summary
    // is the navigation, so "which 3 tasks were the checks?" is one click.
    const buckets = await page.evaluate(() =>
      [...document.querySelectorAll(".story-bucket")].map((b) => ({ kind: b.dataset.kind, text: b.innerText })));
    check("the run story's buckets are filter controls", buckets.length > 0, JSON.stringify(buckets));
    if (buckets.length) {
      const before = await page.evaluate(() => document.querySelectorAll(".task-result").length);
      await page.locator(".story-bucket").first().click();
      await page.waitForTimeout(600);
      const filtered = await page.evaluate(() => ({
        rows: document.querySelectorAll(".task-result").length,
        note: document.querySelector(".task-filter-note")?.innerText || "",
        active: document.querySelector(".story-bucket.is-active")?.dataset.kind || null,
      }));
      check(
        "clicking a bucket narrows the task list to that cause",
        filtered.rows > 0 && filtered.rows < before && filtered.active === buckets[0].kind,
        JSON.stringify({ before, ...filtered }),
      );
      check(
        "the filtered list says what it shows and offers the way back",
        filtered.note.includes("Showing") && filtered.note.includes("show all"),
        filtered.note,
      );
      // Restore the whole list for the steps below.
      await page.locator('.task-filter-note [data-action="filter-benchmark-failures"]').first().click();
      await page.waitForTimeout(500);
    }
    check(
      "verifier results render per-command verdicts where the run recorded verification",
      evidence.verifierRows > 0 && evidence.verdictMarks && evidence.verifierHead,
      JSON.stringify(evidence),
    );

    // ── 4. Back to the lab returns the runs list (not a dead end).
    await page.locator('[data-action="back-to-lab"]').first().click();
    await page.waitForTimeout(900);
    const backOk = await page.evaluate(() => ({
      defs: document.querySelectorAll(".benchmark-definition").length,
      kebabs: document.querySelectorAll('[data-action="toggle-card-menu"]').length,
    }));
    check("back-to-lab restores the benchmarks list", backOk.defs > 0 && backOk.kebabs > 0, JSON.stringify(backOk));

    // ── 4b. The run card carries the run's story: the same causes, in the
    // same words, the scorecard opens with. Without it, learning a run's
    // failure shape costs a scorecard opening per run.
    const cardStory = await page.evaluate((runId) => {
      const card = document.querySelector(`.benchmark-run-card[data-context="benchmark-run"][data-run="${runId}"]`);
      const story = card?.querySelector(".run-story");
      return {
        card: Boolean(card),
        story: story?.innerText?.replace(/\s+/g, " ") || "",
        counts: card?.querySelector("small")?.innerText || "",
      };
    }, runA.run_id);
    check(
      "the run card carries the run's story, with the counts beside it",
      cardStory.card === true
        && /answers? missing the expected text/.test(cardStory.story)
        && /failed/.test(cardStory.counts),
      JSON.stringify(cardStory),
    );

    // ── 5. Rename (label): modal → Save → card shows it + DB row agrees.
    // The run's OWN kebab, by its card key: a positional `.nth(1)` addressed
    // whichever card happened to sit second in the list, so a second
    // definition in the lane renamed the wrong thing.
    await page.locator(`#transcript [data-action="toggle-card-menu"][data-card="run:${runA.run_id}"]`).first().click();
    await page.waitForTimeout(500);
    // data-run must be on the item: the handler silently no-ops without it,
    // and stale hidden menus can hold a data-run-less copy of the item.
    await page.locator('[data-menu-item][data-action="rename-benchmark-run"][data-run]').first().click();
    // The label input carries name="label" and no type attribute — an
    // input[type=text] selector would never match it (attribute, not property).
    await page.waitForSelector('#modal input[name="label"]', { timeout: 10000 });
    const renameInput = page.locator('#modal input[name="label"]').first();
    await renameInput.fill("journey drill label");
    await page.locator("#modal button").filter({ hasText: /^Save$/ }).first().click();
    await page.waitForTimeout(1200);
    const labelInUi = await page.evaluate(() => document.querySelector("#transcript")?.innerText.includes("journey drill label"));
    check("label visible on the run card after rename", labelInUi === true);
    const dbLabelValue = dbLabel(runA.run_id);
    if (DB_PATH) {
      check("label persisted at row level (OXAGENT_DB_PATH)", dbLabelValue === "journey drill label", `label=${dbLabelValue}`);
    } else {
      log("OXAGENT_DB_PATH unset — skipped the row-level label assert");
    }

    // ── 6. Comparison: two runs → Compare Runs → matrix renders → back.
    // Launch run B (deterministic second column regardless of fixture state).
    const b = await launchRun(page);
    check("second launch wizard completes", b.gateAfter === false);
    let runB = null;
    // Wait for run B to be TERMINAL, not merely to exist: a run still in
    // flight is a QUEUE card — it carries no kebab, so the walk below would
    // have nothing to click — and the comparison column needs its task
    // results anyway.
    for (let i = 0; i < 90 && !runB; i++) {
      const runs = await (await api("/api/v1/benchmark-runs")).json();
      const candidate = (runs.runs || []).find((r) => r.benchmark_id === BENCH_ID && r.run_id !== runA.run_id);
      if (candidate && ["complete", "partial", "cancelled", "failed"].includes(candidate.status)) runB = candidate;
      if (!runB) await sleep(2000);
    }
    if (runB) createdRunIds.push(runB.run_id);
    check("second run row persisted", Boolean(runB));
    // The wizard dialog closes asynchronously once the launch POST resolves —
    // an open dialog would intercept every click below.
    await page.waitForSelector("#modal[open]", { state: "detached", timeout: 15000 }).catch(() => {});
    // Refresh the panel so B's card exists before the kebab walk.
    await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click().catch(() => {});
    await page.waitForTimeout(1200);
    // Add each of the drill's two runs to the comparison set, targeted by the
    // kebab's data-card identity (index-based walks race list re-renders and
    // can pick the same run twice). Escape first so a stale menu can't leak
    // Between adds. Suite-load hardening: the menu open + the add
    // are each verified, not slept through — a fixed 400ms wait once let the
    // item click no-op silently, leaving one run selected and Compare Runs
    // disabled for the full click timeout. Poll until the comparison bar
    // reports the run actually joined the set.
    const comparisonCount = () =>
      page.evaluate(() => {
        const m = document.querySelector(".comparison-bar span")?.textContent.match(/(\d+) run/);
        return m ? Number(m[1]) : 0;
      });
    const runIds = [runA.run_id, runB?.run_id].filter(Boolean);
    for (const [index, runId] of runIds.entries()) {
      await page.keyboard.press("Escape");
      await page.waitForTimeout(250);
      // Wait for THIS run's kebab before clicking it: the panel re-renders on
      // its own poll, and a freshly launched run's card lands a beat later —
      // a one-shot click on a card that is not in the DOM yet is a silent
      // no-op, and the run then never joins the comparison set.
      for (let i = 0; i < 20; i++) {
        const found = await page.evaluate((id) =>
          Boolean(document.querySelector(`#transcript [data-action="toggle-card-menu"][data-card="run:${id}"]`)), runId);
        if (found) break;
        await sleep(250);
      }
      await page.evaluate((id) => {
        document.querySelector(`#transcript [data-action="toggle-card-menu"][data-card="run:${id}"]`)?.click();
      }, runId);
      // Wait for THIS run's menu item (data-run marks it) before clicking.
      for (let i = 0; i < 20; i++) {
        const found = await page.evaluate((id) =>
          Boolean([...document.querySelectorAll('[data-menu-item][data-action="add-to-comparison"]')]
            .find((b) => b.dataset.run === id && b.offsetParent)), runId);
        if (found) break;
        await sleep(250);
      }
      await page.evaluate((id) => {
        const item = [...document.querySelectorAll('[data-menu-item][data-action="add-to-comparison"]')]
          .find((b) => b.dataset.run === id && b.offsetParent);
        item?.click();
      }, runId);
      // The add landed only when the bar's count incremented.
      for (let i = 0; i < 20 && (await comparisonCount()) < index + 1; i++) await sleep(250);
    }
    // Compare Runs enables only with ≥2 distinct runs selected — wait for the
    // enabled state, then open the matrix.
    const compareBtn = page.locator('[data-action="compare-runs"]').first();
    await compareBtn.waitFor({ state: "visible", timeout: 10000 });
    for (let i = 0; i < 10 && !(await compareBtn.isEnabled()); i++) await sleep(500);
    check("comparison bar enables Compare Runs with two runs selected", await compareBtn.isEnabled());
    await compareBtn.click();
    await page.waitForTimeout(1500);
    const comparison = await page.evaluate((bench) => {
      // One <tr> per task (the summary row is excluded) + two run columns.
      const taskRows = document.querySelectorAll(".comparison-table tbody tr:not(.summary-row)").length;
      const runColumns = document.querySelectorAll(".comparison-table thead th").length - 1;
      return { taskRows, runColumns };
    }, BENCH_ID);
    check(`comparison matrix renders ${TASK_COUNT} task rows`, comparison.taskRows === TASK_COUNT, `rows=${comparison.taskRows}`);
    check("comparison shows both selected runs as columns", comparison.runColumns >= 2, `columns=${comparison.runColumns}`);

    // ── 6b. The matrix speaks the scorecard's language: a failing cell
    // states the EXPECTATION in prose, not the backend's log line, and each
    // column carries its run's failure shape.
    const matrixVoice = await page.evaluate(() => {
      const cells = [...document.querySelectorAll(".comparison-table tbody tr:not(.summary-row) td")]
        .filter((td) => !td.classList.contains("comparison-task-col"));
      const details = cells.map((td) => td.querySelector("small")?.innerText || "").filter(Boolean);
      return {
        cells: cells.length,
        details: details.length,
        prose: details.filter((d) => /the (answer|check) (didn't|did not)/i.test(d)).length,
        raw: details.filter((d) => /response missing|output missing/i.test(d)).length,
        summary: document.querySelector(".comparison-table .summary-row")?.innerText?.replace(/\s+/g, " ") || "",
      };
    });
    check(
      "the comparison's cells speak the scorecard's language, not the backend's log line",
      matrixVoice.details > 0 && matrixVoice.prose > 0 && matrixVoice.raw === 0,
      JSON.stringify(matrixVoice),
    );
    check(
      "each comparison column carries its run's failure shape",
      /missing the expected text/.test(matrixVoice.summary),
      matrixVoice.summary.slice(0, 200),
    );

    // ── 6c. The cell's WAY ONWARD: a cell in the matrix is a verdict, and
    // clicking it opens that run's scorecard at that task — expanded, so the
    // operator lands on the evidence instead of re-scanning a list.
    const cellLinks = await page.evaluate(() =>
      [...document.querySelectorAll(".comparison-table tbody tr:not(.summary-row) td")]
        .filter((td) => !td.classList.contains("comparison-task-col"))
        .map((td) => {
          const button = td.querySelector('button[data-action="open-run-task"]');
          return { has: !!button, run: button?.dataset.run || "", task: button?.dataset.task || "" };
        }),
    );
    check(
      "every comparison cell carries a way onward (the run and the task it opens)",
      cellLinks.length > 0 && cellLinks.every((cell) => cell.has && cell.run && cell.task),
      JSON.stringify(cellLinks.slice(0, 3)),
    );
    const firstCell = page.locator(".comparison-table tbody tr:not(.summary-row) td button.comparison-cell").first();
    if (await firstCell.count()) {
      await firstCell.click();
      await page.waitForTimeout(1200);
      const jumped = await page.evaluate(() => {
        const rows = [...document.querySelectorAll(".task-result")];
        const expanded = rows.filter((row) => row.classList.contains("is-expanded"));
        return {
          scorecard: !!document.querySelector(".run-detail-hero, .task-result-list"),
          rows: rows.length,
          expanded: expanded.length,
          firstTask: expanded[0]?.querySelector(".task-result-head strong")?.textContent || "",
        };
      });
      check(
        "a comparison cell opens that run's scorecard at the task, expanded",
        jumped.scorecard && jumped.rows > 0 && jumped.expanded === 1 && jumped.firstTask.length > 0,
        JSON.stringify(jumped),
      );
    } else {
      // No cell carries a way onward: report it rather than aborting the
      // drill (the baseline measurement needs the rest of the run).
      check("a comparison cell opens that run's scorecard at the task, expanded", false, "no cell control");
    }
    await page.locator('[data-action="back-to-lab"]').first().click();
    await page.waitForTimeout(800);
    const finalList = await page.evaluate(() => document.querySelectorAll(".benchmark-definition").length);
    check("leaving the comparison restores the lab list", finalList > 0);

    // ── 7. Task comparison from the scorecard row: ONE click to the
    // side-by-side, and the side-by-side ANSWERS for a text-only task (the
    // reasoning majority of a suite produces no file at all — without the
    // model's answer the columns would be a grid of placeholders).
    await page.locator(`[data-action="scorecard"][data-run="${runA.run_id}"]`).first().click();
    for (let i = 0; i < 30 && (await page.evaluate(() => document.querySelectorAll(".task-result").length)) < TASK_COUNT; i++) {
      await sleep(500);
    }
    await page.waitForTimeout(800);
    const rowCompare = page.locator(
      '.task-trail [data-action="compare-task-artifacts"][data-task-id="oxmark-14:chain_of_custody"]',
    ).first();
    check("scorecard row carries a one-click compare for the task", (await rowCompare.count()) > 0);
    if (await rowCompare.count()) {
      await rowCompare.click();
      await page.waitForTimeout(2500);
      const compare = await page.evaluate(() => {
        const columns = [...document.querySelectorAll(".artifact-column")];
        return {
          title: document.querySelector(".chat-title")?.innerText || "",
          columnCount: columns.length,
          answers: columns.filter((c) => (c.querySelector(".artifact-answer")?.innerText || "").trim().length > 0).length,
          placeholders: columns.filter((c) => c.querySelector(".artifact-placeholder")).length,
        };
      });
      check("the task's side-by-side opens with a column per run", compare.columnCount >= 2, JSON.stringify(compare));
      check(
        "every column carries the model's answer — a text task has no artifact to show",
        compare.answers === compare.columnCount,
        JSON.stringify(compare),
      );
      check("a text task's columns carry no empty-artifact placeholder", compare.placeholders === 0, JSON.stringify(compare));
      await page.locator('[data-action="back-to-lab"]').first().click();
      await page.waitForTimeout(800);
    }
  } finally {
    await cleanup();
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "benchmark-journey", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch(async (err) => {
  console.error("benchmark-journey drill failed:", err.message);
  await cleanup();
  process.exit(1);
});
