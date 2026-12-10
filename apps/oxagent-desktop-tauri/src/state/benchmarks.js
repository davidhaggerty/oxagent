// Benchmark-derived selectors: failure classification, run visibility/hidden
// persistence, and the progress/ETA/now-running descriptors the live queue and
// scorecard render from. Each reads the benchmark slices of `state`.

import { state } from "./core.js";
import { humanDuration, dateTimeText } from "./format.js";

/* ─── Failure classification ─── */

// A human-review cell whose verdict is still owed: it executed fine, but the
// scoring engine assigned no machine verdict — neither pass nor fail until a
// person rates it (crates/benchmarks/src/scoring.rs keeps it out of the
// run's denominator for exactly this reason).
export function isPendingReview(task) {
  return String(task?.review_state || "") === "pending";
}

// How many of a run's cells are awaiting an operator verdict.
export function pendingReviewCount(run) {
  return (run?.task_runs || []).filter((task) => isPendingReview(task)).length;
}

// Timeouts get warn/amber (model was too slow); a pending review gets the
// neutral review band (no verdict exists to color); other failures stay bad/red.
export function failureClass(task) {
  if (!task || task.passed) return "";
  if (isPendingReview(task)) return "review";
  return String(task.failure_category || "").toLowerCase() === "timeout" ? "warn" : "bad";
}

// PASS / REVIEW / TIMEOUT / ERROR / FAIL.
export function failureLabel(task) {
  if (!task) return "FAIL";
  if (task.passed) return "PASS";
  if (isPendingReview(task)) return "REVIEW";
  switch (String(task.failure_category || "").toLowerCase()) {
    case "timeout":
      return "TIMEOUT";
    case "error":
      return "ERROR";
    default:
      return "FAIL";
  }
}

/* ─── Hidden-run visibility (frontend-only, persisted to localStorage) ─── */

export function persistHiddenRuns() {
  localStorage.setItem("oxagent.hiddenRuns", JSON.stringify([...state.hiddenBenchmarkRunIds]));
}

// Collapsed provider groups in the thread sidebar (frontend-only, persisted).
// The swarm-children badge toggles a `swarm:<parentId>` key through the same
// set; those are session-ephemeral disclosure state and would linger as stale
// keys after the parent thread is deleted, so they're filtered OUT of the
// persisted projection (they still ride in-memory for the current session).
export function persistCollapsedGroups() {
  const persisted = [...state.collapsedProviderGroups].filter((key) => !key.startsWith("swarm:"));
  localStorage.setItem("oxagent.collapsedGroups", JSON.stringify(persisted));
}

// Pinned projects in the thread sidebar (frontend-only, persisted). Pinned
// groups sort above unpinned ones regardless of recency.
export function persistPinnedProjects() {
  localStorage.setItem("oxagent.pinnedProjects", JSON.stringify([...state.pinnedProjects]));
}

export function isBenchmarkRunHidden(runId) {
  return state.hiddenBenchmarkRunIds.has(runId);
}

export function visibleBenchmarkRuns() {
  const runs = state.benchmarkResults?.runs || [];
  if (state.showHiddenBenchmarkRuns) return runs;
  return runs.filter((r) => !state.hiddenBenchmarkRunIds.has(r.run_id));
}

/* ─── Definition / comparison lookups ─── */

export function selectedBenchmarkDefinition(benchmarkId) {
  // The guard its siblings use: the results may not be loaded (the tab is
  // lazy, a refresh can fail), and a post-mutation lookup must not throw on
  // the way to a null answer.
  return (state.benchmarkResults?.benchmarks || []).find((b) => b.benchmark_id === benchmarkId) || null;
}

// The model(s) a run measured, aggregated from its task cells' `model`
// facts — a run carries no top-level model. Falls back to the target agent
// ids (or "Auto") when no cell has reported a model yet. The run card and
// the comparison's columns read the SAME fact, so a run can never be named
// one way on the card and another way in the side-by-side.
export function runModel(run) {
  const labels = new Set();
  for (const task of run?.task_runs || []) {
    const model = (task.model || "").trim();
    if (model) labels.add(model);
  }
  if (!labels.size) {
    // No task-level model yet: fall back to the target agents, or "Auto".
    const targets = run?.target_agents?.filter(Boolean);
    return targets?.length ? targets.join(", ") : "Auto";
  }
  return [...labels].join(", ");
}

// A run's identity, in the words EVERY surface that shows a run uses: the
// operator's own label, else the model the run measured, else the suite it
// belongs to. The comparison's columns and the scorecard's header read THIS
// (and the run card reads the same model fact), so one run can never be
// named one way on a card and another way in the detail view — the drift
// that left two runs of one suite wearing the same header.
export function runIdentity(run) {
  const model = runModel(run);
  const modelName = model && model !== "Auto" ? model : "";
  const suite = run?.benchmark_id || "";
  return {
    // The operator's name for the run wins; then the model it measured; then
    // the suite; then the id (shortened — a full uuid names nothing).
    label: run?.label || modelName || suite || String(run?.run_id || "").slice(0, 8),
    model: modelName,
    suite,
    // The hover names the whole identity: the label, the model, and the suite.
    tooltip: [run?.label, modelName, suite].filter(Boolean).join(" · "),
    // When the run started, in the compact recency the surfaces use — the
    // second fact that tells two runs of one suite apart.
    started: run?.started_at || run?.created_at ? dateTimeText(run.started_at || run.created_at) : "",
  };
}

// The RUN a watched cell belongs to, in the pane's second line: the
// operator's own name for the run, else the suite it belongs to. The pane's
// title names the cell (the task and the model), so this line must ADD a
// fact — repeating the model there would say the model twice and the run
// never.
export function cellRunLabel(run, model) {
  const identity = runIdentity(run);
  if (identity.label && identity.label !== model) return identity.label;
  return identity.suite || identity.label;
}

// The definition task (prompt + scoring rules) behind one run cell, matched
// by benchmark_id + task_id (or name) against the loaded definitions. A run
// describes itself when the catalog cannot: metadata.definition_snapshot is
// the definition the run executed — definitions are immutable once runs
// exist, so the snapshot equals the definition at run time, and a suite
// without a definition row still has it. Null when neither source has the
// task — the callers then fall back to the cell's own facts.
//
// One lookup for every surface that reads a cell's expectation (the
// scorecard's story, the lab panel's run card): two copies of this matcher
// would be two chances to disagree about which rules belong to a cell.
export function definitionTaskFor(benchmarkId, taskId, run = null) {
  if (!benchmarkId || !taskId) return null;
  const definition = selectedBenchmarkDefinition(benchmarkId);
  const live = definition?.tasks?.find((t) => t.task_id === taskId || t.name === taskId);
  if (live) return live;
  const snapshotTask = run?.metadata?.definition_snapshot?.tasks?.find(
    (t) => t.task_id === taskId || t.name === taskId,
  );
  return snapshotTask || null;
}

// Whether a definition has any runs against it. The backend marks a definition
// immutable once it has been executed (upsert_benchmark rejects edits when runs
// exist), so this drives the UI: a locked definition can only be edited as a
// copy, not in place.
//
// Prefers the server-authoritative `has_runs` set the results bundle carries
// (it scans the whole benchmark_runs table, not just the loaded window), so a
// definition whose only run fell outside the window is still correctly locked.
// Falls back to scanning the loaded runs window when the server set isn't
// present (older gateway / partial load) so the lock never silently disappears.
export function definitionHasRuns(benchmarkId) {
  if (!benchmarkId) return false;
  const serverSet = state.benchmarkResults?.has_runs;
  if (serverSet) return serverSet.has(benchmarkId);
  return (state.benchmarkResults?.runs || []).some((r) => r.benchmark_id === benchmarkId);
}

// The run whose scorecard is open: the loaded window first, then the pinned
// fallback the detail view keeps for a run that fell outside it. The scorecard
// row and the comparison opener both resolve the run through here, so the
// compare affordance can never promise a column the view will not show.
export function selectedBenchmarkRun() {
  const runId = state.selectedBenchmarkRunId;
  if (!runId) return null;
  const fromWindow = (state.benchmarkResults?.runs || []).find((r) => r.run_id === runId);
  if (fromWindow) return fromWindow;
  if (state.pinnedBenchmarkRun?.run_id === runId) return state.pinnedBenchmarkRun;
  return null;
}

// The runs that carry one task, newest first — the side-by-side's column set.
// The scorecard row (which decides whether the compare affordance is worth
// showing) and the comparison opener (which builds the columns) read this ONE
// list, so the button and the view can never disagree about what there is to
// compare. `currentRun` is the run in view when it is not in the loaded
// window: without it the comparison would silently omit the run the operator
// is looking at.
//
// `onlyRunId` narrows the list to ONE run — the run whose detail opened the
// comparison. A definition accumulates runs, so the unfiltered list answers
// "every model that ever attempted this task"; an operator who clicked Compare
// inside a 3-model run asked for those 3 cells, not for the suite's history.
export function benchmarkTaskComparisonRuns(benchmarkId, taskId, currentRun = null, onlyRunId = "") {
  if (!benchmarkId || !taskId) return [];
  const carries = (run) => (run?.task_runs || []).some((t) => t.task_id === taskId);
  const runs = (state.benchmarkResults?.runs || []).filter(
    (run) => run.benchmark_id === benchmarkId && carries(run),
  );
  if (
    currentRun &&
    currentRun.benchmark_id === benchmarkId &&
    !runs.some((r) => r.run_id === currentRun.run_id) &&
    carries(currentRun)
  ) {
    runs.unshift(currentRun);
  }
  if (onlyRunId) return runs.filter((run) => run.run_id === onlyRunId);
  return runs;
}

/* ─── Per-benchmark model comparison ─── */

// Group a run window by `(benchmark_id, model)` and reduce each group to a pass
// rate. This mirrors the Rust `benchmarks::model_comparisons` exactly so the
// desktop chart and the CLI scorecard show the same numbers — parity is
// asserted by `groupByBenchmarkModel` unit tests and the matching Rust tests in
// `crates/benchmarks/src/analytics.rs`.
//
// - Skips task cells with no non-empty `model` (a run that never reported which
//   model it used).
// - Benchmark order is first-seen across the runs slice (the server already
//   sorts runs newest-first, so the most recent suite leads).
// - Within a benchmark, models sort by descending pass rate, name tiebreak.
//
// Returns an array of `{ benchmarkId, model, passed, total, passRate }`. The
// caller slices by benchmarkId to render one chart per group.
//
// The Lab panel calls this once per benchmark group with the same `runs` array
// (re-rendered every 3s poll while a run is active), so the result is memoized
// by input identity: a repeated call with the same array reference + length
// returns the cached array without re-scanning all task_runs. The function is
// pure and deterministic, so identity-based caching is safe — if the caller
// mutates `runs` in place it must also change the reference (every call site
// replaces the array from a fresh JSON parse, never mutates in place).
let _groupByBenchmarkModelCache = null; // { runs, length, result }
export function groupByBenchmarkModel(runs) {
  const input = runs || [];
  // Identity + length check is enough: the result depends only on the contents
  // of `runs`, and every caller passes a freshly-parsed array that is replaced
  // (not mutated) whenever the underlying data changes.
  if (
    _groupByBenchmarkModelCache &&
    _groupByBenchmarkModelCache.runs === input &&
    _groupByBenchmarkModelCache.length === input.length
  ) {
    return _groupByBenchmarkModelCache.result;
  }
  const result = computeGroupByBenchmarkModel(input);
  _groupByBenchmarkModelCache = { runs: input, length: input.length, result };
  return result;
}

function computeGroupByBenchmarkModel(runs) {
  const byBenchModel = new Map(); // key "bench\x00model" -> [passed, total]
  const benchmarkOrder = [];
  for (const run of runs) {
    const bench = run.benchmark_id || "Unknown";
    if (!benchmarkOrder.includes(bench)) benchmarkOrder.push(bench);
    for (const task of run.task_runs || []) {
      const model = String(task.model || "").trim();
      if (!model) continue;
      const key = `${bench}\u0000${model}`;
      const acc = byBenchModel.get(key) || [0, 0];
      acc[0] += task.passed ? 1 : 0;
      acc[1] += 1;
      byBenchModel.set(key, acc);
    }
  }

  const out = [];
  for (const bench of benchmarkOrder) {
    const rows = [];
    for (const [key, [passed, total]] of byBenchModel) {
      const [b, model] = key.split("\u0000");
      if (b !== bench) continue;
      rows.push({
        benchmarkId: bench,
        model,
        passed,
        total,
        passRate: total > 0 ? passed / total : 0,
      });
    }
    rows.sort(
      (a, b) => b.passRate - a.passRate || a.model.localeCompare(b.model),
    );
    out.push(...rows);
  }
  return out;
}

/* ─── The cell matrix ───
   A run is a MATRIX, not a list: every (task × model) pair is one CELL with its
   own workspace, session, and flight receipt. `metadata.task_count` counts
   CELLS, not tasks — which is why a one-task suite run against two models
   reports "0/2" beside a definition card that says "1 task". Naming all three
   quantities (cells, tasks, models) is this selector's whole job: the live
   queue card, the run detail, and the Command Center read it instead of each
   re-deriving the arithmetic and disagreeing.

   Everything is derived from what the run actually carries: `target_agents`
   (the models launched), `task_runs` (finished cells), `metadata.current_cells`
   (cells in flight, each `{ordinal, task_id, task_name, target}`), and — when
   the definition is loaded — the suite's task ids, so a task not yet run still
   gets a slot instead of appearing only once it has a verdict. */
export function benchmarkMatrix(run) {
  if (!run) return null;
  const meta = run.metadata || {};
  const finished = run.task_runs || [];
  const inFlight = Array.isArray(meta.current_cells) ? meta.current_cells.filter(Boolean) : [];
  const targets = (run.target_agents || []).filter(Boolean);
  // A legacy row can carry cells but no targets; one anonymous lane keeps the
  // per-task slices readable instead of inventing a model name.
  const models = targets.length ? targets : [""];
  const taskIds = [];
  const remember = (id) => {
    if (id && !taskIds.includes(id)) taskIds.push(id);
  };
  // Definition order first — a lane then reads the same on every poll — with
  // anything the run reported that the definition does not list appended.
  const taskNames = new Map();
  const definition = selectedBenchmarkDefinition(run.benchmark_id);
  for (const task of definition?.tasks || []) {
    remember(task.task_id);
    taskNames.set(task.task_id, task.name || task.task_id);
  }
  for (const cell of finished) remember(cell.task_id);
  for (const cell of inFlight) {
    remember(cell.task_id);
    // A cell in flight names its task before that task has any verdict.
    if (cell.task_id && !taskNames.has(cell.task_id)) {
      taskNames.set(cell.task_id, cell.task_name || cell.task_id);
    }
  }
  const single = models.length === 1;
  const finishedAt = (model, taskId) =>
    finished.find((cell) => cell.task_id === taskId && (cell.target_agent || "") === model) ||
    (single ? finished.find((cell) => cell.task_id === taskId) : null);
  const liveAt = (model, taskId) =>
    inFlight.find((cell) => cell.task_id === taskId && (cell.target || "") === model) ||
    (single ? inFlight.find((cell) => cell.task_id === taskId) : null);
  const lanes = models.map((model, modelIndex) => {
    const slots = taskIds.map((taskId) => {
      const cell = finishedAt(model, taskId);
      const live = liveAt(model, taskId);
      return {
        taskId,
        state: cell ? cellState(cell) : live ? "running" : "pending",
        cell: cell || null,
        // The session this cell ran in, so a surface can open its transcript.
        // Only derivable when the run names its targets AND the definition
        // supplies the task's launch ordinal — the id embeds both ordinals, and
        // a guess would open some other cell's transcript.
        sessionId: run.run_id && targets.length
          ? live?.sample_session_id || benchmarkCellSession(run, targets[modelIndex], taskId)
          : null,
      };
    });
    const done = slots.filter((slot) => slot.cell);
    return {
      model,
      // The model name a cell actually reported: a target id is a profile id
      // (`deepseek_flash`), while the cell knows the model it ran.
      label: done.find((slot) => slot.cell.model)?.cell.model || model,
      slots,
      done: done.length,
      passed: done.filter((slot) => slot.cell.passed).length,
      failed: done.filter((slot) => !slot.cell.passed && !isPendingReview(slot.cell)).length,
      review: done.filter((slot) => isPendingReview(slot.cell)).length,
      running: slots.filter((slot) => slot.state === "running").length,
    };
  });
  return {
    models: lanes,
    modelCount: targets.length,
    taskCount: taskIds.length,
    // The runner's own slot count when it stamped one (it survives a resumed
    // run's partial cells); the matrix's arithmetic otherwise.
    slots: Number(meta.task_count ?? meta.total_task_slots) || models.length * taskIds.length,
    plannedSlots: models.length * taskIds.length,
    done: finished.length,
    inFlight: inFlight.length,
    shape: shapeText(targets.length, taskIds.length),
    // Task names ride along so a slice's tooltip can name the task a verdict
    // belongs to without every renderer re-reading the definition.
    tasks: taskIds.map((id) => ({ id, name: taskNames.get(id) || id })),
  };
}

/// Whether a session id belongs to the benchmark harness rather than to an
/// operator thread. Both prefixes count: `benchmark:<run>` is a run's own row
/// and `benchmark-task:<run>:<target>:<task>` is one cell's — the memory layer
/// calls them the runner's hidden sessions, and the Command Center, the API
/// layer and the streaming reducer all have to agree on that boundary.
export function isBenchmarkSessionId(sessionId) {
  return typeof sessionId === "string"
    && (sessionId.startsWith("benchmark:") || sessionId.startsWith("benchmark-task:"));
}

/// The default transcript session for a cell. The runner names the cell's shell
/// `benchmark-task:<run>:<target ordinal>:<task ordinal>` — but a cell executed
/// more than once (the default is `samples = 3`) runs each sample in its OWN
/// `<cell>:s<k>` session, and the plain id is only the supervisor's bookkeeping
/// row: no messages, no live run. So this returns the session the AGENT wrote
/// to — the first sample when the run repeats, the plain id when it does not —
/// unless the live snapshot names a different active sample.
///
/// `null` when the ordinals cannot be resolved: a guessed id opens a different
/// cell, which is worse than no link.
export function benchmarkCellSession(run, targetAgent, taskId) {
  if (!run?.run_id) return null;
  const targetOrdinal = (run.target_agents || []).indexOf(targetAgent);
  if (targetOrdinal < 0) return null;
  const taskOrdinal = (selectedBenchmarkDefinition(run.benchmark_id)?.tasks || [])
    .findIndex((task) => task.task_id === taskId);
  if (taskOrdinal < 0) return null;
  const base = `benchmark-task:${run.run_id}:${targetOrdinal}:${taskOrdinal}`;
  // Legacy rows carry no stamp and were run at the old default (3).
  return benchmarkSampleCount(run) > 1 ? `${base}:s0` : base;
}

export function benchmarkSampleCount(run) {
  const count = Number(run?.metadata?.samples ?? 3);
  return Number.isInteger(count) ? Math.min(8, Math.max(1, count)) : 1;
}

// A legacy cell has a single unlabelled capture even if it ran several times.
// Never pass that capture off as the output of a specific sample.
export function benchmarkCellExecutions(cell) {
  const samples = cell.scoring_details?.sample_executions;
  if (Array.isArray(samples) && samples.length) {
    return samples.map((sample) => ({
      index: sample.index,
      artifactId: sample.artifact_id,
      sessionId: sample.session_id,
      cell: { ...cell, receipt_id: sample.receipt_id,
        passed: cell.review_state ? null : sample.passed,
        failure_reason: sample.failure_reason, score: null, duration_ms: null, review_state: null },
    }));
  }
  return [{ index: null, artifactId: cell.task_run_id, cell }];
}

// A finished cell's slice state, in the same vocabulary the failure bands and
// the scorecard use: pass / review (a human verdict is owed) / timeout (amber)
// / failed (red).
function cellState(cell) {
  if (cell.passed) return "passed";
  if (isPendingReview(cell)) return "review";
  return failureClass(cell) === "warn" ? "timeout" : "failed";
}

// The matrix's shape in the operator's words — "1 task × 2 models". Empty when
// neither side is known, so a legacy row says nothing rather than "0 × 0".
function shapeText(modelCount, taskCount) {
  const parts = [];
  if (taskCount > 0) parts.push(`${taskCount} task${taskCount === 1 ? "" : "s"}`);
  if (modelCount > 1) parts.push(`${modelCount} models`);
  return parts.join(" × ");
}

/* ─── Live run summary (the detail view's running state) ─── */

// Everything the detail view needs to describe a run that is still going, in one
// pure object so the render stays a string emit. `null` means "not measured yet"
// — never a zero pretending to be a measurement (a running run has no score, no
// CI, and no finalize-time token summary; the lab card's honesty rules apply here
// too).
export function benchmarkLiveSummary(run, now = Date.now()) {
  if (!run) return null;
  const status = String(run.status || "");
  const isLive = status === "queued" || status === "running";
  const total = benchmarkTaskCount(run);
  const cells = run.task_runs || [];
  const done = cells.length;
  const percent = total > 0 ? Math.min(100, Math.round((done / total) * 100)) : null;
  const startedAt = run.started_at ? new Date(run.started_at).getTime() : null;
  const endedAt = run.finished_at ? new Date(run.finished_at).getTime() : null;
  const elapsedSeconds = startedAt
    ? Math.max(0, Math.round(((endedAt ?? now) - startedAt) / 1000))
    : null;
  const passed = cells.filter((cell) => cell.passed).length;
  const awaitingReview = cells.filter((cell) => cell.review_state === "pending").length;
  const failed = done - passed - awaitingReview;
  const tokens = cells.reduce(
    (sum, cell) => {
      sum.prompt += Number(cell.prompt_tokens) || 0;
      sum.completion += Number(cell.completion_tokens) || 0;
      sum.total += Number(cell.total_tokens) || 0;
      return sum;
    },
    { prompt: 0, completion: 0, total: 0 },
  );
  let cachedTokens = 0;
  let missTokens = 0;
  for (const cell of cells) {
    cachedTokens += Number(cell.cached_input_tokens) || 0;
    missTokens += Number(cell.cache_miss_tokens) || 0;
  }
  const cacheDenominator = cachedTokens + missTokens;
  // A running cell has no task_runs row yet, so its spend lives only in the
  // per-iteration steps checkpoint — the gateway stamps that sum onto the run as
  // `metadata.live_tokens`. Prefer it while it is there: it is the only figure
  // that moves during the cell. The finished-cell sum stays the fallback (and the
  // basis for the cache rate, which the stamp does not carry).
  const liveStamp = run.metadata?.live_tokens;
  const liveTotal = Number(liveStamp?.total_tokens) || 0;
  return {
    isLive,
    status,
    total,
    done,
    percent,
    elapsedSeconds,
    eta: benchmarkEta(run),
    // The cells × models grid this run is working. The detail view and the
    // queue card both draw it rather than summarizing one cursor: a fan-out
    // run has several cells in flight at once, and the legacy single "current
    // task" scalars only ever name one of them (and name it 0-based on a run
    // that hasn't finished a cell yet).
    matrix: benchmarkMatrix(run),
    passed,
    failed,
    awaitingReview,
    meanCellMs: benchmarkMeanTaskMs(run),
    tokens: liveTotal > 0
      ? {
          prompt: Number(liveStamp.prompt_tokens) || 0,
          completion: Number(liveStamp.completion_tokens) || 0,
          total: liveTotal,
          live: true,
        }
      : done
        ? tokens
        : null,
    cacheHitRate: cacheDenominator > 0 ? cachedTokens / cacheDenominator : null,    lastCell: cells.length ? cells[cells.length - 1] : null,
  };
}

/* ─── Progress / ETA / now-running descriptors ─── */

// Total task slots — the denominator for progress bars (accounts for tasks × targets).
export function benchmarkTaskCount(run) {
  if (!run) return 0;
  const meta = run.metadata || {};
  return Number(meta.task_count ?? meta.total_task_slots ?? (run.task_runs?.length || 0)) || 0;
}

// Mean duration (ms) of completed task_runs; drives ETA projection.
export function benchmarkMeanTaskMs(run) {
  const durations = (run?.task_runs || [])
    .map((tr) => Number(tr.duration_ms))
    .filter((d) => Number.isFinite(d) && d > 0);
  if (!durations.length) return 0;
  return durations.reduce((sum, d) => sum + d, 0) / durations.length;
}

// "~2m 14s left" for an in-progress run; "" when there's not enough data.
export function benchmarkEta(run) {
  if (!run || run.status !== "running") return "";
  const total = benchmarkTaskCount(run);
  const scored = run.task_runs?.length || 0;
  const remaining = Math.max(0, total - scored);
  if (remaining === 0) return "";
  const avgMs = benchmarkMeanTaskMs(run);
  if (!avgMs) return "";
  return `~${humanDuration((avgMs * remaining) / 1000)} left`;
}
