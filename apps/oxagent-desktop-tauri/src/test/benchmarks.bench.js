// Reproducible micro-benchmarks for the benchmark selector hot path.
//
// Run with: `npm run bench` (or `npx vitest bench`). Not part of `npm test`
// (the default vitest `include` is `src/**/*.test.js`), so CI doesn't execute
// these — they're a developer-run measurement of the selector's cost.
//
// These measure `groupByBenchmarkModel`, which the Lab panel calls once per
// benchmark group on every 3s poll while a run is active. The memoization
// in `src/state/benchmarks.js` caches by input identity, so the "warm"
// case (same `runs` reference, the common case during a poll loop) should be
// ~free relative to the "cold" case (fresh array).

import { describe, bench } from "vitest";
import { groupByBenchmarkModel } from "../state/benchmarks.js";

// A 50-run fixture with 14 task_runs each — roughly the OxMark-14 suite at the
// default window size. Each run targets one of three models so the group-by
// produces realistic fan-out.
function makeRuns(n) {
  const models = ["qwen-3-coder", "llama-4-maverick", "gpt-5-mini"];
  const runs = [];
  for (let i = 0; i < n; i += 1) {
    const model = models[i % models.length];
    runs.push({
      run_id: `run-${i}`,
      benchmark_id: i % 2 === 0 ? "oxmark-14" : "extra-suite",
      task_runs: Array.from({ length: 14 }, (_, t) => ({
        task_id: `task-${t}`,
        model,
        passed: (t + i) % 3 !== 0,
      })),
    });
  }
  return runs;
}

describe("groupByBenchmarkModel", () => {
  const runs = makeRuns(50);

  // Cold path: a fresh array reference each iteration (no cache hit). This is
  // the cost the memoization avoids on repeat calls with the same reference.
  bench("cold (fresh array, 50 runs × 14 task_runs)", () => {
    const fresh = runs.slice();
    groupByBenchmarkModel(fresh);
  });

  // Warm path: the same array reference each iteration — the memoized fast
  // path that fires when the Lab panel re-renders during a 3s poll without the
  // underlying data changing.
  bench("warm (cached reference, 50 runs × 14 task_runs)", () => {
    groupByBenchmarkModel(runs);
  });
});
