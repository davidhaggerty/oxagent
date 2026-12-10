// The live run summary behind the detail view: while a run is going, the
// scorecard shell has no score, no CI and no token summary (all finalize-time
// facts), so the live block is built from the cells that have finished plus the
// progress cursor the runner stamps. These tests pin that arithmetic — and that
// "not measured yet" stays null instead of becoming a zero.

import { describe, it, expect } from "vitest";
import { state } from "./core.js";
import { benchmarkLiveSummary } from "./benchmarks.js";

const NOW = Date.parse("2026-10-18T00:10:00Z");

function cell(overrides = {}) {
  return {
    passed: false,
    prompt_tokens: 100,
    completion_tokens: 50,
    total_tokens: 150,
    duration_ms: 30_000,
    estimated_cost_usd: 0.01,
    cached_input_tokens: 30,
    cache_miss_tokens: 70,
    ...overrides,
  };
}

describe("benchmarkLiveSummary", () => {
  it("counts a running run's progress, verdicts, spend and cache", () => {
    const run = {
      status: "running",
      started_at: "2026-10-18T00:08:30Z",
      metadata: {
        task_count: 8,
        current_task_index: 3,
        current_task_name: "chinese_pagoda",
        current_target: "deepseek_flash_big",
      },
      task_runs: [
        cell({ passed: true }),
        cell({ review_state: "pending" }),
        cell({ duration_ms: 30_000 }),
      ],
    };
    const live = benchmarkLiveSummary(run, NOW);
    expect(live.isLive).toBe(true);
    expect(live.done).toBe(3);
    expect(live.total).toBe(8);
    expect(live.percent).toBe(38);
    expect(live.elapsedSeconds).toBe(90);
    expect(live.passed).toBe(1);
    expect(live.awaitingReview).toBe(1);
    expect(live.failed).toBe(1, "a pending cell is not a failure");
    expect(live.meanCellMs).toBe(30_000);
    expect(live.eta).toContain("left");
    expect(live.tokens).toEqual({ prompt: 300, completion: 150, total: 450 });
    expect(live.cacheHitRate).toBeCloseTo(0.3, 6);
    // The cells still carry `estimated_cost_usd`; the summary mints no money.
    expect(live).not.toHaveProperty("costUsd");
  });

  it("summarizes the cells × models matrix the surfaces draw", () => {
    const cellOf = (taskId, target, overrides = {}) =>
      cell({ task_id: taskId, target_agent: target, model: `${target}-model`, ...overrides });
    const run = {
      status: "running",
      started_at: "2026-10-18T00:08:30Z",
      target_agents: ["target_a", "target_b"],
      metadata: {
        task_count: 4,
        // One cell in flight, named the way the runner stamps it.
        current_cells: [{ ordinal: 3, task_id: "task_2", task_name: "Pagoda scene", target: "target_b" }],
      },
      task_runs: [
        cellOf("task_1", "target_a", { passed: true }),
        cellOf("task_1", "target_b", { passed: false }),
        cellOf("task_2", "target_a", { passed: true }),
      ],
    };
    const matrix = benchmarkLiveSummary(run, NOW).matrix;
    expect(matrix.shape).toBe("2 tasks × 2 models");
    expect(matrix.done).toBe(3);
    expect(matrix.inFlight).toBe(1);
    expect(matrix.models.map((lane) => lane.label)).toEqual(["target_a-model", "target_b-model"]);
    const [first, second] = matrix.models;
    expect([first.passed, first.failed, first.done]).toEqual([2, 0, 2]);
    expect([second.passed, second.failed, second.done]).toEqual([0, 1, 1]);
    // The in-flight cell is a slice state, not a verdict: task_2 under target_b
    // is executing right now, so its slice reads `running` — never `passed`,
    // and never counted as a failure.
    expect(second.slots[1].state).toBe("running");
    expect(first.slots[1].state).toBe("passed");
    expect(second.failed).toBe(1);
    expect(matrix.tasks[1].name).toBe("Pagoda scene");
  });

  it("keeps an unknown total unknown instead of claiming 0%", () => {
    const run = { status: "running", started_at: "2026-10-18T00:09:00Z", metadata: {}, task_runs: [] };
    const live = benchmarkLiveSummary(run, NOW);
    expect(live.total).toBe(0);
    expect(live.percent).toBeNull();
    expect(live.tokens).toBeNull();
    expect(live.cacheHitRate).toBeNull();
  });

  it("reports a queued run as live but with nothing measured", () => {
    const run = { status: "queued", created_at: "2026-10-18T00:09:55Z", metadata: { task_count: 2 } };
    const live = benchmarkLiveSummary(run, NOW);
    expect(live.isLive).toBe(true);
    expect(live.done).toBe(0);
    expect(live.elapsedSeconds).toBeNull();
  });

  it("prefers the gateway's live stamp over finished cells", () => {
    // A running cell has no task_runs row yet; its spend is stamped from the
    // per-iteration steps, so an unfinished run still shows real tokens.
    const run = {
      status: "running",
      started_at: "2026-10-18T00:08:30Z",
      metadata: {
        task_count: 8,
        live_tokens: { prompt_tokens: 900, completion_tokens: 100, total_tokens: 1000 },
      },
      task_runs: [],
    };
    const live = benchmarkLiveSummary(run, NOW);
    expect(live.done).toBe(0);
    expect(live.tokens).toEqual({ prompt: 900, completion: 100, total: 1000, live: true });
  });

  it("is not live once the run is terminal, and measures the closed window", () => {
    const run = {
      status: "complete",
      started_at: "2026-10-18T00:00:00Z",
      finished_at: "2026-10-18T00:05:00Z",
      metadata: { task_count: 1 },
      task_runs: [cell({ passed: true })],
    };
    const live = benchmarkLiveSummary(run, NOW);
    expect(live.isLive).toBe(false);
    expect(live.elapsedSeconds).toBe(300);
    expect(live.percent).toBe(100);
  });
});
