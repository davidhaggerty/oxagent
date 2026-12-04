// The single navigation model for the center pane.
//
// Two axes govern what the center pane shows:
//   • centerTab — the top-level destination ("chat" | "benchmarks" | "analytics").
//     Persisted to localStorage so the app reopens where the user left it.
//   • viewMode  — an overlay detail view within a tab ("chat" | "benchmark-detail"
//     | "benchmark-definition" | "comparison" | "skills"). Not persisted; always
//     resets to "chat" on reload.
//
// viewMode always shadows centerTab (a detail view renders on top of whichever
// tab opened it), so switching tabs clears any active overlay via exitDetailView.
//
// Every transition lives here so there is exactly one write site per axis and
// one deterministic back path. Callers in actions/ and render/ never touch
// state.centerTab / state.viewMode / localStorage directly.

import { state } from "./core.js";
import { requestRender } from "./render-scheduling.js";
import { closeBenchmarkTranscript, openBenchmarkTranscript } from "./bench-transcript.js";

const CENTER_TAB_KEY = "oxagent.centerTab";

/// Switch the top-level destination. Clears any active detail overlay so the
/// chosen tab is fully visible, persists the choice, and triggers a render.
/// Leaving chat drops the thread-search filter: the search input is chat-only
/// (render/nav.js), and carrying a stale filter would silently re-apply it to
/// a new thread list on return. `render: false` suppresses the immediate
/// render — the thread-create flows use it so a single mutation renders once
/// (with the refreshed session list) instead of twice.
export function setCenterTab(tab, { render = true } = {}) {
  if (state.centerTab === "chat" && tab !== "chat") state.search = "";
  state.centerTab = tab;
  localStorage.setItem(CENTER_TAB_KEY, tab);
  // A tab switch always returns to that tab's base view — never carry a stale
  // detail overlay (e.g. a scorecard) onto a different tab.
  state.viewMode = "chat";
  state.selectedBenchmarkRunId = null;
  state.benchmarkDetailView = null;
  state.detailReturnTab = null;
  state.menuOpen = false;
  if (render) requestRender();
}

/// The canonical label for a "back" button given the current tab. Every detail
/// view's back button uses this so the wording stays consistent. When the
/// overlay was opened from Analytics, say so — the detail forces the
/// Benchmarks tab, so the label must reflect the pre-detail origin, not the
/// forced tab.
export function backLabel() {
  // The overlay was opened from another tab: the button must name where Back
  // Actually goes, not the forced parent tab (the skills overlay
  // joins the drill-ins in remembering its origin).
  if (state.detailReturnTab) {
    if (state.detailReturnTab === "analytics") return "Analytics";
    if (state.detailReturnTab === "benchmarks") return "Benchmarks";
    return "Chat";
  }
  return state.centerTab === "benchmarks" ? "Benchmarks" : "Chat";
}

/// Leave a detail overlay and return to the active tab's base view. This is the
/// single back-navigation path for scorecard, definition, comparison, and skills
/// views — deterministic: it always lands on viewMode "chat" for the current tab,
/// restoring the tab the overlay was opened from when it differed (e.g. a
/// scorecard drilled from the Analytics All-runs explorer returns you there).
export function exitDetailView() {
  state.viewMode = "chat";
  state.selectedBenchmarkRunId = null;
  state.pinnedBenchmarkRun = null;
  state.benchmarkDetailView = null;
  // The cell transcript is a drill-in's payload, not a cache — and its live
  // stream belongs to the pane watching it: leaving the overlay stops the watch
  // and drops the rows, so a later open never paints the previous cell's
  // transcript under a new title (or keeps a stream open for nobody).
  closeBenchmarkTranscript();
  if (state.detailReturnTab && state.detailReturnTab !== state.centerTab) {
    state.centerTab = state.detailReturnTab;
    localStorage.setItem(CENTER_TAB_KEY, state.centerTab);
  }
  state.detailReturnTab = null;
  requestRender();
}

/* ─── Detail-view entries (each sets viewMode + drives its tab) ─── */

/// Open a benchmark run's scorecard. Ensures the Benchmarks tab is active so the
/// overlay has a coherent parent, then sets the detail selection. Remembers the
/// tab it was opened from so Back can restore it.
export function openBenchmarkDetail(runId) {
  // Reset per-run receipt state: the receipt/expansion caches are keyed by the
  // PREVIOUS run's ids, so entering a different scorecard must not leak the
  // prior run's lazy-loaded model outputs or expanded rows. Receipts re-fetch
  // from the backend on demand, so clearing is always safe.
  state.expandedTaskRuns = new Set();
  state.receiptCache = {};
  state.loadingReceipts = new Set();
  state.receiptErrors = {};
  // A failure filter belongs to the run it was set on: a new scorecard opens
  // with the whole task list, not the previous run's slice.
  state.benchmarkFailureFilter = null;
  // Drop any pinned run from a previous off-window scorecard. The scorecard
  // action re-pins after this call when needed; leaving the old run pinned
  // would let the new scorecard render the PREVIOUS run's data under the new
  // run's id if the recent-window cache misses.
  state.pinnedBenchmarkRun = null;
  state.detailReturnTab = state.centerTab;
  state.selectedBenchmarkRunId = runId;
  state.viewMode = "benchmark-detail";
  state.centerTab = "benchmarks";
  localStorage.setItem(CENTER_TAB_KEY, state.centerTab);
  requestRender();
}

/// Open a benchmark definition's detail view.
export function openBenchmarkDefinition(benchmarkId) {
  state.detailReturnTab = state.centerTab;
  state.benchmarkDetailView = benchmarkId;
  state.viewMode = "benchmark-definition";
  state.centerTab = "benchmarks";
  localStorage.setItem(CENTER_TAB_KEY, state.centerTab);
  requestRender();
}

/// Open the run-comparison overlay.
export function openComparison() {
  state.detailReturnTab = state.centerTab;
  state.viewMode = "comparison";
  state.centerTab = "benchmarks";
  localStorage.setItem(CENTER_TAB_KEY, state.centerTab);
  requestRender();
}

/// Open the side-by-side artifact gallery for one task across runs: the
/// "compare what the models built" view. The caller seeds
/// `state.artifactGallery` with its columns before calling, so the first paint
/// already shows the runs being compared (never an empty grid that fills in).
export function openArtifactGallery() {
  state.detailReturnTab = state.centerTab;
  state.viewMode = "artifact-gallery";
  state.centerTab = "benchmarks";
  localStorage.setItem(CENTER_TAB_KEY, state.centerTab);
  requestRender();
}

/// Open one benchmark cell's transcript in the Bench pane.
///
/// A cell runs as a real supervised session (`benchmark-task:<run>:<target>:
/// <task>`), but it is a drill-in, not a chat thread: it renders over the
/// Benchmarks tab with the same single back path as the scorecard, and it never
/// touches `selectedSessionId` (which the chat timeline, the sidebar selection,
/// and the viewing heartbeat all read). The pane's own slot — history plus the
/// cell's live stream, when it still has one — is owned by
/// `state/bench-transcript.js`.
export function openBenchmarkCell(transcript) {
  if (!transcript?.sessionId) return;
  state.detailReturnTab = state.centerTab;
  state.viewMode = "benchmark-cell";
  state.centerTab = "benchmarks";
  localStorage.setItem(CENTER_TAB_KEY, state.centerTab);
  openBenchmarkTranscript(transcript);
}

/// Open the Skills view (a Chat-tab overlay). Remembers the tab it was
/// opened from so Back restores it — same contract as the benchmark drill-ins
///; the gear menu works on every tab, and Back must not dump the
/// operator onto Chat when they came from Benchmarks.
export function showSkillsView() {
  state.detailReturnTab = state.centerTab;
  state.viewMode = "skills";
  state.centerTab = "chat";
  requestRender();
}
