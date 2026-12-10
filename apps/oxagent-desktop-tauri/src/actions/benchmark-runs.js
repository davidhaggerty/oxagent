// Benchmark-runs-domain handlers: viewing run scorecards and definitions,
// expanding task rows (lazy receipt load), cancelling/re-running runs, hiding/
// unhiding runs, the run-comparison workflow, analytics load-more, and the
// back-to-lab/back-to-chat nav. The rename-benchmark-run submit lives here too.
// Each click handler receives { event, target, sessionId }; each submit
// receives { event, form, data, id }.

import { state, esc, persistHiddenRuns, openBenchmarkDetail, openBenchmarkDefinition, openComparison, openArtifactGallery, openBenchmarkCell, exitDetailView, setCenterTab, selectedBenchmarkRun, benchmarkTaskComparisonRuns, runModel, runIdentity, dateTimeText } from "../state.js";
import { mutate, gateway, loadReceipt, loadRunCost, benchmarkTaskArtifacts, loadAnalyticsRuns, fetchBenchmarkRun, refreshAll, purgeBenchmarkRuns, retryBenchmarkTask } from "../api.js";
import { openBenchmarkTranscript } from "../state/bench-transcript.js";
import { benchmarkCellExecutions } from "../state/benchmarks.js";
import { artifactPreview } from "../lib/voxel-view.js";
import { openBenchmarkArtifactInCanvas } from "../state/canvas.js";
import { openStorageModal, setStorageState, lastStorageState } from "../render/benchmarks/storage.js";
import {
  renderChat,
  showToast,
  simpleModal,
  confirmModal,
  closeModal,
  runWizardModal,
} from "../render.js";
import { render } from "./shell.js";

// Fetch a cell's captured artifacts and render each one's preview ONCE, here, so
// the render path stays a pure string emit (an <img> from a data URL). The
// preview is computed at load time because drawing needs a canvas, and mounting
// one inside the patch cycle would redraw on every unrelated paint.
export async function loadTaskArtifacts(runId, taskRunId, { force = false } = {}) {
  if (!runId || !taskRunId) return;
  if (!force && (state.taskArtifacts[taskRunId] || state.loadingTaskArtifacts.has(taskRunId))) return;
  state.loadingTaskArtifacts.add(taskRunId);
  delete state.taskArtifactErrors[taskRunId];
  render();
  try {
    const result = await benchmarkTaskArtifacts(runId, taskRunId);
    const artifacts = (result.artifacts || []).map((artifact) => ({
      ...artifact,
      preview: artifactPreview(artifact),
    }));
    state.taskArtifacts[taskRunId] = { ...result, artifacts };
  } catch (error) {
    state.taskArtifactErrors[taskRunId] = error.message || String(error);
  } finally {
    state.loadingTaskArtifacts.delete(taskRunId);
    render();
  }
}

// One column of the side-by-side: the same task from one run.
//
// Two things make a column answer the question the view exists for — "how did
// this model do on this task?" — and BOTH are fetched per column: the cell's
// captured artifact (the picture, when the cell built one) and the cell's
// flight receipt (what the model actually answered). A text-only task builds
// no file, so without the receipt the column would be an empty placeholder
// and the whole comparison a dead end.
async function fillGalleryColumn(column) {
  try {
    const result = column.artifactId
      ? await benchmarkTaskArtifacts(column.runId, column.artifactId)
      : { captured: false, artifacts: [] };
    const artifacts = (result.artifacts || []).map((artifact) => ({
      ...artifact,
      preview: artifactPreview(artifact),
    }));
    column.artifacts = {
      ...result,
      artifacts,
      passed: column.cell?.passed,
      reviewState: column.cell?.review_state,
    };
    column.previewSrc = artifacts.find((artifact) => artifact.preview)?.preview.src || null;
    column.previewPath = artifacts.find((artifact) => artifact.preview)?.path || null;
  } catch (error) {
    column.error = error.message || String(error);
  }
  await loadColumnAnswer(column);
  column.loading = false;
  render();
}

// The cell's flight receipt — the model's answer. Fetched once and kept in
// the shared receipt cache, so opening the same row in the scorecard after
// the comparison costs no extra request.
async function loadColumnAnswer(column) {
  const receiptId = column.cell?.receipt_id;
  if (!receiptId) return;
  const cached = state.receiptCache[receiptId];
  if (cached) {
    column.output = cached.final_response || "";
    return;
  }
  try {
    const result = await loadReceipt(receiptId);
    const receipt = result.receipt || {};
    state.receiptCache[receiptId] = receipt;
    column.output = receipt.final_response || "";
  } catch (error) {
    column.outputError = error.message || String(error);
  }
}

// Open "same task, every model" for one benchmark: the side-by-side.
// Columns come from the ONE shared list of runs carrying the task, so the
// row's compare affordance and this view can never disagree about what
// there is to compare. A column is a sample (or the shared capture for an older cell),
// not a run. Columns are seeded synchronously so the first paint shows every output
// being compared (loading), then each fetch fills its own column and
// repaints.
//
// SCOPE: the columns cover ONE RUN by default — the run whose detail opened the
// view. A definition accumulates runs, so an unscoped set is "every model that
// ever attempted this task": opening Compare inside a 3-model run drew 6
// columns from 2 runs, half of them cells from a run the operator was not
// looking at. `scope: "all"` is the suite-history comparison, one chip away on
// the view itself.
const GALLERY_MAX_COLUMNS = 6;
// One run's lane count is the operator's launch decision, not accumulated
// history, so the run scope folds less eagerly.
const GALLERY_MAX_RUN_COLUMNS = 12;
function openArtifactCompare(benchmarkId, taskId, { runId = "", scope = "run" } = {}) {
  const current = selectedBenchmarkRun();
  const onlyRunId = scope === "run" ? runId || current?.run_id || "" : "";
  const allRuns = benchmarkTaskComparisonRuns(benchmarkId, taskId, current);
  const runs = onlyRunId ? allRuns.filter((run) => run.run_id === onlyRunId) : allRuns;
  const cap = onlyRunId ? GALLERY_MAX_RUN_COLUMNS : GALLERY_MAX_COLUMNS;
  const cellsOf = (run) => (run.task_runs || [])
    .filter((task) => task.task_id === taskId && task.task_run_id)
    .flatMap(benchmarkCellExecutions);
  const lanes = runs.map((run) => ({ run, cells: cellsOf(run) }));
  const totalColumns = lanes.reduce((sum, lane) => sum + lane.cells.length, 0);
  // The other scope's size, so the chip that switches to it can say what it
  // will show instead of offering a jump into an unknown number of columns.
  const allTotalColumns = allRuns.reduce((sum, run) => sum + cellsOf(run).length, 0);
  const columns = [];
  for (const { run, cells } of lanes) {
    if (columns.length >= cap) break;
    // A run that contributes several lanes names each column by the CELL's
    // model — that is the axis the view compares — with the run's label
    // Riding beside it: contract (the operator's own label stays
    // visible) holds by moving it to the companion slot, not dropping it.
    const byModel = cells.length > 1;
    const identity = runIdentity(run);
    for (const { cell, index, artifactId, sessionId } of cells) {
      if (columns.length >= cap) break;
      columns.push({
        runId: run.run_id,
        taskRunId: cell.task_run_id,
        artifactId,
        sessionId,
        samples: run.metadata?.samples,
        transcriptTitle: cell.model || cell.target_agent || identity.label,
        label: [byModel && cell.model ? cell.model : identity.label,
          index == null ? "" : `Sample ${index + 1}`].filter(Boolean).join(" · "),
        model: byModel && cell.model ? identity.label : (cell.model || identity.model),
        tooltip: identity.tooltip,
        loading: true,
        artifacts: null,
        previewSrc: null,
        error: null,
        // The model's answer (the cell's flight receipt) and the reason it
        // failed, filled per column as the fetches land.
        output: "",
        outputError: null,
        cell,
      });
    }
  }
  const scopedRunId = onlyRunId || runId || current?.run_id || "";
  const scopedRun = allRuns.find((run) => run.run_id === scopedRunId) || null;
  state.artifactGallery = {
    benchmarkId,
    taskId,
    columns,
    totalColumns,
    allTotalColumns,
    runTotalColumns: scopedRun ? cellsOf(scopedRun).length : 0,
    scope: onlyRunId ? "run" : "all",
    runId: scopedRunId,
    runLabel: scopedRun ? runIdentity(scopedRun).label : "",
  };
  openArtifactGallery();
  for (const column of columns) {
    void fillGalleryColumn(column);
  }
}


/// The human-review score input's contract, shared by the click handler and
/// its test: 1–10 with at most a tenth of a point. 7.2 * 10 is
/// 72.00000000000001 in JS floats, so the tenth check compares rounded with a
/// tolerance — mirrors `benchmarks::valid_review_score` on the gateway.
export function reviewScoreError(score) {
  if (
    !Number.isFinite(score) ||
    score < 1 ||
    score > 10 ||
    Math.abs(Math.round(score * 10) - score * 10) > 1e-9
  ) {
    return "Enter a score from 1 to 10 (one decimal place at most).";
  }
  return null;
}

// Only expanded cells need decode timing. Keep the summary, not the per-call
// payload, and use the receipt's execution id rather than the parent run id.
async function loadBenchmarkCellUsage(receiptId, receipt) {
  if (!receipt?.run_id || state.loadingBenchmarkCellUsage.has(receiptId)) return;
  if (state.benchmarkCellUsage[receiptId] && !state.benchmarkCellUsage[receiptId].error) return;
  state.loadingBenchmarkCellUsage.add(receiptId);
  try {
    const detail = await loadRunCost(receipt.run_id);
    state.benchmarkCellUsage[receiptId] = { usage: detail.usage, started_at: detail.started_at };
  } catch (error) {
    state.benchmarkCellUsage[receiptId] = { error: error.message || String(error) };
  } finally {
    state.loadingBenchmarkCellUsage.delete(receiptId);
    renderChat();
  }
}

// Expand a task row and load the evidence behind it: the model's output
// (the receipt) and the artifacts the cell built. Shared by the row's own
// toggle and the comparison cell's way onward, so a jump lands on exactly
// what a click on the row would show.
function expandTaskRow(key, { receiptId = "", runId = "" } = {}) {
  if (!key) return;
  state.expandedTaskRuns.add(key);
  // The artifact panel rides the same expansion: fetch what the cell built
  // (keyed by task_run_id) so the row shows the picture beside the verdict.
  if (runId) {
    const run = selectedBenchmarkRun();
    const cell = run?.run_id === runId ? run.task_runs?.find((item) => item.task_run_id === key) : null;
    const ids = cell ? benchmarkCellExecutions(cell).map((sample) => sample.artifactId) : [key];
    for (const id of ids) if (id) void loadTaskArtifacts(runId, id);
  }
  // Lazy-load the model output once per receipt. If it's already cached (or
  // no receipt is linked), just re-render to show the panel immediately.
  if (receiptId && !state.receiptCache[receiptId] && !state.loadingReceipts.has(receiptId)) {
    state.loadingReceipts.add(receiptId);
    delete state.receiptErrors[receiptId];
    renderChat();
    (async () => {
      try {
        const result = await loadReceipt(receiptId);
        state.receiptCache[receiptId] = result.receipt || {};
        void loadBenchmarkCellUsage(receiptId, result.receipt);
        delete state.receiptErrors[receiptId];
      } catch (error) {
        // Keep the row expanded and render an inline error with Retry in the
        // panel itself — a global-banner error far from the row (with the
        // expansion rolled back) explains nothing.
        state.receiptErrors[receiptId] = error.message || String(error);
      } finally {
        state.loadingReceipts.delete(receiptId);
        render();
      }
    })();
  } else {
    void loadBenchmarkCellUsage(receiptId, state.receiptCache[receiptId]);
    renderChat();
  }
}

export const clicks = {
  // The chat→lab bridge: benchmark tool-call cells in the transcript render a
  // "View in Benchmarks" link (the agent's `benchmark_control` runs are text
  // otherwise). One click lands on the live queue/scorecards, freshly loaded.
  "open-benchmarks-tab"() {
    setCenterTab("benchmarks");
    mutate(refreshAll, async () => {}).catch(() => {});
  },
  "lab-jump"({ target }) {
    // Jump chips: scroll the section to the pane top and move focus with it,
    // so keyboard and screen-reader users land ON the section. Instant, not
    // smooth — reduced-motion stays authoritative without a media query.
    const section = document.getElementById(target.dataset.target);
    if (!section) return;
    section.scrollIntoView({ block: "start" });
    section.focus({ preventScroll: true });
  },
  "filter-lab-model"({ target }) {
    // Leaderboard drill-down: a row click carries the
    // model into the Lab's own filter — Recent runs narrows, and the search
    // input shows (and can clear) what narrowed. The search input is
    // operator-owned while focused; the click leaves it unfocused, so the
    // patch repaints its value from state.
    state.labSearch = target.dataset.model || "";
    renderChat();
  },
  "lab-leaderboard-scope"({ target }) {
    // Leaderboard scope switch: "" = all suites, a benchmark_id = pin the
    // board to that suite's runs. renderChat like the neighboring lab
    // controls, so the pressed chip and the rows move in one repaint.
    state.labLeaderboardBenchmark = target.dataset.benchmark || "";
    renderChat();
  },
  "retry-benchmarks"() {
    // Reload the supporting data (which re-fetches /api/v1/benchmark-runs
    // + authoring and clears state.benchmarksError on success) so the lab's
    // Error state has a retry — mirror of retry-skills.
    mutate(refreshAll, async () => {}).catch(() => {});
  },
  "open-storage"() {
    // The Storage modal (#748's purge route getting its desktop reach). A
    // fresh open drops any prior preview — the destructive gate is re-earned
    // every time.
    openStorageModal();
  },
  "purge-storage-runs"() {
    // Acts ONLY on the preview's own snapshot — the scope + value it was
    // computed from — never on the form's current values: an edit drops the
    // preview (the gate is re-earned by a fresh preview), so the snapshot
    // IS the operator's intent.
    const { preview } = lastStorageState();
    if (!preview || !preview.count) return;
    const scopeSentence = preview.scope === "age" ? `terminal runs older than ${preview.value} days` : `terminal runs beyond the newest ${preview.value} per benchmark`;
    confirmModal({
      title: `Purge ${preview.count} benchmark run${preview.count === 1 ? "" : "s"}?`,
      message: `Permanently deletes ${scopeSentence}. Flight receipts keep the produced code recoverable; scorecards and isolated workspaces go.`,
      confirmLabel: `Purge ${preview.count} run${preview.count === 1 ? "" : "s"}`,
      destructive: true,
      onConfirm: () => {
        // The confirm submit path already closed the modal (the confirm sheet
        // replaced the storage sheet in the same slot), so this fires with the
        // app bare — toast the live state, refresh on success. A failure keeps
        // its toast + banner; the operator reopens Storage to retry.
        showToast("Purging benchmark runs…", "live");
        mutate(
          () => purgeBenchmarkRuns(preview.scope === "age" ? { olderThanDays: preview.value } : { keep: preview.value }),
          async () => {
            showToast(`Purged ${preview.count} run${preview.count === 1 ? "" : "s"}.`, "good");
            await refreshAll();
          },
        );
      },
    });
  },
  // The run story's buckets ARE the task list's filter: click a cause to see
  // only the tasks that failed that way, click it again (or "show all") to
  // come back. The filter is the summary — the story says the count, the
  // list shows exactly those tasks.
  "filter-benchmark-failures"({ target }) {
    const kind = target.dataset.kind || null;
    state.benchmarkFailureFilter = state.benchmarkFailureFilter === kind ? null : kind;
    render();
  },
  "scorecard"({ target }) {
    const runId = target.dataset.run;
    // Pin a full run object for the scorecard render. The recent-window cache
    // (state.benchmarkResults.runs, ~20 rows) has most targets; the All-runs
    // explorer paginates past it, so fall back to a loaded explorer row, then
    // a one-shot fetch by id. Without this, an off-screen-but-existing run hit
    // the "no longer available" dead-end.
    const cached = state.benchmarkResults?.runs?.find((r) => r.run_id === runId);
    if (cached) {
      state.pinnedBenchmarkRun = null;
      openBenchmarkDetail(runId);
      return;
    }
    const explorer = state.analyticsRunsPage?.runs?.find((r) => r.run_id === runId);
    if (explorer) {
      // Pin AFTER openBenchmarkDetail: it clears pinnedBenchmarkRun (safety so a
      // stale pin never leaks into a new scorecard). Setting the pin here first
      // would be wiped by that clear, reverting #229's off-window fix to the
      // "no longer available" dead-end.
      openBenchmarkDetail(runId);
      state.pinnedBenchmarkRun = explorer;
      return;
    }
    // Not cached anywhere — open (briefly showing the not-available notice),
    // then fetch and re-render once the run lands.
    openBenchmarkDetail(runId);
    fetchBenchmarkRun(runId).then((run) => {
      if (run) render();
    });
  },
  // One cell's transcript: the agent's own trajectory for a single
  // (task × model) cell, drawn with the chat transcript's renderer in the Bench
  // pane — and, while the cell is still running, watched through its own live
  // stream (state/bench-transcript.js attaches it; the chat pane's stream is
  // never touched). The title names the cell — the task you came to read, with
  // the model beside it — because the row that opens this is a lane slice, where
  // the model is the context.
  "switch-benchmark-sample"({ target }) {
    const transcript = state.benchTranscript;
    const index = Number(target.dataset.index);
    if (!transcript || !Number.isInteger(index) || index < 0 || index >= transcript.samples) return;
    const sessionId = transcript.sessionId.replace(/:s\d+$/, `:s${index}`);
    if (sessionId !== transcript.sessionId) {
      openBenchmarkTranscript({ ...transcript, sessionId, runLive: false });
    }
  },
  "open-benchmark-cell"({ target }) {
    const sessionId = target.dataset.session;
    if (!sessionId) return;
    openBenchmarkCell({
      sessionId,
      samples: Number(target.dataset.samples),
      title: target.dataset.title || "Cell transcript",
      meta: target.dataset.meta || "",
      // The launching row knows whether the cell is running: its run can
      // register a beat after the row is painted, so this claim is what lets
      // the pane keep looking instead of freezing on a pre-run snapshot.
      runLive: target.dataset.live === "1",
    });
  },
  "toggle-task-expand"({ target }) {
    const key = target.dataset.task;
    const receiptId = target.dataset.receipt;
    if (!key) return;
    const expanded = state.expandedTaskRuns.has(key);
    if (expanded) {
      state.expandedTaskRuns.delete(key);
      renderChat();
      return;
    }
    expandTaskRow(key, { receiptId, runId: target.dataset.run });
  },
  // A comparison cell's way onward: it opens that run's scorecard at the
  // task the operator clicked, with the row expanded and brought into view.
  // The cell was a fact with no door — the operator read the failure and
  // could not reach the row it came from.
  "open-run-task"({ target }) {
    const runId = target.dataset.run;
    const key = target.dataset.task;
    if (!runId) return;
    openBenchmarkDetail(runId);
    // The scorecard's own reset clears the expanded rows for the run it
    // opens; the jump re-opens the one the operator picked.
    expandTaskRow(key, { receiptId: target.dataset.receipt, runId });
    render();
    // Bring the row into view: the jumped task can sit far down a long task
    // list, and a scorecard that opens on row one has not answered the click.
    const row = [...document.querySelectorAll(".task-result")]
      .find((el) => el.querySelector("[data-task]")?.dataset.task === key);
    row?.scrollIntoView?.({ block: "center" });
  },
  // Re-fetch a failed receipt from the inline error's Retry button. Mirrors the
  // lazy-load above but always runs (the row is already expanded) and reuses
  // the same cache/loading/error bookkeeping.
  "retry-receipt"({ target }) {
    const receiptId = target.dataset.receipt;
    const task = target.dataset.task;
    if (!receiptId || !task) return;
    state.expandedTaskRuns.add(task);
    if (state.loadingReceipts.has(receiptId)) return;
    state.loadingReceipts.add(receiptId);
    delete state.receiptErrors[receiptId];
    renderChat();
    (async () => {
      try {
        const result = await loadReceipt(receiptId);
        state.receiptCache[receiptId] = result.receipt || {};
        void loadBenchmarkCellUsage(receiptId, result.receipt);
        delete state.receiptErrors[receiptId];
      } catch (error) {
        state.receiptErrors[receiptId] = error.message || String(error);
      } finally {
        state.loadingReceipts.delete(receiptId);
        render();
      }
    })();
  },
  // Re-fetch a cell's artifacts after a failed load (the panel renders the
  // error with this button inline, so the retry sits where the failure does).
  "retry-task-artifacts"({ target }) {
    void loadTaskArtifacts(target.dataset.run, target.dataset.taskRun, { force: true });
  },
  // The side-by-side view: the same task, one column per model. The scaffold
  // carries WHICH cells to show — `data-scope="run"` (a run's own Compare
  // button: that run's lanes, named by `data-run`) or "all" (the suite
  // history, what the task panel's "Compare across runs" asks for). A
  // scaffold with no scope asks for the history explicitly rather than
  // guessing a run.
  "compare-task-artifacts"({ target }) {
    const benchmarkId = target.dataset.benchmark;
    const taskId = target.dataset.taskId;
    if (!benchmarkId || !taskId) return;
    const scope = target.dataset.scope === "run" ? "run" : "all";
    openArtifactCompare(benchmarkId, taskId, { runId: target.dataset.run || "", scope });
  },
  // Open a cell's artifact in the Canvas panel — the operator-facing surface for
  // looking at something big. The panel, its chrome and the ticket-gated
  // document route are the existing canvas machinery; this action only names
  // which artifact to show.
  "open-artifact-canvas"({ target }) {
    void openBenchmarkArtifactInCanvas({
      runId: target.dataset.run,
      taskRunId: target.dataset.taskRun,
      path: target.dataset.path,
      title: target.dataset.artifactTitle || undefined,
    });
  },
  "review-benchmark-task"({ target }) {
    // The operator's verdict on a `human_review` cell: the cell ran and stays
    // unscored (and out of the run's pass-rate) until this click. The verdict
    // re-scores server-side, so the refresh that follows carries the new score.
    const runId = target.dataset.run;
    const taskRunId = target.dataset.taskRun;
    const verdict = target.dataset.verdict;
    if (!runId || !taskRunId || !verdict) return;
    const noteInput = document.querySelector(
      `[data-review-note="${taskRunId.replace(/"/g, '\\"')}"]`,
    );
    const note = noteInput && noteInput.value.trim() ? noteInput.value.trim() : "";
    const scoreInput = document.querySelector(
      `[data-review-score="${taskRunId.replace(/"/g, '\\"')}"]`,
    );
    const score = scoreInput ? Number(scoreInput.value) : null;
    if (verdict === "score") {
      const scoreError = reviewScoreError(score);
      if (scoreError) {
        showToast(scoreError, "bad");
        scoreInput?.focus();
        return;
      }
    }
    if (verdict !== "score" && !["pass", "fail"].includes(verdict)) return;
    showToast(verdict === "score" ? `Saving human score ${score}/10…` : `Recording ${verdict}…`, "live");
    mutate(() =>
      gateway(
        `/api/v1/benchmark-runs/${encodeURIComponent(runId)}/tasks/${encodeURIComponent(taskRunId)}/review`,
        { method: "POST", body: { score, ...(note ? { note } : {}) } },
      ),
    );
  },
  // Retry ONE failed cell. A cell that died of an infrastructure fault (its
  // provider was not up, the gateway went away mid-cell) is not a measurement of
  // the model — and it is the one cell worth re-running. It re-runs INSIDE its
  // run, which is what keeps a multi-model comparison whole: the gateway drops
  // the cell and requeues the run, so the worker executes exactly the missing
  // cells and the result lands in the same scorecard and the same compare stage.
  // A retry spends a cell's worth of tokens, so it asks first.
  "retry-benchmark-cell"({ target }) {
    const runId = target.dataset.run;
    const taskRunId = target.dataset.taskRun;
    if (!runId || !taskRunId) return;
    const model = target.dataset.model || "";
    const task = target.dataset.task || "";
    const subject = [task, model].filter(Boolean).join(" · ");
    confirmModal({
      title: "Retry this cell?",
      message: `${subject ? `${subject} — ` : ""}this cell re-runs alone inside its run. The other cells keep their results, the run returns to queued until the retry finishes, and the failed attempt's transcript is discarded.`,
      confirmLabel: "Retry cell",
      onConfirm: () => {
        showToast("Re-queueing cell…", "live");
        mutate(() => retryBenchmarkTask(runId, taskRunId));
      },
    });
  },
  "cancel-benchmark"({ target }) {
    const runId = target.dataset.run;
    if (!runId) return;
    // A RUNNING benchmark is expensive (potentially hours in) — confirm the
    // Stop, the same ask as stop-swarm / stop-router. A queued
    // run has nothing in flight, so its cancel stays one click.
    const run = state.benchmarkResults?.runs?.find((candidate) => candidate.run_id === runId);
    const fire = () => {
      showToast("Cancelling benchmark run…", "live");
      mutate(() => gateway(`/api/v1/benchmark-runs/${encodeURIComponent(runId)}/cancel`, { method: "POST", body: {} }));
    };
    if (run?.status === "running") {
      confirmModal({
        title: "Cancel benchmark run?",
        message: "This stops the in-flight run and tears down its isolated workspaces. Cells already scored stay recorded.",
        confirmLabel: "Cancel run",
        destructive: true,
        onConfirm: fire,
      });
      return;
    }
    fire();
  },
  "rerun-benchmark"({ target }) {
    const runId = target.dataset.run;
    const run = state.benchmarkResults?.runs?.find((r) => r.run_id === runId);
    if (run) {
      const targets = run.target_agents?.length ? run.target_agents : [];
      state.runWizardAgents = [...targets];
      state.runWizardBenchmarkId = run.benchmark_id;
      runWizardModal(run.benchmark_id);
    }
  },
  "rename-benchmark-run"({ target }) {
    const runId = target.dataset.run;
    const run = state.benchmarkResults?.runs?.find((candidate) => candidate.run_id === runId);
    if (!runId) return;
    state.cardMenu = null;
    simpleModal(
      "Rename Run",
      "Label this run so it's easy to find later. Leave blank to clear.",
      `<form class="form-stack" data-form="rename-benchmark-run"><input name="label" value="${esc(run.label || "")}" aria-label="Run label" placeholder="${esc(run.benchmark_id || run.run_id)}" maxlength="200" autofocus><input type="hidden" name="run_id" value="${esc(runId)}"><div class="form-row"><button class="primary" type="submit">Save</button><button type="button" data-action="close-modal">Cancel</button></div></form>`,
    );
    // `run` may be undefined if the run lives only in the analytics explorer
    // (outside the recent window); the placeholder still names it by id.
    void run;
  },
  "delete-benchmark-run"({ target }) {
    const runId = target.dataset.run;
    // The sheet names the run it deletes: the lab panel holds many runs, and
    // a confirm that says only "this benchmark run" does not say WHICH one
    // is about to go. The name is the run's own — the operator's label, else
    // the model it measured — with the suite and the start time beside it,
    // exactly the facts the run card shows.
    const run = (state.benchmarkResults?.runs || []).find((r) => r.run_id === runId);
    const model = runModel(run);
    const modelName = model && model !== "Auto" ? model : "";
    const title = run?.label || run?.benchmark_id || runId;
    const when = run?.started_at || run?.created_at ? dateTimeText(run.started_at || run.created_at) : "";
    const facts = [modelName, when ? `started ${when}` : ""].filter(Boolean).join(", ");
    confirmModal({
      title: "Delete run?",
      message: `“${title}”${facts ? ` (${facts})` : ""} and its scorecard will be permanently deleted.`,
      confirmLabel: "Delete",
      destructive: true,
      onConfirm: () => {
        // Purge the run from the comparison set so the Lab comparison bar
        // doesn't keep counting a deleted run (mirrors hide-benchmark-run).
        state.comparisonRunIds = state.comparisonRunIds.filter((id) => id !== runId);
        showToast("Deleting run…", "live");
        mutate(() => gateway(`/api/v1/benchmark-runs/${encodeURIComponent(runId)}`, { method: "DELETE" }));
      },
    });
  },
  "hide-benchmark-run"({ target }) {
    const runId = target.dataset.run;
    state.hiddenBenchmarkRunIds.add(runId);
    state.comparisonRunIds = state.comparisonRunIds.filter((id) => id !== runId);
    persistHiddenRuns();
    showToast("Run hidden.", "info", {
      label: "Undo",
      onClick: () => {
        state.hiddenBenchmarkRunIds.delete(runId);
        persistHiddenRuns();
        showToast("Run restored.", "good");
        render();
      },
    });
    render();
  },
  "unhide-benchmark-run"({ target }) {
    const runId = target.dataset.run;
    state.hiddenBenchmarkRunIds.delete(runId);
    persistHiddenRuns();
    showToast("Run unhidden.", "good");
    render();
  },
  "toggle-show-hidden"() {
    state.showHiddenBenchmarkRuns = !state.showHiddenBenchmarkRuns;
    render();
  },
  "load-more-analytics-runs"() {
    // Pass a thunk, not an already-invoked promise: mutate() does `await work()`
    // and binds `state.lastFailedOp = () => mutate(work, refresh)` for retry. If
    // work is the invoked promise, the retry closure re-awaits the same settled
    // promise (re-runs nothing) and any error that already rejected before
    // mutate set up its try/catch is swallowed by the loader's own .catch.
    mutate(() => loadAnalyticsRuns({ append: true }), async () => { render(); });
  },
  // Drilling into a definition from a run result. Lives in the runs domain
  // (reached from the scorecard/results surface), not authoring.
  "view-benchmark-definition"({ target }) {
    openBenchmarkDefinition(target.dataset.benchmark);
  },
  "compare-runs"() {
    // Guard in the action too (not just the disabled button): comparing fewer
    // than two runs produces a trivial one-column table against the "two or
    // more" contract.
    if ((state.comparisonRunIds || []).length < 2) return;
    openComparison();
  },
  "add-to-comparison"({ target }) {
    const runId = target.dataset.run;
    if (!state.comparisonRunIds.includes(runId)) state.comparisonRunIds.push(runId);
    render();
  },
  "remove-from-comparison"({ target }) {
    const runId = target.dataset.run;
    state.comparisonRunIds = state.comparisonRunIds.filter((id) => id !== runId);
    render();
  },
  "clear-comparison"() {
    state.comparisonRunIds = [];
    // The diff-only filter is a view of ONE comparison; clearing the pick
    // must not leak the filter into the next one.
    state.comparisonDiffOnly = false;
    render();
  },
  "toggle-comparison-diff"() {
    // View-state flip. Synchronous renderChat: the
    // scheduling render batches, and the toggle's whole point is the
    // immediate table swap (same pattern as toggle-older-benchmark-runs).
    state.comparisonDiffOnly = !(state.comparisonDiffOnly === true);
    renderChat();
  },
  // Both back actions are the same deterministic return to the active tab's
  // base view. The two names exist only because scorecard/definition/comparison
  // views emit different labels; the behavior is identical.
  "back-to-lab"() {
    exitDetailView();
  },
  "back-to-chat"() {
    exitDetailView();
  },
};

export const submits = {
  "rename-benchmark-run"({ data }) {
    const runId = encodeURIComponent(data.run_id || "");
    mutate(() => gateway(`/api/v1/benchmark-runs/${runId}`, { method: "PATCH", body: { label: String(data.label || "").trim() } }), async () => { closeModal(); await refreshAll(); });
  },
  // The Storage modal's Preview: a dry-run purge. Reads the form's scope +
  // number, posts dry_run:true, and re-renders the modal with the candidate
  // list (or an inline error). The preview IS the snapshot: it carries the
  // scope + value it was computed from, and the Purge button acts on those —
  // never on a later edit (an edit drops the preview instead).
  "storage-purge"({ data }) {
    const scope = data.scope === "keep" ? "keep" : "age";
    const raw = scope === "age" ? data.days : data.keep;
    const value = Math.max(1, Math.floor(Number(raw) || 0));
    setStorageState({ scope, [scope === "age" ? "days" : "keep"]: value, preview: null, error: null, stale: false });
    purgeBenchmarkRuns(scope === "age" ? { olderThanDays: value, dryRun: true } : { keep: value, dryRun: true })
      .then((res) => {
        // `candidates` (#759) pairs each run with its benchmark so the
        // destructive review can group by definition; it rides the same
        // response as the flat list, so both land together.
        setStorageState({
          preview: {
            scope,
            value,
            count: res?.count ?? 0,
            would_purge: Array.isArray(res?.would_purge) ? res.would_purge : [],
            candidates: Array.isArray(res?.candidates) ? res.candidates : [],
          },
        });
      })
      .catch((error) => {
        setStorageState({ error: error?.message || "Preview failed." });
      });
  },
};
