// Barrel for the render/ module tree. Consumers (main.js, actions.js, and the
// test files) import from "./render.js" exactly as before; this file just
// re-exports the public surface assembled from the feature modules under
// render/. The split exists to keep each concern in its own file — see
// render/_internal.js for the shared primitives (modals, toasts, focus
// snapshot) that the feature modules build on.

// Shared primitives + global UI surfaces.
export { showToast, renderErrorBanner, showModal, closeModal, pushModalLayer, beginModalLoad, modalLoadAlive, simpleModal, confirmModal, modalHead, modalLoadError, settingsCard, popPendingConfirm, appSettingsMenu, renderContextMenu, moreToolsModal, exportModal, threadMenuItems, projectGroupMenuItems, benchmarkRunMenuItems, benchmarkDefinitionMenuItems, skillMenuItems, menuItemButton, renderMenuTree, flattenMenuItems, patch, sweepTranscriptDetails } from "./render/_internal.js";

// Docked activity rail + primary sidebar + always-visible window footer.
export { renderSidebar, renderActivityRail } from "./render/nav.js";
export { renderFooter } from "./render/footer.js";

// Embedded terminal panel chrome (the xterm viewport lives in src/terminal.js,
// outside the render cycle). Renders the header bar + resize handle only.
export { renderTerminal } from "./render/terminal.js";

// Center pane: chat transcript/composer + the Chat/Benchmarks/Skills router.
// renderTranscript is the transcript-SCOPED paint the streaming delta path
// drives (streaming text never re-diffs the composer/shell — see
// state/streaming.js's scope split).
export { renderChat, renderTranscript, renderCellTranscriptPane, chatHeader, chatTitleTooltip, workspaceChip, syncComposerSendState, focusComposerIfIdle, pinTranscriptToBottom, jumpToTop, loadHistoryGap, releaseTranscriptPin, COMPOSER_MAX_HEIGHT } from "./render/chat.js";

// Grug Swarm surfaces: composer toggle chip, swarm hint, live wave-progress
// banner, the post-completion summary card, and the Swarm settings modal.
export { agentsPill, swarmHint, swarmBanner, swarmSettingsModal, replaySwarmSettingsModal } from "./render/swarm.js";

// Brain Router (Auto mode) surfaces: the live decision banner, the Auto
// settings modal (engine + cohort), and the composer Auto-mode hint bar.
export { routerBanner, autoSettingsModal, engineDescription, replayAutoSettingsModal } from "./render/router.js";

// Floating-window chrome — the generic "model window" template shared by the
// non-modal overlay surfaces (Command Center, Context). See
// render/float-window.js.
export { floatWindowChrome } from "./render/float-window.js";
export {
  swarmActivityWindow,
  swarmWindowBody,
  boardPin,
  handleSwarmBoardScroll,
  autoscrollSwarmBoard,
} from "./render/swarm-window.js";

// Chat-run subagents (Grug Agents): the compact strip above the transcript
// and the child-card float window — chat delegation surfaces outside the
// swarm banner. See render/swarm.js.
export { chatSubagentsStrip } from "./render/swarm.js";

// Command Center: the cross-session in-flight view, rendered as a floating,
// draggable/resizable/pinnable "model window" (agent chips, session
// click-through, pause/resume/cancel controls). See render/command-center.js.
export { commandCenterWindow, commandCenterPanel } from "./render/command-center.js";

// The per-run usage drill-down (Analytics → Recent runs → a run): its identity,
// the transcript's own durable usage line, and the per-call rows behind it. See
// render/run-cost.js.
export { runCostModal, runCostLoading, runCostError } from "./render/run-cost.js";

// Benchmark surfaces: scorecard detail, comparison table, the Benchmark Lab panel.
export { taskResultRow, runCardActions, renderBenchmarkDetail, renderBenchmarkDefinition, renderComparisonView, benchmarkPanel, definitionCardActions, scoringDescription, taskFactsTrail, fixtureDescription } from "./render/benchmarks/index.js";

// Provider config: add/edit modal + form, model discovery, settings, gateway settings.
export {
  providerPreset,
  presetDefaults,
  modelOptions,
  providerModal,
  replayProviderModal,
  connectionModal,
  settingsModal,
  providerForm,
  fillSystemPromptSelect,
  selectedSystemPromptIds,
  resetSystemPromptSelection,
  previewPromptForm,
  scheduleModelDiscovery,
  applyProviderPreset,
  prefillContextWindow,
  discoverModels,
  saveProvider,
  saveConnection,
  connectChatGpt,
  refreshChatGptAuthStatus,
  scheduleChatGptStatusRefresh,
  archiveInsteadButton,
} from "./render/providers.js";

// Skill + session modals.
export { skillModal, skillViewModal, skillImportModal, archiveModal, shortcutsModal } from "./render/modals-skills.js";
export { mcpModal } from "./render/mcp.js";

// About dialog (product info + third-party license disclosure).
export { aboutModal } from "./render/about.js";

// Benchmark authoring editor.
export { benchmarkModal, starterContent, benchmarkTaskField, commandPolicyRow, verificationCommandRow, updateBenchmarkTaskCount, createBenchmark, applyDraftToForm, taskToEditorSeed, definitionToEditorSeed, uniqueCopyId, gradingNote, gradingTruth, otherScoringRules, verificationNote, capabilitiesSummary, isListScoringRule, scoringPayload } from "./render/editor.js";

// Benchmark run wizard.
export {
  runWizardModal,
  launchBenchmark,
  defaultWizardTemperature,
  defaultWizardSamples,
} from "./render/wizard.js";
export { pierTargetModal } from "./render/pier-target.js";

// Messaging helpers.
export { attachFiles, pollSessionTitle } from "./render/messaging.js";

// Project Explorer: the side panel's Explorer/file/review/activity
// content builders. The panel chrome + dispatch live in render/side-panel.js.
export { renderExplorerTree, explorerPanelBody, fileViewerBody, reviewPanelBody } from "./render/project.js";

// The generic side panel — tabbed right dock over SIDE_PANEL_TYPES: tab
// strip, Open-tab launcher, launcher grid, whole-panel float. Content comes
// from project.js/canvas.js; live content mounts from src/canvas.js after
// the patch (terminal pattern; morphdom diffs chrome only).
export { renderSidePanel, sidePanelDockHtml, sidePanelFloatWindow, renderPanelEdgeRail } from "./render/side-panel.js";

// Canvas tab content — the browser toolbar and the per-session canvas tab
// strip.
export { canvasPanelBody, canvasKindIcon } from "./render/canvas.js";

// Context-usage shared math + parts: the 5-category grouping over GET
// /context, the donut's conic-gradient stops, and the cache-hit line.
export { contextCategories, donutStops, cacheHitLine, cacheHitRateText, windowUsageView, compactionFloorTokens } from "./render/context.js";

// Context floating window — the single context-usage surface (donut ring +
// category rows + cache/session/model stats) with a live 5s refresh while
// open. Toggled by the header context meter and the composer gauge icon.
export {
  contextFloatWindow,
  contextWindowBody,
  contextWindowIcon,
  toggleContextWindow,
  openContextWindow,
  closeContextWindow,
  refreshContextWindow,
  startContextWindowRefresh,
  stopContextWindowRefresh,
} from "./render/context-window.js";

// Progress HUD — the floating todo-checklist window (the plan strip's
// disclosure promoted to a pinnable overlay). Auto-opens on the first todos
// update of a viewed run (settings-gated); the plan strip's summary row
// toggles it. See render/progress-window.js.
export { progressFloatWindow, progressWindowBody } from "./render/progress-window.js";

// Per-session generation-settings modal (Session Settings… in the chat header
// overflow menu). Cascades session → provider config → default.
export { sessionSettingsModal, SETTING_DEFS } from "./render/session-settings.js";

// Operator checkpoint surface — the desktop sibling of
// `oxagent sessions checkpoints` / `checkpoint-restore`. Lists shadow-git
// snapshots (hash + reason) with a destructive restore action. See
// render/checkpoints.js.
export { checkpointsModal, lastCheckpointsState } from "./render/checkpoints.js";

// Operator consult surface — the desktop sibling of
// `oxagent sessions consults` and the `/consult` slash read. Lists the
// session's Big-Brain reach-ups (answer, profile, cost, status). See
// render/consults.js.
export { consultsModal } from "./render/consults.js";
export { feedbackModal } from "./render/feedback.js";
export { systemPromptModal } from "./render/system-prompt.js";
export { approvedPrefixesModal } from "./render/approved-prefixes.js";
export { guidanceModal } from "./render/guidance.js";

// Scheduled-tasks operator surface — the desktop sibling of the gateway's
// `/schedules` routes (list/create/enable/delete), which had no bundled-client
// Path before. See render/schedules.js.
export { schedulesModal } from "./render/schedules.js";

// Session-inbox operator surface — the desktop sibling of the work state's
// `inbox` read + the DELETE /inbox/:item_id dismiss. See
// render/inbox.js.
export { inboxModal } from "./render/inbox.js";

// Project-memory operator surface — the desktop sibling of
// `oxagent sessions memory` / `memory-clear`. A viewer/editor for the
// model-curated `.oxagent/project-memory.md`. See render/project-memory.js.
export {
  projectMemoryModal,
  resetMemoryDraft,
  memoryDraftValue,
} from "./render/project-memory.js";

// Slash-command autocomplete: the catalog mirrors the backend's
// runtime::slash::help_text() command list; the controller renders an imperative
// dropdown (typing `/` in the composer opens it). See render/slash-commands.js.
export {
  SLASH_COMMANDS,
  filterSlashCommands,
  slashQueryForDraft,
  openSlashAutocomplete,
  closeSlashAutocomplete,
  slashAutocompleteOpen,
  moveSlashActive,
  acceptSlashCompletion,
  slashDraftIsComplete,
  slashAutocompleteClick,
  slashComposeMode,
  slashArmForRow,
  slashCommandIsWholeDraft,
  activeSlashRow,
} from "./render/slash-commands.js";

// @-file-mention autocomplete: the `@` picker over the
// workspace file index (GET /project/files). Acceptance completes the
// `@path` token and stages the file as an attachment. See
// render/file-mentions.js.
export {
  mentionQueryForDraft,
  filterFileMentions,
  openFileMentionAutocomplete,
  closeFileMentionAutocomplete,
  fileMentionAutocompleteOpen,
  moveFileMentionActive,
  acceptFileMention,
  fileMentionClick,
} from "./render/file-mentions.js";

// Global prompt drafts: the `#`-triggered composer picker over the gateway's
// /api/v1/prompt-drafts list (acceptance replaces the token with the draft
// body) plus the Drafts modal (browse/filter/use/edit/delete/save-current).
// See render/prompt-drafts.js.
export {
  draftQueryForDraft,
  filterPromptDrafts,
  groupPromptDrafts,
  togglePromptDraftGrouping,
  openDraftAutocomplete,
  closeDraftAutocomplete,
  draftAutocompleteOpen,
  moveDraftActive,
  acceptDraftCompletion,
  draftAutocompleteClick,
  invalidatePromptDraftCache,
  insertPromptDraftBody,
  promptDraftsModal,
  renderPromptDraftList,
  lastPromptDraftsState,
  resetPromptDraftModalState,
  freshDraftEditor,
  setPromptDraftEditor,
  setPromptDraftFilter,
} from "./render/prompt-drafts.js";
export {
  openPairPhoneModal,
  armPairing,
  cancelPairing,
  pairBrowserLink,
  pairingQrSvg,
  pickPairHost,
  rotatePairingToken,
  startBroadcast,
  stopBroadcast,
} from "./render/pair-phone.js";
