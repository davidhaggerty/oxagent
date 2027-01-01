// Barrel for the state/ module tree. Consumers (main.js, actions.js, api.js,
// the render/ modules, and the test files) import from "./state.js" exactly as
// before; this file re-exports the public surface assembled from the modules
// under state/. The split separates four concerns that had accreted in one
// 428-line file: the state singleton + DOM bindings (core), pure
// string/number formatters (format), benchmark-derived selectors
// (benchmarks), and the render-scheduling/change-detection machinery
// (render-scheduling).

// State singleton, localStorage init/migration, DOM element bindings, theme,
// and the thin live-slice accessors.
export {
  state,
  app,
  DEFAULT_BASE_URL,
  activityRail,
  sidebar,
  chat,
  footer,
  modal,
  modalContent,
  inspector,
  terminalPanel,
  storedJson,
  applyBlurHeavy,
  applyTheme,
  resolvedTheme,
  applyAccent,
  applyCodeTheme,
  applyDensity,
  applyUiScale,
  stepUiScale,
  resetUiScale,
  uiScaleLimits,
  UI_SCALE_MIN,
  UI_SCALE_MAX,
  applyCanvasEnabled,
  applyProgressHud,
  applyAnimations,
  applyVerboseToolRows,
  applyToolRowGroups,
  applyFullAccessDefault,
  applyCompletionSound,
  applySendWhileRunning,
  midRunSendBehavior,
  alternateMidRunSendBehavior,
  applyMute,
  selectedSession,
  currentDraft,
  getAgentsMode,
  setAgentsMode,
  getSwarmLaunchArmed,
  setSwarmLaunchArmed,
  getPickerAuto,
  setPickerAuto,
  getComposingSlashCommand,
  getComposingSlashLabel,
  setComposingSlashCommand,
  getPlanMode,
  setPlanModeMirror,
  getFullAccess,
  setFullAccessMirror,
  agents,
  providers,
  valueOf,
  isSending,
  selectedAgentId,
  effectiveAgentId,
  rememberAgentSelection,
} from "./state/core.js";

// Pure formatting + display helpers (escapers, date/duration/token formatters,
// status classification, HTML-fragment builders).
export {
  esc,
  endpointLabel,
  lines,
  dateText,
  chatTimeText,
  profileLabel,
  modelDetail,
  railTimeText,
  dateTimeText,
  fullInstantText,
  humanDuration,
  durationMsText,
  documentTitle,
  formatDecodeRate,
  decodeCoverageClause,
  formatBytes,
  formatTokens,
  statusClass,
  scoreBand,
  truncateText,
  agentUsable,
  providerHealthy,
  offeredProviders,
  archivedProviderIds,
  projectGroupLabel,
  pill,
  metric,
  empty,
  formData,
  slug,
  isUuid,
  freshThreadTitle,
} from "./state/format.js";

// Benchmark-derived selectors: failure classification, hidden-run visibility,
// and the progress/ETA/now-running descriptors.
export {
  failureClass,
  failureLabel,
  isPendingReview,
  pendingReviewCount,
  persistHiddenRuns,
  persistCollapsedGroups,
  persistPinnedProjects,
  isBenchmarkRunHidden,
  visibleBenchmarkRuns,
  selectedBenchmarkDefinition,
  definitionTaskFor,
  definitionHasRuns,
  runModel,
  runIdentity,
  cellRunLabel,
  selectedBenchmarkRun,
  benchmarkTaskComparisonRuns,
  groupByBenchmarkModel,
  benchmarkTaskCount,
  benchmarkMeanTaskMs,
  benchmarkEta,
  benchmarkMatrix,
  benchmarkCellSession,
  benchmarkLiveSummary,
} from "./state/benchmarks.js";

// Analytics-derived selectors + the pivot explorer's query state. The dimension
// /metric/chart-type option lists are kept in sync with the backend's
// PIVOT_DIMENSIONS/PIVOT_METRICS (crates/shared/src/api.rs).
export {
  USAGE_TREND_WINDOWS,
  setUsageTrendWindow,
  PIVOT_DIMENSIONS,
  PIVOT_METRICS,
  PIVOT_CHART_TYPES,
  PIVOT_FILTER_KEYS,
  pivotActiveFilters,
  isProportionMetric,
  drillFilterKeyForDimension,
  setAnalyticsTab,
  setAnalyticsView,
  setPivotGroupBy,
  setPivotMetric,
  setPivotChartType,
  setPivotFilter,
  clearPivotFilter,
  clearPivotFilters,
} from "./state/analytics.js";

// Render scheduling: debounce + the change-detection signature that lets
// background refreshes skip no-op re-renders, plus the paint paths — the
// full-app render, the transcript- and chat-scoped renders streaming drives,
// and the rail-scoped render background session ticks drive.
export {
  debounce,
  renderSignature,
  hasRenderableChanges,
  markRendered,
  maybeRender,
  railScopedChangesPending,
  setRenderCallback,
  requestRender,
  setTranscriptRenderCallback,
  requestTranscriptRender,
  setBenchTranscriptRenderCallback,
  requestBenchTranscriptRender,
  setChatRenderCallback,
  requestChatRender,
  setSessionRenderCallback,
  requestSessionRender,
  setSidebarRenderCallback,
  requestSidebarRender,
  beginFloatGesture,
  endFloatGesture,
} from "./state/render-scheduling.js";

// The rail's completion settle: the brief window in which a thread row carries
// the class that washes once when its run stops.
export {
  noteRunSettled,
  threadJustSettled,
  runSettledSig,
  clearRunSettledForTest,
} from "./state/run-settled.js";

// Context usage: the ONE session-scoped frame the header meter, the composer
// ring, and the Context window all read, plus the read/write paths that keep
// it true across compactions and mid-session model switches.
export {
  contextFrame,
  contextReport,
  applyContextPressure,
  reconcileContextFrame,
  noteContextModelChanged,
  watchContextFrame,
  unwatchContextFrame,
  resetContextStoreForTest,
} from "./state/context-usage.js";

// Model-picker favorites: the localStorage-backed ordered id list the
// picker's Favorites section and row pin buttons read and write.
export { modelFavoriteIds, isModelFavorite, toggleModelFavorite } from "./state/model-favorites.js";

// Streaming chat client: drives the live assistant turn from the Tauri
// stream_chat channel through a throttled state reducer. Threads stream in
// parallel — `streamFor`/`clearStream`/`anyStreamActive` are the cross-thread
// map API; `state.streaming` stays the view-scoped read model.
export { isStreaming, streamFor, clearStream, anyStreamActive, streamError, hasStreamedText, restoreComposerWords, streamSend, streamStop, cancelActiveRun, retryLastStream, regenerateAnswer, continueLastStream, CONTINUE_PROMPT, dismissStreamError, queuedMessages, queueMessage, removeQueuedMessage, syncQueuedDraft, drainQueuedWhenIdle, approvalsForSession, attachActiveRun } from "./state/streaming.js";

// Grug Swarm client: the per-session delegation dials + the live
// wave-progress reducer driving the swarm banner above the chat transcript.
export {
  swarmWorkerCount,
  setSwarmWorkerCount,
  swarmApprovalPolicy,
  setSwarmApprovalPolicy,
  swarmChildSandbox,
  setSwarmChildSandbox,
  swarmApplyPolicy,
  setSwarmApplyPolicy,
  swarmWorkerRoster,
  setSwarmWorkerRoster,
  grugRosterMirror,
  setGrugRosterMirror,
  grugSurface,
  swarmWorkerReasoningFor,
  setSwarmWorkerReasoning,
  setSwarmWorkerReasoningMap,
  swarmWorkerReasoningPayload,
  crewPayloadForSession,
  approvalPolicyDescription,
  isSwarmActive,
  swarmForSession,
  launchSwarm,
  swarmStop,
  clearSwarm,
  toggleSwarmActivity,
  handleSwarmEvent,
  toggleChildExpand,
  retryChildReceipt,
  childSessionsFor,
  postWaveNote,
} from "./state/swarm.js";

// Brain Router (Auto mode) client: the live decision + status reducer driving
// the Auto banner above the chat transcript.
export {
  isRouterActive,
  routerForSession,
  launchRouter,
  cancelRouter,
  clearRouter,
  handleRouterEvent,
  loadRouterHistory,
} from "./state/router.js";

// Canvas panel state: the durable per-session tab list behind the right-dock
// Canvas surface (content viewport is mounted imperatively — see canvas.js).
export {
  activeCanvasTab,
  canvasHasTabs,
  openCanvas,
  closeCanvas,
  canvasTabOpen,
  selectCanvasTab,
  setCanvasViewportWidth,
  navigateCanvasTab,
  openFileInCanvas,
  openUrlInCanvas,
  floatCanvas,
  unsetCanvasFloat,
  loadCanvasTabs,
  handleCanvasActivity,
  canvasSessionChanged,
  pruneCanvasContent,
  registerCanvasContentLifecycle,
  canvasWaitingFor,
  probeOrReloadCanvasTab,
  retryCanvasWait,
  canvasNavState,
  canvasNavBack,
  canvasNavForward,
  isPreviewTab,
} from "./state/canvas.js";

// Side panel: the tabbed right dock over the SIDE_PANEL_TYPES registry —
// open/focus/close tabs, the whole-panel float, the launcher menu slot.
export {
  SIDE_PANEL_TYPES,
  activeSidePanelTab,
  sidePanelTabByType,
  sidePanelVisible,
  openSidePanel,
  openSidePanelTab,
  activateSidePanelTab,
  closeSidePanelTab,
  closeSidePanel,
  floatSidePanel,
  returnSidePanelToDock,
  unsetSidePanelFloat,
} from "./state/side-panel.js";

// Navigation model: the single owner of center-pane routing transitions.
export {
  setCenterTab,
  backLabel,
  exitDetailView,
  openBenchmarkDetail,
  openBenchmarkDefinition,
  openComparison,
  openArtifactGallery,
  openBenchmarkCell,
  showSkillsView,
} from "./state/nav.js";

// The Bench pane's cell transcript: history read, live stream attach, and the
// watch poll that ends both. Session-scoped — it never touches `state.streaming`.
export {
  openBenchmarkTranscript,
  closeBenchmarkTranscript,
  readBenchmarkTranscript,
  benchTranscriptStream,
  stopBenchTranscriptWatch,
  isWatchingBenchmarkTranscript,
} from "./state/bench-transcript.js";

// Floating-window registry: the shared open/pin/geometry lifecycle for every
// non-modal overlay surface (Command Center, Context).
export {
  FLOAT_WINDOW_CONFIG,
  floatWindowConfig,
  persistFloatWindow,
  openFloatWindow,
  closeFloatWindow,
  toggleFloatWindow,
  toggleFloatWindowPin,
  toggleFloatWindowMinimized,
  setFloatWindowGeometry,
  raiseFloatWindow,
  topmostUnpinnedFloatWindow,
  unpinnedFloatWindows,
  anyFloatWindowOpen,
} from "./state/float.js";
