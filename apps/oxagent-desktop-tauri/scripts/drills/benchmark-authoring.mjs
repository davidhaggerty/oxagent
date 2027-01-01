#!/usr/bin/env node
// Drill: benchmark authoring journey (workflow-coverage lens). New Benchmark
// is the chat-first entry; the "Create a Benchmark Suite" modal is the fields
// editor behind Build by hand / Edit fields. This drill covers the editor's
// task add/move/remove, the empty-prompt validation error state, Save Draft
// (persist + close + list refresh), Save & Run (Auto) (create + launch + queue
// UI + terminal run), and the editor's Describe-in-chat handoff into a
// benchmark-mode thread. Every check asserts an outcome the user can see;
// definitions the drill creates are deleted on exit (cascading their runs).
//
// Usage:
//   npm run drill:benchmark-authoring
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { chromium } from "playwright-core";
import { launchApp, probeGateway, GATEWAY, TOKEN } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[benchmark-authoring]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, { ...options, headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) } });

const DRAFT_ID = "journey-draft-bench";
const AUTO_ID = "journey-auto-bench";

async function cleanup() {
  for (const id of [DRAFT_ID, AUTO_ID]) {
    const res = await api(`/api/v1/benchmarks/${id}`, { method: "DELETE" }).catch(() => null);
    if (res?.status === 200) log(`cleaned up definition ${id}`);
  }
}

const openAuthoring = async (page) => {
  await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
  await page.waitForTimeout(900);
  // New Benchmark is the chat-first CTA; the editor modal opens from the
  // header's quiet "Build by hand…" (new-benchmark-form) beside it.
  await page.locator('[data-action="new-benchmark-form"]').first().click();
  await page.waitForSelector("#modal[open]", { timeout: 10000 });
  await page.waitForTimeout(600);
};

const main = async () => {
  await probeGateway();
  await cleanup(); // a prior failed run may have left drafts behind

  const { browser, page } = await launchApp();
  try {
    // ── 1. The authoring modal opens with its task editor.
    await openAuthoring(page);
    const title = await page.evaluate(() => document.querySelector("#modalTitle")?.innerText || "");
    check("New Benchmark opens the Create-a-Benchmark-Suite modal", /create a benchmark suite/i.test(title), `title=${title}`);
    const baseFields = await page.evaluate(() => ({
      name: !!document.querySelector('#modal input[name="name"]'),
      id: !!document.querySelector('#modal input[name="id"]'),
      prompt: !!document.querySelector('#modal textarea[name="task-prompt"]'),
      scoring: !!document.querySelector('#modal select[name="task-scoring"]'),
    }));
    check("authoring form renders name/id/task-prompt/scoring fields", baseFields.name && baseFields.id && baseFields.prompt && baseFields.scoring, JSON.stringify(baseFields));

    // ── 1b. Preservation surface: every round-tripped schema field has a
    // visible home (description input + the Advanced block) — zero hidden
    // carrier inputs, which were silently unreadable on edit.
    const preservation = await page.evaluate(() => ({
      hiddenInputs: document.querySelectorAll("#modal .benchmark-task input[type=hidden]").length,
      description: !!document.querySelector('#modal input[name="task-description"]'),
      advanced: !!document.querySelector("#modal .task-advanced"),
      protectedPaths: !!document.querySelector('#modal input[name="task-protected-paths"]'),
      network: !!document.querySelector('#modal input[name="task-network-enabled"]'),
    }));
    check(
      "task editor has zero hidden inputs and a visible home per preserved field",
      preservation.hiddenInputs === 0 && preservation.description && preservation.advanced && preservation.protectedPaths && preservation.network,
      JSON.stringify(preservation),
    );

    // ── 1c. Verifier block: the grading controls state what they grade and
    // warn live on the expected_output ↔ verification-command coupling.
    await page.locator('#modal select[name="task-scoring"]').first().selectOption("expected_output");
    await page.waitForTimeout(200);
    const verifier = await page.evaluate(() => ({
      note: document.querySelector('#modal [data-grading-note]')?.textContent || "",
      warn: document.querySelector('#modal [data-verifier-warn]')?.style.display,
    }));
    check(
      "verifier block states what the rule grades and warns on the missing command",
      /stdout/i.test(verifier.note) && verifier.warn === "block",
      JSON.stringify(verifier),
    );

    // ── 1d. The verifier block tells the TRUTH about a task's grading: the
    // rules the dropdown cannot show (the construct gates — expected_tools,
    // required_changed_paths, …) are NAMED, and a task graded by them never
    // reads as "no automated grade". The operator's own templates are graded
    // mostly by those rules, so the form used to describe only the one rule
    // it could edit.
    await page.locator("#modal .task-advanced > summary").first().click();
    await page.waitForTimeout(250);
    const seam = page.locator('#modal textarea[name="task-extra-rules"]').first();
    await seam.fill('{"expected_tools": ["read"]}');
    await page.waitForTimeout(250);
    const truth = await page.evaluate(() => ({
      note: document.querySelector("#modal [data-grading-note]")?.innerText || "",
      option: document.querySelector('#modal select[name="task-scoring"] option[value=""]')?.textContent?.trim() || "",
    }));
    check(
      "the verifier block names the rules the dropdown cannot show",
      /expected_tools/.test(truth.note) && !/no automated grade/i.test(truth.note) && /other rules/i.test(truth.option),
      JSON.stringify(truth),
    );
    await seam.fill("");
    await page.waitForTimeout(250);
    const cleared = await page.evaluate(() => ({
      note: document.querySelector("#modal [data-grading-note]")?.innerText || "",
      option: document.querySelector('#modal select[name="task-scoring"] option[value=""]')?.textContent?.trim() || "",
    }));
    check(
      "clearing the seam restores the manual-review reading",
      !/expected_tools/.test(cleared.note) && /manual review/i.test(cleared.option),
      JSON.stringify(cleared),
    );
    // ── 1g. The verification command's PROGRAM is picked from the list the
    // harness accepts (the authoring catalog's verification section — the
    // same list the backend enforces). The command list used to be a raw
    // per-line textarea, so a runner the harness rejects was typed by hand
    // and the run failed on it.
    const verifyPicker = await page.evaluate(() => {
      const select = document.querySelector('#modal [name="task-verify-program"]');
      return {
        exists: !!select,
        options: select ? [...select.querySelectorAll("option")].map((o) => o.value) : [],
        rows: document.querySelectorAll("#modal .verify-command-rule").length,
      };
    });
    check(
      "the verification command's program is picked from the harness's accepted list",
      verifyPicker.exists && verifyPicker.options.length > 0 && verifyPicker.rows >= 1,
      JSON.stringify(verifyPicker),
    );
    // Leave the block as the drill found it (closed) — the save step opens it.
    await page.locator("#modal .task-advanced > summary").first().click();
    await page.waitForTimeout(200);

    // ── 1e. The dropdown serves the CATALOG: every rule the scorer knows
    // whose value the form can hold is in the list, and picking one shows
    // the control that value's shape needs. The operator's own templates are
    // graded mostly by the rules that used to live only in the JSON seam.
    const catalogRules = await page.evaluate(() => {
      const select = document.querySelector('#modal select[name="task-scoring"]');
      return [...select.querySelectorAll("option")].map((o) => o.value);
    });
    check(
      "the grading dropdown serves the catalog's rules",
      catalogRules.includes("expected_tools") &&
        catalogRules.includes("forbidden_tools") &&
        catalogRules.includes("required_changed_paths") &&
        catalogRules.includes("max_receipt_tokens") &&
        !catalogRules.includes("max_tool_call_counts"),
      JSON.stringify(catalogRules),
    );
    await page.locator('#modal select[name="task-scoring"]').first().selectOption("expected_tools");
    await page.waitForTimeout(250);
    const listControl = await page.evaluate(() => {
      const detail = document.querySelector('#modal [name="task-expected-list"]')?.closest(".scoring-detail");
      return {
        visible: detail?.style.display,
        label: detail?.querySelector("[data-value-label]")?.textContent || "",
        text: document.querySelector('#modal [name="task-expected"]')?.closest(".scoring-detail")?.style.display,
      };
    });
    check(
      "picking a catalog rule shows the control its value shape needs",
      listControl.visible === "block" && /tool/i.test(listControl.label) && listControl.text === "none",
      JSON.stringify(listControl),
    );
    await page.locator('#modal select[name="task-scoring"]').first().selectOption("expected_output");
    await page.waitForTimeout(250);

    // ── 1f. The fixture picker: the editor offers the materializable
    // scaffolds (the authoring catalog's list) and materializing one points
    // the task at the path the SERVER hands back. The field used to be a
    // free-typed relative path, and a path that is not there failed at RUN
    // time as a cell that could not start.
    await page.locator("#modal .task-exec > summary").first().click();
    await page.waitForTimeout(250);
    const fixturePicker = await page.evaluate(() => ({
      select: !!document.querySelector('#modal [name="task-fixture-scaffold"]'),
      options: [...document.querySelectorAll('#modal [name="task-fixture-scaffold"] option')]
        .map((o) => o.value)
        .filter(Boolean),
    }));
    check(
      "the fixture field offers the materializable scaffolds",
      fixturePicker.select && fixturePicker.options.length > 0,
      JSON.stringify(fixturePicker),
    );
    if (fixturePicker.select) {
      await page.locator('#modal [name="task-fixture-kind"]').first().selectOption("workspace");
      await page.locator('#modal [name="task-fixture-scaffold"]').first().selectOption("python-coding-project");
      await page.locator('#modal [data-action="materialize-fixture"]').first().click();
      await page.waitForTimeout(2000);
      const materialized = await page.evaluate(() => ({
        ref: document.querySelector('#modal [name="task-fixture-ref"]')?.value || "",
        toast: [...document.querySelectorAll("#toastContainer .toast")].map((t) => t.innerText).join(" | "),
      }));
      check(
        "materializing a fixture points the task at the server's path",
        materialized.ref.startsWith("fixtures/"),
        JSON.stringify(materialized),
      );
      // Leave the task as the drill found it (inline, no path) — clear the
      // path while the field is still enabled, then switch the kind back.
      await page.locator('#modal [name="task-fixture-ref"]').first().fill("");
      await page.locator('#modal [name="task-fixture-kind"]').first().selectOption("inline");
    } else {
      // No picker: report it rather than aborting the drill (the baseline
      // measurement needs the rest of the run).
      check("materializing a fixture points the task at the server's path", false, "no fixture picker");
    }
    await page.locator("#modal .task-exec > summary").first().click();
    await page.waitForTimeout(200);

    // ── 1d. The task card's focused head: the fields that decide the grade
    // come FIRST, and the 30+ capability chips collapse into one disclosure
    // whose summary says what the task may use. The chips used to sit above
    // the verifier, so the author scrolled past the least-changed controls
    // to reach the task's contract.
    const head = await page.evaluate(() => {
      const card = document.querySelector("#modal .benchmark-task");
      const verifier = card.querySelector(".verifier-block");
      const capabilities = card.querySelector(".task-capabilities");
      const chip = card.querySelector('[name="task-tools"]');
      // A closed <details> keeps its layout box (content-visibility: hidden),
      // so a rect is NOT proof that a control is on screen — checkVisibility
      // asks the engine what it actually paints.
      const visible = (el) => {
        if (typeof el.checkVisibility === "function") return el.checkVisibility({ contentVisibilityAuto: true });
        const rect = el.getBoundingClientRect();
        return rect.width > 0 && rect.height > 0;
      };
      const chips = [...card.querySelectorAll('[name="task-tools"], [name="task-skills"]')];
      return {
        visible_controls: [...card.querySelectorAll("input:not([type=hidden]), textarea, select")]
          .filter((el) => visible(el) && el.getAttribute("aria-hidden") !== "true")
          .length,
        visible_chips: chips.filter((el) => visible(el)).length,
        total_chips: chips.length,
        missing: !capabilities,
        verifier_top: verifier.getBoundingClientRect().top,
        capabilities_top: capabilities ? capabilities.getBoundingClientRect().top : null,
        chip_top: chip.getBoundingClientRect().top,
        chip_visible: visible(chip),
        capabilities_open: capabilities ? capabilities.open : null,
        summary: capabilities?.querySelector("[data-capabilities-count]")?.textContent || "",
      };
    });
    // A baseline without the capabilities block fails the checks instead of
    // crashing the drill — the A/B needs the run to finish.
    log("task card head:", JSON.stringify(head));
    check(
      "the task card's grade fields come before the capabilities grid",
      head.missing !== true && head.verifier_top < head.capabilities_top && head.capabilities_top < head.chip_top,
      JSON.stringify(head),
    );
    check(
      "the capabilities collapse behind one disclosure that says what the task may use",
      head.missing !== true && head.capabilities_open === false && head.chip_visible === false && head.visible_chips === 0 && /none selected/i.test(head.summary),
      JSON.stringify(head),
    );
    check(
      "a fresh task card shows a focused head, not a wall of inputs",
      head.visible_controls <= 14,
      JSON.stringify(head),
    );
    // The disclosure opens on demand — the chips are one click away.
    if (head.missing !== true) {
      await page.locator("#modal .task-capabilities > summary").first().click();
      await page.waitForTimeout(300);
      const opened = await page.evaluate(() => {
        const capabilities = document.querySelector("#modal .task-capabilities");
        const chip = document.querySelector('#modal .task-capabilities [name="task-tools"]');
        const painted = typeof chip?.checkVisibility === "function"
          ? chip.checkVisibility({ contentVisibilityAuto: true })
          : Boolean(chip?.getBoundingClientRect().width);
        return { open: capabilities.open, chip_visible: painted };
      });
      check(
        "the capabilities open on demand, with the chips intact",
        opened.open === true && opened.chip_visible === true,
        JSON.stringify(opened),
      );
      await page.locator("#modal .task-capabilities > summary").first().click();
      await page.waitForTimeout(200);
    }

    // ── 2. The benchmark id auto-derives from the name.
    await page.locator('#modal input[name="name"]').fill("Journey Draft Bench");
    await page.waitForTimeout(600);
    const derivedId = await page.locator('#modal input[name="id"]').inputValue();
    check("benchmark id auto-derives from the suite name", derivedId === DRAFT_ID, `id=${derivedId}`);

    // ── 3. Task add / move / remove affordances track the task list.
    await page.locator('[data-action="add-benchmark-task"]').first().click();
    await page.waitForTimeout(400);
    const twoTasks = await page.evaluate(() => ({
      prompts: document.querySelectorAll('#modal textarea[name="task-prompt"]').length,
      up: document.querySelectorAll('[data-action="move-task-up"]').length,
      down: document.querySelectorAll('[data-action="move-task-down"]').length,
    }));
    check("+ Add Task adds a second task with move controls", twoTasks.prompts === 2 && twoTasks.up === 2 && twoTasks.down === 2, JSON.stringify(twoTasks));
    await page.locator('[data-action="move-task-up"]').nth(1).click();
    await page.waitForTimeout(300);
    const beforeRemove = await page.locator('[data-action="remove-benchmark-task"]').count();
    await page.locator('[data-action="remove-benchmark-task"]').first().click();
    await page.waitForTimeout(400);
    const afterRemove = await page.locator('[data-action="remove-benchmark-task"]').count();
    check("task remove shrinks the task list", afterRemove === beforeRemove - 1, `${beforeRemove} → ${afterRemove}`);

    // ── 4. Empty-prompt save is rejected in place (error state, modal stays).
    await page.locator("#modal button[type=submit]").filter({ hasText: /save draft/i }).first().click();
    await page.waitForTimeout(1200);
    const rejected = await page.evaluate(() => ({
      modalOpen: document.querySelector("#modal")?.hasAttribute("open"),
      toast: [...document.querySelectorAll("#toastContainer .toast")].map((t) => t.innerText).join(" | "),
    }));
    check("empty task prompt is rejected with a visible reason", /task prompt/i.test(rejected.toast), rejected.toast.slice(0, 100));
    check("rejected save keeps the modal open (no lost work)", rejected.modalOpen === true);

    // ── 5. Save Draft: task name/prompt/scoring/expected → persists + closes + lists.
    await page.locator('#modal input[name="task-name"]').first().fill("ok-task");
    await page.locator('#modal textarea[name="task-prompt"]').first().fill("Reply with exactly: OK");
    await page.locator('#modal select[name="task-scoring"]').first().selectOption("expected_contains"); // Expected contains
    await page.waitForTimeout(300);
    await page.locator('#modal input[name="task-expected"]').first().fill("OK");
    await page.locator('#modal input[name="task-description"]').first().fill("Journey description gate.");
    // ── 5a. The allowed-command policies are a LIST: a task that needs two
    // runners (`uv run pytest` AND `npm test`) says so, and both survive the
    // save. The editor showed a single rule, so a task with two runners could
    // not be expressed at all.
    await page.evaluate(() => {
      const chip = document.querySelector('#modal input[name="task-tools"][value="process_exec"]');
      if (chip && !chip.checked) {
        chip.checked = true;
        chip.dispatchEvent(new Event("change", { bubbles: true }));
      }
    });
    await page.locator("#modal .task-exec > summary").first().click();
    await page.waitForTimeout(250);
    await page.locator("#modal .command-policy-rule [name='policy-exec']").first().fill("uv");
    await page.locator("#modal .command-policy-rule [name='policy-args']").first().fill("run pytest");
    const addPolicy = page.locator("#modal [data-action='add-command-policy']").first();
    if (await addPolicy.count()) {
      await addPolicy.click();
      await page.waitForTimeout(300);
      await page.locator("#modal .command-policy-rule").nth(1).locator("[name='policy-exec']").fill("npm");
      await page.locator("#modal .command-policy-rule").nth(1).locator("[name='policy-args']").fill("test");
    }
    await page.waitForTimeout(200);
    // The verification command rides the form too: the program is picked
    // from the accepted list, the arguments typed beside it.
    const verifyRow = page.locator("#modal .verify-command-rule").first();
    if (await verifyRow.count()) {
      await verifyRow.locator('[name="task-verify-program"]').selectOption("uv");
      await verifyRow.locator('[name="task-verify-args"]').fill("run pytest -q");
      await page.waitForTimeout(200);
    }
    // The Advanced block stays closed while everything is at its defaults —
    // open the disclosure before reaching its fields.
    await page.locator("#modal .task-advanced > summary").first().click();
    await page.waitForTimeout(200);
    await page.locator('#modal input[name="task-protected-paths"]').first().fill(".git, vendor");
    await page.locator("#modal button[type=submit]").filter({ hasText: /save draft/i }).first().click();
    await page.waitForTimeout(2500);
    const saved = await page.evaluate((id) => ({
      modalOpen: document.querySelector("#modal")?.hasAttribute("open"),
      listed: document.querySelector("#transcript")?.innerText?.includes(id) || false,
    }), "Journey Draft Bench");
    check("Save Draft closes the modal", saved.modalOpen === false);
    check("saved suite appears in the definitions list", saved.listed === true);
    const defs = await (await api("/api/v1/benchmarks")).json();
    const draft = (defs.benchmarks || []).find((b) => b.benchmark_id === DRAFT_ID);
    check("draft persisted at row level (definitions API)", Boolean(draft), draft?.benchmark_id);
    // The visible advanced fields round-trip through the server row: the task
    // carries the description and the exact protected-path list the form sent.
    const detail = await (await api(`/api/v1/benchmarks/${DRAFT_ID}`)).json();
    const savedTask = (detail.benchmark ?? detail)?.tasks?.find((t) => t.name === "ok-task");
    check(
      "visible advanced fields persist at row level (description + protected paths)",
      savedTask?.description === "Journey description gate." && JSON.stringify(savedTask?.protected_paths) === JSON.stringify([".git", "vendor"]),
      JSON.stringify({ description: savedTask?.description, protected_paths: savedTask?.protected_paths }),
    );
    // Both allowed-command policies survived the save — the editor's policy
    // is a list, like the backend's.
    check(
      "both allowed-command policies persist at row level",
      Array.isArray(savedTask?.command_policy) && savedTask.command_policy.length === 2
        && savedTask.command_policy[0].executable === "uv"
        && savedTask.command_policy[1].executable === "npm",
      JSON.stringify(savedTask?.command_policy),
    );
    // The verification command rode the form as a picked program plus its
    // arguments.
    check(
      "the verification command persists at row level",
      JSON.stringify(savedTask?.verification_commands) === JSON.stringify(["uv run pytest -q"]),
      JSON.stringify(savedTask?.verification_commands),
    );

    // ── 5b. The editor's chat handoff: the description rides into a new
    // benchmark-mode thread (the modal has no AI draft of its own anymore).
    await openAuthoring(page);
    const handoff = await page.evaluate(() => ({
      textarea: !!document.querySelector('#modal [name="draft-description"]'),
      button: !!document.querySelector('#modal [data-action="describe-benchmark-in-chat"]'),
    }));
    check("the chat handoff renders in the authoring modal", handoff.textarea && handoff.button, JSON.stringify(handoff));
    const handoffDescription = "A quick canned suite.";
    await page.locator('#modal [name="draft-description"]').fill(handoffDescription);
    await page.locator('#modal [data-action="describe-benchmark-in-chat"]').click();
    await page.waitForTimeout(1500);
    const handedOff = await page.evaluate(() => ({
      modalOpen: document.querySelector("#modal")?.hasAttribute("open"),
      draft: document.querySelector('textarea[data-input="draft"]')?.value || "",
      selected: localStorage.getItem("oxagent.selectedSession") || "",
    }));
    check(
      "Describe in chat closes the modal and opens a thread carrying the description",
      handedOff.modalOpen === false && handedOff.draft === handoffDescription && !!handedOff.selected,
      JSON.stringify(handedOff),
    );
    // The new thread is armed server-side: the benchmark-engineer prompt
    // override plus the domain-tool table (benchmark_control admitted) — no
    // slash command typed.
    const promptBody = handedOff.selected
      ? await (await api(`/api/v1/sessions/${handedOff.selected}/system-prompt`)).json()
      : {};
    const toolsBody = handedOff.selected
      ? await (await api(`/api/v1/sessions/${handedOff.selected}/domain-tools`)).json()
      : {};
    check(
      "the handoff thread is armed with the benchmark-engineer prompt and domain tools",
      /benchmark engineer/i.test(String(promptBody.system_prompt || ""))
        && Array.isArray(toolsBody.domain_tools) && toolsBody.domain_tools.includes("benchmark_control"),
      JSON.stringify({ system_prompt: String(promptBody.system_prompt || "").slice(0, 60), domain_tools: toolsBody.domain_tools }),
    );
    if (handedOff.selected) {
      await api(`/api/v1/sessions/${encodeURIComponent(handedOff.selected)}`, { method: "DELETE" }).catch(() => null);
    }

    // ── 6. Save & Run (Auto): create + launch in one action.
    await openAuthoring(page);
    await page.locator('#modal input[name="name"]').fill("Journey Auto Bench");
    await page.waitForTimeout(600);
    await page.locator('#modal input[name="task-name"]').first().fill("ok-task");
    await page.locator('#modal textarea[name="task-prompt"]').first().fill("benchmark-authoring slow: reply with a greeting");
    await page.locator('#modal select[name="task-scoring"]').first().selectOption("expected_contains");
    await page.waitForTimeout(300);
    await page.locator('#modal input[name="task-expected"]').first().fill("Hello");
    await page.locator("#modal button").filter({ hasText: /save & run/i }).first().click();
    const modalClosed = await page.locator("#modal[open]").waitFor({ state: "hidden", timeout: 10000 }).then(() => true, () => false);
    check("Save & Run closes the modal", modalClosed);
    const queueTitle = page.locator("#transcript .queue-card .run-title strong").filter({ hasText: /^(Journey Auto Bench|journey-auto-bench)$/i });
    const queueVisible = await queueTitle.waitFor({ state: "visible", timeout: 8000 }).then(() => true, () => false);
    check("the queued run shows in the panel", queueVisible);
    let runRow = null;
    for (let i = 0; i < 45; i++) {
      const runs = await (await api("/api/v1/benchmark-runs")).json();
      runRow = (runs.runs || []).find((r) => r.benchmark_id === AUTO_ID);
      if (runRow && ["complete", "partial", "failed", "cancelled"].includes(runRow.status)) break;
      await sleep(2000);
    }
    check("Save & Run launched a run that reaches terminal", runRow && ["complete", "partial"].includes(runRow.status), `status=${runRow?.status}`);
  } finally {
    await cleanup();
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "benchmark-authoring", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch(async (err) => {
  console.error("benchmark-authoring drill failed:", err.message);
  await cleanup();
  process.exit(1);
});
