// Scorecard rendering tests: the task-result row's metrics + expandable output,
// and the run detail hero's temperature display. taskResultRow is pure render;
// the temperature tests mount via renderChat to exercise renderBenchmarkDetail.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat, parse } from "../../test/_harness.js";
import { taskResultRow, renderChat, scoringDescription, renderBenchmarkDetail, taskFactsTrail } from "../../render.js";

describe("taskResultRow — metrics + expandable output", () => {
  beforeEach(() => {
    state.expandedTaskRuns = new Set();
    state.receiptCache = {};
    state.loadingReceipts = new Set();
  });

  const TASK_WITH_DATA = {
    task_run_id: "tr-1",
    task_id: "exact-response",
    receipt_id: "oxloop:r1",
    passed: true,
    duration_ms: 2310,
    prompt_tokens: 38,
    completion_tokens: 2,
    total_tokens: 40,
    tool_call_count: 0,
    disallowed_tool_attempt_count: 0,
    target_agent: "auto",
    selected_agent: "local-q4",
    model: "qwen2.5-coder",
  };

  // Two runs of a benchmark that both ran one task — the shape the side-by-
  // side compares (one column per run).
  const twoRunsCarrying = (benchmarkId, taskId) => [
    {
      run_id: "run-1",
      benchmark_id: benchmarkId,
      status: "complete",
      task_runs: [{ task_run_id: "tr-1", task_id: taskId, passed: true, model: "qwen2.5-coder" }],
    },
    {
      run_id: "run-2",
      benchmark_id: benchmarkId,
      status: "complete",
      task_runs: [{ task_run_id: "tr-2", task_id: taskId, passed: false, model: "glm-4.6" }],
    },
  ];

  it("opens captured HTML without a thumbnail or inline content", () => {
    state.expandedTaskRuns = new Set(["tr-html"]);
    state.taskArtifactErrors = {};
    state.loadingTaskArtifacts = new Set();
    state.taskArtifacts = { "tr-html": { captured: true, artifacts: [
      { path: "pagoda.html", mime: "text/html", size: 34087, preview: null },
    ] } };
    const node = parse(taskResultRow({ ...TASK_WITH_DATA, task_run_id: "tr-html", run_id: "run-html" }));
    const open = node.querySelector('.task-artifact-files [data-action="open-artifact-canvas"]');
    expect(open?.dataset).toMatchObject({ run: "run-html", taskRun: "tr-html", path: "pagoda.html" });
    expect(open.textContent).toContain("Open in Canvas");
  });

  it("shows duration + tokens in the metrics strip when present", () => {
    const node = parse(taskResultRow(TASK_WITH_DATA));
    const metrics = node.querySelector(".task-metrics");
    expect(metrics).not.toBeNull();
    expect(metrics.textContent).toContain("2.3s");
    expect(metrics.textContent).toContain("40 tokens");
  });

  it("breaks down completed cell execution and measured decode throughput", () => {
    state.expandedTaskRuns.add("tr-1");
    state.benchmarkCellUsage = { "oxloop:r1": { started_at: "2026-12-07T06:49:31Z", usage: {
      decodeTokens: 100, decodeMs: 2_000, decodeCalls: 2, calls: 5,
    } } };
    const node = parse(taskResultRow({ ...TASK_WITH_DATA, duration_ms: 30_000,
      prompt_tokens: 1000, completion_tokens: 500, total_tokens: 1500,
      tool_call_count: 7, cached_input_tokens: 800, cache_miss_tokens: 200,
      cache_breakdown_calls: 5, estimated_cost_usd: 0.0123,
      scoring_details: { workflow: { iteration_count: 5, failed_tool_call_count: 2 } },
    }, null, { started_at: "2026-12-07T06:02:54Z" }));
    const metrics = Object.fromEntries([...node.querySelectorAll(".task-execution-metrics .metric")]
      .map((m) => [m.querySelector("span").textContent, m.querySelector("strong").textContent]));
    expect(metrics).toMatchObject({ "Task execution": "30s", "Start delay": "46m 37s",
      "Tool calls": "7", "Failed tool calls": "2", Iterations: "5", "Input tokens": "1,000",
      "Output tokens": "500", "Total tokens": "1,500", "Cached input": "800 (80%)",
      "Decode speed": "50 tok/s (2 of 5 calls measured)" });
    // The cell carries a frozen `estimated_cost_usd`; no metric prints money,
    // because only the provider knows what it billed.
    const text = node.querySelector(".task-execution-metrics").textContent;
    expect(text).not.toContain("$");
    expect(text).not.toMatch(/Cost/);
  });

  it("does not infer cache hits or decode speed for an older cell", () => {
    state.expandedTaskRuns.add("tr-1");
    state.benchmarkCellUsage = {};
    const text = parse(taskResultRow(TASK_WITH_DATA)).querySelector(".task-execution-metrics").textContent;
    expect(text).not.toMatch(/Cached input|Decode speed|Start delay/);
  });

  it("shows the cell's artifact beside the verdict, with its states", () => {
    state.expandedTaskRuns = new Set(["tr-art"]);
    state.taskArtifactErrors = {};
    state.loadingTaskArtifacts = new Set();
    // Two runs of the benchmark carry this task — that is what the
    // side-by-side compares, and what puts the compare affordance on the row.
    state.benchmarkResults = { benchmarks: [], runs: twoRunsCarrying("visual-voxel", "exact-response") };
    const task = { ...TASK_WITH_DATA, task_run_id: "tr-art", run_id: "run-1" };

    // Loading: the panel says so rather than rendering an empty frame.
    state.loadingTaskArtifacts = new Set(["tr-art"]);
    state.taskArtifacts = {};
    let node = parse(taskResultRow(task, "visual-voxel"));
    expect(node.querySelector(".task-artifact").textContent).toContain("Loading artifacts");

    // Captured with a preview: the image and its file list render, and the
    // side-by-side entry point carries the benchmark + task.
    state.loadingTaskArtifacts = new Set();
    state.taskArtifacts = {
      "tr-art": {
        captured: true,
        artifacts: [
          {
            path: "pagoda.vox.json",
            mime: "application/json",
            size: 120,
            preview: { kind: "voxel", src: "data:image/png;base64,AAAA" },
          },
        ],
        skipped: [{ path: "data.bin", reason: "unsupported file type for artifact preview" }],
      },
    };
    node = parse(taskResultRow(task, "visual-voxel"));
    expect(node.querySelector("img.artifact-preview")).not.toBeNull();
    // The preview opens in the Canvas panel — the existing big-view surface, not
    // a bespoke zoom overlay.
    expect(
      node.querySelector(
        '.artifact-open[data-action="open-artifact-canvas"][data-run="run-1"][data-task-run="tr-art"][data-path="pagoda.vox.json"]',
      ),
    ).not.toBeNull();
    expect(node.querySelector(".task-artifact").textContent).toContain("pagoda.vox.json");
    expect(node.querySelector(".task-artifact").textContent).toContain("data.bin");
    expect(
      node.querySelector(
        '[data-action="compare-task-artifacts"][data-benchmark="visual-voxel"][data-task-id="exact-response"]',
      ),
    ).not.toBeNull();

    // A cell that never captured says why, so an empty view is never mistaken
    // for "the model produced nothing".
    state.taskArtifacts = { "tr-art": { captured: false, artifacts: [], skipped: [] } };
    node = parse(taskResultRow(task, "visual-voxel"));
    expect(node.querySelector(".task-artifact").textContent).toContain(
      "No artifacts were captured",
    );

    // A failed fetch keeps the row and offers the retry in place.
    state.taskArtifacts = {};
    state.taskArtifactErrors = { "tr-art": "boom" };
    node = parse(taskResultRow(task, "visual-voxel"));
    const retry = node.querySelector('[data-action="retry-task-artifacts"][data-run="run-1"]');
    expect(retry).not.toBeNull();
    expect(node.querySelector(".task-artifact").textContent).toContain("boom");
  });

  it("puts the verdict panel on a human-review cell, pending and decided", () => {
    state.expandedTaskRuns = new Set(["tr-review"]);
    state.receiptCache = {};
    state.loadingReceipts = new Set();
    const cell = {
      ...TASK_WITH_DATA,
      task_run_id: "tr-review",
      task_id: "pagoda_five_tier",
      run_id: "run-9",
      receipt_id: null,
      passed: false,
      review_state: "pending",
    };
    const pending = parse(taskResultRow(cell));
    const panel = pending.querySelector('.task-review[data-review-state="pending"]');
    expect(panel).not.toBeNull();
    expect(panel.textContent).toContain("Needs your verdict");
    // The two verdict buttons carry the run + cell, so the delegated action
    // needs no other state to address the POST.
    const passButton = panel.querySelector(
      '[data-action="review-benchmark-task"][data-run="run-9"][data-task-run="tr-review"][data-verdict="pass"]',
    );
    expect(passButton).not.toBeNull();
    expect(
      panel.querySelector('[data-verdict="fail"]'),
    ).not.toBeNull();
    expect(panel.querySelector("[data-review-note]")).not.toBeNull();
    // The score input steps in tenths — a decimal verdict (7.2) is in-domain.
    const scoreInput = panel.querySelector("[data-review-score]");
    expect(scoreInput).not.toBeNull();
    expect(scoreInput.getAttribute("step")).toBe("0.1");
    expect(scoreInput.getAttribute("min")).toBe("1");
    expect(scoreInput.getAttribute("max")).toBe("10");

    // A decided cell shows the operator's words and can be re-reviewed.
    const decided = parse(
      taskResultRow({
        ...cell,
        passed: true,
        review_state: "pass",
        review_note: "reads as a pagoda",
        reviewed_at: "2026-01-01T00:00:00Z",
      }),
    );
    const decidedPanel = decided.querySelector('.task-review[data-review-state="pass"]');
    expect(decidedPanel.textContent).toContain("Human review: Passed");
    expect(decidedPanel.textContent).toContain("reads as a pagoda");
  });

  it("renders an em dash for missing duration and tokens", () => {
    const node = parse(taskResultRow({ task_run_id: "tr-2", task_id: "t", passed: false, duration_ms: null, total_tokens: 0 }));
    const metrics = node.querySelector(".task-metrics");
    expect(metrics.textContent).toContain("—");
  });

  it("offers a one-click compare on the row when several runs ran the task", () => {
    // The whole point of the row-level affordance: the side-by-side is one
    // click away from the scorecard row, with no expansion in between.
    state.benchmarkResults = { benchmarks: [], runs: twoRunsCarrying("oxmark-14", "exact-response") };
    const node = parse(taskResultRow({ ...TASK_WITH_DATA, run_id: "run-1" }, "oxmark-14", state.benchmarkResults.runs[0]));
    const compare = node.querySelector('.task-trail [data-action="compare-task-artifacts"]');
    expect(compare).not.toBeNull();
    expect(compare.dataset).toMatchObject({ benchmark: "oxmark-14", taskId: "exact-response" });
    // It lives in the trail of the COLLAPSED row — no expansion needed.
    expect(node.querySelector(".task-output")).toBeNull();
  });

  it("keeps the compare affordance off when only one run ran the task", () => {
    // A one-column "comparison" is the row itself — a button that opens it
    // would be a dead end, so it stays off.
    state.benchmarkResults = { benchmarks: [], runs: twoRunsCarrying("oxmark-14", "exact-response").slice(0, 1) };
    const node = parse(taskResultRow({ ...TASK_WITH_DATA, run_id: "run-1" }, "oxmark-14", state.benchmarkResults.runs[0]));
    expect(node.querySelector('[data-action="compare-task-artifacts"]')).toBeNull();
  });

  it("keeps the compare affordance off for a task no run carries", () => {
    state.benchmarkResults = { benchmarks: [], runs: twoRunsCarrying("oxmark-14", "other-task") };
    const node = parse(taskResultRow({ ...TASK_WITH_DATA, run_id: "run-1" }, "oxmark-14"));
    expect(node.querySelector('[data-action="compare-task-artifacts"]')).toBeNull();
  });

  it("is expandable with a caret when a receipt is linked, and toggles aria-expanded", () => {
    const node = parse(taskResultRow(TASK_WITH_DATA));
    expect(node.querySelector(".task-result.is-expandable")).not.toBeNull();
    expect(node.querySelector('.task-caret')).not.toBeNull();
    // data-action + tabindex="0" co-locate on the copy block so the keyboard
    // activation handler (closest("[data-action]") + tabIndex === 0) fires on
    // Enter/Space. role=button/aria-expanded remain on the head line (ARIA 1.2
    // restricts `button` to phrasing content; the copy wraps block-level <p>).
    const trigger = node.querySelector('[data-action="toggle-task-expand"][data-task="tr-1"][data-receipt="oxloop:r1"]');
    expect(trigger).not.toBeNull();
    // The copy (data-action carrier) is the keyboard-focusable target.
    expect(trigger.getAttribute("tabindex")).toBe("0");
    const head = node.querySelector(".task-result-head");
    expect(head.getAttribute("role")).toBe("button");
    expect(head.getAttribute("aria-expanded")).toBe("false");
  });

  it("is not expandable when no receipt is linked", () => {
    const node = parse(taskResultRow({ task_run_id: "tr-3", task_id: "t", passed: true, receipt_id: null }));
    expect(node.querySelector(".task-result.is-expandable")).toBeNull();
    expect(node.querySelector('[data-action="toggle-task-expand"]')).toBeNull();
  });

  it("renders the model output panel when expanded and the receipt is cached", () => {
    state.expandedTaskRuns.add("tr-1");
    state.receiptCache["oxloop:r1"] = { final_response: "READY", model: "qwen2.5-coder", prompt_tokens: 38, completion_tokens: 2, total_tokens: 40 };
    const node = parse(taskResultRow(TASK_WITH_DATA));
    const panel = node.querySelector(".task-output");
    expect(panel).not.toBeNull();
    expect(panel.textContent).toContain("READY");
    expect(node.querySelector(".task-result.is-expanded")).not.toBeNull();
  });

  it("renders fenced code blocks as markdown, not literal fences", () => {
    // Model output with a fenced code block must not flatten to a text blob
    // (esc() of ``` fences); the swarm-child receipt already renders markdown.
    state.expandedTaskRuns.add("tr-1");
    state.receiptCache["oxloop:r1"] = { final_response: "Fix:\n```js\nconst x = 1;\n```" };
    const node = parse(taskResultRow(TASK_WITH_DATA));
    const body = node.querySelector(".task-output .task-output-body");
    expect(body).not.toBeNull();
    // The body renders as markdown — no escaped/literal fence backticks.
    expect(body.textContent).not.toContain("```");
    expect(body.querySelector("code")).not.toBeNull();
  });

  it("renders the receipt's thinking trace as one collapsed reasoning row", () => {
    state.expandedTaskRuns.add("tr-1");
    state.receiptCache["oxloop:r1"] = {
      final_response: "READY",
      final_reasoning: "Let me check the failing test first.",
    };
    const node = parse(taskResultRow(TASK_WITH_DATA));
    const trace = node.querySelector(".task-output details.reasoning-trace");
    expect(trace).not.toBeNull();
    // Same contract as the chat transcript's trace: one collapsed row, never
    // auto-expanded; the body mounts the markdown content for when it opens.
    expect(trace.hasAttribute("open")).toBe(false);
    expect(trace.querySelector(".rt-label").textContent).toBe("Thinking trace");
    expect(trace.querySelector(".reasoning-body").textContent).toContain(
      "failing test"
    );
  });

  it("the trace row's summary carries a tail-shaped preview, like chat's think rows", () => {
    state.expandedTaskRuns.add("tr-1");
    state.receiptCache["oxloop:r1"] = {
      final_response: "READY",
      final_reasoning: "First I plan the approach, then the final line is what showed last.",
    };
    const node = parse(taskResultRow(TASK_WITH_DATA));
    const preview = node.querySelector(".task-output details.reasoning-trace .reasoning-preview");
    expect(preview).not.toBeNull();
    // A short trace fits whole: no cut, no ellipsis.
    expect(preview.textContent.startsWith("…")).toBe(false);
    expect(preview.textContent.endsWith("what showed last.")).toBe(true);
  });

  it("a long trace previews only the capped tail", () => {
    state.expandedTaskRuns.add("tr-1");
    const long = `${"x".repeat(200)} tail words`;
    state.receiptCache["oxloop:r1"] = { final_response: "READY", final_reasoning: long };
    const node = parse(taskResultRow(TASK_WITH_DATA));
    const preview = node.querySelector(".task-output details.reasoning-trace .reasoning-preview");
    expect(preview.textContent.endsWith("tail words")).toBe(true);
    expect(preview.textContent.length).toBeLessThanOrEqual(141); // 140 + the leading ellipsis
  });

  it("omits the thinking trace when the receipt records no reasoning", () => {
    state.expandedTaskRuns.add("tr-1");
    state.receiptCache["oxloop:r1"] = { final_response: "READY" };
    const node = parse(taskResultRow(TASK_WITH_DATA));
    expect(node.querySelector(".task-output details.reasoning-trace")).toBeNull();
  });

  it("shows a loading state in the panel while the receipt is being fetched", () => {
    state.expandedTaskRuns.add("tr-1");
    state.loadingReceipts.add("oxloop:r1");
    const node = parse(taskResultRow(TASK_WITH_DATA));
    expect(node.querySelector(".task-output").textContent).toContain("Loading");
  });

  it("shows an inline error with Retry when the receipt fetch failed", () => {
    // Regression: on fetch failure the row must stay expanded and the
    // panel must render the error + a Retry button (data-action="retry-receipt")
    // in place — not a collapsed row and a global-banner error.
    state.expandedTaskRuns.add("tr-1");
    state.receiptErrors["oxloop:r1"] = "gateway unreachable";
    const node = parse(taskResultRow(TASK_WITH_DATA));
    const errorBlock = node.querySelector(".task-output-error");
    expect(errorBlock).not.toBeNull();
    expect(errorBlock.textContent).toContain("gateway unreachable");
    const retry = errorBlock.querySelector('[data-action="retry-receipt"]');
    expect(retry).not.toBeNull();
    expect(retry.dataset.receipt).toBe("oxloop:r1");
    expect(retry.dataset.task).toBe("tr-1");
  });

  it("makes a receiptless failed task expandable when its definition is loaded", () => {
    // Previously a failed task with no linked receipt was a dead row — no
    // expand, no caret, no way to see why it failed. With the definition
    // available it expands to show the prompt + scoring it was graded against.
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", tasks: [{ task_id: "summarize", prompt: "Summarize in three bullets.", scoring_rules: { scoring_rule: "expected_contains", expected_text: "•" } }] }],
    };
    const failed = { task_run_id: "tr-x", task_id: "summarize", passed: false, receipt_id: null, failure_reason: "did not contain bullets" };
    const node = parse(taskResultRow(failed, "oxmark-14"));
    expect(node.querySelector(".task-result.is-expandable")).not.toBeNull();
    const trigger = node.querySelector('[data-action="toggle-task-expand"][data-task="tr-x"][data-benchmark="oxmark-14"]');
    expect(trigger).not.toBeNull();
  });

  it("shows the task definition (prompt + scoring) inline when a failed task expands", () => {
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", tasks: [{ task_id: "summarize", prompt: "Summarize in three bullets.", allowed_tools: ["read"], scoring_rules: { scoring_rule: "expected_contains", expected_text: "•" }, timeout_seconds: 90 }] }],
    };
    const failed = { task_run_id: "tr-x", task_id: "summarize", passed: false, receipt_id: null };
    state.expandedTaskRuns.add("tr-x");
    const node = parse(taskResultRow(failed, "oxmark-14"));
    const panel = node.querySelector(".task-output");
    expect(panel).not.toBeNull();
    // The definition block renders above the (absent) model output.
    expect(panel.textContent).toContain("Task definition");
    expect(panel.textContent).toContain("Summarize in three bullets.");
    expect(panel.textContent).toContain("Expected:");
    expect(panel.textContent).toContain("90s timeout");
  });

  it("a run describes itself: the task definition renders from the run's snapshot after the definition is deleted", () => {
    // The definition is immutable once runs exist, so the run's own
    // metadata.definition_snapshot is the truth about what a cell was graded
    // against — and the only source left after the definition is deleted.
    state.benchmarkResults = { benchmarks: [] };
    state.expandedTaskRuns.add("tr-snap");
    const failed = { task_run_id: "tr-snap", task_id: "summarize", passed: false, receipt_id: null, run_id: "r-snap" };
    const run = {
      run_id: "r-snap",
      benchmark_id: "oxmark-14",
      metadata: {
        definition_snapshot: {
          benchmark_id: "oxmark-14",
          name: "Deleted Suite",
          tasks: [{ task_id: "summarize", prompt: "Summarize in three bullets.", allowed_tools: ["read"], scoring_rules: { scoring_rule: "expected_contains", expected_text: "•" }, timeout_seconds: 90 }],
        },
      },
    };
    const node = parse(taskResultRow(failed, "oxmark-14", run));
    const panel = node.querySelector(".task-output");
    expect(panel).not.toBeNull();
    expect(panel.textContent).toContain("Task definition");
    expect(panel.textContent).toContain("Summarize in three bullets.");
  });

  it("states nothing on a row that passed", () => {
    // The verdict badge IS the statement for a passing cell. The old filler
    // sentence ("Completed without a recorded failure.") put a log line on
    // every passing row — noise the operator reads past.
    const node = parse(taskResultRow({ ...TASK_WITH_DATA, passed: true }));
    expect(node.querySelector(".task-why")).toBeNull();
    expect(node.textContent).not.toContain("Completed without a recorded failure");
  });

  it("states the expectation in prose when a cell failed, and keeps the raw reason in the tooltip", () => {
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", tasks: [{ task_id: "summarize", prompt: "p", scoring_rules: { expected_contains: "•" } }] }],
    };
    const failed = {
      task_run_id: "tr-y",
      task_id: "summarize",
      passed: false,
      failure_reason: "response missing '•'",
      failure_category: "mismatch",
    };
    const node = parse(taskResultRow(failed, "oxmark-14"));
    const why = node.querySelector(".task-why");
    expect(why).not.toBeNull();
    expect(why.textContent).toBe("the answer didn't include “•”");
    // The backend's log line stays reachable — nothing is lost.
    expect(why.getAttribute("title")).toBe("response missing '•'");
  });

  it("falls back to the raw reason when no rule explains the failure", () => {
    const failed = { task_run_id: "tr-z", task_id: "mystery", passed: false, failure_reason: "tool 'swarm_spawn' was never called" };
    const node = parse(taskResultRow(failed, "oxmark-14"));
    const why = node.querySelector(".task-why");
    expect(why.textContent).toBe("tool 'swarm_spawn' was never called");
  });

  it("keeps the raw reason in the expanded panel, where the command's own stderr lives", () => {
    // The row's prose says what was EXPECTED; the expanded panel says what
    // the harness SAW. For an execution-graded task that is the stderr, which
    // no prose built from the scoring rules can carry.
    state.expandedTaskRuns.add("tr-w");
    state.receiptCache = {};
    const failed = {
      task_run_id: "tr-w",
      task_id: "coding",
      passed: false,
      receipt_id: null,
      failure_reason: "output missing 'TESTS_PASSED': python3.14: can't open file 'solution.py'",
      failure_category: "mismatch",
    };
    const node = parse(taskResultRow(failed, "oxmark-14"));
    const detail = node.querySelector(".task-failure-detail");
    expect(detail).not.toBeNull();
    expect(detail.textContent).toContain("python3.14: can't open file 'solution.py'");
  });
});

describe("scorecard — the run's story, in the hero's own line", () => {
  beforeEach(() => {
    state.centerTab = "benchmarks";
    state.viewMode = "benchmark-detail";
    state.selectedBenchmarkRunId = "run-story";
    state.error = null;
    state.benchmarkResults = {
      benchmarks: [{
        benchmark_id: "oxmark-14",
        tasks: [
          { task_id: "t-contains", prompt: "p", scoring_rules: { expected_contains: "VERDICT: A" } },
          { task_id: "t-timeout", prompt: "p", scoring_rules: { expected_contains: "VERDICT: B" } },
        ],
      }],
      runs: [{
        run_id: "run-story",
        benchmark_id: "oxmark-14",
        status: "complete",
        score: 0.5,
        passed: 1,
        failed: 2,
        target_agents: ["local"],
        updated_at: "2026-10-19T01:00:00Z",
        task_runs: [
          { task_run_id: "tr-a", task_id: "t-contains", passed: true, model: "local-test" },
          { task_run_id: "tr-b", task_id: "t-contains", passed: false, failure_category: "mismatch", failure_reason: "response missing 'VERDICT: A'", model: "local-test" },
          { task_run_id: "tr-c", task_id: "t-timeout", passed: false, failure_category: "timeout", failure_reason: "timed out", model: "local-test" },
        ],
      }],
    };
  });

  it("states what failed and why without opening a row", () => {
    renderChat();
    const hero = document.querySelector(".run-detail-hero");
    // The story answers "what went wrong" in the hero's own line — the
    // operator never has to open a row to learn it.
    expect(hero.textContent).toContain("2 of 3 failed");
    expect(hero.textContent).toContain("1 answer missing the expected text");
    expect(hero.textContent).toContain("1 timeout");
    // The filler line the story replaced is gone.
    expect(hero.textContent).not.toContain("Review task results and the audit trail below");
  });

  it("keeps the run-level failure ahead of the story", () => {
    state.benchmarkResults.runs[0].metadata = { recovery_error: "the harness never started" };
    renderChat();
    const hero = document.querySelector(".run-detail-hero");
    expect(hero.textContent).toContain("the harness never started");
    expect(hero.textContent).not.toContain("2 of 3 failed");
  });

  it("never claims a scored run did not produce a valid score", () => {
    // The hero's run-level fault is `recovery_error`. A CELL's failure reason
    // is not one — reading it here made every partially-failing run claim it
    // never scored.
    renderChat();
    const hero = document.querySelector(".run-detail-hero");
    expect(hero.textContent).not.toContain("did not produce a valid score");
    expect(hero.textContent).toContain("1 of 3 scored tasks passed");
  });

  it("makes the story's buckets the task list's filter", () => {
    // The summary IS the navigation: a bucket says how many tasks it opens,
    // and clicking it narrows the list to exactly those.
    renderChat();
    const buckets = [...document.querySelectorAll(".story-bucket")];
    expect(buckets.length).toBe(2);
    expect(buckets.map((b) => b.dataset.kind)).toEqual(["expected_text", "timeout"]);
    expect(buckets[0].getAttribute("aria-pressed")).toBe("false");
    expect(buckets[0].textContent).toContain("1 answer missing the expected text");
  });

  it("narrows the task list to the bucket the operator picked", () => {
    state.benchmarkFailureFilter = "timeout";
    renderChat();
    const rows = [...document.querySelectorAll(".task-result")];
    expect(rows.length).toBe(1);
    expect(rows[0].textContent).toContain("t-timeout");
    // The note says what is shown and offers the way back — a filtered list
    // is never a trap.
    const note = document.querySelector(".task-filter-note");
    expect(note.textContent).toContain("Showing 1 of 3");
    expect(note.querySelector('[data-action="filter-benchmark-failures"]')).not.toBeNull();
    // The bucket that is active says so.
    const active = document.querySelector(".story-bucket.is-active");
    expect(active?.dataset.kind).toBe("timeout");
  });

  it("leaves the story out when nothing failed", () => {
    state.benchmarkResults.runs[0].task_runs = [
      { task_run_id: "tr-a", task_id: "t-contains", passed: true, model: "local-test" },
    ];
    state.benchmarkResults.runs[0].passed = 1;
    state.benchmarkResults.runs[0].failed = 0;
    renderChat();
    const hero = document.querySelector(".run-detail-hero");
    expect(hero.textContent).not.toContain("failed");
    expect(hero.textContent).toContain("Review task results and the audit trail below");
  });
});

describe("scorecard — temperature display", () => {
  beforeEach(() => {
    state.centerTab = "benchmarks";
    state.viewMode = "benchmark-detail";
    state.selectedBenchmarkRunId = "run-temp";
    state.error = null;
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{ run_id: "run-temp", benchmark_id: "oxmark-14", status: "complete", score: 0.71, passed: 10, failed: 4, target_agents: ["gpt-4o"], updated_at: "2026-06-20T01:00:00Z" }],
    };
  });

  it("shows the run's temperature from metadata", () => {
    state.benchmarkResults.runs[0].metadata = { temperature: 0.2 };
    renderChat();
    const metrics = [...document.querySelectorAll(".run-detail-metrics .metric span, .run-detail-metrics .metric")];
    const tempMetric = metrics.some((el) => el.textContent.includes("Temperature") && el.textContent.includes("0.2"));
    expect(tempMetric).toBe(true);
  });

  it("shows '—' when no temperature was set (older runs)", () => {
    state.benchmarkResults.runs[0].metadata = {};
    renderChat();
    const metrics = [...document.querySelectorAll(".run-detail-metrics .metric")];
    const tempMetric = metrics.find((el) => el.textContent.includes("Temperature"));
    expect(tempMetric).toBeDefined();
    expect(tempMetric.textContent).toContain("—");
  });

  it("shows a Max turns metric when the run overrode the default", () => {
    state.benchmarkResults.runs[0].metadata = { max_turns: 8 };
    renderChat();
    const metrics = [...document.querySelectorAll(".run-detail-metrics .metric")];
    const maxTurnsMetric = metrics.find((el) => el.textContent.includes("Max turns"));
    expect(maxTurnsMetric).toBeDefined();
    expect(maxTurnsMetric.textContent).toContain("8");
  });

  it("omits the Max turns metric when no override was set", () => {
    state.benchmarkResults.runs[0].metadata = {};
    renderChat();
    const metrics = [...document.querySelectorAll(".run-detail-metrics .metric")];
    const maxTurnsMetric = metrics.find((el) => el.textContent.includes("Max turns"));
    expect(maxTurnsMetric).toBeUndefined();
  });

  it("shows the n=1 'no CI' caveat instead of a CI for single-execution runs", () => {
    // The honesty contract: a default run carries score_ci (the bootstrap over
    // cells) but must not present it as measurement — the caveat replaces it.
    state.benchmarkResults.runs[0].metadata = {
      samples: 1,
      score_ci: { low: 0.2, high: 0.8, samples: 14 },
    };
    renderChat();
    const metrics = [...document.querySelectorAll(".run-detail-metrics .metric")];
    const samplesMetric = metrics.find((el) => el.textContent.includes("Samples"));
    expect(samplesMetric).toBeDefined();
    expect(samplesMetric.textContent).toContain("1 · no CI");
    // The metric *labeled* CI (the "1 · no CI" marker is the Samples metric).
    const ciMetric = metrics.find((el) => el.querySelector("span")?.textContent === "CI");
    expect(ciMetric).toBeUndefined();
  });

  it("shows the CI and sample count when the run was measured with repetition", () => {
    state.benchmarkResults.runs[0].metadata = {
      samples: 3,
      score_ci: { low: 0.214, high: 0.714, samples: 14 },
    };
    renderChat();
    const metrics = [...document.querySelectorAll(".run-detail-metrics .metric")];
    const samplesMetric = metrics.find((el) => el.textContent.includes("Samples"));
    expect(samplesMetric.textContent).toContain("3");
    expect(samplesMetric.textContent).not.toContain("no CI");
    const ciMetric = metrics.find((el) => el.textContent.includes("CI"));
    expect(ciMetric).toBeDefined();
    expect(ciMetric.textContent).toContain("21%");
  });
});

describe("scorecard — pinned-run fallback for off-window targets", () => {
  // Regression: the All-runs explorer paginates past the ~20-run recent window,
  // and the scorecard cannot resolve the run from state.benchmarkResults.runs
  // alone — a run outside the fetched window would read as missing. It
  // is rendered from state.pinnedBenchmarkRun (set by fetchBenchmarkRun or the
  // explorer row).
  beforeEach(() => {
    state.centerTab = "benchmarks";
    state.viewMode = "benchmark-detail";
    state.selectedBenchmarkRunId = "run-pinned";
    state.error = null;
    state.benchmarkResults = { benchmarks: [], runs: [] }; // run NOT in window
    state.pinnedBenchmarkRun = {
      run_id: "run-pinned",
      benchmark_id: "oxmark-14",
      status: "complete",
      score: 0.66,
      passed: 8,
      failed: 4,
      target_agents: ["gpt-4o"],
      updated_at: "2026-07-01T00:00:00Z",
    };
  });

  it("renders the scorecard from the pinned run instead of 'no longer available'", () => {
    renderChat();
    const detail = document.querySelector(".run-detail-hero");
    // The pinned run is rendered, NOT the not-available notice.
    expect(detail).not.toBeNull();
    expect(document.body.textContent).not.toContain("no longer available");
    expect(document.body.textContent).toContain("run-pinned");
  });

  it("the hero orb carries the orb-family accessible name", () => {
    // #552 landed on the lab-panel orb; the scorecard hero orb is the same
    // family and must name its score + denominator the same way.
    renderChat();
    const orb = document.querySelector(".run-detail-hero .score-orb");
    expect(orb).not.toBeNull();
    expect(orb.getAttribute("role")).toBe("img");
    expect(orb.getAttribute("aria-label")).toMatch(/66% — \d+ scored tasks?/);
  });
});

describe("verifier evidence + scoring descriptions (scorecard story pass)", () => {
  beforeEach(() => {
    state.expandedTaskRuns = new Set();
  });

  it("labels every simple grading rule, the list forms included", () => {
    expect(scoringDescription({ expected_contains: "X" })).toBe('Expected: "X"');
    expect(scoringDescription({ expected_contains_all: ["A", "B"] })).toBe('Expected all of: "A", "B"');
    expect(scoringDescription({ expected_contains_any: ["yes", "no"] })).toBe('Expected any of: "yes", "no"');
    expect(scoringDescription({ expected_output: "HELLO" })).toBe('Output contains: "HELLO"');
  });

  it("renders per-command verifier results and the workflow trail in the expanded panel", () => {
    state.expandedTaskRuns.add("tr-v");
    const node = parse(taskResultRow({
      task_run_id: "tr-v",
      task_id: "fix_test",
      passed: false,
      scoring_details: {
        verification_commands: [
          { command: "uv run pytest -q", success: false, exit_code: 1 },
          { command: "cargo test", success: true, exit_code: 0 },
        ],
        workflow: { changed_paths: ["src/main.py"] },
        used_tools: ["process_exec"],
      },
    }));
    const rows = node.querySelectorAll(".verifier-command");
    expect(rows.length).toBe(2);
    expect(rows[0].className).toContain("bad");
    expect(rows[0].textContent).toContain("uv run pytest -q");
    expect(rows[0].textContent).toContain("exit 1");
    expect(rows[1].className).toContain("good");
    const text = node.textContent;
    expect(text).toContain("Verifier results");
    expect(text).toContain("src/main.py");
    expect(text).toContain("process_exec");
  });

  it("omits the verifier block when the task carries no evidence", () => {
    state.expandedTaskRuns.add("tr-q");
    const node = parse(taskResultRow({
      task_run_id: "tr-q",
      task_id: "t",
      passed: true,
      scoring_details: {},
    }));
    expect(node.querySelector(".verifier-commands")).toBeNull();
    expect(node.textContent).not.toContain("Verifier results");
  });
});

describe("renderBenchmarkDetail — a run that is still going", () => {
  beforeEach(() => {
    state.error = null;
    state.expandedTaskRuns = new Set();
    state.receiptCache = {};
    state.loadingReceipts = new Set();
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        {
          run_id: "run-live",
          benchmark_id: "visual-voxel",
          status: "running",
          started_at: new Date(Date.now() - 90_000).toISOString(),
          finished_at: null,
          score: 0,
          passed: 0,
          failed: 0,
          target_agents: ["deepseek_flash_big"],
          metadata: {
            task_count: 8,
            samples: 1,
            current_task_index: 3,
            current_task_name: "chinese_pagoda",
            current_target: "deepseek_flash_big",
            current_cells: [{ ordinal: 4, task_id: "lantern", task_name: "chinese_pagoda", target: "deepseek_flash_big" }],
          },
          task_runs: [
            { task_run_id: "c1", task_id: "pagoda", passed: true, duration_ms: 30_000, total_tokens: 200, review_state: "pass" },
            { task_run_id: "c2", task_id: "pagoda", passed: false, duration_ms: 30_000, total_tokens: 150, review_state: "pending" },
            { task_run_id: "c3", task_id: "pagoda", passed: false, duration_ms: 30_000, total_tokens: 120 },
          ],
        },
      ],
    };
    state.selectedBenchmarkRunId = "run-live";
    state.benchmarkDetailView = "visual-voxel";
    state.viewMode = "benchmark-detail";
    state.centerTab = "benchmarks";
  });

  it("shows progress, the cell in flight, an ETA and spend so far — not a 0% score", () => {
    renderBenchmarkDetail();
    const hero = chat.querySelector(".run-detail-hero.live-run");
    expect(hero).not.toBeNull();
    expect(hero.textContent).toContain("3 of 8 cells scored");
    // The cell in flight is drawn on the matrix (a running slice on the model's
    // lane), not described by a single "current task" cursor — a fan-out run has
    // several cells going at once and the cursor could only ever name one.
    expect(hero.textContent).toContain("1 cell in flight");
    expect(hero.querySelector(".bm-matrix")).not.toBeNull();
    expect(hero.querySelectorAll(".bm-slice.is-running")).toHaveLength(1);
    expect(hero.textContent).toContain("awaiting your review");
    const bar = hero.querySelector('[role="progressbar"]');
    expect(bar).not.toBeNull();
    expect(bar.getAttribute("aria-valuenow")).toBe("38");
    // The finalize-only facts must not be faked while the run is live.
    expect(chat.textContent).not.toContain("In progress");
    expect(chat.textContent).toContain("Tokens so far");
    expect(chat.textContent).toContain("ETA");
  });

  it("keeps the scored hero for a finished run, naming pending cells apart", () => {
    const finished = state.benchmarkResults.runs[0];
    finished.status = "complete";
    finished.finished_at = new Date().toISOString();
    finished.score = 0.5;
    finished.passed = 2;
    finished.failed = 2;
    renderBenchmarkDetail();
    expect(chat.querySelector(".run-detail-hero.live-run")).toBeNull();
    // The scored hero counts DECIDED cells — a pending human-review cell is
    // not a scored one (the backend already excludes it from the run's
    // denominator) — and the awaiting count is named beside the headline.
    expect(chat.textContent).toContain("2 of 2 scored tasks passed");
    expect(chat.textContent).toContain("1 awaiting review");
  });

  it("a finished run whose every cell awaits a verdict reads Ready for review — not 0%", () => {
    const run = state.benchmarkResults.runs[0];
    run.status = "complete";
    run.finished_at = new Date().toISOString();
    run.score = 0;
    run.passed = 0;
    run.failed = 0;
    run.task_runs = [
      { task_run_id: "c1", task_id: "pagoda", passed: false, review_state: "pending", receipt_id: "oxloop:r1", run_id: "run-live" },
      { task_run_id: "c2", task_id: "pagoda", passed: false, review_state: "pending", receipt_id: "oxloop:r2", run_id: "run-live" },
    ];
    renderBenchmarkDetail();
    const hero = chat.querySelector(".run-detail-hero.review");
    expect(hero).not.toBeNull();
    expect(hero.textContent).toContain("Ready for review");
    // No verdict exists — the orb must not claim a recorded 0%.
    expect(hero.querySelector(".score-orb").textContent).toContain("—");
    expect(hero.querySelector(".score-orb").getAttribute("aria-label")).toBe("Not rated — 2 awaiting your review");
    // The one-click path into the verdict flow expands the first awaiting
    // cell via the same action the row uses (receipt + artifacts load with it).
    const jump = hero.querySelector('[data-action="toggle-task-expand"]');
    expect(jump).not.toBeNull();
    expect(jump.dataset.task).toBe("c1");
    expect(jump.dataset.run).toBe("run-live");
    expect(jump.dataset.benchmark).toBe("visual-voxel");
    expect(jump.textContent).toContain("2 awaiting");
    expect(chat.textContent).toContain("Awaiting review");
    expect(chat.textContent).toContain("not rated");
  });
});

describe("the scorecard's header names the run it shows", () => {
  // The scorecard IS the run detail the operator opens for every run, and
  // its header named the suite alone: two runs of one suite wore the same
  // header, and the facts that tell them apart — the model they measured
  // and when they started — were nowhere in it.
  beforeEach(() => {
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        {
          run_id: "run-header",
          benchmark_id: "oxmark-14",
          status: "complete",
          score: 1,
          passed: 1,
          failed: 0,
          started_at: "2026-06-20T01:00:00Z",
          finished_at: "2026-06-20T01:05:00Z",
          task_runs: [{ task_run_id: "tr-1", task_id: "t-one", passed: true, model: "probe-model" }],
        },
      ],
    };
    state.selectedBenchmarkRunId = "run-header";
    state.benchmarkDetailView = "oxmark-14";
    state.viewMode = "benchmark-detail";
    state.centerTab = "benchmarks";
    chat.innerHTML = "";
  });

  it("names the model the run measured and when it started", () => {
    renderBenchmarkDetail();
    const meta = chat.querySelector(".chat-heading .meta");
    expect(meta).not.toBeNull();
    expect(meta.textContent).toContain("probe-model");
    expect(meta.textContent).toMatch(/started/i);
    // The run's own id and status stay on the line.
    expect(meta.textContent).toContain("run-header");
    expect(meta.textContent).toContain("complete");
  });
});

describe("a task's fixture is readable", () => {
  // The author picks the fixture (the editor's picker materializes what it
  // names) and the runner uses it — but the READ surfaces (the definition
  // drill-in's task rows, the scorecard's expanded task panel) listed the
  // prompt, the scoring, the tools, and the limits, and never WHERE the task
  // ran. Both surfaces render the SAME facts trail now, so they cannot drift.
  it("names the workspace a task ran in", () => {
    const trail = taskFactsTrail({
      fixture_kind: "workspace",
      fixture_ref: "fixtures/python-coding-project",
      scoring_rules: { expected_contains: "Hello" },
      allowed_tools: ["read"],
      max_iterations: 2,
      timeout_seconds: 60,
    });
    expect(trail).toContain("fixtures/python-coding-project");
    expect(trail).toContain("Expected:");
    expect(trail).toContain("read");
  });

  it("says so when a task has no workspace fixture", () => {
    expect(taskFactsTrail({ fixture_kind: "inline" })).toContain("inline (prompt only)");
  });
});

describe("the scorecard's prose stays collapsed and its side-by-side is one click away", () => {
  // Two complaints from the same read of a real scorecard: the expanded row
  // opened with the entire benchmark brief (hundreds of lines of markdown) and
  // the side-by-side lived only in a row's trail, so the page an operator lands
  // on never offered it. The prompt is reference material — it opens on request
  // — and the page names its compare target in the header.
  const runWith = (overrides = {}) => ({
    run_id: "run-card",
    benchmark_id: "visual-voxel",
    status: "complete",
    started_at: new Date(Date.now() - 60_000).toISOString(),
    finished_at: new Date().toISOString(),
    score: 0,
    passed: 0,
    failed: 1,
    metadata: {},
    task_runs: [
      { task_run_id: "c1", task_id: "visual-voxel:sunlit_voxel_garden", passed: false, review_state: "pending", receipt_id: null, run_id: "run-card" },
    ],
    ...overrides,
  });
  const definition = {
    benchmark_id: "visual-voxel",
    tasks: [{
      task_id: "visual-voxel:sunlit_voxel_garden",
      prompt: "## Build a garden\n\n- many trees\n- a pond",
      scoring_rules: {},
      allowed_tools: ["read"],
    }],
  };

  beforeEach(() => {
    state.error = null;
    state.expandedTaskRuns = new Set();
    state.receiptCache = {};
    state.loadingReceipts = new Set();
    state.viewMode = "benchmark-detail";
    state.centerTab = "benchmarks";
    state.benchmarkDetailView = "visual-voxel";
    state.selectedBenchmarkRunId = "run-card";
    // Another test in this file may have left a bucket filter armed; the row
    // this describe reads is not in every bucket.
    state.benchmarkFailureFilter = null;
  });

  it("holds the prompt behind a collapsed disclosure that names its size", () => {
    state.benchmarkResults = { benchmarks: [definition], runs: [runWith()] };
    state.expandedTaskRuns.add("c1");
    renderBenchmarkDetail();
    const disclosure = chat.querySelector(".task-output details.task-prompt");
    expect(disclosure).not.toBeNull();
    // Closed until asked for — the row's verdict and facts read first.
    expect(disclosure.hasAttribute("open")).toBe(false);
    const summary = disclosure.querySelector("summary");
    expect(summary.textContent).toContain("Task definition");
    expect(summary.textContent).toContain("many trees");
    // Markdown's hashes are structure, not words: the preview drops them.
    expect(summary.textContent).not.toContain("##");
    expect(summary.textContent).toContain("4 lines");
    // Nothing is lost: the whole brief is inside, RENDERED as markdown (the
    // bullet is a list item, not a literal "- " in a pre), for whoever opens it.
    const body = disclosure.querySelector(".task-prompt-body");
    expect(body).not.toBeNull();
    expect(body.textContent).toContain("a pond");
    expect(body.querySelector("li")).not.toBeNull();
  });

  it("names each tool once in the verifier trail instead of every call", () => {
    const calls = ["read", "read", "grep", "todo", "write", "glob", "edit", "bash", "process_exec", "view_image", "web_search", "agent"];
    state.expandedTaskRuns.add("tr-tools");
    const node = parse(taskResultRow({
      task_run_id: "tr-tools",
      task_id: "sunlit_voxel_garden",
      passed: false,
      receipt_id: null,
      scoring_details: { workflow: {}, used_tools: calls },
    }));
    const chip = node.querySelector('.task-output .task-trail span[title]');
    expect(chip).not.toBeNull();
    expect(chip.textContent.match(/read/g)).toHaveLength(1);
    // Eleven distinct tools: eight named, the rest counted.
    expect(chip.textContent).toContain("+3 more");
    // The full call log survives on the tooltip.
    expect(chip.getAttribute("title")).toContain("grep, todo");
  });

  it("names a page that never painted, from the render check's own words", () => {
    // The live failure this evidence exists for: a local model's page threw on
    // its first voxel build, so nothing ever painted. From outside it looks
    // exactly like a finished page with an empty scene — only the check says so.
    state.expandedTaskRuns.add("tr-render");
    const node = parse(taskResultRow({
      task_run_id: "tr-render",
      task_id: "sunlit_voxel_garden",
      passed: false,
      receipt_id: null,
      scoring_details: {
        render_check: {
          final_rendered: false,
          rounds: [{
            round: 1,
            nudged: true,
            outcomes: [{
              file: "pagoda.html",
              rendered: false,
              blank: true,
              browser_available: true,
              console_errors: ["Uncaught TypeError: Cannot read properties of undefined (reading 'uuid')"],
            }],
          }],
        },
      },
    }));
    const card = node.querySelector(".task-render-check");
    expect(card).not.toBeNull();
    expect(card.className).toContain("bad");
    expect(card.textContent).toContain("does NOT render (blank page)");
    expect(card.textContent).toContain("reading 'uuid'");
    expect(card.textContent).toContain("1 fix-it nudge");
  });

  it("says a render check passed, and skips one that never ran", () => {
    state.expandedTaskRuns.add("tr-render-ok");
    const ok = parse(taskResultRow({
      task_run_id: "tr-render-ok",
      task_id: "sunlit_voxel_garden",
      passed: false,
      receipt_id: null,
      scoring_details: {
        render_check: { rounds: [{ round: 0, nudged: false, outcomes: [{ file: "pagoda.html", rendered: true, browser_available: true }] }] },
      },
    })).querySelector(".task-render-check");
    expect(ok.className).toContain("good");
    expect(ok.textContent).toContain("pagoda.html: renders");

    // A machine without the browser is a skip, not a verdict — and a skip must
    // not paint a failure badge over the operator's own judgement.
    state.expandedTaskRuns.add("tr-render-skip");
    const skipped = parse(taskResultRow({
      task_run_id: "tr-render-skip",
      task_id: "sunlit_voxel_garden",
      passed: false,
      receipt_id: null,
      scoring_details: {
        render_check: { rounds: [{ round: 0, nudged: false, outcomes: [{ file: "pagoda.html", browser_available: false }] }] },
      },
    })).querySelector(".task-render-check");
    expect(skipped.textContent).toContain("not checked");
    expect(skipped.className).toContain("muted");
  });

  it("puts the side-by-side in the page header, scoped to this run", () => {
    // A run that measured the task on two models is exactly what the
    // side-by-side is for: the button opens THOSE lanes, not the suite's
    // accumulated history.
    const twoLaneRun = runWith({
      task_runs: [
        { task_run_id: "c1", task_id: "visual-voxel:sunlit_voxel_garden", passed: false, model: "model-a", receipt_id: null, run_id: "run-card" },
        { task_run_id: "c2", task_id: "visual-voxel:sunlit_voxel_garden", passed: true, model: "model-b", receipt_id: null, run_id: "run-card" },
      ],
    });
    state.benchmarkResults = {
      benchmarks: [definition],
      runs: [twoLaneRun, runWith({ run_id: "run-other", score: 1, passed: 1, failed: 0 })],
    };
    renderBenchmarkDetail();
    const compare = chat.querySelector('.chat-controls [data-action="compare-task-artifacts"]');
    expect(compare).not.toBeNull();
    expect(compare.dataset).toMatchObject({
      benchmark: "visual-voxel",
      taskId: "visual-voxel:sunlit_voxel_garden",
      run: "run-card",
      scope: "run",
    });
    expect(compare.textContent).toContain("Compare this run");
    // The title says what the button will show, so it is never a surprise.
    expect(compare.getAttribute("title")).toContain("sunlit_voxel_garden");
    expect(compare.getAttribute("title")).toContain("2 models in this run");
  });

  it("falls back to the across-runs scope when this run has one lane", () => {
    // Nothing to compare inside a single-model run, so the header says so and
    // asks for the explicit history view instead of a one-column grid.
    state.benchmarkResults = {
      benchmarks: [definition],
      runs: [runWith(), runWith({ run_id: "run-other", score: 1, passed: 1, failed: 0 })],
    };
    renderBenchmarkDetail();
    const compare = chat.querySelector('.chat-controls [data-action="compare-task-artifacts"]');
    expect(compare.dataset.scope).toBe("all");
    expect(compare.textContent).toContain("Compare across runs");
    expect(compare.getAttribute("title")).toContain("2 runs");
  });

  it("keeps the header side-by-side off when no task ran twice", () => {
    state.benchmarkResults = { benchmarks: [definition], runs: [runWith()] };
    renderBenchmarkDetail();
    expect(chat.querySelector('.chat-controls [data-action="compare-task-artifacts"]')).toBeNull();
  });
});

// A cell that died of an infrastructure fault (its provider was not up, the
// gateway went away mid-cell) is not a measurement of the model — it is the one
// thing worth re-running, and it re-runs INSIDE its run, which is what keeps a
// multi-model comparison whole. The row offers that retry only where the gateway
// accepts it: a failed or cancelled cell of a FINISHED run.
describe("taskResultRow — retry one failed cell", () => {
  const definition = {
    benchmark_id: "jade-pagoda",
    version: 1,
    tasks: [{ task_id: "jade-pagoda:sunlit_voxel_garden", name: "sunlit_voxel_garden", prompt: "build it" }],
  };
  const failedCell = {
    task_run_id: "tr-qwen",
    run_id: "run-1",
    task_id: "jade-pagoda:sunlit_voxel_garden",
    target_agent: "qwen3_6_35b_a3b_ud_q2_k_xl_big",
    model: "qwen3-6-35b",
    status: "failed",
    passed: false,
    failure_reason: "All configured providers failed; last failure from 'qwen3_6_35b'",
    failure_category: "error",
  };
  const runWith = (status, cells = [failedCell]) => ({
    run_id: "run-1",
    benchmark_id: "jade-pagoda",
    status,
    task_runs: cells,
  });

  beforeEach(() => {
    state.expandedTaskRuns = new Set();
    state.receiptCache = {};
    state.loadingReceipts = new Set();
    state.benchmarkResults = { benchmarks: [definition], runs: [runWith("partial")] };
  });

  it("offers Retry on a failed cell of a finished run, addressed to that run and cell", () => {
    const node = parse(taskResultRow(failedCell, "jade-pagoda", runWith("partial")));
    const retry = node.querySelector('[data-action="retry-benchmark-cell"]');
    expect(retry).not.toBeNull();
    expect(retry.dataset).toMatchObject({ run: "run-1", taskRun: "tr-qwen" });
    // The affordance says what it will do: one cell, inside its run.
    expect(retry.getAttribute("title")).toContain("inside this run");
  });

  it("offers Retry on a cancelled cell too", () => {
    const cancelled = { ...failedCell, task_run_id: "tr-cancel", status: "cancelled" };
    const node = parse(taskResultRow(cancelled, "jade-pagoda", runWith("cancelled", [cancelled])));
    expect(node.querySelector('[data-action="retry-benchmark-cell"]')).not.toBeNull();
  });

  it("keeps Retry off a passed cell and off a cell awaiting human review", () => {
    // A verdict is not a fault: `passed` scored, and `completed` ran to the end
    // and is waiting for a person's call.
    const passed = { ...failedCell, task_run_id: "tr-pass", status: "passed", passed: true, failure_reason: null };
    expect(
      parse(taskResultRow(passed, "jade-pagoda", runWith("complete", [passed])))
        .querySelector('[data-action="retry-benchmark-cell"]'),
    ).toBeNull();
    const review = { ...failedCell, task_run_id: "tr-review", status: "completed", review_state: "pending" };
    expect(
      parse(taskResultRow(review, "jade-pagoda", runWith("complete", [review])))
        .querySelector('[data-action="retry-benchmark-cell"]'),
    ).toBeNull();
  });

  it("keeps Retry off while the run is still live", () => {
    // A live run belongs to the benchmark worker; the retry would race its
    // claim, so the gateway refuses it and the row must not promise otherwise.
    const node = parse(taskResultRow(failedCell, "jade-pagoda", runWith("running")));
    expect(node.querySelector('[data-action="retry-benchmark-cell"]')).toBeNull();
  });
});

