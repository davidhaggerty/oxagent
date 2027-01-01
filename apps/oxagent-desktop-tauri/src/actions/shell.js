// Shell-domain click handlers: theme, sidebar rail, the overflow/card/context
// menus, center-tab switching, error dismissal, modal close, the in-app
// updater, and provider/settings chrome. These are the app-shell affordances
// that don't belong to sessions, benchmarks, or skills. Each handler receives
// { event, target, sessionId }; the registry in actions.js dispatches by name.

import {
  state,
  modal,
  formatBytes,
  applyBlurHeavy,
  applyFullAccessDefault,
  applyTheme,
  applyAccent,
  applyCodeTheme,
  applyDensity,
  stepUiScale,
  resetUiScale,
  uiScaleLimits,
  applyCanvasEnabled,
  applyProgressHud,
  applyAnimations,
  applyVerboseToolRows,
  applyToolRowGroups,
  applyCompletionSound,
  applySendWhileRunning,
  applyMute,
  persistCollapsedGroups,
  persistPinnedProjects,
  selectedAgentId,
  selectedSession,
  esc,
  providers,
  requestRender,
  setCenterTab,
  setAnalyticsTab,
  setAnalyticsView,
  setUsageTrendWindow,
  setPivotGroupBy,
  setPivotMetric,
  setPivotChartType,
  setPivotFilter,
  clearPivotFilter,
  clearPivotFilters,
  isStreaming,
  anyStreamActive,
  dismissStreamError,
  isSwarmActive,
  isRouterActive,
  setFullAccessMirror,
} from "../state.js";
import { closeCanvas } from "../state/canvas.js";
import { writeClipboardText } from "../lib/clipboard-write.js";
import { dismissGatewayDown } from "../state/gateway-health.js";
import { playRunSound } from "../state/sounds.js";
import { mutate, gateway, loadAnalyticsTab, loadBenchmarkAnalytics, loadAgentAnalytics, loadAnalyticsRuns, loadRunCost, loadUsageStats, loadPivot, loadBrainRouterSettings, loadRecoverySettings, loadConsultSettings, loadMemorySettings, loadAgentLoopSettings, saveConfigFile, loadCore, purgeMemory, setRecoveryProfile, setPersona, refreshAll, retryLastFailed, getSessionSettings, patchSessionSetting, getFullAccessState, setFullAccess, deriveFullAccess, refreshSwarmSettings, refreshSwarmCrews, refreshWorkspaceGitState, setAutonomous, setRoster, loadSupporting } from "../api.js";
import { mountChart, disposeChart, disposeAllCharts } from "../render/chart.js";
import {
  kickAllDevices,
  kickDevice,
  disconnectClient,
  openPairPhoneModal,
  armPairing,
  cancelPairing,
  pickPairHost,
  purgeRevokedDevices,
  rotatePairingToken,
  savePairAddress,
  startBroadcast,
  stopBroadcast,
  togglePairAddress,
  togglePairTls,
} from "../render/pair-phone.js";
import { enablePushNotifications, syncMuteToServiceWorker } from "../web/push.js";
import { connectChatGpt, signOutChatGpt, scheduleChatGptStatusRefresh, personaEditorModal } from "../render/providers.js";
import { openTerminal, closeTerminal, fitTerminal, clearTerminalReset } from "../terminal.js";
import { hapticTick } from "../lib/haptics.js";
import { invoke, Channel } from "@tauri-apps/api/core";
import {
  renderChat,
  renderSidebar,
  pinTranscriptToBottom,
  jumpToTop,
  loadHistoryGap,
  confirmModal,
  closeModal,
  showModal,
  modalHead,
  beginModalLoad,
  modalLoadAlive,
  pushModalLayer,
  settingsModal,
  moreToolsModal,
  exportModal,
  autoSettingsModal,
  swarmSettingsModal,
  replayAutoSettingsModal,
  replaySwarmSettingsModal,
  discoverModels,
  providerModal,
  replayProviderModal,
  sessionSettingsModal,
  SETTING_DEFS,
  aboutModal,
  shortcutsModal,
  showToast,
  archiveInsteadButton,
  patch,
  sweepTranscriptDetails,
  modalLoadError,
  runCostModal,
  runCostLoading,
  runCostError,
} from "../render.js";
import { closeModalGuarded, checkForUpdatesFlow, persistDraftDebounced, overflowMenuTriggerSelector, focusOverflowMenuFirstItem, restoreOverflowMenuFocus, pushSettingsReturnLayer } from "./_internal.js";

function render() {
  requestRender();
}

// The consent copy distinguishes routine actions from one-time approvals
// that still apply in Full Access.
const FULL_ACCESS_GRANTS = [
  "Shell commands run unsandboxed on the host as the operator, with the operator's real Git/SSH/GitHub credentials, including commands not in the command policy.",
  "Ordinary file writes run without approval prompts. Built-in changes to standing instructions and project memory still need one-time approval.",
  "Network access is available. Built-in web requests with custom headers, private access enabled, or a configured approval requirement still ask.",
  "Swarm artifact applies (swarm_apply) run without a stop — the structural dirty-tree and base-drift guards stay.",
  "In a headless run, a proposed plan auto-approves and execution proceeds.",
  "Landing commits (git commit, git push, git tag) still float an approval — the land gate — unless security.allow_full_access_land is set or a command grant covers them.",
];

// The modal's confirm action: write both overrides, then re-derive the
// mirror from server truth (falling back to the requested state if the
// re-read fails so the pill never shows a stale lie longer than one load).
async function applyFullAccess(sessionId, enable) {
  try {
    await setFullAccess(sessionId, enable);
  } catch (err) {
    showToast(`Couldn't ${enable ? "enable" : "disable"} Full Access: ${esc(String(err?.message ?? err))}`, "error");
    return;
  }
  try {
    const fullAccess = await getFullAccessState(sessionId);
    state.sessionSettings = { ...(state.sessionSettings || {}), ...fullAccess.settings };
    setFullAccessMirror(fullAccess.active, sessionId);
  } catch {
    setFullAccessMirror(enable, sessionId);
  }
  requestRender();
  showToast(
    enable
      ? "Full Access enabled — commands run unsandboxed with your credentials; writes and plans run without approval."
      : "Full Access disabled — the session falls back to the configured approval policy and sandbox mode.",
    enable ? "bad" : "good",
  );
}

// Keep the open Settings modal's Appearance / Chat-style / Interface-level
// segment highlights truthful after a click. The Settings modal isn't
// re-rendered on a theme, density, or ui-level change (showModal on an open
// dialog would steal focus from the clicked segment), so flip the .active
// class in place against live state.
function syncSettingsSegments() {
  const root = document.getElementById("modalContent");
  if (!root) return;
  const themeSeg = root.querySelector(".theme-segment");
  if (themeSeg) {
    for (const btn of themeSeg.querySelectorAll("[data-theme]")) {
      const selected = btn.dataset.theme === state.theme;
      btn.classList.toggle("active", selected);
      btn.setAttribute("aria-pressed", String(selected));
    }
  }
  const blurSeg = root.querySelector('[data-action="set-blur-heavy"]');
  if (blurSeg) {
    const group = blurSeg.closest("[role=group]") || root;
    for (const btn of group.querySelectorAll('[data-action="set-blur-heavy"]')) {
      const selected = (btn.dataset.blurHeavy === "1") === state.blurHeavy;
      btn.classList.toggle("active", selected);
      btn.setAttribute("aria-pressed", String(selected));
    }
  }
  const swatches = root.querySelector(".accent-swatches");
  if (swatches) {
    for (const btn of swatches.querySelectorAll("[data-accent]")) {
      btn.setAttribute("aria-pressed", String(btn.dataset.accent === state.accent));
    }
    // The color well is the "custom" family's own control: it shows the picked
    // value and lights up while custom is the active accent.
    const well = swatches.querySelector(".accent-custom-input");
    if (well) {
      well.value = state.accentCustom;
      well.toggleAttribute("data-active", state.accent === "custom");
    }
  }
  const codeThemeChips = root.querySelector(".code-theme-picker");
  if (codeThemeChips) {
    for (const btn of codeThemeChips.querySelectorAll("[data-code-theme]")) {
      btn.setAttribute("aria-pressed", String(btn.dataset.codeTheme === state.codeTheme));
    }
  }
  const densitySeg = root.querySelector(".density-segment");
  if (densitySeg) {
    for (const btn of densitySeg.querySelectorAll("[data-density]")) {
      btn.classList.toggle("active", btn.dataset.density === state.density);
    }
  }
  // The zoom stepper. It owns no segment to re-highlight, so the live percent
  // is the whole in-modal acknowledgment — and each button greys out at the
  // end it would step past, so the clamp is visible rather than a dead press.
  const zoomControl = root.querySelector(".ui-scale-control");
  if (zoomControl) {
    const value = zoomControl.querySelector(".ui-scale-value");
    if (value) value.textContent = `${Math.round(state.uiScale * 100)}%`;
    const ends = uiScaleLimits();
    for (const btn of zoomControl.querySelectorAll("[data-scale]")) {
      btn.disabled = ends[btn.dataset.scale] === true;
    }
  }
  const canvasSeg = root.querySelector(".canvas-segment");
  if (canvasSeg) {
    for (const btn of canvasSeg.querySelectorAll("[data-enabled]")) {
      btn.classList.toggle("active", (btn.dataset.enabled === "on") === state.canvasEnabled);
    }
  }
  const hudSeg = root.querySelector(".progress-hud-segment");
  if (hudSeg) {
    for (const btn of hudSeg.querySelectorAll("[data-mode]")) {
      btn.classList.toggle("active", btn.dataset.mode === state.progressHud);
    }
  }
  const animSeg = root.querySelector(".animations-segment");
  if (animSeg) {
    for (const btn of animSeg.querySelectorAll("[data-enabled]")) {
      btn.classList.toggle("active", (btn.dataset.enabled === "on") === state.animations);
    }
  }
  const verboseSeg = root.querySelector(".verbose-tool-rows-segment");
  if (verboseSeg) {
    for (const btn of verboseSeg.querySelectorAll("[data-enabled]")) {
      btn.classList.toggle("active", (btn.dataset.enabled === "on") === state.verboseToolRows);
      btn.setAttribute("aria-pressed", String((btn.dataset.enabled === "on") === state.verboseToolRows));
    }
  }
  const groupSeg = root.querySelector(".tool-row-groups-segment");
  if (groupSeg) {
    for (const btn of groupSeg.querySelectorAll("[data-enabled]")) {
      btn.classList.toggle("active", (btn.dataset.enabled === "on") === state.toolRowGroups);
      btn.setAttribute("aria-pressed", String((btn.dataset.enabled === "on") === state.toolRowGroups));
    }
  }
  const sendSeg = root.querySelector(".send-while-running-segment");
  if (sendSeg) {
    for (const btn of sendSeg.querySelectorAll("[data-mode]")) {
      const selected = btn.dataset.mode === state.sendWhileRunning;
      btn.classList.toggle("active", selected);
      btn.setAttribute("aria-pressed", String(selected));
    }
  }
  const muteSeg = root.querySelector(".mute-segment");
  if (muteSeg) {
    for (const btn of muteSeg.querySelectorAll("[data-enabled]")) {
      const selected = (btn.dataset.enabled === "on") === state.muted;
      btn.classList.toggle("active", selected);
      btn.setAttribute("aria-pressed", String(selected));
    }
  }
  const completionSoundSeg = root.querySelector(".completion-sound-segment");
  if (completionSoundSeg) {
    for (const btn of completionSoundSeg.querySelectorAll("[data-mode]")) {
      const selected = btn.dataset.mode === state.completionSound;
      btn.classList.toggle("active", selected);
      btn.setAttribute("aria-pressed", String(selected));
    }
  }
}

// How many animation frames a chart mount may wait for its host (and for the
// lazily-imported Chart.js chunk) before giving up. ~8 frames is ~130 ms: long
// enough to cover a pending render and the chunk's first evaluation, short
// enough that a view the operator already left is never kept alive by retries.
const CHART_MOUNT_ATTEMPTS = 8;

// Re-fetch the pivot for the current query, render, then mount the chart into
// the stable host div. The chart only mounts for non-table chart types; the
// table view is pure HTML and needs no canvas. A failed load still renders so
// the inline error + retry shows.
function runPivotAndMount() {
  // loadPivot queues the "Running pivot…" paint itself, so the only render this
  // needs is the one that lands the response — a leading render() here bought a
  // third full-document diff per interaction.
  loadPivot()
    .then(() => {
      render();
      mountPivotChartSoon();
    })
    .catch(() => render());
}

// Mount (or update) the Chart.js chart from the current pivot data. Reads
// state.pivot directly so a chart-type toggle with unchanged data remounts
// without a refetch. Resolves true when a chart is actually mounted; false when
// there is no data, the host isn't in the DOM yet, or a dispose invalidated the
// pending lazy import — the caller retries those.
function mountPivotChart() {
  const p = state.pivot;
  if (!p.data?.rows?.length || p.chartType === "table") {
    // No host is rendered for zero rows or the table view, so any chart left in
    // the registry is pointing at a detached canvas — dispose it so a later
    // mount doesn't try to update a zombie (which would keep the chart blank).
    disposeChart("pivotChartHost");
    return Promise.resolve(false);
  }
  // For the time dimension, draw in chronological order so the line chart
  // reads left-to-right as a trend (the backend sorts by metric value, which
  // is correct for every other dimension). Mirrors the table sort in
  // render/analytics.js pivotBody.
  const rows = p.data.group_by === "started_at_day"
    ? [...p.data.rows].sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0))
    : p.data.rows;
  return mountChart("pivotChartHost", p.chartType, rows, p.data.group_by, p.data.metric);
}

// Mount after the frame the render lands in, and keep retrying while the mount
// reports "not yet". One frame is not a guarantee: the first mount of the
// session also waits on the ~205 kb Chart.js chunk, and a dispose or a second
// render inside that window invalidates it — a blank host with no retry stays
// blank until the operator leaves the tab and comes back. Bounded, so a view
// the operator already left stops scheduling instead of looping.
function mountPivotChartSoon(attempt = 0) {
  // The table view renders no chart host at all; dispose rather than schedule a
  // mount that can only fail.
  if (state.pivot.chartType === "table") {
    disposeChart("pivotChartHost");
    return;
  }
  requestAnimationFrame(() => {
    mountPivotChart()
      .then((mounted) => {
        if (!mounted && attempt + 1 < CHART_MOUNT_ATTEMPTS) mountPivotChartSoon(attempt + 1);
      })
      .catch(() => {});
  });
}

// Serialize a pivot response to CSV or JSON for the export action. CSV includes
// the group key, value, count, and (for pass_rate) the CI bounds.
function serializePivot(data, format) {
  if (format === "json") return JSON.stringify(data, null, 2);
  const header = ["key", "value", "count"];
  if (data.metric === "pass_rate") header.push("ci_low", "ci_high");
  const rows = data.rows.map((r) => {
    const cells = [csvCell(r.key), String(r.value), String(r.count)];
    if (data.metric === "pass_rate") cells.push(String(r.ci_low ?? ""), String(r.ci_high ?? ""));
    return cells.join(",");
  });
  return [header.join(","), ...rows].join("\n");
}

// Minimal CSV cell quoting: wrap in quotes and double any embedded quotes.
function csvCell(s) {
  const str = String(s);
  return /[",\n]/.test(str) ? `"${str.replace(/"/g, '""')}"` : str;
}

// Read the Auto settings <form> and build the PATCH body for
// /api/v1/brain-router-settings. We walk the live DOM (not FormData) because
// the cohort is a table of rows: each row has an include checkbox, a priority
// range, and an exec checkbox, all keyed by data-agent. FormData collapses
// same-named fields into the first value, so it can't represent the cohort.
//
// Returns the partial PATCH body — only fields the user can edit are sent.
export function autoSettingsBodyFromForm(form) {
  const fd = new FormData(form);
  const engine = fd.get("engine");
  const routerModelRaw = fd.get("router_model");
  const cohortLabelRaw = fd.get("cohort_label");
  const maxChars = Number(fd.get("max_message_chars"));

  // Walk the cohort rows. A row is included iff its checkbox is checked; the
  // priority range and exec checkbox always exist in the row whether or not
  // it's checked, so we read them by matching data-agent within the row.
  const rows = form.querySelectorAll(".auto-roster-row[data-agent]");
  const cohortMembers = [];
  rows.forEach((row) => {
    const name = row.dataset.agent;
    const includeBox = row.querySelector(`input[name="cohort-include"][value="${cssEscape(name)}"]`);
    if (!includeBox?.checked) return;
    const priority = Number(row.querySelector('input[name="cohort-priority"]')?.value ?? 0);
    const execBox = row.querySelector(`input[name="cohort-exec"][value="${cssEscape(name)}"]`);
    cohortMembers.push({
      name,
      priority: Number.isFinite(priority) ? priority : 0,
      execution_only: Boolean(execBox?.checked),
    });
  });

  const body = {
    engine: String(engine || "prompt"),
    prefer_local: Boolean(fd.get("prefer_local")),
    enabled: Boolean(fd.get("enabled")),
    max_message_chars: Number.isFinite(maxChars) && maxChars > 0 ? maxChars : 4000,
    cohort_members: cohortMembers,
  };
  // router_model is Option<Option<String>> on the backend: "" (empty string
  // from the select's "Default" option) → null (clear); otherwise the name.
  body.router_model = routerModelRaw ? String(routerModelRaw) : null;
  // cohort_label is Option<Option<String>>: empty input → null.
  body.cohort_label = cohortLabelRaw ? String(cohortLabelRaw) : null;
  return body;
}

// CSS.escape with a fallback for older engines (the test runner's happy-dom
// may not ship it). Escapes agent names so attribute selectors stay valid even
// with names containing characters like spaces or quotes.
function cssEscape(value) {
  if (typeof CSS !== "undefined" && typeof CSS.escape === "function") return CSS.escape(value);
  return String(value).replace(/[^a-zA-Z0-9_-]/g, (ch) => `\\${ch}`);
}

// Provider fix-links that drill in from a settings modal, keyed by the
// `data-return` attribute the link carries (naming the modal it lives in). The
// key is planned at render time by the surface itself; the handler only looks
// it up, so the renderers stay pure.
const MODAL_REPLAYS = {
  "auto-settings": replayAutoSettingsModal,
  "swarm-settings": replaySwarmSettingsModal,
};

/// Persist the session's failover roster (one PATCH per edit, whole-list
/// writes). Shared by the ⋯ popover's add/remove/clear roster handlers: each
/// optimistically moves the mirror, reverts + toasts on failure.
async function saveFailoverRoster(sessionId, roster) {
  const mirror = (state.failoverRosters ||= {});
  const previous = mirror[sessionId];
  mirror[sessionId] = { value: roster };
  requestRender();
  try {
    await setRoster(sessionId, roster.length ? roster : null);
  } catch (err) {
    if (previous) mirror[sessionId] = previous;
    else delete mirror[sessionId];
    showToast(`Couldn't save the roster: ${esc(String(err?.message ?? err))}`, "error");
  }
  requestRender();
}

// The run the cost drill-down is reading. Its error state's Retry button is
// built by the shared modalLoadError template, which carries no dataset, so the
// handler keeps the pending id to re-read the same run on the second attempt.
let pendingRunCostRunId = null;

export const clicks = {
  "dismiss-error"() {
    state.error = null;
    state.lastFailedOp = null;
    render();
  },
  "dismiss-stream-error"() {
    dismissStreamError(state.selectedSessionId);
    render();
  },
  // Retire the gateway-down surface for the rest of the outage. The gateway
  // stays down (the footer chip and every request keep saying so); only the
  // interruption ends, and the next outage paints again.
  "dismiss-gateway-down"() {
    dismissGatewayDown();
    render();
  },
  "retry-failed"() {
    // A failed retry re-renders the banner, replacing the button the user just
    // pressed — without a restore the keyboard user is dropped out of the
    // surface (measured in both schemes and both engines: BODY in Chromium,
    // SECTION in WebKit). Re-seat focus on the same control once the retry
    // settles; when the retry succeeded and the banner is gone, fall back to
    // the composer — never to the page. The re-render can land AFTER the op's
    // promise resolves, so the restore re-checks for a bounded window instead
    // of firing once and hoping.
    const fromBanner = Boolean(document.activeElement?.closest?.(".error-banner"));
    const restoreFocus = (attempt = 0) => {
      // Never steal focus the user has since placed somewhere real: restore only
      // while it is lost (body, or a non-interactive container the engine
      // parked it on after the patch replaced the pressed button).
      const current = document.activeElement;
      const lost = !current
        || current === document.body
        || !current.matches?.('button, input, textarea, select, a[href], summary, [tabindex], [contenteditable="true"]');
      if (lost) {
        const next = document.querySelector('.error-banner [data-action="retry-failed"]')
          || document.querySelector('textarea[data-input="draft"]');
        next?.focus?.({ preventScroll: true });
      }
      // Re-check across a bounded window rather than stopping at the first
      // success: WebKit can accept the focus and then drop it when the next
      // patch lands, so a one-shot restore measured as BODY/SECTION.
      if (attempt < 12) setTimeout(() => restoreFocus(attempt + 1), 120);
    };
    Promise.resolve(retryLastFailed())
      .catch(() => {})
      .finally(() => {
        if (fromBanner) restoreFocus();
      });
  },
  // Theme is set explicitly (Dark/Light segment in Settings → Basic) — the
  // gear's implicit toggle went away with the second gear slim.
  "set-theme"({ target }) {
    applyTheme(target.dataset.theme || "dark");
    syncSettingsSegments();
    render();
  },
  // Rich blur toggle (Settings → Appearance): pure client state — the 40px
  // material is a compositor budget decision (F-DP-31), persisted like the
  // theme and applied as a data attribute the CSS variable rules read.
  "set-blur-heavy"() {
    applyBlurHeavy(!state.blurHeavy);
    syncSettingsSegments();
    render();
  },
  // Accent picker (Settings → Appearance swatch row) — pure client state +
  // a data-accent stamp the CSS families key off; no gateway involvement.
  "set-accent"({ target }) {
    applyAccent(target.dataset.accent);
    syncSettingsSegments();
    render();
  },
  // Custom accent (Settings → Appearance color well). Unlike a preset swatch
  // there is no fixed family: applyAccent derives the whole set from the picked
  // hex and stamps it inline. Fired from the color input's `input` AND `change`
  // — `input` streams while the native picker is dragged, so the app re-themes
  // live; the debounced render coalesces the burst. The modal itself is not
  // re-rendered (see syncSettingsSegments), so the open picker keeps focus.
  "set-accent-custom"({ target }) {
    applyAccent("custom", target.value);
    syncSettingsSegments();
    render();
  },
  // Code-theme picker (Settings → Basic chip row) — same shape as the accent
  // picker: pure client state + a data-code-theme stamp the CSS sets key
  // off; no gateway involvement.
  "set-code-theme"({ target }) {
    applyCodeTheme(target.dataset.codeTheme);
    syncSettingsSegments();
    render();
  },
  // Chat density — orthogonal to color theme. "terminal" = flat 
  // transcript; "classic" = rounded bubble cards with avatars. Pure CSS swap
  // (the templates emit both shapes; [data-density] gates which is visible), so
  // switching is instant and the morphdom diff stays stable across the toggle.
  "set-density"({ target }) {
    applyDensity(target.dataset.density || "terminal");
    syncSettingsSegments();
    render();
  },
  // Interface zoom (Settings → Appearance → Text size, and ⌘+/⌘−/⌘0). The
  // effect IS the acknowledgment — the page visibly rescales — so this
  // re-renders nothing; the open Settings modal is left alone for the same
  // reason a theme click doesn't re-show it (a dialog re-render would steal
  // focus from the clicked control), and syncSettingsSegments moves the
  // readout underneath it instead.
  "set-ui-scale"({ target }) {
    const mode = target.dataset.scale;
    if (mode === "reset") resetUiScale();
    else stepUiScale(mode === "down" ? -1 : 1);
    syncSettingsSegments();
  },
  // Canvas panel — the operator's persistent enable/disable. Off closes an
  // open dock immediately (the header toggle and agent auto-open are gated
  // at their own surfaces); on just makes the toggle discoverable again.
  "set-canvas-enabled"({ target }) {
    const enabled = target.dataset.enabled !== "off";
    applyCanvasEnabled(enabled);
    if (!enabled) closeCanvas();
    syncSettingsSegments();
    render();
  },
  // Progress HUD auto-open policy: "auto" opens the floating Progress window
  // on the first todos update of a viewed run; "off" leaves opening to the
  // plan strip's toggle. Pure preference — nothing closes.
  "set-progress-hud"({ target }) {
    applyProgressHud(target.dataset.mode === "off" ? "off" : "auto");
    syncSettingsSegments();
    render();
  },
  // Motion kill-switch (Settings → Basic): off freezes the ambient loops
  // (thinking spinner, shimmer sweeps, pulsing indicators) via the
  // data-animations stamp on <html>. Pure preference.
  "set-animations"({ target }) {
    applyAnimations(target.dataset.enabled !== "off");
    syncSettingsSegments();
    render();
  },
  // Blanket mute (Settings → Basic): the one switch over every outward noise
  // the app owns. Pure preference here — the chime, the banner, and the push
  // each re-read state.muted at the moment they would fire. The worker is
  // told explicitly because it cannot read localStorage, and it is the half
  // that must hold while the app is closed.
  "set-mute"({ target }) {
    applyMute(target.dataset.enabled !== "off");
    syncMuteToServiceWorker(state.muted);
    syncSettingsSegments();
    render();
  },
  // Completion sound policy (Settings → Basic): off | unfocused | always.
  // Switching to a non-off mode plays the done chime once — an audible
  // preview, and the click itself is the user gesture that unlocks the
  // AudioContext for later completion events.
  "set-completion-sound"({ target }) {
    applyCompletionSound(target.dataset.mode);
    if (state.completionSound !== "off") playRunSound("completed");
    syncSettingsSegments();
    render();
  },
  // Tool evidence default (Settings → Basic): on opens every tool row so the
  // raw arguments ride with each call. Pure preference; per-row toggles the
  // operator makes afterwards still win.
  "set-verbose-tool-rows"({ target }) {
    applyVerboseToolRows(target.dataset.enabled !== "off");
    syncSettingsSegments();
    render();
  },
  "set-tool-row-groups"({ target }) {
    applyToolRowGroups(target.dataset.enabled !== "off");
    syncSettingsSegments();
    render();
  },
  // Mid-run Send default (Settings → Advanced): what a Send does while a run
  // is live. Pure preference — it changes the next mid-run send, never the
  // run in flight; the per-send gesture (hold Send) still reaches
  // the other behavior. render() repaints the composer pill's tooltip from
  // the same resolver the dispatch reads.
  "set-send-while-running"({ target }) {
    applySendWhileRunning(target.dataset.mode);
    syncSettingsSegments();
    render();
  },
  "hide-sidebar"() {
    state.sidebarOpen = false;
    localStorage.setItem("oxagent.sidebarOpen", "false");
    render();
  },
  "toggle-sidebar"() {
    state.sidebarOpen = !state.sidebarOpen;
    localStorage.setItem("oxagent.sidebarOpen", state.sidebarOpen);
    state.menuOpen = false;
    render();
  },
  // The sidebar header's magnifier — the keyboard twin of ⌘K (the shortcut
  // routes here through clicks["focus-thread-search"]). The search input only
  // exists on the Chat tab's threads sidebar, so reaching it may require a tab
  // switch, an un-collapsed sidebar, and leaving the project (explorer) view;
  // each step is a no-op when already satisfied. Focus lands on the next
  // animation frame so a re-render from the switch settles first.
  "focus-thread-search"() {
    if (state.centerTab !== "chat") {
      clicks["center-tab"]?.({ target: { dataset: { tab: "chat" } } });
    }
    if (!state.sidebarOpen) clicks["toggle-sidebar"]?.();
    if (state.sidebarMode === "explorer") {
      state.sidebarMode = "threads";
      requestRender();
    }
    requestAnimationFrame(() => document.querySelector('[data-input="search"]')?.focus());
  },
  // Collapse/expand a provider group in the thread sidebar (e.g. hide all
  // cloud/"OPENAI" threads). Membership is persisted so the choice survives reload.
  // Swarm-child disclosures (`swarm:<parentId>`) default collapsed and live in
  // the session-only `swarmChildrenOpen` set instead — they must not share
  // state (or persistence) with project groups, and a reload re-collapses them.
  "toggle-provider-group"({ target }) {
    const key = target.dataset.provider;
    if (key.startsWith("swarm:")) {
      if (state.swarmChildrenOpen.has(key)) state.swarmChildrenOpen.delete(key);
      else state.swarmChildrenOpen.add(key);
    } else {
      if (state.collapsedProviderGroups.has(key)) state.collapsedProviderGroups.delete(key);
      else state.collapsedProviderGroups.add(key);
      persistCollapsedGroups();
    }
    render();
  },
  // Reveal (or hide) the threads beyond a project group's default 3-thread
  // sidebar cap. Session-only — reload resets to the capped default. The group
  // keeps its honest count badge either way; this only changes how many cards
  // render.
  "toggle-sidebar-thread-cap"({ target }) {
    const key = target.dataset.provider;
    if (!key) return;
    if (state.sidebarThreadCapsOpen.has(key)) state.sidebarThreadCapsOpen.delete(key);
    else state.sidebarThreadCapsOpen.add(key);
    render();
  },
  // Pin/unpin a project group to the top of the thread sidebar. Frontend-only
  // (a "project" is a grouping concept, not a server entity), so it persists in
  // localStorage. Pinned groups sort above unpinned regardless of recency.
  "toggle-pinned-project"({ target }) {
    const path = target.dataset.projectRoot;
    if (!path) return;
    if (state.pinnedProjects.has(path)) state.pinnedProjects.delete(path);
    else state.pinnedProjects.add(path);
    persistPinnedProjects();
    render();
  },
  // Overflow menu. Opening re-renders so the dropdown appears; selecting any
  // item closes it. Item actions are handled by their own branches, but we
  // close the menu first so the dropdown never lingers after a click.
  "toggle-menu"({ target }) {
    const key = target.dataset.menu || "header";
    const opening = state.menuOpen !== key;
    // Capture the trigger before the close render removes the menu (the
    // morphdom patch may replace the node, so we re-resolve by selector).
    const closingTrigger = opening ? null : overflowMenuTriggerSelector();
    state.menuOpen = opening ? key : false;
    // Dev builds: re-run the gateway staleness probe each time the settings
    // menu opens so the "(source changed)" suffix reflects edits made since
    // boot — including edits the agent itself just landed. The menu renders
    // with the cached value; the async probe re-renders on a change.
    if (opening && key === "app-settings" && state.canRebuild) {
      refreshGatewayFreshness();
    }
    render();
    // WAI-ARIA menu pattern (sibling of the thread context menu's): focus
    // moves into the menu on open and returns to the trigger on a toggle-close.
    if (opening) {
      focusOverflowMenuFirstItem();
    } else if (closingTrigger) {
      restoreOverflowMenuFocus(closingTrigger);
    }
  },
  // Per-card kebab on benchmark run cards and the rail
  // thread cards. Same toggle/close contract as the header menu: opening
  // re-renders to reveal the dropdown; picking an item closes it. Only one
  // card menu is open at a time. Both panes can host a card menu, so the
  // toggle renders chat AND the sidebar.
  "toggle-card-menu"({ target }) {
    const cardKey = target.dataset.card;
    const opening = state.cardMenu !== cardKey;
    const closingTrigger = opening ? null : overflowMenuTriggerSelector();
    state.cardMenu = opening ? cardKey : null;
    renderChat();
    renderSidebar();
    if (opening) {
      focusOverflowMenuFirstItem();
    } else if (closingTrigger) {
      restoreOverflowMenuFocus(closingTrigger);
    }
  },
  "toggle-older-benchmark-runs"({ event }) {
    event.preventDefault();
    state.showOlderBenchmarkRuns = !state.showOlderBenchmarkRuns;
    renderChat();
  },
  "center-tab"({ target }) {
    // Leaving the chat pane while a run is live (client stream, gateway run,
    // swarm, router) abandons the live bubble + Stop control — the run keeps
    // going in the background. Same info toast the thread-switch paths fire;
    // only when leaving CHAT, since that's where the live surface lives.
    const nextTab = target.dataset.tab;
    if (state.centerTab === "chat" && nextTab !== "chat") {
      const id = state.selectedSessionId;
      if (id && (isStreaming(id) || !!state.oxloop || isSwarmActive(id) || isRouterActive(id))) {
        showToast("Run still active in the current thread — it keeps running in the background.", "info");
      }
    }
    setCenterTab(nextTab);
    // Leaving the Analytics tab tears down any live Chart.js instances so no
    // canvas/animation keeps running in the background. The xterm terminal
    // manages its own lifecycle; Chart.js charts are scoped to Analytics.
    if (state.centerTab !== "analytics") disposeAllCharts();
    // The Analytics tab's data is heavier than the recent-runs window, so it's
    // loaded lazily on entry rather than in loadSupporting. Each of the two
    // Analytics tabs fetches only its own payloads — and re-fetches them on
    // every entry, because the tab is a live read of spend that is still moving
    // while the operator is elsewhere in the app.
    if (state.centerTab === "analytics") {
      // loadAnalyticsTab records failures in dedicated state fields
      // (analyticsError / analyticsRunsPage.error / agentAnalyticsError /
      // usageStatsError) so each surface shows an inline error + retry rather
      // than a perpetual "Loading…".
      loadAnalyticsTab({ refresh: true }).then(() => render()).catch(() => render());
    }
    if (state.centerTab === "benchmarks") {
      // The Benchmarks tab is a LIVE read of the run list: a run launched
      // here — or by the CLI beside the app — must appear without the
      // operator switching tabs and back. Re-reading on entry does two
      // things: the tab opens with what the gateway already knows, and the
      // benchmark poll arms (it arms itself from the loaded runs, so a tab
      // that never refreshed could never discover the run that would have
      // armed it — a run started outside the app stayed invisible forever).
      loadSupporting().then(() => render()).catch(() => render());
    }
  },
  // The Individual usage / Benchmarks tab switch. Entering a tab refreshes its
  // payloads; leaving the Benchmarks tab disposes its Chart.js instances (the
  // pivot chart lives there) so nothing keeps animating off-screen. Returning
  // to Benchmarks while Explore is active remounts the chart, which the
  // dispose just tore down.
  "analytics-tab"({ target }) {
    setAnalyticsTab(target.dataset.tab);
    const leavingBenchmarks = state.analyticsTab !== "benchmarks";
    if (leavingBenchmarks) {
      disposeAllCharts();
    }
    render();
    if (state.analyticsTab === "benchmarks" && state.analyticsView === "explore") {
      runPivotAndMount();
    }
    loadAnalyticsTab({ refresh: true }).then(() => render()).catch(() => render());
  },
  // The hero's Refresh: re-read the visible tab without leaving it. Same code
  // path as tab entry, so the numbers on screen are the ones the button fetches.
  "refresh-analytics"() {
    loadAnalyticsTab({ refresh: true }).then(() => render()).catch(() => render());
  },
  // The daily-tokens chart's x-axis window: 7, 30, or 90 days. Pure view state
  // over data already in hand — no fetch, because the trend window is a slice of
  // the same day series, not a different query.
  "usage-trend-window"({ target }) {
    setUsageTrendWindow(target.dataset.window);
    render();
  },
  // The Overview/Explore segmented control. Entering Explore fires the first
  // pivot load + chart mount; leaving either way disposes charts (handled by
  // center-tab above for tab switches, and here for the view flip itself).
  "analytics-view"({ target }) {
    const view = target.dataset.view;
    setAnalyticsView(view);
    if (view === "explore") {
      // First entry into Explore: ensure the host div is in the DOM, then load.
      render();
      runPivotAndMount();
    } else {
      disposeAllCharts();
      render();
    }
  },
  "pivot-group-by"({ target }) {
    setPivotGroupBy(target.value);
    runPivotAndMount();
  },
  "pivot-metric"({ target }) {
    setPivotMetric(target.value);
    runPivotAndMount();
  },
  "pivot-chart-type"({ target }) {
    setPivotChartType(target.value);
    render();
    // A chart-type change with the same data only needs a remount, not a
    // refetch. Switching to (or away from) Table also disposes the canvas —
    // that view renders no host, so a live chart would be left holding a node
    // the patch has already dropped.
    mountPivotChartSoon();
  },
  "pivot-add-filter"() {
    const value = document.querySelector('[data-input="pivot-filter-value"]')?.value || "";
    const key = document.querySelector('[data-input="pivot-filter-key"]')?.value || "model";
    if (value.trim()) {
      setPivotFilter(key, value);
      // Clear the input so a second filter can be typed without manual clearing.
      const input = document.querySelector('[data-input="pivot-filter-value"]');
      if (input) input.value = "";
      runPivotAndMount();
    }
  },
  "pivot-remove-filter"({ target }) {
    clearPivotFilter(target.dataset.key);
    runPivotAndMount();
  },
  "pivot-clear-filters"() {
    clearPivotFilters();
    runPivotAndMount();
  },
  // Drill into a pivot row: set its dimension value as a filter and re-run
  // the pivot scoped to that group. So "model=alpha fails most" → drill sets
  // the model filter to alpha and re-runs, narrowing the view to alpha's
  // breakdown. Without rotating groupBy the table would still group by the
  // drilled dimension (now showing a single row "alpha"), which reads as
  // broken — so rotate to a more granular dimension that reveals the
  // drilled group's internal breakdown (model→task, task→failure_category,
  // etc.). The user can change it back from the dropdown.
  "pivot-drill"({ target }) {
    const { key, value } = target.dataset;
    if (!key || !value) return;
    setPivotFilter(key, value);
    // Pick the next dimension: prefer "task" (the most granular actionable
    // breakdown), then failure_category, then benchmark — whichever isn't the
    // dimension we just drilled into.
    const next = ["task", "failure_category", "benchmark", "status", "model", "agent", "provider"]
      .find((dim) => dim !== key) || key;
    setPivotGroupBy(next);
    runPivotAndMount();
  },
  // The per-run usage drill-down (Analytics → Recent runs → a run): read that
  // one run's durable line and the calls behind it, then swap the loading stub
  // for the surface. A failed read leaves the dialog in place with an in-place
  // Retry — and because the Retry button carries no dataset, the pending run id
  // is remembered below for the second attempt.
  "open-run-cost"({ target }) {
    const runId = target?.dataset?.runId || pendingRunCostRunId;
    if (!runId) return;
    pendingRunCostRunId = runId;
    showModal(runCostLoading());
    const load = beginModalLoad();
    (async () => {
      try {
        const detail = await loadRunCost(runId);
        if (!modalLoadAlive(load)) return; // closed mid-load — don't reopen
        showModal(runCostModal(detail));
      } catch (error) {
        if (!modalLoadAlive(load)) return; // closed mid-load — stale news
        // The message is escaped by modalLoadError, so it goes in raw.
        showModal(runCostError(`Couldn't read this run's cost: ${String(error?.message ?? error)}`));
      }
    })();
  },
  "retry-pivot"() {
    runPivotAndMount();
    render();
  },
  // Export the current pivot as CSV or JSON. Reads state.pivot.data directly so
  // it reflects the last successful query even if the controls have since moved.
  "pivot-export"({ target }) {
    const data = state.pivot.data;
    if (!data?.rows?.length) return;
    const format = target.dataset.format || "csv";
    const blob = new Blob([serializePivot(data, format)], {
      type: format === "csv" ? "text/csv" : "application/json",
    });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `pivot-${data.group_by}-by-${data.metric}.${format}`;
    a.click();
    URL.revokeObjectURL(url);
    // The desktop webview renders no download UI, so a blob download leaves
    // no trace on screen — the file is the whole effect. Naming it is the
    // only acknowledgment available here, in the same voice as every other
    // confirmation toast.
    showToast(`Exported ${data.rows.length} rows as ${format.toUpperCase()}.`, "good");
  },
  // "Ask about this" pre-fills the chat composer with a natural-language
  // description of the current pivot, then switches to chat so the user can
  // refine the question and the agent's benchmark_query tool answers it.
  "pivot-ask"() {
    const p = state.pivot;
    const filters = Object.entries(p.filters)
      .filter(([, v]) => v)
      .map(([k, v]) => `${k}=${v}`)
      .join(", ");
    const q = `Analyze benchmark results grouped by ${p.groupBy} (${p.metric})${filters ? ` filtered by ${filters}` : ""}. What stands out?`;
    // Prefill the composer draft (persisted per-session) so the question is
    // visible and editable on arrival. The old pendingMessage field was only
    // rendered while a SEND was in flight, so this button appeared to do
    // nothing but switch tabs.
    state.drafts[state.selectedSessionId] = q;
    persistDraftDebounced();
    setCenterTab("chat");
    disposeAllCharts();
    render();
  },
  // Retry is per-payload: the benchmark dashboard's error card re-fetches only
  // /benchmark-analytics, the interactive run telemetry's only
  // /agent-analytics. Each error field is cleared first so the card's spinner
  // can't flash over a payload that is about to land.
  "retry-analytics"() {
    state.analyticsError = null;
    loadBenchmarkAnalytics().then(() => render()).catch(() => render());
    render();
  },
  "retry-agent-analytics"() {
    state.agentAnalyticsError = null;
    loadAgentAnalytics().then(() => render()).catch(() => render());
    render();
  },
  "retry-analytics-runs"() {
    loadAnalyticsRuns({ append: false }).then(() => render()).catch(() => render());
    render();
  },
  "retry-usage-stats"() {
    state.usageStatsError = null;
    loadUsageStats().then(() => render()).catch(() => render());
    render();
  },
  // Daily-activity calendar shape: GitHub-style squares vs circle-area
  // bubbles — same grid math, one renderer switch (render/usage.js).
  "usage-heat-variant"({ target }) {
    state.usageHeatVariant = target.dataset.variant === "bubble" ? "bubble" : "grid";
    render();
  },
  // The transcript's "Jump to latest ↓" pill: re-arm the bottom pin (the by-
  // design release when the user scrolled up to read) and snap down.
  "jump-to-latest"() {
    pinTranscriptToBottom();
    render();
  },
  // The transcript's "Jump to top ↑" pill: release the pin, walk every
  // unloaded history page back, and park at the first row (async walk — the
  // render paints the released state now; each backfill page repaints itself).
  "jump-to-top"() {
    void jumpToTop();
    render();
  },
  // The unloaded-history marker ("Load earlier/later messages"): ONE bounded
  // page on the side the gap sits on, the same page the scroll hook fetches.
  // The page load paints itself (and arms the prepend seam first), so this
  // handler never renders — a mount-time paint here would land ahead of the
  // seam compensation and jump the reading position.
  "load-history-gap"() {
    void loadHistoryGap();
  },
  // Expand-all / collapse-all over the transcript's keyed disclosures (the
  // sweep). A live-DOM flip: the intent book re-imposes the
  // swept state on every later patch, so the sweep survives streams and
  // refreshes with no flag and no persisted state. Transcript-scoped — the
  // composer's pickers are keyed details too and stay untouched. No-op count
  // is fine on empty transcripts (0 swept).
  "transcript-expand-all"() {
    sweepTranscriptDetails(document.querySelector("#transcript"), true);
  },
  "transcript-collapse-all"() {
    sweepTranscriptDetails(document.querySelector("#transcript"), false);
  },
  "providers"({ target }) {
    // Every entry point opens the same providers surface: the gear menu item,
    // the empty-chat CTA, the roster hint rows. The fix-links INSIDE the Auto
    // and Swarm settings modals are recursive drill-ins and carry the modal
    // they live in as `data-return`, so opening Providers from one of them
    // pushes that modal's replay layer — closing Providers returns to the
    // surface being configured instead of ending the whole flow.
    const replay = MODAL_REPLAYS[target?.dataset?.return];
    if (replay) pushModalLayer(replay());
    providerModal(selectedAgentId(), providers().length ? "" : "primary");
  },
  "recheck-connection"() {
    // Footer Disconnected chip: re-poll the gateway on demand
    // instead of waiting for the health interval.
    refreshAll();
  },
  // Data & retention card: run the retention sweep on demand. Destructive by
  // design (it deletes), so it confirms first; the report toast names what
  // went so "purge" never silently reshapes the database.
  "purge-memory"() {
    const before = state.memorySettings?.database?.db_bytes;
    confirmModal({
      title: "Run retention sweep now?",
      message:
        "Deletes run diagnostics, finished benchmark runs, and stale backups past their configured age limits" +
        (state.memorySettings?.retention?.archived_session_days > 0
          ? ", plus archived sessions past the archived-session limit (transcript included)"
          : "") +
        ", then vacuums the database. This cannot be undone.",
      confirmLabel: "Purge now",
      destructive: true,
      onConfirm: () => mutate(() => purgeMemory({ vacuum: true }), async () => {
        await loadMemorySettings();
        settingsModal();
        const report = state.memorySettings?.last_sweep;
        const freed = before && report?.db_bytes_after ? before - report.db_bytes_after : 0;
        showToast(
          `Retention swept: ${report?.total_deleted ?? 0} item(s)` +
            (freed > 0 ? `, ${formatBytes(freed)} freed.` : "."),
          "good",
        );
      }),
    });
  },
  "settings"() {
    // Fresh opens land on Basic; re-entering Advanced is one click.
    state.settingsTab = "basic";
    showModal(modalHead({ title: "Settings", subtitle: "Loading harness settings…" }));
    const load = beginModalLoad();
    // Retention settings ride along; a failure there keeps the card on
    // "Loading…" instead of blocking the whole modal. Awaited TOGETHER with the
    // recovery settings so the modal renders once, with both payloads in hand:
    // the render below is the only one this open performs, so a memory-settings
    // response that lands after recovery-settings would otherwise never reach
    // the screen (the card stranded on "Loading…" until some unrelated
    // re-render). A late second render is not an option here — it would also
    // clobber a value the operator had already typed into a knob.
    Promise.all([
      loadMemorySettings().catch(() => {}),
      loadRecoverySettings(),
      loadConsultSettings().catch(() => {}),
      refreshSwarmSettings(),
    ])
      .then(() => {
        if (!modalLoadAlive(load)) return; // closed mid-load — don't reopen
        settingsModal();
      })
      .catch((error) => {
        if (!modalLoadAlive(load)) return; // closed mid-load — the toast is stale news
        // Close the loading-stub modal so the user isn't left staring at a bare
        // "Loading…" dialog with no body. Mirrors the session-settings pattern.
        closeModal();
        showToast(`Couldn't load harness settings: ${esc(String(error?.message ?? error))}`, "error");
      });
  },
  // About — product info + version (from /api/v1/info) + a small, collapsed
  // third-party-license disclosure. The notices text is baked in at build time
  // (render/about.js imports the bundled notices file raw), so this needs no
  // network. Falls back gracefully if state.info hasn't loaded yet.
  "about"() {
    aboutModal(state.info);
    render();
  },
  // Keyboard shortcuts cheatsheet. The bindings live in the global keydown
  // listener (actions.js); this modal is the only in-UI place they're listed.
  "show-shortcuts"() {
    shortcutsModal();
  },
  "new-provider"() {
    pushModalLayer(replayProviderModal());
    providerModal();
    scheduleChatGptStatusRefresh();
  },
  "edit-provider"({ target }) {
    pushModalLayer(replayProviderModal());
    providerModal(target.dataset.agent);
    scheduleChatGptStatusRefresh();
  },
  // The provider form's "Connect ChatGPT" button: the gateway binds the
  // loopback listener and returns the authorize URL; the shell opens it.
  "connect-chatgpt"({ target }) {
    void connectChatGpt(target.closest("form"));
  },
  "signout-chatgpt"({ target }) {
    void signOutChatGpt(target.closest("form"));
  },
  // Delete is the destructive twin of archive, and the difference is the row:
  // delete drops the profile (and any OxAgent-owned key with it), archive only
  // stops OFFERING it. Threads survive either way — a send on a thread pinned to
  // a deleted profile falls back to the default — so the dialog says what is
  // kept and offers the reversible form in place, rather than making the
  // operator back out and hunt for the row.
  "delete-provider"({ target }) {
    const agentId = target.dataset.agent;
    if (!agentId) return;
    confirmModal({
      title: "Delete this model?",
      message: `“${agentId}” is deleted for good. Archiving retires a model without destroying it.`,
      confirmLabel: "Delete",
      destructive: true,
      bodyHtml: `<ul class="confirm-consequences">
          <li><strong>Kept</strong> — every thread, run, log, and artifact that names this model.</li>
          <li><strong>Lost</strong> — the profile, its saved settings, and its key if OxAgent stored one. Threads pinned to it fall back to your default model.</li>
        </ul>
        ${archiveInsteadButton(agentId)}`,
      onConfirm: () =>
        mutate(
          async () => {
            const payload = await gateway(`/api/v1/provider-config/providers/${encodeURIComponent(agentId)}`, { method: "DELETE" });
            // Deleting the default re-pairs it; name the replacement rather than
            // letting the next unpinned send land somewhere unexpected.
            const repaired = payload?.default_agent_repaired_to;
            if (repaired) showToast(`Default model moved to ${repaired}`);
          },
          async () => {
            closeModal();
            await refreshAll();
          },
        ),
    });
  },
  // Settings modal tab switch (Basic ↔ Advanced). Re-renders the modal in
  // place — the same showModal replace the other in-modal controls use.
  "settings-tab"({ target }) {
    state.settingsTab = target?.dataset?.tab === "advanced" ? "advanced" : "basic";
    settingsModal();
  },
  // The thread menu's "More tools…" drill-down — the operator long tail.
  "open-more-tools"({ target, sessionId }) {
    const id = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!id) return;
    moreToolsModal(id);
  },
  // The thread menu's "Export Thread…" drill-down (menu consolidation,
  // Ui-ux) — the single transfer entry; save/copy forms live in
  // the modal instead of the menu.
  "open-export-modal"({ target, sessionId }) {
    const id = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!id) return;
    exportModal(id);
  },
  // Auto settings: lazy-load the router settings (engine + cohort + roster)
  // then open the modal. The modal renders a "Loading…" state until the fetch
  // resolves, so the gear-menu click feels instant.
  "auto-settings"() {
    const back = pushSettingsReturnLayer();
    autoSettingsModal({ back });
    const load = beginModalLoad();
    loadBrainRouterSettings()
      .then(() => {
        if (!modalLoadAlive(load)) return; // closed mid-load — don't reopen
        autoSettingsModal({ back });
      })
      .catch((err) => {
        if (!modalLoadAlive(load)) return; // closed mid-load — the toast is stale news
        // Close the loading-stub modal on failure (mirrors settings + session-
        // settings) and surface the error as a toast so it's visible above any
        // open dialog rather than only in the covered center-pane banner.
        closeModal();
        showToast(`Couldn't load Auto settings: ${esc(String(err?.message ?? err))}`, "error");
      });
  },
  // Swarm settings: pull the gateway's real max_workers so the worker input
  // bounds reflect the server, then open the modal. Mirrors auto-settings.
  // The workspace-git probe rides along so the modal's readiness note knows
  // Whether the folder can host worktrees, as does the saved-Crew
  // list for the Crews fieldset.
  "swarm-settings"() {
    const back = pushSettingsReturnLayer();
    swarmSettingsModal({ back });
    refreshSwarmSettings()
      .then(() => swarmSettingsModal({ back }))
      .catch(() => swarmSettingsModal({ back }));
    refreshSwarmCrews().then(() => swarmSettingsModal({ back }));
    refreshWorkspaceGitState().then(() => swarmSettingsModal({ back }));
  },
  "check-for-updates"() {
    checkForUpdatesFlow();
  },
  // Pair a Device: the whole flow (facts, broadcast switch, QR, waiting poll)
  // lives in render/pair-phone.js — this handler only opens it. The shell
  // commands own every fact the modal renders (interface addresses, the
  // gateway token, the bind state); the webview never guesses.
  "pair-phone"() {
    hapticTick();
    void openPairPhoneModal();
  },
  // The Pair sheet's one action that is not about handing a link out: a client
  // window's way back to its own Mac.
  "disconnect-client"() {
    void disconnectClient();
  },
  // Broadcast on/off. Turning it on binds the gateway to the network and
  // restarts it (the modal then verifies the address answers before showing a
  // QR); turning it off rebinds loopback, which cuts paired devices too.
  "start-broadcast"() {
    void startBroadcast();
  },
  "stop-broadcast"() {
    void stopBroadcast();
  },
  // Which address the QR encodes when this Mac has both a Wi-Fi and a tailnet
  // address.
  "pick-pair-host"({ target }) {
    void pickPairHost(target.dataset.kind);
  },
  // The operator's own address: what makes a QR work from another network
  // without the product shipping a tunnel.
  "save-pair-address"() {
    const input = document.querySelector("#pair-address-input");
    void savePairAddress(input?.value ?? "");
  },
  // The custom-address field stays collapsed behind the quiet Pair-over row
  // until asked for.
  "toggle-pair-address"() {
    togglePairAddress();
  },
  // Per-device revocation: the token it kills is that device's own, so the
  // operator's access and every other device survive.
  "kick-device"({ target }) {
    void kickDevice(target.dataset.id);
  },
  // The bulk Kick: a ledger that still holds several live rows predates
  // one-device-at-a-time, and clearing it row by row is sixteen confirms.
  "kick-all-devices"() {
    kickAllDevices();
  },
  // Empty the revoked tail of the device list (the rows are the only record
  // of a kick, so the flow confirms).
  "purge-revoked-devices"() {
    purgeRevokedDevices();
  },
  // The Pair sheet's HTTPS switch: mint-once + `[gateway] tls` + restart,
  // from a button instead of a config key.
  "toggle-pair-tls"({ target }) {
    togglePairTls(target.dataset.enabled === "true");
  },
  "arm-pairing"() {
    void armPairing();
  },
  "pair-another"() {
    void armPairing();
  },
  "cancel-pairing"() {
    void cancelPairing();
  },
  "rotate-pairing-token"() {
    void rotatePairingToken();
  },
  // Web push (ZCode phone-parity Phase 2): request permission + subscribe
  // this browser's push endpoint. Must ride a user gesture — Safari rejects
  // permission asks that do not, which is why this lives on a button and not
  // the page-load path.
  "enable-push"() {
    void enablePushNotifications().then((outcome) => showToast(outcome, "info"));
  },
  async "copy-pairing-link"({ target }) {
    const link = target.dataset.link || "";
    if (!link) return;
    const copied = await writeClipboardText(link);
    showToast(
      copied ? "Pairing link copied." : "Couldn't copy — select and copy it manually.",
      copied ? "info" : "error",
    );
  },
  // Toggle the embedded terminal panel. On open, mount xterm into the
  // #terminalViewport element (rendered by render/terminal.js) and spawn the
  // PTY at the session's project root (or home as fallback). On close, kill
  // the PTY and dispose xterm. The live terminal instance lives in
  // src/terminal.js — this handler only flips state + delegates.
  async "toggle-terminal"() {
    hapticTick();
    state.terminalOpen = !state.terminalOpen;
    localStorage.setItem("oxagent.terminalOpen", state.terminalOpen ? "true" : "false");
    state.menuOpen = false;
    requestRender();
    if (state.terminalOpen) {
      // Wait one frame so #terminalViewport is in the DOM (render just patched).
      await new Promise((r) => requestAnimationFrame(r));
      const host = document.querySelector("#terminalViewport");
      // Default cwd: the selected session's project root if available,
      // otherwise null (the backend falls back to home).
      const cwd = selectedSession()?.project_root || null;
      await openTerminal(host, cwd);
      // Refit after the panel's height transition settles.
      setTimeout(() => fitTerminal(), 200);
    } else {
      await closeTerminal();
    }
  },
  "close-terminal"() {
    state.terminalOpen = false;
    localStorage.setItem("oxagent.terminalOpen", "false");
    requestRender();
    closeTerminal();
  },
  // Clear is a frontend-only convenience: reset the xterm buffer + scrollback
  // in place. The old implementation disposed and re-spawned the terminal,
  // which KILLED the PTY — a running foreground job was terminated and the
  // shell cwd/env were lost, far outside "Clear scrollback". The PTY (and any
  // running job) survives the reset; only the on-screen scrollback is erased.
  "clear-terminal"() {
    clearTerminalReset();
  },
  // Dev-only: rebuild the gateway from source and restart it. Streams cargo
  // output to a modal so the user watches progress. Hidden in packaged builds
  // (is_dev_build returns false) — see settingsMenuItems.
  async "rebuild-gateway"() {
    // Rebuild ends in a gateway restart, which kills any in-flight task —
    // and under self-hosting (oxagent editing oxagent) that task is often
    // the very agent doing the editing. Ask before decapitating it.
    if (!confirmWhileTaskRunning("Rebuild Gateway")) return;
    let channel;
    try {
      channel = new Channel();
    } catch {
      // Tauri APIs unavailable (web-only test) — no-op.
      return;
    }
    const lines = [];
    channel.onmessage = (event) => {
      if (!event) return;
      if (event.type === "output") {
        lines.push(esc(event.text));
        // Incremental build output: re-patch the modal with the latest lines,
        // keeping the "building" status pill. (An unconditional re-patch here
        // would clobber the terminal "done"/"failed"
        // status back to "building", re-locking the Close button on finish.)
        updateRebuildModal(lines);
      } else if (event.type === "finished") {
        if (event.success) state.gatewayStale = false;
        lines.push(event.success
          ? `\n✓ Build succeeded (exit ${event.code ?? 0})`
          : `\n✗ Build failed (exit ${event.code ?? "?"})`);
        updateRebuildModal(lines, event.success ? "done" : "failed");
      } else if (event.type === "error") {
        lines.push(`\n✗ ${esc(event.message)}`);
        updateRebuildModal(lines, "failed");
      }
    };
    // Open the modal immediately with a "building…" state.
    updateRebuildModal(["$ cargo build --release -p oxagent\n(building…)\n"], "building");
    try {
      await invoke("rebuild_gateway", { onEvent: channel });
    } catch (err) {
      lines.push(`\n✗ ${esc(String(err))}`);
      updateRebuildModal(lines, "failed");
    }
  },
  // Route every modal close through the guarded path. The guard only prompts
  // when the benchmark editor is open AND dirty, so rename/provider/skill
  // modals close immediately exactly as before; the benchmark Cancel/× just
  // gains the discard confirmation when there's work to lose.
  "close-modal"() {
    closeModalGuarded();
  },
  // "Gateway down" banner's one-click restart. Any gateway_request runs the
  // shell's ensure_available, which respawns a dead gateway and polls it
  // healthy — this deliberately goes through that path rather than a dedicated
  // command, so the banner, the health poll, and every ordinary API call share
  // one recovery mechanism.
  async "restart-gateway"() {
    try {
      await invoke("gateway_request", {
        baseUrl: state.baseUrl,
        path: "/api/v1/health",
        token: state.token,
        method: "GET",
        body: null,
      });
      state.gatewayDown = false;
      await refreshAll();
      showToast("Gateway is back up.", "good");
    } catch (err) {
      showToast(`Gateway still unreachable: ${esc(String(err?.message ?? err))}`, "error");
    }
    requestRender();
  },
  // Dev-only menu item (settingsMenuItems): stop the supervised gateway and
  // re-spawn it from the bundled binary WITHOUT a cargo build — for
  // restart-required changes that don't need a rebuild (config, prompts,
  // skills caches) and for wedged-gateway recovery. Distinct from the
  // "restart-gateway" banner action above, which only health-checks and lets
  // ensure_available respawn an already-DEAD gateway; this one deliberately
  // replaces a live one, so it confirms while a task is running.
  async "gateway-restart"() {
    if (!confirmWhileTaskRunning("Restart Gateway")) return;
    try {
      await invoke("restart_gateway");
      state.gatewayDown = false;
      await refreshAll();
      showToast("Gateway restarted.", "good");
    } catch (err) {
      showToast(`Gateway restart failed: ${esc(String(err?.message ?? err))}`, "error");
    }
    requestRender();
  },
  "discover-models"() {
    discoverModels();
  },
  // Open the per-session generation-settings modal. Fetches all overrides +
  // their defaults into state.sessionSettings, then renders. The fetch is the
  // first UI for the (pre-existing) temperature session override too.
  async "session-settings"() {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    showModal(modalHead({ title: "Session Settings", subtitle: "Loading…" }));
    const load = beginModalLoad();
    try {
      const [sessionSettings] = await Promise.all([
        getSessionSettings(sessionId),
        state.recoverySettings ? Promise.resolve(state.recoverySettings) : loadRecoverySettings(),
      ]);
      if (!modalLoadAlive(load)) return; // closed mid-load — don't reopen
      state.sessionSettings = sessionSettings;
    } catch (err) {
      if (!modalLoadAlive(load)) return; // closed mid-load — the toast is stale news
      showToast(`Couldn't load session settings: ${esc(String(err?.message ?? err))}`, "error");
      closeModal();
      return;
    }
    showModal(sessionSettingsModal());
  },
  // PATCH a single per-session setting from the modal. data-value is "true"/
  // "false"/"reset" (toggles) or the input's numeric value (number fields).
  // After the PATCH, mirror the server response into state.sessionSettings and
  // re-render the modal so the effective value + source label update live.
  async "set-session-setting"({ target }) {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    const field = target.dataset.field;
    if (!field) return;
    let value;
    if (target.dataset.input === "number") {
      // The input itself changed — read its current value.
      value = target.value === "" ? null : Number(target.value);
      if (value !== null && Number.isNaN(value)) return;
      // Browser min/max attrs aren't enforced on blur for <input type=number>,
      // so validate against the SETTING_DEFS bounds before PATCHing — a bogus
      // temperature: 50 or max_history_window: -3 would silently mis-shape
      // subsequent runs. Clearing (null) is always allowed.
      if (value !== null) {
        const def = SETTING_DEFS.find((d) => d.field === field);
        if (def) {
          if (def.min != null && value < def.min) {
            showToast(`${def.label} must be ≥ ${def.min}.`, "bad");
            return;
          }
          if (def.max != null && value > def.max) {
            showToast(`${def.label} must be ≤ ${def.max}.`, "bad");
            return;
          }
        }
      }
    } else if (target.dataset.input === "select") {
      value = target.value || null;
    } else {
      const raw = target.dataset.value;
      if (raw === "reset") value = null;
      else if (raw === "true") value = true;
      else if (raw === "false") value = false;
      else return;
    }
    try {
      const res = await patchSessionSetting(sessionId, field, value);
      // Mirror the server-truth current value (null = cleared → default).
      const cur = (state.sessionSettings ||= {});
      // The recovery-profile PATCH re-invokes its own GET, so its response is
      // { value, default } — never a `recovery_profile` key. Use the same
      // extractor the GET path (api.js) uses; otherwise the modal would mirror
      // value: null and a just-saved profile would appear to snap back to the
      // default.
      cur[field] = field === "recovery_profile"
        ? { value: res.value ?? null, default: res.default ?? null }
        : { value: res[field] ?? null, default: cur[field]?.default ?? null };
      // Keep the composer pill's temperature mirror in sync — the modal and
      // the pill write the same key and must agree.
      if (field === "temperature") {
        (state.temperatureOverrides ||= {})[sessionId] = { ...cur.temperature };
      }
      // The composer's trusted badge reads its own per-thread mirror — a
      // posture change must land there too, or the badge waits for the next
      // thread re-select.
      if (field === "loop_posture") {
        (state.loopPostures ||= {})[sessionId] = {
          value: cur.loop_posture?.value ?? null,
          default: cur.loop_posture?.default ?? null,
        };
        requestChatRender();
      }
      // Full Access is the composed pair — a granular select change may have
      // entered or left the composed state, so re-derive the pill's mirror
      // from the updated settings instead of trusting either dial alone.
      setFullAccessMirror(deriveFullAccess(cur), sessionId);
      showModal(sessionSettingsModal());
      // The save re-render replaces every control, dropping focus to <body>;
      // return it to the just-changed field so keyboard users can chain edits
      // without re-clicking (caret at the end for text-like controls).
      const control = document.querySelector(`[data-field="${field}"]`);
      if (control) {
        control.focus();
        if (typeof control.setSelectionRange === "function") {
          const len = String(control.value ?? "").length;
          control.setSelectionRange(len, len);
        }
      }
    } catch (err) {
      showToast(`Couldn't save setting: ${esc(String(err?.message ?? err))}`, "error");
    }
  },
  // Composer temperature pill: PATCH on slider release (the change event, not
  // input — no debounce machinery, no request spam). Optimistic pill update;
  // on error the mirror reverts and a toast surfaces the failure. Writes the
  // same oxagent.temperature key (and route) as the Session Settings modal's
  // temperature row — the modal is the deep surface, the pill the quick one.
  async "set-temperature-pill"({ target }) {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    const value = Number(target.value);
    if (!Number.isFinite(value) || value < 0 || value > 2) return;
    const mirror = (state.temperatureOverrides ||= {});
    const previous = mirror[sessionId] ?? { value: null, default: null };
    mirror[sessionId] = { value, default: previous.default ?? null };
    requestRender();
    try {
      const res = await patchSessionSetting(sessionId, "temperature", value);
      mirror[sessionId] = { value: res.temperature ?? null, default: previous.default ?? null };
    } catch (err) {
      mirror[sessionId] = previous;
      showToast(`Couldn't save temperature: ${esc(String(err?.message ?? err))}`, "error");
    }
    requestRender();
  },
  // Pill Reset: PATCH null clears the override so the session falls back to
  // the profile default (the same write the modal's Reset button makes).
  async "reset-temperature-pill"() {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    const mirror = (state.temperatureOverrides ||= {});
    const previous = mirror[sessionId] ?? { value: null, default: null };
    mirror[sessionId] = { value: null, default: previous.default ?? null };
    requestRender();
    try {
      const res = await patchSessionSetting(sessionId, "temperature", null);
      mirror[sessionId] = { value: res.temperature ?? null, default: previous.default ?? null };
    } catch (err) {
      mirror[sessionId] = previous;
      showToast(`Couldn't reset temperature: ${esc(String(err?.message ?? err))}`, "error");
    }
    requestRender();
  },
  // Autonomous toggle: PATCH the per-session flag (oxagent.autonomous).
  // Optimistic mirror; on error revert + toast. The roster editor only
  // renders while the flag is on.
  async "set-autonomous"({ target, event }) {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    // The footer pill's summary is BOTH the toggle and the popover's
    // disclosure: while the popover is open, a summary click is a dismiss
    // (return early — the native close runs); closed, it is a toggle — cancel
    // the click so the <details> never opens underneath it (press-hold owns
    // the open gesture).
    if (target?.tagName === "SUMMARY") {
      if (target.closest("details")?.open) return;
      event?.preventDefault?.();
    }
    const autonomous = target.dataset.value === "true";
    const mirror = (state.autonomousModes ||= {});
    const previous = mirror[sessionId];
    mirror[sessionId] = { value: autonomous };
    requestRender();
    try {
      const res = await setAutonomous(sessionId, autonomous);
      // The PATCH echoes the work-driver facts it just wrote; keep them on the
      // mirror so the row can report armed-but-inert without a second read.
      mirror[sessionId] = { value: autonomous, work: res?.work ?? null };
    } catch (err) {
      if (previous) mirror[sessionId] = previous;
      else delete mirror[sessionId];
      showToast(`Couldn't save autonomous mode: ${esc(String(err?.message ?? err))}`, "error");
    }
    requestRender();
  },
  // Roster edits write the WHOLE ordered list — ladder order is click order:
  // Add appends the picked profile, × drops by index, Clear resets the
  // session to its profile's configured fallback chain ({roster: null}).
  async "add-roster-entry"({ target }) {
    const sessionId = state.selectedSessionId;
    const name = target.value;
    target.value = "";
    if (!sessionId || !name) return;
    const roster = (state.failoverRosters?.[sessionId]?.value ?? []).slice();
    if (roster.includes(name)) return;
    await saveFailoverRoster(sessionId, [...roster, name]);
  },
  async "remove-roster-entry"({ target }) {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    const roster = (state.failoverRosters?.[sessionId]?.value ?? []).slice();
    roster.splice(Number(target.dataset.index), 1);
    await saveFailoverRoster(sessionId, roster);
  },
  async "clear-roster"() {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    await saveFailoverRoster(sessionId, []);
  },
  // "Full Access…" — the composed master toggle (approval_policy =
  // unattended AND sandbox_mode = full-access), the bypass. Opens the consent modal whose body
  // is the grants list; the enable confirm writes BOTH per-session overrides
  // through the same PATCH routes the granular Session Settings selects use —
  // no third write path, no new route. When already active, the same modal
  // carries the disable path (clears both; the cascade restores the
  // configured defaults). No per-action re-prompts afterwards — the consent
  // is the moment of enablement.
  async "full-access"() {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    showModal(modalHead({ title: "Full Access", subtitle: "Loading…" }));
    const load = beginModalLoad();
    let fullAccess;
    try {
      fullAccess = await getFullAccessState(sessionId);
      if (!modalLoadAlive(load)) return; // closed mid-load — don't reopen
    } catch (err) {
      if (!modalLoadAlive(load)) return;
      showToast(`Couldn't load Full Access state: ${esc(String(err?.message ?? err))}`, "error");
      closeModal();
      return;
    }
    // Mirror the fetched entries so the pill and the Session Settings modal
    // agree with the server.
    state.sessionSettings = { ...(state.sessionSettings || {}), ...fullAccess.settings };
    setFullAccessMirror(fullAccess.active, sessionId);
    render();
    if (fullAccess.active) {
      confirmModal({
        title: "Disable Full Access?",
        message: `Full Access is active for session ${sessionId}. Disabling clears both overrides — the approval policy and sandbox mode fall back to the configured defaults.`,
        confirmLabel: "Disable Full Access",
        onConfirm: () => applyFullAccess(sessionId, false),
      });
      return;
    }
    confirmModal({
      title: "Enable Full Access?",
      message: `Full Access composes the two autonomy dials (approval policy = YOLO, sandbox = full access) for session ${sessionId}. Until disabled:`,
      bodyHtml: `<ul class="full-access-grants">${FULL_ACCESS_GRANTS.map((grant) => `<li>${esc(grant)}</li>`).join("")}</ul>`,
      confirmLabel: "I understand — enable Full Access",
      destructive: true,
      onConfirm: () => applyFullAccess(sessionId, true),
    });
  },
  async "grug-default"({ target }) {
    const enabled = target.dataset.enabled === "on";
    if (state.swarmConfig?.default_on === enabled) return;
    const buttons = target.parentElement.querySelectorAll("button");
    for (const button of buttons) button.disabled = true;
    try {
      const saved = await gateway("/api/v1/swarm-settings", {
        method: "PATCH", body: { default_on: enabled },
      });
      if (saved?.default_on !== enabled) throw new Error("Gateway did not save the Grug Swarm default.");
      state.swarmConfig = saved;
      for (const button of buttons) {
        const active = button === target;
        button.classList.toggle("active", active);
        button.setAttribute("aria-pressed", String(active));
      }
      requestRender();
    } catch (error) {
      showToast(error?.message || "Could not save the Grug Swarm default.", "warn");
    } finally {
      for (const button of buttons) button.disabled = false;
    }
  },
  // Settings → Advanced: the new-thread Full Access default. Arming it runs the
  // SAME consent modal a per-thread enable does — the grants list is what the
  // operator accepts for every thread they create from then on — then persists
  // the preference. Disarming is a plain persist: it never clears an existing
  // thread's pair (those stay until the pill clears them), so there is nothing
  // to confirm.
  "full-access-default"({ target }) {
    if (target?.dataset?.enabled !== "on") {
      applyFullAccessDefault(false);
      settingsModal();
      showToast("New threads start on your configured approval policy again.", "info");
      return;
    }
    if (state.fullAccessDefault) return;
    confirmModal({
      title: "Start every new thread in Full Access?",
      message: "Each thread you create in this app will be armed with the same per-thread pair the Full Access pill writes. It stays per-thread state — the pill can drop it on any thread — and CLI threads, swarm children, and benchmark cells are unaffected. Until you switch this off, new threads run with:",
      bodyHtml: `<ul class="full-access-grants">${FULL_ACCESS_GRANTS.map((grant) => `<li>${esc(grant)}</li>`).join("")}</ul>`,
      confirmLabel: "I understand — arm new threads",
      destructive: true,
      onConfirm: () => {
        applyFullAccessDefault(true);
        settingsModal();
        showToast("New threads now start in Full Access.", "info");
      },
    });
  },
  async "set-recovery-profile"({ target }) {
    const profile = target.value;
    if (!profile) return;
    try {
      await setRecoveryProfile(profile);
      settingsModal();
      showToast("Harness recovery profile updated. It applies at the next recovery boundary.", "good");
    } catch (error) {
      showToast(`Couldn't save recovery profile: ${esc(String(error?.message ?? error))}`, "error");
    }
  },
  // Settings → Advanced: the `[consult] enabled` switch. The gateway reloads
  // the generation, so the `consult` tool is registered or unregistered for
  // runs started after this lands.
  "set-consult-enabled"({ target }) {
    const enabled = target.dataset.enabled !== "off";
    return mutate(
      async () => {
        state.consultSettings = await gateway("/api/v1/consult-settings", {
          method: "PATCH",
          body: { enabled },
        });
      },
      async () => {
        settingsModal();
        showToast(enabled
          ? "Consult on — Small Brains can reach up to the Big Brain again."
          : "Consult off — the `consult` tool is unregistered for new runs.", "good");
      },
    );
  },
  // The GLOBAL persona pin (Settings → Basic): one voice for every session
  // and every model — there is no per-model persona. "" (No persona) clears
  // the key with a JSON null; anything else must already be a safe file
  // stem — the gateway re-validates and answers 400, but a named toast here
  // beats a round trip.
  async "set-persona"({ target }) {
    const persona = String(target.value ?? "").trim();
    if (persona && !/^[A-Za-z0-9_-]+$/.test(persona)) {
      showToast("Persona must be a safe file name (letters, digits, '-' or '_').", "bad");
      return;
    }
    try {
      await setPersona(persona || null);
      settingsModal();
      showToast(
        persona
          ? `Persona pinned: ${persona} — every session and model picks it up at the next run.`
          : "Persona cleared — sessions speak plainly from the next run.",
        "good",
      );
    } catch (error) {
      showToast(`Couldn't save persona: ${esc(String(error?.message ?? error))}`, "error");
    }
  },
  // Persona authoring (Settings → Persona → Edit personas…): the modal is
  // render-side; these handlers carry its open/load/delete wire calls. The
  // create/update submit is a FORM (submits map below), not a click.
  "persona-editor"() {
    personaEditorModal();
  },
  async "persona-edit"({ target }) {
    const name = target.dataset.name;
    if (!name) return;
    try {
      const persona = await gateway(`/api/v1/personas/${encodeURIComponent(name)}`);
      const form = document.querySelector('#modalContent form[data-form="persona-editor"]');
      if (!form) return;
      form.querySelector('[name="persona_name"]').value = persona.name;
      form.querySelector('[name="persona_content"]').value = persona.content ?? "";
      form.querySelector('[name="persona_name"]').focus();
      showToast(
        `Loaded ${persona.name} (${persona.source}) — saving writes your own copy to the user scope.`,
        "good",
      );
    } catch (error) {
      showToast(`Couldn't load persona: ${esc(String(error?.message ?? error))}`, "error");
    }
  },
  async "persona-delete"({ target }) {
    const name = target.dataset.name;
    if (!name) return;
    try {
      await gateway(`/api/v1/personas/${encodeURIComponent(name)}`, { method: "DELETE" });
      state.personas = await gateway("/api/v1/personas");
      personaEditorModal();
      showToast(`Deleted persona ${name}.`, "good");
    } catch (error) {
      showToast(`Couldn't delete persona: ${esc(String(error?.message ?? error))}`, "error");
    }
  },
  // First-open retention disclosure: dismissing persists locally. The note is
  // a one-time honesty pass about storage that never expires, not a
  // per-session banner.
  "dismiss-retention-notice"() {
    localStorage.setItem("oxagent.retentionNoticeSeen", "true");
    settingsModal();
  },
};

// Rebuild-progress modal renderer. Re-patches the same modal container with
// the accumulated cargo output + a status pill. `status` is "building" |
// "done" | "failed".
function updateRebuildModal(lines, status = "building") {
  const pill = status === "building"
    ? `<span class="rebuild-pill rebuilding">rebuilding…</span>`
    : status === "done"
      ? `<span class="rebuild-pill success">done</span>`
      : `<span class="rebuild-pill failed">failed</span>`;
  const output = `<pre class="rebuild-output">${lines.join("")}</pre>`;
  // Use modalHead so the <dialog>'s aria-labelledby (#modalTitle, set in
  // index.html) resolves — the hand-rolled <h3> here left the dialog nameless
  // to screen readers. The status pill rides alongside the title.
  showModal(`
    <div class="modal-card rebuild-modal">
      ${modalHead({ title: "Rebuild Gateway" })}
      <div class="rebuild-status">${pill}</div>
      <div class="modal-body">${output}</div>
      <footer class="modal-foot">
        <button type="button" data-action="close-modal" ${status === "building" ? "disabled" : ""}>${status === "building" ? "Building…" : "Close"}</button>
      </footer>
    </div>
  `);
}

// Submits handled by the shell domain: the gateway-runtime settings form and
// the Auto (Brain Router) settings form. Each receives { event, form, data, id }.
export const submits = {
  "gateway-settings"({ data }) {
    // novalidate is set on the form, so every constraint is checked here and
    // reported as a named toast — native constraint validation silently
    // swallows the submit (no bubble reaches the user in this shell), which
    // read as a dead Save button (e2e soak F1). Ranges mirror the server's
    // clamps so the operator sees the same bounds the gateway enforces.
    const minimum = state.gatewaySettings?.minimum_refresh_seconds || 5;
    const maxConcurrency = state.gatewaySettings?.max_benchmark_concurrency || 8;
    for (const field of ["background_refresh_seconds", "provider_health_refresh_seconds"]) {
      const value = Number(data[field]);
      if (!Number.isFinite(value) || value < minimum) {
        showToast(`${field === "background_refresh_seconds" ? "Background" : "Provider health"} refresh must be at least ${minimum} seconds.`, "bad");
        return;
      }
    }
    const concurrency = Number(data.benchmark_max_concurrency);
    if (!Number.isFinite(concurrency) || concurrency < 1 || concurrency > maxConcurrency) {
      showToast(`Benchmark max concurrency must be between 1 and ${maxConcurrency}.`, "bad");
      return;
    }
    const samples = Number(data.benchmark_default_samples);
    if (!Number.isFinite(samples) || samples < 1 || samples > 8) {
      showToast("Benchmark default samples must be between 1 and 8.", "bad");
      return;
    }
    // Cell fan-out is clamped server-side to 4; the toast names the same bound.
    const maxCells = state.gatewaySettings?.max_benchmark_cell_concurrency || 4;
    const cells = Number(data.benchmark_cell_concurrency);
    if (!Number.isFinite(cells) || cells < 1 || cells > maxCells) {
      showToast(`Benchmark cells in parallel must be between 1 and ${maxCells}.`, "bad");
      return;
    }
    mutate(() => gateway("/api/v1/gateway-settings", {
      method: "PATCH",
      body: {
        background_refresh_seconds: Number(data.background_refresh_seconds),
        provider_health_refresh_seconds: Number(data.provider_health_refresh_seconds),
        benchmark_max_concurrency: concurrency,
        benchmark_default_samples: samples,
        benchmark_cell_concurrency: cells,
      },
    }), async () => { closeModal(); await refreshAll(); showToast("Gateway settings saved.", "good"); });
  },
  // Brief budget (Settings → Advanced): the [agent.loop] switches that decide
  // what every run is told before it starts. novalidate, so the cap is checked
  // here and reported as a named toast — the same contract as the gateway
  // runtime form above.
  // Settings → Advanced "Projects": the only writable `[agent]` knob. `workspace`
  // stays read-only there — it anchors every session's sandbox and git state.
  "agent-settings"({ data }) {
    const projectsRoot = String(data.projects_root || "").trim();
    if (!projectsRoot.startsWith("/")) {
      showToast("Projects root must be an absolute path.", "info");
      return;
    }
    mutate(() => gateway("/api/v1/agent-settings", { method: "PATCH", body: { projects_root: projectsRoot } }), async () => {
      if (state.info) state.info.projects_root = projectsRoot;
      showToast(`New projects will be created under ${projectsRoot}`, "success");
      settingsModal();
    });
  },
  "command-approvals"({ data }) {
    const prefixes = (raw) => [...new Set(String(raw ?? "").split(/\r?\n/).map((v) => v.trim()).filter(Boolean))];
    mutate(async () => {
      state.securitySettings = await gateway("/api/v1/security-settings", {
        method: "PATCH",
        body: {
          approved_command_prefixes: prefixes(data.approved_command_prefixes),
          denied_command_prefixes: prefixes(data.denied_command_prefixes),
        },
      });
      showToast("Saved command rules for new runs.", "good");
    });
  },
  "security-settings"({ data }) {
    const enabled = Boolean(data.network_enabled);
    mutate(
      async () => {
        state.securitySettings = await gateway("/api/v1/security-settings", {
          method: "PATCH",
          body: { network_policy: { enabled } },
        });
      },
      async () => {
        settingsModal();
        showToast(enabled
          ? "Network escalations allowed — a `network: true` call now asks under your approval mode."
          : "Network escalations off — a `network: true` call is refused outright.", "good");
      },
    );
  },
  "config-file"({ data }) {
    // Raw config editor (Settings → Advanced). The gateway validates and
    // applies in one step; a rejected save rejects with the parser's message,
    // which belongs in a toast beside the editor rather than in the app-level
    // error banner (the modal is open and would hide it).
    const contents = String(data.contents ?? "");
    if (!contents.trim()) {
      showToast("The config file cannot be empty — the gateway needs at least one agent.", "bad");
      return;
    }
    saveConfigFile(contents)
      .then(async () => {
        await loadCore();
        state.settingsTab = "advanced";
        settingsModal();
        showToast("Config saved and applied — no restart needed.", "success");
      })
      .catch((error) => showToast(error?.message || "Config save failed.", "bad"));
  },
  "agent-loop-settings"({ data }) {
    const cap = Number(data.max_instruction_file_chars);
    if (!Number.isInteger(cap) || cap < 0) {
      showToast("Instruction file cap must be 0 (no cap) or a positive whole number of characters.", "bad");
      return;
    }
    const budget = Number(data.instruction_budget_chars);
    if (!Number.isInteger(budget) || budget < 0) {
      showToast("Instruction budget must be 0 (unbounded) or a positive whole number of characters.", "bad");
      return;
    }
    const reserve = Number(data.compaction_reserve_tokens);
    if (!Number.isInteger(reserve) || reserve < 0) {
      showToast("Compaction reserve must be 0 (compact at the wall) or a positive whole number of tokens.", "bad");
      return;
    }
    const threshold = Number(data.compression_threshold);
    if (Number.isNaN(threshold) || threshold <= 0 || threshold > 1) {
      showToast("Compaction level must be above 0 and at most 100% of the window.", "bad");
      return;
    }
    if (!["llm", "preview", "archive"].includes(data.compaction_strategy)) {
      showToast("Compaction summary must be llm, preview, or archive.", "bad");
      return;
    }
    const archiveRetention = Number(data.compaction_archive_retention);
    if (!Number.isInteger(archiveRetention) || archiveRetention < 0) {
      showToast("Archives kept must be 0 (keep all) or a positive whole number.", "bad");
      return;
    }
    const microRatio = Number(data.microcompact_ratio);
    if (Number.isNaN(microRatio) || microRatio < 0 || microRatio > 1) {
      showToast("Micro-compact ratio must be between 0 (off) and 1.", "bad");
      return;
    }
    const keepRecent = Number(data.microcompact_keep_recent);
    if (!Number.isInteger(keepRecent) || keepRecent < 0) {
      showToast("Keep-recent tool rows must be 0 or a positive whole number.", "bad");
      return;
    }
    const parallelWidth = Number(data.parallel_tool_call_width);
    if (!Number.isInteger(parallelWidth) || parallelWidth < 1 || parallelWidth > 4) {
      showToast("Parallel read calls must be a whole number from 1 (one at a time) to 4.", "bad");
      return;
    }
    const argRetries = Number(data.malformed_tool_arg_retries);
    if (!Number.isInteger(argRetries) || argRetries < 0) {
      showToast("Malformed-argument retries must be 0 or a positive whole number.", "bad");
      return;
    }
    const overflowAttempts = Number(data.overflow_recovery_max_attempts);
    if (!Number.isInteger(overflowAttempts) || overflowAttempts < 0) {
      showToast("Overflow recoveries must be 0 or a positive whole number.", "bad");
      return;
    }
    const repeatNudge = Number(data.inspection_repeat_nudge_after);
    if (!Number.isInteger(repeatNudge) || repeatNudge < 0) {
      showToast("Repeat-evidence nudge must be 0 or a positive whole number.", "bad");
      return;
    }
    const delegationNudgeAfter = Number(data.delegation_nudge_after);
    if (!Number.isInteger(delegationNudgeAfter) || delegationNudgeAfter < 0) {
      showToast("Subagent nudge threshold must be 0 or a positive whole number.", "bad");
      return;
    }
    const delegationNudge =
      data.delegation_nudge === "on" ? true : data.delegation_nudge === "off" ? false : null;
    const verificationNudge = data.verification_nudge !== "off";
    const thrashPin = (value) => (value === "on" ? true : value === "off" ? false : null);
    const repeatSuccessNudge = thrashPin(data.repeated_thrash_success);
    const repeatFailureNudge = thrashPin(data.repeated_thrash_failure);
    const rounds = Number(data.failover_max_rounds);
    if (!Number.isInteger(rounds) || rounds < 1 || rounds > 4) {
      showToast("Ladder re-walks must be a whole number between 1 and 4.", "bad");
      return;
    }
    const backoffBase = Number(data.failover_backoff_base_seconds);
    if (!Number.isInteger(backoffBase) || backoffBase < 0) {
      showToast("Backoff base must be 0 or a positive whole number of seconds.", "bad");
      return;
    }
    const backoffCap = Number(data.failover_backoff_cap_seconds);
    if (!Number.isInteger(backoffCap) || backoffCap < 1) {
      showToast("Backoff cap must be a positive whole number of seconds.", "bad");
      return;
    }
    // Persona: "" (No persona) clears the key with a JSON null; anything
    // else must already be a safe file stem — the gateway re-validates and
    // answers 400, but a named toast here beats a round trip.
    const persona = String(data.persona ?? "").trim();
    if (persona && !/^[A-Za-z0-9_-]+$/.test(persona)) {
      showToast("Persona must be a safe file name (letters, digits, '-' or '_').", "bad");
      return;
    }
    const body = {
      project_memory: data.project_memory === "on",
      repo_map: data.repo_map === "on",
      persona: persona || null,
      max_instruction_file_chars: cap,
      instruction_budget_chars: budget,
      commit_attribution: ["oxagent", "strip", "off"].includes(data.commit_attribution)
        ? data.commit_attribution
        : "oxagent",
      compaction_strategy: ["llm", "preview", "archive"].includes(data.compaction_strategy)
        ? data.compaction_strategy
        : "llm",
      compaction_archive_retention: archiveRetention,
      compaction_reserve_tokens: reserve,
      compression_threshold: threshold,
      microcompact_ratio: microRatio,
      microcompact_keep_recent: keepRecent,
      parallel_tool_call_width: parallelWidth,
      malformed_tool_arg_retries: argRetries,
      overflow_recovery_max_attempts: overflowAttempts,
      inspection_repeat_nudge_after: repeatNudge,
      delegation_nudge_after: delegationNudgeAfter,
      delegation_nudge: delegationNudge,
      verification_nudge: verificationNudge,
      repeated_thrash_success: repeatSuccessNudge,
      repeated_thrash_failure: repeatFailureNudge,
      failover_max_rounds: rounds,
      failover_backoff_base_seconds: backoffBase,
      failover_backoff_cap_seconds: backoffCap,
    };
    const turningOffMemory = state.agentLoopSettings?.project_memory && !body.project_memory;
    mutate(() => gateway("/api/v1/agent-loop-settings", { method: "PATCH", body }), async () => {
      await loadAgentLoopSettings();
      settingsModal();
      showToast(
        turningOffMemory
          ? "Project memory off — the model no longer receives or curates it."
          : "Brief budget saved — the next run uses it.",
        "good",
      );
    });
  },
  // Persona authoring form (Settings → Persona → Edit personas…): POST
  // creates or updates the user-scope file; the pin itself is untouched —
  // selecting the persona is the card select's job.
  async "persona-editor"({ data }) {
    const name = String(data.persona_name ?? "").trim();
    const content = String(data.persona_content ?? "");
    if (!/^[A-Za-z0-9_-]+$/.test(name)) {
      showToast("Persona name must be letters, digits, '-' or '_' (no spaces).", "bad");
      return;
    }
    if (!content.trim()) {
      showToast("Persona content must not be empty.", "bad");
      return;
    }
    try {
      await gateway("/api/v1/personas", { method: "POST", body: { name, content } });
      state.personas = await gateway("/api/v1/personas");
      personaEditorModal();
      showToast(`Persona ${name} saved machine-wide — pick it from the Persona card.`, "good");
    } catch (error) {
      showToast(`Couldn't save persona: ${esc(String(error?.message ?? error))}`, "error");
    }
  },
  // Data & retention (Settings → Basic): the five [memory.retention] knobs.
  // Days scopes are non-negative integers, 0 = keep forever — a form with
  // novalidate, so every constraint is checked here and named in a toast.
  "memory-retention"({ data }) {
    const fields = [
      ["run_diagnostics_days", "Run diagnostics"],
      ["benchmark_runs_days", "Benchmark runs"],
      ["archived_session_days", "Archived sessions"],
      ["backup_files_days", "Backup files"],
      ["sweep_interval_hours", "Sweep interval"],
    ];
    const body = {};
    for (const [field, label] of fields) {
      const value = Number(data[field]);
      if (!Number.isInteger(value) || value < 0) {
        showToast(`${label} must be a whole number of days/hours (0 = keep forever).`, "bad");
        return;
      }
      body[field] = value;
    }
    if (body.archived_session_days > 0) {
      showToast(`Archived sessions older than ${body.archived_session_days} day(s) will be deleted at the next sweep — transcript included.`, "info");
    }
    mutate(() => gateway("/api/v1/memory-settings", { method: "PATCH", body }), async () => {
      await loadMemorySettings();
      settingsModal();
      showToast("Retention saved — the next sweep uses the new scopes.", "good");
    });
  },
  // Auto settings: read the form fields off the live <form> element (FormData
  // collapses same-name fields, so we walk the DOM for the cohort arrays),
  // build the PATCH body, save, and refresh. The form is the source of truth
  // here — `data` only has the simple fields.
  "auto-settings"({ form }) {
    const body = autoSettingsBodyFromForm(form);
    mutate(() => gateway("/api/v1/brain-router-settings", {
      method: "PATCH",
      body,
    }), async () => {
      // The PATCH response is the full settings blob; refresh state from it
      // so the modal (if reopened) and the hint bar reflect the new config.
      try { state.routerSettings = await loadBrainRouterSettings(); } catch { /* non-fatal */ }
      closeModal();
      await refreshAll();
    });
  },
};

export { render };

// Dev-tool guards (hoisted function declarations, used by the handlers above).

// Is any agent task in flight — chat send (on ANY thread), swarm, or router
// run? The gateway dev tools stop and re-spawn the gateway process, which
// kills all of these.
function taskRunning() {
  return anyStreamActive() || isSwarmActive() || isRouterActive();
}

// Confirm before a dev tool restarts the gateway out from under a running
// task. Native window.confirm (the closeModalGuarded precedent): the in-app
// confirmModal replaces modalContent.innerHTML, fighting the menu
// close/re-render these actions run under; the native dialog touches no DOM.
// Returns true when nothing is running (nothing to guard) or the operator
// accepted the kill; web-test contexts without window.confirm skip the ask.
function confirmWhileTaskRunning(action) {
  if (!taskRunning()) return true;
  return typeof window !== "undefined" && typeof window.confirm === "function"
    ? window.confirm(`${action} restarts the gateway, which will kill the running task. Continue?`)
    : true;
}

// Dev-only staleness probe (dev_gateway_freshness in src-tauri): does the
// built release gateway predate the newest gateway source file? Runs on
// startup and whenever the app settings menu opens; a change re-renders so
// the Rebuild Gateway item's "(source changed)" suffix stays honest.
async function refreshGatewayFreshness() {
  try {
    const freshness = await invoke("dev_gateway_freshness");
    const stale = freshness?.stale ?? false;
    if (stale !== state.gatewayStale) {
      state.gatewayStale = stale;
      requestRender();
    }
  } catch { /* Tauri APIs unavailable (web-only context) */ }
}
