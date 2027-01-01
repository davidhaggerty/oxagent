// The application state singleton, its localStorage-backed init/migration, the
// DOM element bindings the render modules paint into, theme application, and
// the small accessors that read live slices of `state`. Everything here is
// either state-shape or a direct getter over it; pure formatters live in
// format.js and benchmark-derived selectors live in benchmarks.js.

import { isWebMode } from "../web/browser-transport.js";
import { isNarrowViewport } from "./viewport.js";
import { CODE_THEME_IDS, DEFAULT_CODE_THEME } from "../lib/code-themes.js";
import {
  CUSTOM_ACCENT_VAR_NAMES,
  DEFAULT_CUSTOM_ACCENT,
  customAccentVars,
  isHexColor,
  normalizeHex,
} from "../lib/accent-family.js";

/* ─── localStorage migration (runs once at module load) ─── */

// The left nav rail is docked and open by default. A
// returning user who collapsed it keeps their choice via the persisted flag.
const storedSidebarOpen = localStorage.getItem("oxagent.sidebarOpen");

// The persisted flag is the DESKTOP column preference. On a narrow viewport
// (≤880px) the sidebar is a transient overlay drawer instead — a drawer must
// never boot open covering the thread, so its state is session-only and the
// stored value does not apply there.
export function initialSidebarOpen(stored, narrow) {
  if (narrow) return false;
  return stored === null ? true : stored === "true";
}

// Legacy keys from the removed Operations overlay. The panel is gone, so its
// persisted state is inert — clear both so they don't linger forever.
if (localStorage.getItem("oxagent.opsOpen") !== null) localStorage.removeItem("oxagent.opsOpen");
if (localStorage.getItem("oxagent.opsHidden") !== null) localStorage.removeItem("oxagent.opsHidden");
// The Simple/Advanced interface level is gone — one calm composer for
// everyone, with power one popover deeper. Any stored choice is inert.
if (localStorage.getItem("oxagent.uiLevel") !== null) localStorage.removeItem("oxagent.uiLevel");

// Floating windows (Command Center, Context): each persists its pin flag + last
// geometry under `oxagent.floatWindow.<id>` so a user who keeps a window up
// while working returns to the same arrangement (position, size, pinned) on
// the next launch. The open flag is NOT persisted — windows always start
// closed so they never re-cover work on boot. The Command Center previously
// lived under a single-window key (`oxagent.commandWindow`); its stored
// arrangement migrates to the per-window key on first read (and the legacy key
// is cleared). `z` (stacking order) never persists — it starts flat.
const LEGACY_COMMAND_WINDOW_KEY = "oxagent.commandWindow";
function storedFloatWindow(id, { w, h, previousDefaultW } = {}) {
  const stored = storedJson(`oxagent.floatWindow.${id}`, null)
    ?? (id === "command" ? storedJson(LEGACY_COMMAND_WINDOW_KEY, {}) : {});
  if (id === "command" && localStorage.getItem(LEGACY_COMMAND_WINDOW_KEY) !== null) {
    localStorage.removeItem(LEGACY_COMMAND_WINDOW_KEY);
  }
  // A stored width equal to the PREVIOUS default means "never touched the
  // grip", not a choice — it migrates to the new default, so a deliberately
  // thinner default actually reaches the operator whose window is still at
  // the old size. Any other stored width is a real choice and wins as-is.
  const storedW = Number.isFinite(stored.w) ? stored.w : null;
  return {
    open: false,
    pinned: stored.pinned === true,
    // Minimized windows collapse to their header bar (the Progress HUD's
    // minimize — no close button, the bar is the resting state).
    minimized: stored.minimized === true,
    x: Number.isFinite(stored.x) ? stored.x : null,
    y: Number.isFinite(stored.y) ? stored.y : null,
    w: storedW != null && storedW !== previousDefaultW ? storedW : w,
    h: Number.isFinite(stored.h) ? stored.h : h,
    z: 0,
  };
}

const storedHiddenRuns = storedJson("oxagent.hiddenRuns", []);

// Provider groups the user has collapsed in the thread sidebar. Persisted so a
// user who minimized a group (e.g. all cloud/"OPENAI" threads) keeps that on
// reload. Part of the render signature so collapsed state survives background
// refreshes instead of re-expanding.
const storedCollapsedGroups = storedJson("oxagent.collapsedGroups", []);

// Project roots the user has pinned to the top of the thread sidebar.
// Frontend-only (a "project" is a grouping concept, not a server entity), so
// it persists in localStorage like collapsed groups. Pinned groups sort above
// unpinned ones regardless of recency.
const storedPinnedProjects = storedJson("oxagent.pinnedProjects", []);

// How the thread sidebar groups sessions: "project" (by project_root folder —
// the default) or "recent" (flat list sorted by updated_at desc). Persisted so
// a user who switches views keeps the choice on reload. Part of the render
// signature so background refreshes don't flip it back.
//
// Migration: the old default was "provider" (LOCAL/CLOUD/AUTO lanes), removed
// because the lane labels were misleading (every cloud provider showed as
// "OPENAI"). A stored "provider" value normalizes to "recent" so existing users
// land on the closest replacement rather than a dead mode.

// Per-session Grug Swarm toggle (session id → bool). Persisted like drafts so
// enabling swarm mode on one thread doesn't affect another and survives reload.
const storedSwarmEnabled = storedJson("oxagent.swarmEnabled", {});
const storedSwarmWorkerCounts = storedJson("oxagent.swarmWorkerCounts", {});
const storedSwarmApprovalPolicies = storedJson("oxagent.swarmApprovalPolicies", {});
const storedSwarmWorkerRosters = storedJson("oxagent.swarmWorkerRosters", {});
// Per-session swarm child launch overrides (PR #910 dials). Child sandbox:
// "" (inherit the configured sandbox_mode) | "full-access". Apply policy:
// "agent" (children apply via swarm_apply) | "manual" (tool refuses; operator
// applies). Full-access requires the explicit consent flow before it persists.
const storedSwarmChildSandbox = storedJson("oxagent.swarmChildSandbox", {});
const storedSwarmApplyPolicy = storedJson("oxagent.swarmApplyPolicy", {});
// Per-session per-worker thinking levels (session id → {agent_id → effort}).
// Absent keys inherit each profile's configured effort; "medium" stands in for
// a toggle-shaped worker's "On". Sent as `worker_reasoning` on launch.
const storedSwarmWorkerReasoning = storedJson("oxagent.swarmWorkerReasoning", {});

// Per-session Grug delegation toggle (session id → "off" | "on") — the one
// delegation control in the composer footer. Off is normal chat with the
// delegation family held off the wire; On is normal chat WITH the family
// available (the model picks zero, one, or several workers within the
// existing budgets — the toggle grants permission, it never forces a
// worker, a planning turn, or a git setup). Send stays Send in both states:
// a deliberate swarm launch is the popover's "Run as Swarm…" quick action,
// never a persistent third composer mode.
//
// Stored values migrate from the removed three-state pill: "solo" reads as
// off, and "subagents"/"swarm" read as on (the old swarm state meant the
// family was armed, which is exactly what On means).
const storedComposerMode = storedJson("oxagent.composerMode", {});
const storedAgentsMode = storedJson("oxagent.agentsMode", {});
const agentsMode = (() => {
  const migrated = {};
  const normalize = (mode) => {
    if (mode === "on" || mode === "subagents" || mode === "swarm") return "on";
    if (mode === "off" || mode === "solo") return "off";
    return null;
  };
  for (const [id, mode] of Object.entries(storedComposerMode)) {
    const next = normalize(mode);
    if (next) migrated[id] = next;
  }
  for (const [id, enabled] of Object.entries(storedSwarmEnabled)) {
    if (enabled) migrated[id] = "on";
  }
  for (const [id, mode] of Object.entries(storedAgentsMode)) {
    // A reset must also outrank any legacy composer pin on the next boot.
    if (mode === "auto") delete migrated[id];
    const next = normalize(mode);
    if (next) migrated[id] = next;
  }
  return migrated;
})();
// Per-session one-shot Auto arm behind the model picker's Auto row
// (session id → true): Auto is a model-selection policy — the router picks,
// runs the turn, and pins — so the arm is selection state, not a dispatch
// mode. One-shot means THIS sitting: the arm is in-memory only, so it dies
// with the app and a thread revisited days later sends on its pinned agent.
// (The arm used to migrate from composerMode "auto" and persist to
// localStorage, so migrated threads stayed armed across restarts and routed
// sends days after the operator picked a model.)
const pickerAuto = {};
if (localStorage.getItem("oxagent.pickerAuto") !== null) {
  localStorage.removeItem("oxagent.pickerAuto");
}
if (localStorage.getItem("oxagent.composerMode") !== null) {
  localStorage.removeItem("oxagent.composerMode");
}

/* ─── Interface scale bounds ───
   Declared ABOVE the state singleton: the literal's `uiScale` initializer
   calls clampUiScale() at module load, and clampUiScale reads these consts —
   below the literal they sit in their temporal dead zone at that moment, so
   every boot after the first (the first persists a factor; the second clamps
   a real value) kills the whole module graph and the window opens blank. The
   bundled build reorders declarations, so only this source order keeps the
   dev harness (unbundled ESM) alive. */
export const UI_SCALE_MIN = 0.5;
export const UI_SCALE_MAX = 2;
export const UI_SCALE_STEP = 0.1;

/* ─── State singleton ─── */

// The loopback default every packaged build boots with — client mode and the
// dev harness are the only things that ever move state.baseUrl off it.
export const DEFAULT_BASE_URL = "http://127.0.0.1:18789";

export const state = {
  baseUrl: localStorage.getItem("oxagent.gatewayUrl") || DEFAULT_BASE_URL,
  // No hardcoded fallback: the real token is resolved at boot from the Rust
  // shell (`gateway_auth_token` — the config's explicit token or the per-boot
  // generated one). localStorage is the drill/browser-dev override. An empty
  // token fails requests with a visible auth error instead of silently using
  // a known secret.
  token: localStorage.getItem("oxagent.gatewayToken") || "",
  // Browser mode — the app was served by the gateway at `/` and runs on the
  // fetch/SSE transport (web/bootstrap.js), not Tauri IPC. Gates the
  // native-only surfaces (terminal dock, Pair-with-Phone's shell commands,
  // clipboard/native capture) so browser users never hit dead buttons.
  webMode: isWebMode(),
  // Client mode — the shell is bridged to a gateway on another Mac
  // (Connect-to-Mac). Set for real at boot from the shell's client_status
  // (the shell's config-dir files are the source of truth); until then every
  // surface renders in its local-mode shape. Gates the same machine-local
  // surfaces webMode gates (the PTY and Pair sheet live on the wrong Mac)
  // plus the gateway lifecycle controls (there is no local child here).
  clientMode: false,
  theme: localStorage.getItem("oxagent.theme") || "dark",
  // Rich-blur opt-in (Settings → Appearance): re-arms the 40px material the
  // default 20px grade replaced (the compositor budget call is F-DP-31).
  blurHeavy: localStorage.getItem("oxagent.blurHeavy") === "1",
  // Accent family — "orange" (the ox) is the default; the [data-accent] CSS
  // sets carry the rest. Persisted so the choice survives reloads. "custom" is
  // not a sheet family: it selects the token set lib/accent-family.js derives
  // from `accentCustom`, stamped as inline properties by applyAccent.
  accent: localStorage.getItem("oxagent.accent") || "orange",
  // The operator's picked color for the custom accent, kept even while a preset
  // family is active so switching back restores their pick.
  accentCustom: localStorage.getItem("oxagent.accentCustom") || DEFAULT_CUSTOM_ACCENT,
  // Code-syntax theme — the default "oxagent" set is Monokai with the
  // accent as the primary ink; any other id selects its own fixed palette
  // + surface in both UI appearances. Persisted like the accent. A legacy
  // stored "ox" fails validation and resolves to the new default at init.
  codeTheme: localStorage.getItem("oxagent.codeTheme") || "oxagent",
  // Chat density — orthogonal to color theme. "terminal" (default) renders the
  // flat transcript; "classic" restores the rounded bubble cards +
  // avatars. Persisted like the color theme so it survives reloads.
  density: localStorage.getItem("oxagent.density") || "terminal",
  // Interface zoom (Settings → Appearance → Text size, and ⌘+/⌘−/⌘0): a page
  // zoom, not a font-size bump — it scales the whole UI the way the browser's
  // own zoom does. Stored as a factor (1 = 100%), clamped on read so a
  // hand-edited or legacy value can never leave the stepper's range.
  uiScale: clampUiScale(localStorage.getItem("oxagent.uiScale")),
  // Canvas panel — the operator's persistent enable/disable (Settings →
  // Basic). On (default) the header Canvas toggle always renders and
  // agent-pushed surfaces auto-open; off hides the panel entirely (tabs are
  // still recorded server-side). Persisted so the choice survives reloads.
  canvasEnabled: localStorage.getItem("oxagent.canvas") !== "off",
  // Progress HUD auto-open policy (Settings → Basic): "auto" opens the
  // floating Progress window on the first todos update of a viewed run;
  // "off" never auto-opens (the window stays manually openable from the
  // plan strip's toggle). Persisted so the choice survives reloads.
  progressHud: localStorage.getItem("oxagent.progressHud") === "off" ? "off" : "auto",
  // Motion (Settings → Basic): "on" (default) keeps the ambient motion
  // accents — the thinking spinner, the live-preview shimmer sweep, the
  // pulsing indicators. "off" freezes every ambient loop through the same
  // CSS the OS reduced-motion preference drives. Persisted so the choice
  // survives reloads.
  animations: localStorage.getItem("oxagent.animations") !== "off",
  // Tool evidence (Settings → Basic): "on" renders every tool row expanded —
  // raw arguments and output preview visible without clicking each row. The
  // label tier (verb + target + raw-name badge) is always on; this is the
  // operator's see-everything default for debugging agent behavior.
  verboseToolRows: localStorage.getItem("oxagent.verboseToolRows") === "on",
  // Tool-row groups (Settings → Basic): consecutive same-category persisted
  // calls fold under one labeled row. On by default — the fold is the shipped
  // look; "off" restores the flat per-call rows.
  toolRowGroups: localStorage.getItem("oxagent.toolRowGroups") !== "off",
  // Completion sound (Settings → Basic): when the "agent stopped" chime may
  // play. "unfocused" (default) chimes only while the window is not
  // frontmost — the whole point is to be heard after switching away; "always"
  // ignores focus; "off" never plays. The synth lives in state/sounds.js.
  completionSound: localStorage.getItem("oxagent.completionSound") || "unfocused",
  // Mute (Settings → Basic): the one blanket quiet switch. "on" silences
  // every outward noise the app owns — the completion chime, the OS
  // notification banner, and the paired-phone push — in a single move. It is
  // an AND-gate over the settings below rather than a rewrite of them, so
  // un-muting restores the operator's exact choices instead of a remembered
  // copy. In-window toasts are not muted: they are read, not heard, and they
  // carry state the transcript alone may not show.
  muted: localStorage.getItem("oxagent.mute") === "on",
  selectedSessionId: localStorage.getItem("oxagent.selectedSession") || null,
  search: "",
  // Message-content search results (GET /api/v1/sessions/search), merged into
  // the sidebar thread filter. `messageSearchQuery` is the term the current
  // `hits` correspond to — stale results are dropped when the user types on.
  messageHits: [],
  // Routing-decision hits from the same search response (the `decisions`
  // array, #766's labeled `[Auto → <brain>]` shape) — rendered below the
  // message matches as their own group.
  messageSearchDecisions: [],
  messageSearchQuery: "",
  messageSearching: false,
  // Pending inbox-item counts per session (card 74): refreshed by the
  // inbox-badge poller; the overflow Inbox… item renders the count.
  inboxPending: {},
  // Per-session message feedback (GET /api/v1/sessions/:id/feedback), keyed
  // by session id → Map<message_id, {rating, note?, created_at, updated_at}>.
  // Hydrated on session load; the transcript thumbs read it so re-renders
  // never refetch.
  messageFeedback: {},
  // Brief "note saved" markers for the transcript feedback rows, keyed by
  // `<session_id>:<message_id>` — set on a successful note PUT, cleared after
  // ~2s (render/feedback row shows the inline saved state — the success path
  // shows this instead of a toast per save).
  feedbackNoteSaved: {},
  // Per-session temperature mirror for the composer pill, keyed by session id
  // → { value (override|null), default }. Hydrated on session load (single
  // GET, like the plan-mode mirror); written by the pill and kept in sync by
  // the Session Settings modal's temperature row (both hit the same route).
  temperatureOverrides: {},
  // Per-session reasoning-effort mirror for the composer's thinking picker,
  // keyed by session id → { value (override|null), default }. Same lifecycle
  // as temperatureOverrides: hydrated on session load, written by the picker
  // (PATCH reasoning-effort), read for the effective level + source line.
  reasoningOverrides: {},
  // Per-session autonomous-failover mirror for the composer's Autonomous
  // pill, keyed by session id → { value: bool }. Hydrated on session load
  // (idle pill wave, GET autonomous); written by the toggle (PATCH
  // autonomous). On = unattended operation where the dispatch ladder may
  // reorder for provider health and a tripped primary demotes.
  autonomousModes: {},
  // Per-session failover-roster mirror, keyed by session id →
  // { value: [profile names in ladder order] | null }. Same lifecycle; the
  // editor writes the whole list per change (PATCH roster; null = the
  // selected profile's configured fallback chain).
  failoverRosters: {},
  // Per-session live failover mirror, keyed by session id →
  // { requested_agent, selected_agent }. Set while a run's dispatch walked
  // past the pinned agent onto a fallback (the `oxloop.agent.failover` frame)
  // and cleared at the run's next start or terminal. The model picker reads it
  // to name the agent actually serving the turn, so the pin the operator chose
  // is never silently mistaken for the brain answering.
  servingAgent: {},
  // Per-session effective approval-policy mirror for the composer's
  // permission pill, keyed by session id → { value, default }. Hydrated on
  // session load; written by the pill's menu items (PATCH approval-policy —
  // sandbox_mode is never touched here) and by the Full Access modal.
  approvalPolicies: {},
  // New-thread Full Access default (Settings → Advanced). A stored PREFERENCE,
  // not a mode: when on, each thread created from this app is stamped with its
  // own per-session pair (approval policy = unattended, sandbox = full access)
  // through the same PATCH routes the composer pill writes, so the derived
  // Full Access state stays the only read and the pill can still drop it on any
  // thread. Off (the default) means a new thread inherits the configured
  // `[security]` defaults like every other thread; CLI threads, swarm children,
  // and benchmark cells never read this flag at all.
  fullAccessDefault: localStorage.getItem("oxagent.fullAccessDefault") === "on",
  // Mid-run Send behavior (Settings → Advanced). "interrupt" (the default and
  // the long-standing behavior) stops the live run and delivers the draft right
  // after it, partial output kept; "queue" leaves the run alone and holds the
  // draft in the session queue until the run reaches its natural end. The
  // other behavior stays one gesture away mid-run — hold Send, or press
  // hold Send — so the stored pick is a default, never a lock.
  sendWhileRunning: localStorage.getItem("oxagent.sendWhileRunning") === "queue" ? "queue" : "interrupt",
  centerTab: localStorage.getItem("oxagent.centerTab") || "chat",
  toasts: [],
  // Gateway liveness mirror (state/gateway-health.js poll): true once the
  // gateway missed consecutive health checks — renders the "Gateway down"
  // banner with a one-click restart instead of a silently dead window.
  gatewayDown: false,
  // Docked nav rail: open by default on first run, remembered thereafter —
  // except on a narrow viewport, where the sidebar is a transient drawer that
  // always boots closed (initialSidebarOpen above).
  sidebarOpen: initialSidebarOpen(storedSidebarOpen, isNarrowViewport()),
  // Embedded terminal panel: closed by default, remembered thereafter. The
  // live xterm instance lives in src/terminal.js (module-local) — this flag
  // only controls the panel's open/closed CSS class + chrome render. Browser
  // mode has no PTY backend, so a desktop session's open flag doesn't
  // restore there (the rail toggle is hidden with it).
  terminalOpen: isWebMode() ? false : localStorage.getItem("oxagent.terminalOpen") === "true",
  // Whether the "Rebuild Gateway" button should show. Populated once on startup
  // by querying is_dev_build (a Tauri command) — true only when the bundled
  // binary is the dev fallback at <repo>/target/release/oxagent. Packaged builds
  // have no source tree to rebuild from, so the button stays hidden there.
  canRebuild: false,
  // Dev builds only: does the built release gateway predate the newest
  // gateway source file (crates/**)? Refreshed from dev_gateway_freshness on
  // startup and whenever the app settings menu opens; drives the "(source
  // changed)" suffix on the Rebuild Gateway menu item. Always false in
  // packaged builds — there's no source tree to compare against.
  gatewayStale: false,
  // The header overflow ("⋯") menu. Closed on outside click, Escape, tab
  // switch, or any menu-item action.
  menuOpen: false,
  // Per-card overflow ("⋯") menu on benchmark run cards. `null` or a key
  // like "run:<run_id>". Dismissed by the same handlers as `menuOpen`.
  cardMenu: null,
  // Scorecard task rows expanded to show the model's output. Set of
  // task_run_id strings. Part of the render signature so expanded rows
  // survive background refresh without collapsing.
  expandedTaskRuns: new Set(),
  // The scorecard's failure filter: the kind of failure the task list is
  // narrowed to ("expected_text", "timeout", …), or null for the whole list.
  // Set by the run story's buckets — the summary IS the navigation.
  benchmarkFailureFilter: null,
  // Flight receipts fetched for expanded task rows, keyed by receipt_id →
  // { final_response, prompt_tokens, ... }. One fetch per receipt per
  // session; the lazy-load action populates this.
  receiptCache: {},
  benchmarkCellUsage: Object.create(null),
  loadingBenchmarkCellUsage: new Set(),
  // receipt_id values currently being fetched, so the row shows a loading
  // state without re-issuing the request on re-render.
  loadingReceipts: new Set(),
  // receipt_id → error message when a lazy receipt fetch failed. The row stays
  // expanded with an inline error + Retry (see scorecard taskOutputPanel) rather
  // than collapsing and dropping the error into the global banner.
  receiptErrors: {},
  // Benchmark cell artifacts (GET /benchmark-runs/:run/tasks/:cell/artifacts),
  // keyed by task_run_id → { captured, artifacts: [{path, size, mime, content,
  // preview}], skipped }. Populated lazily when a task row expands; `preview`
  // carries the rendered PNG data URL so every paint stays a pure string render.
  taskArtifacts: {},
  // task_run_id values whose artifacts are in flight (row shows "Loading…"
  // instead of re-issuing the request on each paint).
  loadingTaskArtifacts: new Set(),
  // task_run_id → error message for a failed artifact fetch (inline + retry).
  taskArtifactErrors: {},
  // The side-by-side artifact gallery: { benchmarkId, taskId, columns: [{runId,
  // label, status, artifacts, preview, error, loading}] } — null when closed.
  // Columns are one per run (model), so the same task is compared across models.
  artifactGallery: null,
  info: null,
  fleet: null,
  providerConfig: null,
  gatewaySettings: null,
  agentLoopSettings: null,
  // The operator's network posture (GET /api/v1/security-settings):
  // `{ network_policy: { enabled } }`. Whether a `network: true` call may be
  // asked for at all — Settings → Advanced → Network owns the dial.
  securitySettings: null,
  // The `[consult] enabled` switch (GET /api/v1/consult-settings):
  // `{ enabled }`. Settings → Advanced owns the dial; the gateway registers
  // or unregisters the `consult` tool from it on reload.
  consultSettings: null,
  // The live config file as text (GET /api/v1/config-file):
  // `{ path, contents }`. Settings → Advanced → "Config file" edits it, and a
  // save lands through the same reload a hand edit does — no restart.
  configFile: null,
  // Brain Router (Auto mode) settings — loaded lazily by
  // loadBrainRouterSettings() when the Auto settings modal opens. Null until
  // first load; the modal renders a "Loading…" state while it's missing.
  routerSettings: null,
  // Harness/recovery profile catalog and active selection. Loaded when the
  // Settings modal opens so the normal chat paint stays fast.
  recoverySettings: null,
  memorySettings: null,
  // Durable system-prompt catalog (GET /api/v1/system-prompts). Loaded lazily
  // when the provider modal opens so it can populate the preset dropdown.
  // Empty until first load; the modal renders gracefully while it's missing.
  promptPresets: [],
  discoveredModels: [],
  // Model id → provider-reported context window from the last discovery
  // (entries that reported none are absent). Prefills the provider form's
  // context-window field when the operator picks the model.
  discoveredContextWindows: {},
  // Connection id → model ids discovered on that connection, keyed so the
  // composer's model picker can offer each as a one-click pin
  // (`<connection>::<model>`). `discoveredModels` above is the form-scoped
  // flat list; this is the per-connection record the picker reads.
  discoveredByConnection: {},
  sessions: [],
  history: [],
  // The loaded transcript window: `historyOffset` counts the rows on the far
  // side of the window (above it in "tail" mode, below it in "head" mode),
  // and `historyTotal` is the persisted transcript's full length — `null`
  // while unset, never 0-with-rows, so `absoluteHistoryLength()` can fall
  // back to `history.length + historyOffset` before the first page lands.
  historyOffset: 0,
  historyTotal: null,
  historyWindowSide: "tail",
  oxloop: null,
  // Most recent run row for the selected session (list_agent_runs is
  // ORDER BY started_at DESC). Cold-loaded in loadSession() and used by the
  // run-status banner to surface interrupted / max_iterations / failed runs.
  lastRun: null,
  // Durable per-run usage lines keyed by each run's own answer row (the row its
  // `final_message_id` names). Cold-loaded with the thread,
  // so the tokens/throughput line survives the run, a thread switch, and a
  // reload — the live line is accumulated in memory and dies with its stream.
  runUsageByMessageId: new Map(),
  // Command Center state: the cross-session in-flight list from
  // GET /api/v1/command-center. Polled every 2s while the window is open
  // (5s on a phone — api.js owns the cadence);
  // `lastRefresh` is the server timestamp of the latest snapshot. `viewers`
  // maps session_id → other clients' viewer lists (read-only view-state GETs
  // fanned out alongside the snapshot) for the run rows' watching badges.
  // `recentlyEnded` is the snapshot's terminal-run tail (the audit's last
  // finished runs) for the Recently ended section. `endedFilter` narrows that
  // tail to one side of the chat/benchmarks split (persisted like the other
  // small prefs; an unknown stored value falls back to "all") and
  // `endedLimit` pages it — the gateway clamps both and echoes the effective
  // values back. (A compaction's in-flight state is NOT here: it lives in the
  // one session-scoped store, state/context-usage.js, so the board's rows and
  // the thread's own surfaces read the same answer.)
  commandCenter: {
    runs: [],
    // Idle threads that want an eye: a goal loop parked or blocked on a guard
    // it will not cross, or an autonomous session armed with nothing to work.
    // They have no live run, so `runs` cannot carry them.
    attention: [],
    recentlyEnded: [],
    loading: false,
    error: null,
    lastRefresh: null,
    viewers: {},
    endedFilter: ["all", "chat", "bench"].includes(localStorage.getItem("oxagent.ccEndedFilter"))
      ? localStorage.getItem("oxagent.ccEndedFilter")
      : "all",
    endedLimit: 40,
    // Section folds, keyed section name → open. Only keys the operator
    // actually toggled are stored; an absent key falls back to the render's
    // own default table (render/command-center.js), so a section added later
    // needs no migration here — and "open" being the absence of a key means a
    // fresh store reads exactly like the board did before folds existed.
    sections: storedJson("oxagent.ccSections", {}),
    // `[command_center]`'s stall age, echoed by the snapshot (seconds-precision
    // minutes). The 120 is the config default, so the first paint before any
    // snapshot has the same cutoff the gateway would send.
    stalledAfterMinutes: 120,
  },
  // Floating-window registry. Each window is a non-modal "model window" that
  // floats above whatever tab is active, can be dragged by its title bar and
  // resized by its corner handle, and — unless `pinned` — dismisses on an
  // outside click when unfocused. Pin + geometry survive reload (per-window
  // localStorage, see storedFloatWindow above); the open flag never does.
  // Mutators live in state/float.js; per-window anchors/minimum sizes in
  // FLOAT_WINDOW_CONFIG there.
  floatWindows: {
    // 400×640 (was 440): the board is a single column of one-line rows, so a
    // little more than a third of a workspace pane is all it needs; stored
    // 440 widths were the old default, not a choice, and migrate.
    command: storedFloatWindow("command", { w: 400, h: 640, previousDefaultW: 440 }),
    context: storedFloatWindow("context", { w: 340, h: 440 }),
    swarm: storedFloatWindow("swarm", { w: 520, h: 560 }),
    canvas: storedFloatWindow("canvas", { w: 720, h: 560 }),
    progress: storedFloatWindow("progress", { w: 320, h: 380 }),
  },
  benchmarkResults: { benchmarks: [], runs: [] },
  // Benchmark-lab name filter: filters definitions + runs by
  // name/id/description; the rail/skills/archive surfaces filter likewise.
  labSearch: "",
  // Leaderboard scope for the Benchmark Lab: null = no pick yet (the board
  // opens on the most recently run suite), "" = all suites, else a
  // benchmark_id. A pick whose suite is filtered out parks the board on All
  // until the suite returns; rendering never clears the pick itself.
  labLeaderboardBenchmark: null,
  // Set when the benchmark-results/authoring fetch fails: the lab shows its
  // own retryable error state instead of masquerading as a fresh account.
  benchmarksError: null,
  benchmarkAuthoring: null,
  benchmarkAnalytics: null,
  // Durable interactive-run telemetry loaded alongside benchmark analytics.
  // This covers chat, Consult, Swarm, retries, recovery nudges, and tool use.
  agentAnalytics: null,
  agentAnalyticsError: null,
  // Distinct from the initial null: set when loadAnalytics() rejects, so the
  // panel can show an inline error + retry instead of "Loading…" forever.
  analyticsError: null,
  // Operator usage rollup (GET /api/v1/usage-stats): interactive vs benchmark
  // token/cache spend, per model, plus the day series behind the activity
  // calendar. Loaded lazily with the other analytics payloads; the dedicated
  // error field gives the usage panel its own retryable state.
  usageStats: null,
  usageStatsError: null,
  // Daily-activity calendar shape: "grid" (GitHub-style squares, default) or
  // "bubble" (circle area ∝ daily tokens).
  usageHeatVariant: "grid",
  // Daily-tokens trend chart window in days: "7" | "30" (default) | "90". The
  // window is the x-axis length, not a filter — the chart always ends today.
  usageTrendWindow: "30",
  // When the Analytics tab last completed a fetch (epoch ms, null before the
  // first). The hero's "Updated" line renders it so a stale panel is visible as
  // stale instead of passing for current.
  analyticsRefreshedAt: null,
  // Manual composer resize memory: session id → the height the operator
  // dragged the textarea's grip to. While an entry exists, both grow sites
  // (input auto-grow and the post-patch restore) re-apply that height instead
  // of the grow formula — morphdom strips inline styles on re-render, so
  // remembering (not merely skipping) is what makes the dragged height stick.
  // Cleared for a session when its draft changes (typing) so the composer
  // returns to auto-grow on the next message.
  composerUserHeights: new Map(),
  // All-runs explorer page state for the Analytics tab. The explorer pages
  // past the most-recent window via offset pagination on /benchmark-runs.
  // nextOffset = first row index NOT yet loaded (the append cursor);
  // epoch bumps on refresh so an in-flight append discards itself.
  analyticsRunsPage: { runs: [], offset: 0, nextOffset: 0, limit: 50, hasMore: true, loading: false, error: null, epoch: 0 },
  // Which Analytics sub-view is active: "overview" (the fixed 4-card dashboard)
  // or "explore" (the pivot explorer). Defaults to overview so the existing
  // dashboard is what users see first; Explore is the new opt-in surface.
  analyticsView: "overview",
  // Which Analytics tab is active: "usage" (the operator's own runs — spend,
  // calendar, run health) or "benchmarks" (the OxMark score dashboard, the
  // pivot explorer, and the all-runs explorer). Individual usage is the default
  // because it is the question the tab is opened for; the benchmark dashboard
  // is one click away. `analyticsView` above is the Overview/Explore control
  // INSIDE the benchmarks tab.
  analyticsTab: "usage",
  // Pivot explorer state. `data` is the most recent BenchmarkPivotResponse;
  // `groupBy`/`metric`/`filters` are the current query, and `chartType` picks
  // the Chart.js rendering. Drives POST /api/v1/benchmark-analytics/pivot.
  pivot: {
    groupBy: "model",
    metric: "pass_rate",
    filters: { benchmarkId: null, targetAgent: null, status: null, model: null, provider: null },
    chartType: "bar",
    data: null,
    loading: false,
    error: null,
  },
  runWizardBenchmarkId: null,
  // Per-run launch settings collected by the run wizard. All three are stamped
  // onto the run's metadata at creation and surfaced on the scorecard.
  // Temperature defaults to 1.0 — the interactive standard; an explicit 0 is
  // the operator's greedy opt-in. maxTurns is
  // null = "use the per-task default" (each task's own max_iterations — 2 for
  // the base OxMark-14 tasks, larger for the long-horizon ones; there is no
  // uniform "4"). Samples defaults to 1 — one verdict per cell; the operator's
  // `[gateway.runtime] benchmark_default_samples` still wins when set, and the
  // wizard re-reads it when it opens.
  runWizardTemperature: 1,
  runWizardMaxTurns: null,
  runWizardSamples: 1,
  runWizardCellConcurrency: null,
  // The operator's own name for the run they are starting ("" = unnamed).
  // Every surface that shows a run names it by this word first (the shared
  // run identity), so the surface that STARTS the run is where it is asked
  // for — not a second trip to the lab panel's Rename.
  runWizardRunName: "",
  // The external (`pier:<name>`) target roster + the `[benchmark.pier]` harness
  // context, as the gateway last reported it (`GET /benchmarks/pier-targets`).
  // `null` = not fetched or the fetch failed: the wizard then renders its
  // external section from the run-target roster alone and offers no editor,
  // rather than presenting an empty roster as if the host had no targets.
  pierTargets: null,
  benchmarkDetailView: null,
  comparisonRunIds: [],
  // Comparison view flag: when true the task-by-task
  // table renders only the tasks whose verdicts differ across the selected
  // runs. Session view state — the default is the full table.
  comparisonDiffOnly: false,
  viewMode: "chat",
  selectedBenchmarkRunId: null,
  // A benchmark run fetched on demand when the scorecard target isn't in the
  // recently-loaded window (state.benchmarkResults.runs holds ~20; the All-runs
  // explorer paginates past that). Avoids the "run no longer available" dead-end
  // for runs that exist but are simply off-screen.
  pinnedBenchmarkRun: null,
  // The cell transcript the Bench pane is showing, in a slot of its own: a
  // benchmark cell runs as a real supervised session
  // (`benchmark-task:<run>:<target>:<task>`), so its rows are ordinary
  // persisted history — but they belong to the bench view, never the chat
  // timeline, and the two must not share the `history` slot the chat pane
  // streams into.
  benchTranscript: null,
  // The tab a detail overlay (scorecard/definition/comparison) was opened from.
  // Details force centerTab to "benchmarks", so Back restores this origin
  // instead of stranding the user on the Benchmarks tab — e.g. drilling a
  // scorecard from the Analytics All-runs table returns to Analytics.
  detailReturnTab: null,
  attachments: [],
  // Agent Skill packages discovered at <workspace>/.agents/skills.
  skills: [],
  // Skill-catalog fetch failure, surfaced in the Skills tab (a failed load
  // otherwise shows "No skill packages yet", actively hiding the error).
  skillsError: null,
  drafts: storedJson("oxagent.drafts", {}),
  // Live-only messages waiting behind the current turn. The gateway keeps
  // one active run per session, so the desktop drains this FIFO as each stream
  // completes instead of rejecting a fast second send.
  messageQueue: {},
  // Zero-based history index currently being edited; null when the composer
  // is in its normal send mode.
  editingMessageIndex: null,
  // Session ids whose composer is composing a slash command's argument (armed
  // by Enter or a click on an argument command's autocomplete row — every
  // catalog command with a non-empty `args` — disarmed on submit, Esc, or the
  // chip's ×). Ephemeral like `editingMessageIndex`: restoring an armed
  // composer after a reload would silently pin the next message as the
  // argument.
  composingSlashCommand: {},
  archivedSessions: [],
  // Filter text for the archived-threads modal search input.
  archiveFilter: "",
  // Filter text for the Skills view search input.
  skillsSearch: "",
  // Session ids with a send currently in flight (the synchronous latch window
  // in streamSend, before/after the stream object exists). Several threads can
  // send at once, so this is a list, not a single slot.
  sendingSessions: [],
  // Live streaming state, keyed by session id: { [sessionId]: streamObj }.
  // Several threads stream at once (the gateway runs sessions concurrently;
  // one run per session is the server-side invariant). Each streamObj is
  // `{ sessionId, status, content, error, lastMessage, ... }` where status is
  // one of 'thinking' (pre-first-token), 'streaming' (tokens arriving),
  // 'executing', 'reasoning', 'done', 'error', 'stopped'. The render layer
  // reads the VIEWED session's entry through the `streaming` accessor defined
  // below; writers go through the map API in state/streaming.js.
  streams: {},
  // The last user message/goal sent on each session, captured so the inline
  // Retry buttons (stream / swarm / Auto) can re-send without the composer being
  // refilled. Keyed by session id: a background run's message must never be
  // re-sent onto the thread the user is currently viewing (a global slot meant
  // "Retry on thread B" could launch B with A's last message). Overwritten on
  // the next successful send on that session.
  lastUserMessageBySession: {},
  error: null,
  // The last operation that failed, so the global error banner can offer a
  // one-click retry instead of forcing the user to find the action again.
  lastFailedOp: null,
  loading: false,
  // True while a session's message history is being fetched. Distinct from the
  // global `loading` (which covers the initial refreshAll): the transcript uses
  // this to show a skeleton instead of flashing the empty state before history
  // lands when switching threads on a slow gateway.
  historyLoading: false,
  // Per-session approval-policy override for the currently-selected session.
  // `null` = no override set (fall back to the gateway's configured policy);
  // (Per-session approval policy and sandbox mode are read fresh from the
  // gateway each time the Session Settings modal opens — no cold-loaded slots
  // here. The header carries no pickers for them.)
  // Pinned session objective + agent-maintained todo list, cold-loaded in
  // loadSession() and kept live during a run by the `todos_updated` activity.
  // The Progress HUD and the goal overlay render these so the operator can
  // watch the plan unfold. `objective` is null when unset; `todos` is an
  // array (possibly empty).
  objective: null,
  // Session goal row (goal mode): {sessionId, objective, title?, status,
  // token_budget?, tokens_used, iteration, last_run_id?, latest_verification}.
  // Cold-loaded in loadSession, kept live by the goal SSE subscription
  // (state/goal.js); null when the session has no goal.
  goal: null,
  todos: [],
  // Frontend-only hidden benchmark runs. Hidden runs are filtered from the
  // benchmark panel and sidebar but remain on the backend. Stored in localStorage.
  hiddenBenchmarkRunIds: new Set(storedHiddenRuns),
  // Project-path keys ("project:<path>") collapsed in the thread sidebar.
  collapsedProviderGroups: new Set(storedCollapsedGroups),
  // Project-path keys the user expanded past the default 3-thread
  // sidebar cap ("View more"). Non-persisted — a reload resets to the capped
  // view, which is the fast default for large projects.
  sidebarThreadCapsOpen: new Set(),
  // Swarm parents ("swarm:<id>") whose child rows the user expanded via the
  // "N swarm children" badge. Non-persisted — children default collapsed so
  // a parent's worker roster never dominates (or overflows) the rail.
  swarmChildrenOpen: new Set(),
  // Full project_root paths the user pinned to the top of the thread sidebar.
  pinnedProjects: new Set(storedPinnedProjects),
  // Thread sidebar grouping mode: "recent" (default) or "project".
  showHiddenBenchmarkRuns: false,
  showOlderBenchmarkRuns: false,
  contextMenu: null,
  // Grug delegation toggle per session (id → "off" | "on"). Persisted in
  // localStorage. The single source of truth for "may this thread delegate":
  // off = the delegation family stays off the wire; on = it is available and
  // the model picks how many workers a task needs.
  agentsMode,
  // Per-session explicit swarm-launch arm (id → true). Transient: the popover's
  // "Run as Swarm…" quick action sets it for one deliberate goal launch, and
  // the launch (or a cancel) clears it. Never persisted — a restored arm would
  // quietly turn the next ordinary Send into a swarm launch, which is exactly
  // the third composer mode this replaced.
  swarmLaunchArmed: {},
  // Per-session one-shot Auto arm (id → true) behind the model picker's Auto
  // row. Cleared when the send launches the router — the pinned winner takes
  // over the picker afterwards.
  pickerAuto,
  // Per-session plan-mode mirror (id → bool). Server-backed — hydrated from
  // GET /sessions/:id/plan-mode on session load and kept in sync by the
  // toggle + the approval-resolve path. Holds the value for optimistic
  // rendering between a toggle click and the PATCH round-trip. `false`/unset
  // means plan mode is off (the default).
  planMode: {},
  // Per-session Full Access mirror (id → bool). NOT a stored mode flag —
  // Full Access is the composed state of the two per-session dials
  // (approval_policy = unattended AND sandbox_mode = full-access), derived
  // client-side from the effective values the settings GETs return. Hydrated
  // on session load and updated by the Full Access modal + the granular
  // Session Settings selects. False/unset = off (the default).
  fullAccess: {},
  // Per-session requested worker count. The gateway enforces its configured
  // ceiling, so this is a user-facing target rather than a security boundary.
  swarmWorkerCounts: storedSwarmWorkerCounts,
  // Per-session swarm approval policy ("prompt"|"workspace"|"unattended").
  swarmApprovalPolicies: storedSwarmApprovalPolicies,
  // Per-session swarm worker roster (id → array of Small Brain profile ids the
  // swarm may delegate to). Absent/empty = every configured Small Brain.
  swarmWorkerRosters: storedSwarmWorkerRosters,
  // Per-session child sandbox override for swarm launches ("" | "full-access").
  swarmChildSandbox: storedSwarmChildSandbox,
  // Per-session child apply policy for swarm launches ("agent" | "manual").
  swarmApplyPolicy: storedSwarmApplyPolicy,
  // Per-session per-worker thinking levels ({agent_id → effort}); absent keys
  // inherit each profile's configured effort.
  swarmWorkerReasoning: storedSwarmWorkerReasoning,
  // Live [swarm] config from the gateway (GET /api/v1/swarm-settings) —
  // default_workers, max_workers, default_approval_policy, preserve_worktrees.
  // Loaded lazily when the user arms swarm mode. `null` until then; the worker
  // stepper's max_workers read falls back to 64, the built-in default.
  swarmConfig: null,
  // Saved swarm Crews (GET /api/v1/swarm-presets) — global, not per-session.
  // `null` until the first fetch; the Crews fieldset and hint-bar picker read
  // this. `swarmCrewsError` holds the last fetch failure for the modal note.
  swarmCrews: null,
  swarmCrewsError: null,
  // Per-session name of the last-loaded Crew (hint-bar "Crew: <name>" label).
  // Not persisted — a reload shows the generic picker label.
  swarmLoadedCrew: {},
  // The session workspace's git state probe (GET /sessions/:id/git-status),
  // fetched lazily when swarm mode arms — swarm's worktree isolation needs a
  // Git repository. `{ sessionId, isRepo, checked }`; `null` = not yet probed
  // (treated as ready; the swarm hint appears once a probe lands).
  workspaceGit: null,
  // Selected-session view for the composer; background callbacks retain their owner.
  swarms: new Map(),
  get swarm() {
    return this.swarms.get(this.selectedSessionId) ?? null;
  },
  set swarm(run) {
    if (run) this.swarms.set(run.sessionId, run);
    else this.swarms.delete(this.selectedSessionId);
  },

  // Chat-run subagents (Grug Agents): per-session mirrors of delegation
  // child activity arriving on the chat send stream — envelopes carrying a
  // SwarmChildRef. Shaped like the swarm state (waves → children) so the
  // child-card renderer is shared; fed by state/chat-subagents.js. A chat
  // session with no subagent delegation has no entry.
  chatSubagents: {},

  // ─── Project Explorer ───

  // Expanded directory paths in the explorer tree. Persisted to localStorage
  // so collapse state survives re-renders and thread switches.
  explorerExpanded: new Set(
    (() => { try { return JSON.parse(localStorage.getItem("oxagent.explorerExpanded")) || []; } catch { return []; } })(),
  ),
  // Cached project tree from the gateway, keyed by session_id.
  projectTree: null,
  // The session the panel's caches above were fetched for
  // (state/panel-session.js): the watched benchmark cell, else the selected
  // thread. A read whose scope differs re-stamps this and drops the caches.
  explorerScopeId: null,
  // Flat workspace file index for the composer's @-mention picker:
  // { sessionId, entries: [{name, path, status}], truncated } — fetched
  // lazily on the first `@` (loadProjectFileIndex) and cached for the
  // session's lifetime; the picker fuzzy-filters client-side.
  projectFileIndex: null,
  // Global prompt drafts for the composer's `#` picker (render/prompt-drafts.js):
  // the `/api/v1/prompt-drafts` list (newest first), fetched lazily on the
  // first `#` and cached until the Drafts modal writes (invalidatePromptDraftCache).
  promptDrafts: null,
  // Per-directory children cache for the explorer tree: path → TreeEntry[].
  // Lazy-loaded on expand (loadProjectTreeChildren) so fetching a subdirectory
  // doesn't clobber the root listing in projectTree. Cleared on refresh.
  projectTreeChildren: {},
  // Loading state for the tree fetch.
  projectTreeLoading: false,
  // Error state for the tree fetch.
  projectTreeError: null,
  // Currently selected file path in the explorer (relative to workspace).
  // When set, the inspector pane shows the file content.
  selectedFilePath: null,
  // Cached file content from the gateway, keyed by path.
  projectFileCache: {},
  // Loading state for file content fetch.
  projectFileLoading: false,
  // File content error.
  projectFileError: null,
  // Media bytes for the Files panel's viewer and player, keyed by path: the
  // gateway's raw route (`.../project/file/raw`) as `{ mime, size, dataUrl }`
  // for an image or `{ mime, size, objectUrl }` for audio, or `{ error }` when
  // the route refused (unsupported type, oversize, miss). A separate slot from
  // projectFileCache because the two fetches carry different payloads — the
  // text route reports `binary: true` with no content, which is exactly what
  // sends the viewer here.
  projectMediaCache: {},
  // Loaded spool outputs for the truncation notice, keyed by tool
  // call id: `{ status: "loading" | "loaded" | "failed", text?, error? }`.
  // The full text rides only here — never persisted, never sent back.
  spoolOutputs: {},
  // Cached diff from the gateway, keyed by path (null = full diff).
  projectDiffCache: {},
  // The Review tab's per-call view: `{ callId, path, entries }` — the exact
  // file diffs one tool call persisted on its result. A patch chip's click
  // lands here instead of the working-tree read, because the tree moves on
  // (commits, staging, later runs) while the call's diff is fixed. Null = the
  // tab is showing the working tree.
  reviewCallDiff: null,
  // Loading state for diff fetch.
  projectDiffLoading: false,
  // Diff error (transient failures — a restarted gateway, a timeout; the panel
  // offers Retry for these).
  projectDiffError: null,
  // Why the Review tab is showing a scope other than the one that was clicked.
  // Set when a scoped read named a path the gateway cannot resolve: the loader
  // drops the dead scope and re-reads the whole tree, and this line is what
  // keeps that scope change from being silent.
  projectDiffNotice: null,
  // Inspector state: which tab is active ("file" | "diff") and what
  // kind of content is shown ("file" | "artifact" | null).
  inspectorTab: "file",
  inspectorKind: null, // "file" | "artifact" | null
  diffViewMode: "unified", // "unified" | "split"
  // Markdown files in the inspector File tab: rendered document or raw source.
  fileViewMode: "preview", // "preview" | "source"
  // The tabbed right dock (state/side-panel.js): N open surfaces as tabs
  // over the SIDE_PANEL_TYPES registry. Tab ids are stable content keys —
  // the panel viewport host mounts live content against them. Not persisted;
  // the operator opens it, and an agent canvas show opens/focuses it on the
  // pushed tab for the viewed session.
  sidePanel: {
    open: false,
    tabs: [], // [{ id, type }] — open order
    activeTabId: null,
    // Detached into the keep-on-top float window (the dock shows the stub;
    // the float body carries the same tab strip).
    floating: false,
  },
  // Artifact state for swarm child review: { childIndex, swarmRunId,
  // artifact, diff, applying, discarding, error, result }
  artifactReview: null,
  // Canvas panel state — the agent surfaces shown inside the side panel's
  // Canvas tab (browser tabs, generated HTML docs, workspace-file artifacts).
  // Mutators live in state/canvas.js; the CONTENT viewport is mounted
  // imperatively by src/canvas.js (terminal pattern — morphdom never diffs a
  // live iframe). Tabs are the selected session's snapshot from
  // GET /sessions/:id/canvas.
  canvas: {
    tabs: [],
    activeTabId: null,
    loading: false,
    error: null,
    // Browser-tab viewport width preset: "full" (fill the dock) | "390"
    // (phone-ish). Operator-only preference, not persisted.
    viewportWidth: "full",
    // The waiting-for-server probe: { tabId, url } while the active browser
    // tab's URL has not answered yet — the chrome shows the waiting card
    // instead of the iframe until the poll lands. Null once live.
    waiting: null,
    // URLs confirmed reachable this app-run (opaque no-cors fetch succeeded).
    // A tab pointed at one of these builds its iframe immediately.
    liveUrls: new Set(),
  },
  // The benchmark compare stage (actions/compare.js): one run, N finished
  // cells, N live artifact panels. Null = closed; the overlay DOM itself is
  // mounted outside the patch cycle, this carries only the open/closed state.
  compareStage: null,
};

// Stream statuses that mean a run is still producing. Shared by every
// liveness check (isStreaming, webview-recycle's veto, the background-refresh
// cadence) so the set can never drift between them.
export const LIVE_STREAM_STATUSES = new Set(["thinking", "reasoning", "executing", "streaming"]);
export const isLiveStreamStatus = (status) => LIVE_STREAM_STATUSES.has(status);

// The VIEWED session's stream entry, or null — the read model every render
// surface uses. Parallel streams live in `state.streams`; this accessor keeps
// the historic `state.streaming` reads (and the test fixtures' assignments)
// working, now correctly scoped to the selected thread instead of "the one
// stream the window holds".
//   get: state.streams[selectedSessionId]
//   set(streamObj): install into the map keyed by streamObj.sessionId — a
//     background thread's stream must land on its own entry, never on the
//     viewed one.
//   set(null): clear the VIEWED session's entry (the historic `state.streaming
//     = null` teardown shape; teardowns that target a specific non-selected
//     session must use the map directly).
Object.defineProperty(state, "streaming", {
  get() {
    return (state.selectedSessionId && state.streams[state.selectedSessionId]) || null;
  },
  set(streamObj) {
    if (!streamObj) {
      if (state.selectedSessionId) delete state.streams[state.selectedSessionId];
      return;
    }
    state.streams[streamObj.sessionId] = streamObj;
  },
});

/* ─── DOM element bindings (resolved once at module load) ─── */

export const app = document.querySelector("#app");
export const activityRail = document.querySelector("#activityRail");
export const sidebar = document.querySelector("#threadSidebar");
export const chat = document.querySelector("#chatWorkspace");
export const footer = document.querySelector("#appFooter");
export const modal = document.querySelector("#modal");
export const modalContent = document.querySelector("#modalContent");
export const inspector = document.querySelector("#inspectorPane");
export const terminalPanel = document.querySelector("#terminalPanel");

/* ─── localStorage helpers ─── */

export function storedJson(key, fallback) {
  try {
    return JSON.parse(localStorage.getItem(key)) || fallback;
  } catch {
    localStorage.removeItem(key);
    return fallback;
  }
}

/* ─── Theme ─── */

// "system" follows the OS appearance (HIG Dark Mode: people expect apps to
// respect the systemwide setting): the stored preference stays "system" while
// data-theme carries the RESOLVED value, so every [data-theme] rule and the
// light-theme contrast tests keep reading a concrete "dark"/"light". DOMs
// without matchMedia (older test environments) resolve to dark.
export function resolvedTheme(pref = state.theme) {
  if (pref === "light") return "light";
  if (pref === "system" && typeof window !== "undefined" && window.matchMedia) {
    return window.matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
  }
  return "dark";
}

// The blur preference rides the theme applier's pattern: state + localStorage
// + a data attribute the CSS variable rules key off. Called once at module
// init (below) so the material grade is set before first render.
export function applyBlurHeavy(heavy = state.blurHeavy) {
  state.blurHeavy = heavy;
  localStorage.setItem("oxagent.blurHeavy", heavy ? "1" : "0");
  if (typeof document !== "undefined" && document.documentElement) {
    if (heavy) document.documentElement.dataset.blurHeavy = "1";
    else delete document.documentElement.dataset.blurHeavy;
  }
}

// Called once at module init (below) so the palette is set before first render
// — no light/dark flash. Safe to call again to switch live.
export function applyTheme(theme = state.theme) {
  state.theme = theme;
  localStorage.setItem("oxagent.theme", theme);
  if (typeof document !== "undefined" && document.documentElement) {
    document.documentElement.dataset.theme = resolvedTheme(theme);
  }
}

// Re-resolve live while the preference is "system": an OS appearance flip
// repaints without an app restart. The listener is registered once at module
// init; `?.` guards DOMs whose MediaQueryList lacks addEventListener.
if (typeof window !== "undefined" && window.matchMedia) {
  window
    .matchMedia("(prefers-color-scheme: light)")
    .addEventListener?.("change", () => {
      if (state.theme === "system") applyTheme("system");
    });
}

// macOS window citizenship (HIG app-interactions: acknowledge the
// active↔inactive transition) — chrome CSS dims while the window is unfocused.
// Pure presentation state: nothing reads the attribute, so a missed event's
// worst case is a stale dim until the next focus change.
if (typeof window !== "undefined" && window.addEventListener) {
  const setWindowInactive = (inactive) =>
    document.documentElement.toggleAttribute("data-window-inactive", inactive);
  window.addEventListener("blur", () => setWindowInactive(true));
  window.addEventListener("focus", () => setWindowInactive(false));
}

// Accent (HIG Color / Designing for macOS: support personalization — people
// expect to choose colors). data-accent on <html> selects the CSS family;
// "orange" (the ox) is the default and rides :root, needing no block.
const ACCENT_IDS = new Set(["orange", "blue", "purple", "pink", "red", "green", "graphite"]);
const CUSTOM_ACCENT = "custom";

/// Applies the accent family. A preset id stamps data-accent (the sheet's
/// hand-tuned block does the rest); CUSTOM_ACCENT derives a whole family from
/// `customHex` and stamps it as inline `--*-custom` properties, clearing them
/// when a preset takes over — an inline property outranks the sheet, so a
/// leftover would silently override the next family. An unusable custom value
/// falls back to the preset default rather than leaving the app unstyled.
export function applyAccent(accent = state.accent, customHex = state.accentCustom) {
  const wantsCustom = accent === CUSTOM_ACCENT && isHexColor(customHex);
  const resolved = wantsCustom || ACCENT_IDS.has(accent) ? accent : "orange";
  state.accent = resolved;
  localStorage.setItem("oxagent.accent", resolved);
  if (typeof document === "undefined" || !document.documentElement) return;
  const root = document.documentElement;
  const vars = resolved === CUSTOM_ACCENT ? customAccentVars(customHex) : null;
  for (const name of CUSTOM_ACCENT_VAR_NAMES) {
    if (vars && name in vars) root.style.setProperty(name, vars[name]);
    else root.style.removeProperty(name);
  }
  if (vars) {
    state.accentCustom = normalizeHex(customHex);
    localStorage.setItem("oxagent.accentCustom", state.accentCustom);
  }
  root.dataset.accent = resolved;
}

// Code-syntax theme (Settings → Basic): validate against the registry and
// stamp data-code-theme on <html>. The default is the oxagent set — Monokai
// with the operator's accent as the primary ink — and it follows dark/light
// (a hue-faithful light twin under the light appearance); every other theme
// holds its own palette and surface in both appearances. Validation doubles
// as the migration path: a legacy stored "ox" (the pre-registry default)
// fails the registry check and resolves to the new default, while an
// explicit named choice is kept. Set at init so the first paint resolves
// against the right family (no flash).
export function applyCodeTheme(theme = state.codeTheme) {
  const resolved = CODE_THEME_IDS.has(theme) ? theme : DEFAULT_CODE_THEME;
  state.codeTheme = resolved;
  localStorage.setItem("oxagent.codeTheme", resolved);
  if (typeof document !== "undefined" && document.documentElement) {
    document.documentElement.dataset.codeTheme = resolved;
  }
}

// Density is orthogonal to color theme: it selects the chat transcript's
// layout, not its palette. "terminal" = flat blocks;
// "classic" = rounded bubble cards with avatars. Set at init so the first
// paint resolves against the right density (no flash on switch).
export function applyDensity(density = state.density) {
  const resolved = density === "classic" ? "classic" : "terminal";
  state.density = resolved;
  localStorage.setItem("oxagent.density", resolved);
  if (typeof document !== "undefined" && document.documentElement) {
    document.documentElement.dataset.density = resolved;
  }
}

// Interface zoom — a page zoom through the native webview (WKWebView's
// pageZoom), the same mechanism the browser's own zoom keys drive. Deliberately
// NOT a CSS `zoom` or font-size stamp on <html>: the shell sizes itself with
// 100dvh (styles.css), and a root CSS zoom scales viewport units along with
// everything else, so the window would overflow its own frame above 100%.
// UI_SCALE_MIN/MAX/STEP live above the state singleton — the literal clamps
// its stored factor at module load.

export function clampUiScale(value) {
  const factor = Number(value);
  if (!Number.isFinite(factor) || factor <= 0) return 1;
  return Math.min(UI_SCALE_MAX, Math.max(UI_SCALE_MIN, Math.round(factor * 100) / 100));
}

export function applyUiScale(scale = state.uiScale) {
  const resolved = clampUiScale(scale);
  state.uiScale = resolved;
  localStorage.setItem("oxagent.uiScale", String(resolved));
  void syncWebviewZoom(resolved);
  return resolved;
}

// One step in the clicked key's direction, clamped. The percent rounding in
// clampUiScale is what keeps repeated stepping from drifting: 1 + 0.1 × 3 is
// not 1.3 in binary floating point, and the readout would show 130.00000001%.
export function stepUiScale(direction) {
  return applyUiScale(state.uiScale + (direction < 0 ? -1 : 1) * UI_SCALE_STEP);
}

export function resetUiScale() {
  return applyUiScale(1);
}

// Which zoom-stepper controls sit at an end of the range. The card's markup
// and the in-place sync (syncSettingsSegments) both read this, so a freshly
// painted modal and a live-updated one cannot disagree about where the ends
// are — a modal opened at 200% must not offer a "larger" button that does
// nothing.
export function uiScaleLimits(scale = state.uiScale) {
  return {
    down: scale <= UI_SCALE_MIN,
    up: scale >= UI_SCALE_MAX,
    reset: scale === 1,
  };
}

// Browser mode has no native zoom and needs none — the host browser's own
// zoom keys already scale the page, which is why the app never intercepts
// them there. On the desktop a shell built without the webview zoom
// permission throws here; the stored preference still holds and applies on
// the next launch, so a missing permission degrades to "no zoom this run"
// rather than an error in the operator's lap.
async function syncWebviewZoom(scale) {
  if (isWebMode()) return;
  try {
    const { getCurrentWebview } = await import("@tauri-apps/api/webview");
    await getCurrentWebview().setZoom(scale);
  } catch { /* no native zoom available — the preference outlives this run */ }
}

// Canvas panel — persist the operator's enable/disable choice. Pure state +
// localStorage here (no DOM side effects): closing an open dock and the
// re-render are the caller's job, since both live above this module.
export function applyCanvasEnabled(enabled = state.canvasEnabled) {
  const resolved = enabled === true || enabled === "on";
  state.canvasEnabled = resolved;
  localStorage.setItem("oxagent.canvas", resolved ? "on" : "off");
}

// Progress HUD auto-open policy — persist "auto" | "off" (see the state
// field above). Pure state + localStorage; the re-render is the caller's job.
export function applyProgressHud(mode = state.progressHud) {
  const resolved = mode === "off" ? "off" : "auto";
  state.progressHud = resolved;
  localStorage.setItem("oxagent.progressHud", resolved);
}

// Motion kill-switch — persist "on" | "off" and stamp data-animations on
// <html> so the CSS ambient loops (spinners, shimmer sweeps, pulses) can key
// off it. The prefers-reduced-motion media block stays authoritative for the
// OS preference; this is the in-app override, default on.
export function applyAnimations(enabled = state.animations) {
  const resolved = enabled === true || enabled === "on";
  state.animations = resolved;
  localStorage.setItem("oxagent.animations", resolved ? "on" : "off");
  if (typeof document !== "undefined" && document.documentElement) {
    document.documentElement.dataset.animations = resolved ? "on" : "off";
  }
}

// Verbose tool rows — persist "on" | "off" and flip the state flag the tool
// row renderer reads as its default-open. User row toggles still win per row
// (detailsOpenAttr intent), so this only moves the default, never pins.
export function applyVerboseToolRows(enabled = state.verboseToolRows) {
  const resolved = enabled === true || enabled === "on";
  state.verboseToolRows = resolved;
  localStorage.setItem("oxagent.verboseToolRows", resolved ? "on" : "off");
}

// Tool-row groups — persist "on" | "off" and flip the flag transcriptBlocksHtml
// reads before folding consecutive same-category calls. Display-only: results,
// ordering, and per-cell contents never change with it.
export function applyToolRowGroups(enabled = state.toolRowGroups) {
  const resolved = enabled === true || enabled === "on";
  state.toolRowGroups = resolved;
  localStorage.setItem("oxagent.toolRowGroups", resolved ? "on" : "off");
}

// New-thread Full Access default — persist "on" | "off" for the thread-create
// paths (they read it through `armNewThreadFullAccess`). This write is only the
// PREFERENCE: no session is touched, so turning it off never disarms a thread
// that already carries the pair, and turning it on never arms existing threads.
export function applyFullAccessDefault(enabled = state.fullAccessDefault) {
  const resolved = enabled === true || enabled === "on";
  state.fullAccessDefault = resolved;
  localStorage.setItem("oxagent.fullAccessDefault", resolved ? "on" : "off");
}

// Completion sound policy — persist "off" | "unfocused" | "always" (see the
// state field above). Pure state + localStorage; playback itself lives in
// sounds.js and reads the flag at each terminal event.
export function applyCompletionSound(mode = state.completionSound) {
  const resolved = mode === "off" || mode === "always" ? mode : "unfocused";
  state.completionSound = resolved;
  localStorage.setItem("oxagent.completionSound", resolved);
}

// Mid-run Send behavior — persist "interrupt" | "queue". Pure preference: it
// changes what the NEXT mid-run send does, never a run already in flight, and
// the per-send override travels with the gesture (hold Send), not
// with this flag.
export function applySendWhileRunning(mode = state.sendWhileRunning) {
  const resolved = mode === "queue" ? "queue" : "interrupt";
  state.sendWhileRunning = resolved;
  localStorage.setItem("oxagent.sendWhileRunning", resolved);
}

/// The behavior a mid-run send takes right now: the operator's stored pick
/// unless this send carries its own (`override`). One resolver for the button
/// title, the dispatch, and the hold gesture, so the words on the pill can
/// never disagree with what pressing it does.
export function midRunSendBehavior(override) {
  if (override === "interrupt" || override === "queue") return override;
  return state.sendWhileRunning === "queue" ? "queue" : "interrupt";
}

/// The behavior one intentional gesture away: hold Send mid-run
/// runs the other one, then the stored default takes over again.
export function alternateMidRunSendBehavior() {
  return midRunSendBehavior() === "queue" ? "interrupt" : "queue";
}

// Blanket mute — persist "on" | "off". This is the one switch that silences
// the app: it is ANDed onto the completion-sound policy, the OS notification
// banner, and the paired-phone push rather than overwriting them, so the
// operator's individual choices survive untouched and un-mute is exact.
// Every noise path reads state.muted at the moment it would fire, so this
// never has to reach into the paths that read it.
export function applyMute(enabled = state.muted) {
  const resolved = enabled === true || enabled === "on";
  state.muted = resolved;
  localStorage.setItem("oxagent.mute", resolved ? "on" : "off");
  return resolved;
}

// Set the palette + density immediately on load so styles resolve against
// the right theme before anything renders.
applyTheme();
applyBlurHeavy();
applyAccent();
applyCodeTheme();
applyDensity();
applyAnimations();
// The native webview zoom does not survive a relaunch (or the webview
// recycle), so the stored factor has to be re-asserted on every boot.
applyUiScale();

/* ─── Live state accessors ─── */
// Direct getters over `state`. Kept here (not in format.js) because each is a
// thin read of a state slice, not a pure transform — they close over `state`.

export const selectedSession = () => state.sessions.find((session) => session.session_id === state.selectedSessionId) || null;
export const currentDraft = () => state.drafts[state.selectedSessionId] || "";

// Grug delegation helpers. `getAgentsMode(id)` is the single read for "may
// this thread delegate" — the footer's Grug pill, the send branch, and the
// composer render all consult it. Two states: `"off"` (normal chat, family off
// the wire) and `"on"` (normal chat with the delegation family available; the
// model decides whether a task needs zero, one, or several workers). Unknown
// sessions read `"off"`.
//
// An explicit stored choice wins in BOTH directions — that is what makes a
// deliberate Off beat a stale `oxagent.swarm_tools` launch stamp on an
// ordinary Send. Only an unpinned top-level chat follows the gateway default.
export function getAgentsMode(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return "off";
  const stored = state.agentsMode?.[id];
  if (stored === "on" || stored === "off") return stored;
  const surface = state.grugRosters?.[id]?.surface;
  if (surface === "on" || surface === "off") return surface;
  if (state.swarmConfig?.default_on !== true) return "off";
  return state.sessions.find((session) => session.session_id === id)?.parent_session_id ? "off" : "on";
}

export function setAgentsMode(mode, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  const next = mode === "on" || mode === "subagents" || mode === "swarm"
    ? "on"
    : mode === "off" || mode === "solo"
      ? "off"
      : null;
  if (!next && mode !== "auto") return;
  if (!state.agentsMode) state.agentsMode = {};
  if (mode === "auto") delete state.agentsMode[id];
  else state.agentsMode[id] = next;
  const saved = { ...storedJson("oxagent.agentsMode", {}), ...state.agentsMode };
  if (mode === "auto") saved[id] = "auto";
  localStorage.setItem("oxagent.agentsMode", JSON.stringify(saved));
}

/// Whether the operator explicitly armed a swarm launch for this session (the
/// popover's "Run as Swarm…" quick action). Only this arm routes Send into a
/// launch; the Grug toggle never does.
export function getSwarmLaunchArmed(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return false;
  return state.swarmLaunchArmed?.[id] === true;
}

export function setSwarmLaunchArmed(armed, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  const next = { ...(state.swarmLaunchArmed || {}) };
  if (armed) next[id] = true;
  else delete next[id];
  state.swarmLaunchArmed = next;
}

// The model picker's one-shot Auto arm. Cleared by the send path when the
// router launches — the pinned winner takes the picker over afterwards.
// In-memory only: an armed thread must not survive a restart (the operator
// picks a model or Default to exit; a stale localStorage arm re-routing a
// thread days later is exactly the failure this refuses to preserve).
export function getPickerAuto(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return false;
  return state.pickerAuto?.[id] === true;
}

export function setPickerAuto(armed, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  const next = { ...(state.pickerAuto || {}) };
  if (armed) next[id] = true;
  else delete next[id];
  state.pickerAuto = next;
}

/// Slash-argument composition helpers. Arming is client-only: the armed command
/// is written into the draft itself (`/goal `, or `/skill <name> ` when a skill
/// row armed it), so the composer mirror draws it inline with its glyph and
/// submit sends the draft as typed — one path for a typed, tab-completed and
/// popup-picked command. What the mode adds is behaviour around the text: it
/// keeps the slash palette closed for the rest of the composition (an argument
/// starting with "/" — a goal like "/normalize imports" — must not reopen it)
/// and it names the command in the placeholder. Never persisted — an armed
/// composer restored from localStorage would turn the operator's next message
/// into a command argument.
export function getComposingSlashCommand(sessionId) {
  const id = sessionId || state.selectedSessionId;
  return (id && state.composingSlashCommand?.[id]?.mode) || null;
}

/// The skill name an armed `/skill` composition carries, or `null` for every
/// other mode (and for the bare `/skill` row, which has no name yet). The
/// placeholder names the skill the argument will run.
export function getComposingSlashLabel(sessionId) {
  const id = sessionId || state.selectedSessionId;
  return (id && state.composingSlashCommand?.[id]?.label) || null;
}

export function setComposingSlashCommand(mode, sessionId, label = null) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  if (!state.composingSlashCommand) state.composingSlashCommand = {};
  state.composingSlashCommand[id] = mode ? { mode, label } : null;
}

// Plan-mode get/set. Unlike composerMode this is server-backed (the override
// lives in session metadata as `oxagent.plan_mode`), so `setPlanMode` only
// updates the optimistic local mirror — the caller PATCHes the server and the
// resolved value is re-synced on approval resolve / session load.
export function getPlanMode(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return false;
  return state.planMode?.[id] === true;
}

export function setPlanModeMirror(enabled, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  if (!state.planMode) state.planMode = {};
  state.planMode[id] = enabled === true;
}

// Full Access get/set. Like plan mode this is a mirror over server-backed
// state — but the state is a COMPOSITION of two overrides, not one key, so
// the mirror only ever records the derived boolean. `setFullAccessMirror`
// writes the derived value; the callers (hydration, the Full Access modal,
// the granular Session Settings selects) own computing it from the effective
// approval-policy + sandbox-mode pair.
export function getFullAccess(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return false;
  return state.fullAccess?.[id] === true;
}

export function setFullAccessMirror(active, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  if (!state.fullAccess) state.fullAccess = {};
  state.fullAccess[id] = active === true;
}
export const agents = () => state.fleet?.agents?.length ? state.fleet.agents : state.fleet?.agent_choices || [];
export const providers = () => state.providerConfig?.providers || [];
export const valueOf = (object, ...keys) => keys.map((key) => object?.[key]).find((value) => value !== undefined && value !== null);
export const isSending = () =>
  state.sendingSessions.includes(state.selectedSessionId)
  || isLiveStreamStatus(state.streaming?.status);

const LAST_AGENT_KEY = "oxagent.lastAgent";

function agentId(agent) {
  return agent?.agent_id || agent?.id || "";
}

export function rememberAgentSelection(id) {
  const value = String(id || "").trim();
  if (value) localStorage.setItem(LAST_AGENT_KEY, value);
}

/// The profile a NEW run on the selected session executes — the gateway's
/// own resolution chain (session pin → configured default profile → the
/// fleet's pick → the first profile). The chat send carries only the pin,
/// and every server-side resolver fills an absent pin with the configured
/// default, so this is the truth every "which brain will run" surface shows.
export function effectiveAgentId() {
  const sessionAgent = selectedSession()?.agent_id;
  if (sessionAgent) return sessionAgent;

  const available = providers().length ? providers() : agents();
  const availableIds = new Set(available.map(agentId).filter(Boolean));

  const configuredDefault = available.find((provider) => provider.is_default);
  if (configuredDefault) return agentId(configuredDefault) || null;

  const fleetSelected = state.fleet?.selected_agent_id;
  if (fleetSelected && availableIds.has(fleetSelected)) return fleetSelected;
  return available.map(agentId).find(Boolean) || null;
}

/// UI-preselect resolution: `effectiveAgentId` seeded with the operator's
/// last-used pick. Last-used is CLIENT-ONLY state — no gateway path reads
/// localStorage — so nothing that names the model a thread will run may
/// consult it; those surfaces read `effectiveAgentId`.
export function selectedAgentId() {
  const lastUsed = localStorage.getItem(LAST_AGENT_KEY);
  if (lastUsed) {
    const available = providers().length ? providers() : agents();
    if (available.map(agentId).includes(lastUsed)) return lastUsed;
  }
  return effectiveAgentId();
}
