// The docked nav rail. Two surfaces: the 48px activity rail (always visible,
// icon-based navigation between Chat / Benchmarks / Analytics) and
// the primary sidebar (260px, collapsible — thread list, or
// benchmark/analytics content depending on the active tab).

import { state, esc, railTimeText, fullInstantText, sidebar, activityRail, projectGroupLabel, isSwarmActive, isRouterActive, isStreaming, threadJustSettled, runSettledSig, approvalsForSession, benchmarkMatrix, runIdentity, cellRunLabel } from "../state.js";
import { isNarrowViewport } from "../state/viewport.js";
import { patch, shimmerCards, appSettingsMenu, renderContextMenu, themeMark } from "./_internal.js";
import { icon } from "../lib/icons.js";
import { panelResizeHandle } from "../panel-resize.js";

const NAV_ITEMS = ["chat", "command", "benchmarks", "analytics"];

// Short segment labels fit the 260px sidebar capsule nav; the full names ride
// in title/aria-label so assistive tech and hover never see the truncation.
// "Command" opens the floating Command Center window (not a center tab), so
// it carries a dedicated action + an active state when the window is open.
const NAV_LABELS = { chat: "Chat", command: "Command", benchmarks: "Bench", analytics: "Analytics" };
const NAV_FULL = { chat: "Chat", command: "Command Center", benchmarks: "Benchmarks", analytics: "Analytics" };

// Inline-SVG icons for the collapsed activity rail (currentColor-driven, so
// the active item's accent color applies — emoji ignored color and rendered
// full-color).
const NAV_ICONS = { chat: icon("chat"), command: icon("command"), benchmarks: icon("chart-bar"), analytics: icon("chart-line") };

/// Render the 48px activity rail. It is the COLLAPSED-state nav: while the
/// sidebar is open it hosts the nav cluster, so the rail is hidden (CSS) and
/// skipped here; when the sidebar is collapsed the rail regrows as the compact
/// icon surface so tab switching, the sidebar
/// expand button, and the Terminal toggle stay reachable without the 260px
/// sidebar.
///
/// Memoized: the rail depends only on `centerTab`,
/// `terminalOpen`, `sidebarOpen` (the expand button's label/icon flip), and
/// whether the sidebar is open — all rare changes. `render()` fires on every
/// streaming token batch and every swarm event (bypassing coalescing), so skip
/// the morphdom `patch()` diff when those values are unchanged since the last
/// rail render. See [P2] renderRail.
let railLastKey = null;
export function renderActivityRail() {
  // Below the breakpoint the sidebar never docks (the grid column is 0), so
  // an "open" sidebar there is the overlay drawer and the rail must keep
  // rendering — the ≤880px CSS displays the rail unconditionally, and a
  // JS-side empty would leave the shell a blank dead strip (the broken mobile
  // sidebar). The rail-empties-when-open contract is desktop-only.
  if (state.sidebarOpen && !isNarrowViewport()) {
    // Rail is hidden while the sidebar is open — clear its content so a
    // later collapse regrows it fresh, and skip the DOM diff otherwise.
    railLastKey = null;
    if (activityRail.childElementCount > 0) patch(activityRail, "");
    return;
  }
  // menuOpen belongs in the key: the rail hosts its own app-settings dropdown,
  // and with it omitted the rail never re-rendered when the gear was clicked
  // while collapsed — the only rendered copy sat in the hidden sidebar, so the
  // icon appeared to do nothing (F-VIS-15). The viewport half is the same
  // hazard on a window resize: crossing the breakpoint flips whether the
  // sidebar owns the nav, and without it the memo would skip the
  // regrow-or-empty across the crossing.
  const key = `${state.centerTab}|${state.terminalOpen}|${state.floatWindows.command.open}|${state.sidebarOpen}|${state.menuOpen ?? ""}|${isNarrowViewport() ? "narrow" : "wide"}`;
  if (key === railLastKey) return; // unchanged — skip the DOM diff
  railLastKey = key;
  const items = NAV_ITEMS.map((tab) => {
    // "command" is not a center tab — it toggles the floating window.
    const active = tab === "command"
      ? state.floatWindows.command.open
      : state.centerTab === tab;
    const actionAttr = tab === "command"
      ? 'data-action="command-window"'
      : 'data-action="center-tab"';
    const label = tab[0].toUpperCase() + tab.slice(1);
    return `<button type="button" class="activity-rail-item${active ? " active" : ""}" ${actionAttr} data-tab="${tab}" title="${label}" aria-label="${label}" aria-pressed="${active}">${NAV_ICONS[tab]}</button>`;
  }).join("");
  // Sidebar expand: the collapsed rail's only way back to the 260px sidebar
  // (the sidebar header's ‹ button is hidden with it). The old fixed left-edge
  // strip that served this purpose overlapped the rail and read as a stray
  // bar — an explicit rail button is discoverable and can't cover the icons.
  const expandBtn = `<button type="button" class="activity-rail-item ${state.sidebarOpen ? "active" : ""}" data-action="toggle-sidebar" title="${state.sidebarOpen ? "Collapse sidebar" : "Expand sidebar"}" aria-label="${state.sidebarOpen ? "Collapse sidebar" : "Expand sidebar"}" aria-pressed="${state.sidebarOpen}">${icon(state.sidebarOpen ? "arrow-left" : "sidebar")}</button>`;
  // Terminal toggle: always available in the desktop shell (it's a docked
  // panel, not tab-scoped). Browser mode has no PTY backend — the transport
  // throws on the terminal commands — so the toggle doesn't render there.
  // Client mode doesn't render it either: the PTY would live on THIS Mac,
  // not the paired gateway's machine.
  const terminalBtn = state.webMode || state.clientMode
    ? ""
    : `<button type="button" class="activity-rail-item ${state.terminalOpen ? "active" : ""}" data-action="toggle-terminal" title="Terminal" aria-label="Terminal" aria-pressed="${state.terminalOpen}">${icon("terminal")}</button>`;
  // Settings: the collapsed rail's only route to app settings — the gear pill
  // lives in the sidebar footer, which is hidden while collapsed. Without this
  // entry, Settings/About/Skills are unreachable until the sidebar is expanded.
  // The compact appSettingsMenu opens upward (the rail sits at the bottom).
  patch(activityRail, `${expandBtn}${items}<div class="activity-rail-spacer"></div>${terminalBtn}${appSettingsMenu(true, true)}`);
}

// The sidebar patch is the most expensive piece of the render cycle at scale:
// with 500 sessions the thread list is ~3.4k DOM nodes, and render() fires on
// every stream batch / swarm event / background refresh — none of which touch
// sidebar state. renderActivityRail memoizes on its three inputs; renderSidebar
// gets the same treatment with a cheap signature of everything it draws, so an
// unchanged sidebar skips the morphdom diff entirely.
let lastSidebarSignature = null;
// The sessions and message-hits slices are the expensive part of the sidebar
// signature (one string per row, rebuilt every call). render() fires on every
// stream batch, so an unchanged list must not rebuild ~50 KB of strings per
// frame. Both lists are replaced — never mutated in place — by
// applySessionsList (api.js) and the search handlers (actions.js), so array
// identity is a safe cache key. messaging.js updates a title by replacing the
// row AND the array, preserving that contract.
let sessionsSigCache = null;
let hitsSigCache = null;
let decisionHitsSigCache = null;
function cachedSessionsSig(sessions) {
  if (sessionsSigCache?.list === sessions) return sessionsSigCache.str;
  const str = (sessions || []).map((x) =>
    `${x.session_id}:${x.title ?? ""}:${x.preview ?? ""}:${x.message_count ?? ""}:${x.updated_at ?? ""}:${x.project_root ?? ""}:${x.parent_session_id ?? ""}:${x.forked_from ?? ""}:${x.forked_from_title ?? ""}:${x.active ? 1 : 0}:${x.last_run_status ?? ""}`
  ).join("|");
  sessionsSigCache = { list: sessions, str };
  return str;
}
function cachedHitsSig(hits) {
  if (hitsSigCache?.list === hits) return hitsSigCache.str;
  const str = (hits || []).map((h) => `${h.session_id}:${h.snippet ?? ""}:${h.title ?? ""}:${h.role ?? ""}:${h.timestamp ?? ""}`).join("|");
  hitsSigCache = { list: hits, str };
  return str;
}
function cachedDecisionHitsSig(hits) {
  if (decisionHitsSigCache?.list === hits) return decisionHitsSigCache.str;
  // The decision card renders every one of these fields — a fingerprint that
  // skipped any of them would leave a stale `[Auto → …]` row on screen.
  const str = (hits || []).map((h) =>
    `${h.session_id}:${h.title ?? ""}:${h.chosen_agent ?? ""}:${h.chosen_role ?? ""}:${h.strategy ?? ""}:${h.confidence ?? ""}:${h.rationale ?? ""}:${h.message_excerpt ?? ""}`
  ).join("|");
  decisionHitsSigCache = { list: hits, str };
  return str;
}
// The rail's LOCAL liveness — every run this client already knows about but
// that `sessions[].active` cannot report yet, because the polled flag only
// arrives with the next `GET /api/v1/sessions`.
//
// This is the signature half of the badge-latency fix: `renderSidebar` skips
// its whole patch when the signature is unchanged, so a fingerprint that omits
// these signals means a run starting here re-paints NOTHING — the "running"
// animation waits for the next poll (up to a full idle interval), which is
// exactly the reported "the animation comes super late compared to when a
// thread starts". Include the live stream, the in-flight send, and the router
// run alongside the swarm entry above, per session and status.
function localLivenessSig() {
  const streams = state.streams || {};
  const sending = state.sendingSessions || [];
  const ids = new Set([...Object.keys(streams), ...sending]);
  let sig = "";
  for (const id of [...ids].sort()) {
    const status = streams[id]?.status || "";
    if (status || sending.includes(id)) sig += `${id}:${status}:${sending.includes(id) ? 1 : 0},`;
  }
  return sig;
}

/// The Bench rail's fingerprint: the run rows and how far each has got. The
/// sidebar patches only when its signature moves, and a benchmark's cells
/// advance without touching any session field — so the runs themselves have to
/// ride the signature or the rail sits frozen on whatever it showed at open.
function benchRailSig() {
  const runs = state.benchmarkResults?.runs || [];
  return runs
    .slice(0, 8)
    .map((run) => `${run.run_id}:${run.status}:${run.task_runs?.length || 0}`)
    .join(",");
}

function sidebarSignature() {
  const s = state;
  // NOTE: deliberately no `selectedSessionId` here. Selection is expressed
  // imperatively (syncSidebarSelection below) — with it in the signature,
  // every thread click re-diffed the whole list (the ~3.4k-node cost above)
  // to change exactly two rows.
  // The timestamp is rendered by the hit card — a fingerprint that
  // skipped it would leave a stale time on screen until something else changed.
  const sets = [
    [...(s.pinnedProjects || [])].sort().join(","),
    [...(s.collapsedProviderGroups || [])].sort().join(","),
    [...(s.sidebarThreadCapsOpen || [])].sort().join(","),
    [...(s.swarmChildrenOpen || [])].sort().join(","),
  ].join("|");
  return [
    s.centerTab,
    s.floatWindows.command.open ? "command-open" : "",
    s.terminalOpen, // footer Terminal pill active state
    s.menuOpen ? "menu" : "",
    s.cardMenu ? "cardmenu" : "",
    s.search,
    s.loading ? 1 : 0,
    s.messageSearchQuery,
    s.messageSearching ? 1 : 0,
    // Swarm-badge liveness: the children badge flips live↔idle on the swarm
    // slice's status, so a swarm starting or finishing must re-diff the rail
    // even when no session field moved.
    s.swarm ? `${s.swarm.sessionId}:${s.swarm.status}` : "",
    s.router ? `${s.router.sessionId}:${s.router.status}` : "",
    localLivenessSig(),
    // Completion settle (F-DEL-2): transient state ON a row — no session field
    // moves when a run stops, so this fingerprint is what lets the short-circuit
    // see the frame that adds the wash and the one that clears it.
    runSettledSig(),
    // The Bench rail lists run → cells; its rows move with a run's cells, which
    // touch no session field at all. Without this the rail would freeze at
    // whatever it showed when the tab opened.
    benchRailSig(),
    sets,
    cachedSessionsSig(s.sessions),
    cachedHitsSig(s.messageHits),
    cachedDecisionHitsSig(s.messageSearchDecisions),
    queuedWorkSig(),
    approvalSig(),
  ].join(";");
}

// The rail's queued-work markers in one fingerprint. A delivery is silent, so
// that chip is the only trace of in-flight work on a thread the operator is not
// viewing — a queue that drains (or a followup that lands) has to re-diff the
// rail even when no session field moved, or the marker goes stale.
function queuedWorkSig() {
  const queue = state.messageQueue || {};
  const inbox = state.inboxPending || {};
  const ids = new Set([...Object.keys(queue), ...Object.keys(inbox)]);
  let sig = "";
  for (const id of ids) {
    const count = (queue[id] || []).length + (inbox[id] || 0);
    if (count) sig += `${id}:${count},`;
  }
  return sig;
}

// The approval-attention fingerprint (F-DEL-20): a pending approval is
// transient state ON a row — no session field moves when one lands or
// resolves — so without this, `renderSidebar`'s signature short-circuit
// would swallow the frame that paints "needs you" and the one that clears
// It. Same failure as the settle's rail/ transcript expiry,
// pointed the other way: a class the signature can't see never paints.
function approvalSig() {
  const sessions = state.sessions || [];
  let sig = "";
  for (const s of sessions) {
    if (approvalsForSession(s.session_id).length) sig += `${s.session_id},`;
  }
  return sig;
}

// The session id whose selection state (row `active` class, the current-item
// marker on the row's button, and the containing group's `contains-active`
// accent) is currently applied in the sidebar DOM. Undefined until the first
// sync — nothing to un-apply.
let appliedSelectedSessionId;

// Apply the current selection to the sidebar DOM without a re-render: clear
// the row that carried the selection, mark the newly selected one, and move
// the containing group's quiet selected signal. Bounded work — two attribute
// queries regardless of list size — which is why selection can stay out of
// the sidebar signature.
function syncSidebarSelection() {
  const selected = state.selectedSessionId || "";
  if (selected === appliedSelectedSessionId) return;
  // Clear the row that carried the selection (a card can appear at most once
  // — swarm children are filtered out of the top-level list and render only
  // nested).
  if (appliedSelectedSessionId) {
    for (const row of sidebar.querySelectorAll(`.thread-card[data-session="${attrSelectorValue(appliedSelectedSessionId)}"]`)) {
      row.classList.remove("active");
      row.querySelector(".thread-card-body")?.removeAttribute("aria-current");
    }
  }
  let nextRow = null;
  if (selected) {
    for (const row of sidebar.querySelectorAll(`.thread-card[data-session="${attrSelectorValue(selected)}"]`)) {
      row.classList.add("active");
      row.querySelector(".thread-card-body")?.setAttribute("aria-current", "true");
      nextRow ??= row;
    }
  }
  for (const label of sidebar.querySelectorAll(".provider-group-label.contains-active")) {
    label.classList.remove("contains-active");
  }
  nextRow?.closest(".provider-group")?.querySelector(".provider-group-label")?.classList.add("contains-active");
  appliedSelectedSessionId = selected;
}

// Quote-safe interpolation for a data-session value inside an attribute
// selector (session ids are gateway-minted UUIDs, but the selector must not
// break on any future id shape).
function attrSelectorValue(value) {
  return String(value).replace(/["\\]/g, "\\$&");
}

export function renderSidebar() {
  const sig = sidebarSignature();
  if (sig === lastSidebarSignature) {
    // Selection may have moved without any signature input changing —
    // apply it imperatively instead of re-diffing the whole list.
    syncSidebarSelection();
    // The context menu is tiny and independent of the sidebar body — keep it
    // fresh even when the sidebar patch is skipped.
    renderContextMenu();
    return;
  }
  lastSidebarSignature = sig;
  // The body belongs to the tab that has one: Chat lists threads, Benchmarks
  // lists the run → cells rail (a cell IS a session you can read, so the rail is
  // the same reading list). Analytics has no rail — the body is empty there.
  const hasBody = state.centerTab === "chat" || state.centerTab === "benchmarks";
  patch(sidebar, `
    ${panelResizeHandle("sidebar")}
    <div class="thread-sidebar-inner">
      <div class="title-row brand-row">
        <button type="button" class="icon sidebar-search-btn" data-action="focus-thread-search" title="Search threads (⌘K)" aria-label="Search threads">${icon("search")}</button>
        <span class="brand-mark-wrap">
          <span class="brand-mark">${themeMark()}</span>
          <span class="brand-name">OxAgent</span>
        </span>
        <div class="sidebar-header-actions">
          <button type="button" class="icon" data-action="hide-sidebar" title="Collapse sidebar" aria-label="Collapse sidebar">${icon("arrow-left")}</button>
        </div>
      </div>
      ${sidebarPrimaryNav()}
      ${hasBody ? sidebarBody() : ""}
      ${sidebarFooter()}
    </div>`, {
    // Keyed thread cards (data-session): the running session's updated_at
    // bumps it to the top of its group every turn it persists, and positional
    // matching pairwise-rewrites every row below the insertion point —
    // any per-row live state (hover, an open kebab, a transition) blipped.
    // Only the list-item cards are keyed. Inner controls (the body button,
    // kebab, fork chip) also carry data-session — keying an element and its
    // descendant with the same key makes morphdom's keyed lookup collapse
    // them and duplicate rows.
    nodeKey: (el) =>
      el.classList?.contains("thread-card") ? (el.getAttribute("data-session") || null) : null,
  });
  // The patch baked the current selection into the HTML — record it so the
  // next signature-skip sync starts from what the DOM actually shows.
  appliedSelectedSessionId = state.selectedSessionId || "";
  renderContextMenu();
}

// The always-visible capsule tab switcher (DeepSeek segmented control) — the
// rail's buttons moved in, so the sidebar owns navigation on every tab and the
// 48px rail only regrows when the sidebar is collapsed.
function sidebarPrimaryNav() {
  const navItems = NAV_ITEMS.map((tab) => {
    // "command" is not a center tab — it toggles the floating window.
    const active = tab === "command"
      ? state.floatWindows.command.open
      : state.centerTab === tab;
    const actionAttr = tab === "command"
      ? 'data-action="command-window"'
      : 'data-action="center-tab"';
    return `<button type="button" class="sidebar-nav-item${active ? " active" : ""}" ${actionAttr} data-tab="${tab}" title="${NAV_FULL[tab]}" aria-label="${NAV_FULL[tab]}" aria-pressed="${active}">${esc(NAV_LABELS[tab])}</button>`;
  }).join("");
  return `<nav class="sidebar-nav" aria-label="Views">${navItems}</nav>`;
}

// Pinned-bottom tool row: Terminal toggles the docked panel, Pair opens the
// phone-pairing QR (desktop only), and Settings opens the app-level menu —
// three EQUAL pills sharing one row (`.sidebar-footer` deals each control the
// same flex third), kept separate from the chat header's per-thread "⋯" menu.
function sidebarFooter() {
  // Client mode: this Mac has no gateway and no project files, so Terminal
  // stays a local-mode surface.
  const terminalTool = state.clientMode
    ? ""
    : `<button type="button" class="sidebar-tool${state.terminalOpen ? " active" : ""}" data-action="toggle-terminal" title="Terminal" aria-label="Terminal" aria-pressed="${state.terminalOpen}">${icon("terminal")}<span class="tool-label">Terminal</span></button>`;
  // Pair rides with the other chrome toggles rather than a row buried at the
  // bottom of the Settings modal — the flow needs broadcast + a scan target,
  // which is an app-level surface, not a provider setting. It is the ONE pill
  // that survives client mode: the sheet it opens is then the connection
  // itself (the other Mac's address + Disconnect), which is this window's only
  // way back to local mode.
  const pairTool = state.webMode
    ? ""
    : state.clientMode
      ? `<button type="button" class="sidebar-tool" data-action="pair-phone" title="Connected — connection details" aria-label="Connected — connection details">${icon("phone")}<span class="tool-label">Connected</span></button>`
      : `<button type="button" class="sidebar-tool" data-action="pair-phone" title="Pair a Device" aria-label="Pair a Device">${icon("phone")}<span class="tool-label">Pair</span></button>`;
  return `<div class="sidebar-footer">${terminalTool}${pairTool}${appSettingsMenu(true)}</div>`;
}

function sidebarBody() {
  // The Bench view gets its own rail. A benchmark cell IS a session with a
  // transcript, so the rail is the same shape as the chat thread list — a list
  // you click to read — but it lists run → cells instead of operator threads,
  // and it replaces the thread list rather than sitting beside it: the Bench tab
  // has no chat, so a chat thread list there would be a door to somewhere else.
  if (state.centerTab === "benchmarks") return benchmarkRail();
  return `${searchInput()}${threadsSection()}`;
}

/// How many runs the Bench rail lists, and how many cells per run. A run's cell
/// count is tasks × models — a big suite fans out to hundreds — so the rail
/// shows the newest sliver and names the rest, which is a reading list, not a
/// census.
const BENCH_RAIL_RUNS = 8;
const BENCH_RAIL_CELLS = 24;

/// Exported for the rail tests: pure HTML, no patch, so the bench rail can be
/// asserted without standing up the sidebar element.
export function benchmarkRail() {
  const runs = (state.benchmarkResults?.runs || []).slice(0, BENCH_RAIL_RUNS);
  if (!runs.length) {
    return `<section class="rail-section rail-section-threads"><div class="rail-section-label thread-section-head"><span>Runs</span><small>0</small></div><div class="empty-guide"><p>No runs yet.</p></div></section>`;
  }
  // The cell the bench pane is currently reading wears an accent ring, so the
  // rail answers "which one am I looking at" without a round-trip to the pane.
  const watched = state.viewMode === "benchmark-cell" ? state.benchTranscript?.sessionId || "" : "";
  const groups = runs.map((run) => {
    const matrix = benchmarkMatrix(run);
    const cells = [];
    for (const lane of matrix?.models || []) {
      for (const [index, slot] of lane.slots.entries()) {
        if (!slot.sessionId) continue;
        const task = matrix.tasks[index];
        const taskName = task?.name || slot.taskId;
        const model = lane.label || "model";
        cells.push({
          sessionId: slot.sessionId,
          samples: run.metadata?.samples ?? 3,
          state: slot.state,
          // Two slots, not one string: the task keeps the row's width priority
          // and the model caps at its own right-aligned lane, so neither can
          // push the other into a mid-word clip the way the joined
          // "task · model" label did.
          taskName,
          model,
          title: `${taskName} · ${model}`,
          // The pane's second line names the RUN this cell belongs to — the
          // operator's own name for it, else its suite. The model belongs to
          // the title, so this line must not repeat it.
          meta: cellRunLabel(run, model),
        });
      }
    }
    const shown = cells.slice(0, BENCH_RAIL_CELLS);
    const hidden = cells.length - shown.length;
    // The run's head names the RUN the way every other surface names it: the
    // operator's label, else the model it measured, else the suite. The rail
    // had its own copy (label, else suite, else id) — which named every
    // unlabelled run of a suite by the SUITE, so two runs of one suite wore
    // the same head in the one list the operator reads to pick a run.
    const identity = runIdentity(run);
    const title = identity.label;
    const isLive = run.status === "running" || run.status === "queued";
    // The run's recency, in the chat rail's own vocabulary: compact rail
    // time, full instant on hover. A finished run reads when it finished; a
    // live one, when it last moved.
    const whenValue = run.updated_at || run.finished_at || run.started_at || run.created_at || "";
    const when = railTimeText(whenValue);
    const fullWhen = whenValue ? fullInstantText(whenValue) : "";
    // A live run's count is a status, not a fraction — the run is still
    // working, and a pulsing dot says "watchable" the way the chat rail's
    // active badge does for a live thread.
    const count = isLive
      ? `<span class="bench-rail-count is-live"><span class="bench-rail-live-dot" aria-hidden="true"></span>${esc(run.status)}</span>`
      : `<span class="bench-rail-count">${run.passed || 0}/${(run.passed || 0) + (run.failed || 0)}</span>`;
    return `<div class="bench-rail-run${isLive ? " is-live" : ""}">
      <div class="bench-rail-run-head">
        <strong title="${esc(identity.tooltip || title)}">${esc(title)}</strong>
        <span class="bench-rail-run-meta">${count}${when ? `<time title="${esc(fullWhen)}">${esc(when)}</time>` : ""}</span>
      </div>
      <div class="bench-rail-cells" role="list">
        ${shown
          .map(
            (cell) =>
              `<div class="bench-rail-cell-item" role="listitem"><button type="button" class="bench-rail-cell is-${esc(cell.state)}${cell.sessionId.replace(/:s\d+$/, "") === watched.replace(/:s\d+$/, "") ? " is-watched" : ""}"${cell.state === "running" ? ' aria-current="true"' : ""} data-action="open-benchmark-cell" data-session="${esc(cell.sessionId)}" data-samples="${esc(cell.samples)}" data-title="${esc(cell.title)}" data-meta="${esc(cell.meta)}" data-live="${cell.state === "running" ? "1" : "0"}" title="${cell.state === "running" ? "Watch this cell's transcript — it is running now" : "Read this cell's transcript"}"><span class="bench-rail-cell-task" title="${esc(cell.title)}">${esc(cell.taskName)}</span><span class="bench-rail-cell-model" title="${esc(cell.model)}">${esc(cell.model)}</span></button></div>`,
          )
          .join("")}
        ${hidden > 0 ? `<span class="bench-rail-more">+${hidden} more cell${hidden === 1 ? "" : "s"}</span>` : ""}
      </div>
    </div>`;
  });
  // The groups ride the chat list's own scroll/width contract
  // (.rail-section-list): minmax(0, 1fr) + overflow-x hidden is what lets a
  // nowrap title ellipsize instead of blowing the sidebar out horizontally —
  // the bench rail rendered bare and re-created the exact blowout that
  // wrapper was built to kill.
  return `<section class="rail-section rail-section-threads"><div class="rail-section-label thread-section-head"><span>Runs</span><small>${runs.length}</small></div><div class="rail-section-list threads bench-rail-list">${groups.join("")}</div></section>`;
}


// The compose row moved into sidebarPrimaryCluster() — one compact primary
// "New Thread" + an icon-only folder button, instead of two full-width buttons.

function searchInput() {
  // The search input is chat-only: it filters threads, which the other tabs
  // don't list. Keeping it mounted only on chat avoids a stale filter visually
  // applied to nothing.
  return `<input data-input="search" value="${esc(state.search)}" placeholder="Search threads…" aria-label="Search threads" />`;
}

function threadsSection() {
  const searchLower = state.search.toLowerCase();
  const searching = searchLower.length > 0;
  // Swarm children are excluded from the sidebar's top-level list. They are
  // worker sessions, not threads the user chats in directly, and bucketing them
  // by their per-child worktree path produced a repeated "WORKTREE" header per
  // child (the slop this redesign fixes). A parent that has children shows a
  // badge instead; expanding it reveals the children inline.
  // The filter includes project_root so searching for a repo folder name finds
  // the threads bound to it — without it only title + session_id match, so a
  // search for a project path the user can see in the group label returns nothing.
  // Forked_from_title/forked_from join the index: a fork's source is
  // cited on the chip, so searching the SOURCE's name or id must surface its forks.
  const sessions = (state.sessions || []).filter((s) =>
    !s.parent_session_id
    && `${s.title || ""} ${s.session_id || ""} ${s.project_root || ""} ${s.forked_from_title || ""} ${s.forked_from || ""}`.toLowerCase().includes(searchLower)
  );
  const hasThreads = sessions.length > 0;
  // On the very first load (no data yet), show skeletons instead of empty
  // states, which otherwise flash before data lands.
  const isFirstLoad = state.loading && !hasThreads;
  // Message-content search: the metadata filter above can't find what was
  // *said*. When a term matches nothing by title, the debounced content search
  // (actions.js) fills `state.messageHits` for the *current* query and these
  // sessions render as a "Message matches" group with a snippet per row —
  // sessions already listed by metadata are deduped out. Routing-decision
  // hits from the same response (`state.messageSearchDecisions`, the #766
  // labeled shape) render as their own "Decision matches" group beneath.
  const contentMatches = state.messageSearchQuery === state.search.trim()
    ? (state.messageHits || []).filter((hit) => !sessions.some((s) => s.session_id === hit.session_id))
    : [];
  const decisionMatches = state.messageSearchQuery === state.search.trim()
    ? (state.messageSearchDecisions || []).filter((hit) => !sessions.some((s) => s.session_id === hit.session_id))
    : [];
  const contentSearching = searching && state.messageSearching
    && state.messageSearchQuery !== state.search.trim();
  // A query that matched ONLY content (messages and/or decisions) renders
  // matches below a head that would otherwise read "Threads 0" — the head
  // Must name what the section actually displays, and the inner
  // group head is redundant when a single group IS the whole section. When
  // both groups render, each keeps its own head so the decision cards are
  // never anonymous beneath a "Message matches" section head.
  const contentOnly = searching && !hasThreads
    && (contentMatches.length > 0 || decisionMatches.length > 0);
  const headLabel = contentOnly
    ? contentMatches.length > 0 ? "Message matches" : "Decision matches"
    : "Threads";
  const headCount = contentOnly
    ? contentMatches.length + decisionMatches.length
    : sessions.length;
  // Inner heads: with threads present both groups carry their own head; in a
  // content-only section the section head names the dominant group, so only
  // the *other* group needs an inner head (the message cards under a
  // "Message matches" head need no repetition; decision cards beneath it
  // would be anonymous without theirs).
  const messageHead = contentOnly ? "" : messageMatchHead(contentMatches);
  const decisionHead = contentOnly && contentMatches.length === 0
    ? "" : decisionMatchHead(decisionMatches);
  const groupBody = (count, head, cards) => count
    ? `${head}<div class="message-matches" role="list">${cards.join("")}</div>`
    : "";
  const contentBody = contentSearching
    ? `<div class="empty-guide empty-guide-compact"><p>Searching messages…</p></div>`
    : groupBody(contentMatches.length, messageHead, contentMatches.map(messageMatchCard))
      + groupBody(decisionMatches.length, decisionHead, decisionMatches.map(decisionMatchCard));
  // A search that matches nothing is distinct from "no threads exist": the
  // former should tell the user their query didn't match, the latter should
  // invite them to start one. Without this, a non-matching search shows the
  // same "No threads yet." empty state as a fresh install.
  const nothingMatched = searching
    && !hasThreads
    && !contentSearching
    && contentMatches.length === 0
    && decisionMatches.length === 0;
  const body = isFirstLoad
    ? shimmerCards(3)
    : hasThreads
      ? renderProjectSections(sessions, indexChildrenByParent(state.sessions || []))
      : nothingMatched
        ? `<div class="empty-guide"><p>No threads match “${esc(state.search)}”.</p></div>`
        : searching
          ? "" // content matches (or in-flight search) render below
          : `<div class="empty-guide"><p>No threads yet.</p></div>`;
  // The container is a plain wrapper (the visible "Threads" heading names the
  // section): with project grouping it owns N group blocks, and a role=list
  // would need every one of its a11y-tree children to be a listitem — the
  // group's own controls (collapse toggle, pin, show-more) would violate
  // aria-required-children and the list announced as empty. The list semantics
  // live on the per-group `.provider-group-list`, whose children are
  // exclusively thread listitems.
  // The head owns both create affordances as compact icon buttons: "+" seeds a
  // plain thread (the default workspace) and the folder opens the New Project
  // modal — a bound thread, optionally with a freshly created folder.
  return `<section class="rail-section rail-section-threads">
    <div class="rail-section-label thread-section-head">
      <span>${headLabel}</span>
      <small>${headCount}</small>
    </div>
    <div class="thread-head-actions">
      <button type="button" class="icon thread-create-btn" data-action="create-session" title="New Thread" aria-label="New Thread">${icon("plus")}</button>
      <button type="button" class="icon thread-create-btn" data-action="create-project" title="New Project…" aria-label="New Project…">${icon("folder")}</button>
    </div>
    <div class="rail-section-list threads">${body}${contentBody}</div>
  </section>`;
}

// A message-content search hit rendered as a thread card: same
// `select-session` contract as a regular row, plus the snippet so the user
// sees *why* the thread matched without opening it.
function messageMatchCard(hit) {
  const sessionId = esc(hit.session_id);
  const title = esc(hit.title || hit.session_id || "New Thread");
  const who = hit.role === "user" ? "You" : hit.role === "assistant" ? "Assistant" : hit.role;
  // The time slot is the recency signal for global search: compact
  // rail-relative ("5m"/"3h"), matching the thread rows; the hover carries
  // the full instant.
  const when = railTimeText(hit.timestamp);
  const fullWhen = hit.timestamp
    ? fullInstantText(hit.timestamp)
    : "";
  return `<div class="thread-card" role="listitem" data-context="thread" data-session="${sessionId}">
    <button type="button" class="thread-card-body" data-action="select-session" data-session="${sessionId}">
      <span class="thread-card-title"><strong title="${title}">${title}</strong>${when ? `<time title="${esc(fullWhen)}">${esc(when)}</time>` : ""}</span>
      <span class="preview message-match-snippet">${who}: ${esc(hit.snippet)}</span>
    </button>
    ${threadCardKebab(hit.session_id)}
  </div>`;
}

/// The label row for a message-match group (rendered above the matches).
function messageMatchHead(hits) {
  return `<div class="rail-section-label thread-section-head message-match-head"><span>Message matches</span><small>${hits.length}</small></div>`;
}

// A routing-decision search hit rendered as a thread card: same
// `select-session` contract as a message match, with the decision line up
// front — the `[Auto → <brain>]` label the recall path uses (#766) — so the
// user sees *why* routing picked a brain without opening the thread.
function decisionMatchCard(hit) {
  const sessionId = esc(hit.session_id);
  const title = esc(hit.title || hit.session_id || "New Thread");
  const agent = esc(hit.chosen_agent || "?");
  const brain = hit.chosen_role === "small" ? "Small Brain" : hit.chosen_role === "big" ? "Big Brain" : "?";
  const strategy = esc(hit.strategy || "?");
  const confidence = typeof hit.confidence === "number"
    ? ` · ${Math.round(hit.confidence * 100)}%`
    : "";
  const line = `[Auto → ${agent}] (${brain}) · ${strategy}${confidence}`;
  const excerpt = esc(hit.rationale || hit.message_excerpt || "");
  return `<div class="thread-card" role="listitem" data-context="thread" data-session="${sessionId}">
    <button type="button" class="thread-card-body" data-action="select-session" data-session="${sessionId}">
      <span class="thread-card-title"><strong title="${title}">${title}</strong></span>
      <span class="preview message-match-snippet">${line}${excerpt ? ` — ${excerpt}` : ""}</span>
    </button>
    ${threadCardKebab(hit.session_id)}
  </div>`;
}

/// The label row for a decision-match group (rendered above the matches).
function decisionMatchHead(hits) {
  return `<div class="rail-section-label thread-section-head message-match-head"><span>Decision matches</span><small>${hits.length}</small></div>`;
}

// Project-mode grouping — the only mode. Buckets sessions by their FULL
// project_root path (the authoritative key) so two folders with the same
// basename (e.g. /a/repo and /b/repo) don't collide into one bucket or share
// collapse state. The displayed label is the basename (via projectGroupLabel);
// sessions with no explicit root share a single "Unsorted" bucket, and
// auto-derived workspaces (the per-thread folders the gateway creates for a
// plain New Thread) share one "Default workspace" bucket so every new thread
// doesn't spawn its own `new_thread_*` group.
//
// Sort order: pinned projects first (alphabetical by label), then unpinned by
// recency (newest updated_at in each bucket, most-recent-on-top). The
// "Default workspace" bucket — where plain New Threads land — competes on
// recency like any other group: it holds the freshest activity, and forcing
// it last buried every new thread below 100+ project rows (the "new thread
// invisible" bug). Only legacy no-root sessions ("Unsorted") pin to the
// bottom. Swarm children are NOT bucketed here — `threadsSection` already
// filtered them out, and a parent that has children shows a badge.
const UNSORTED_KEY = "__unsorted__";
const DEFAULT_WORKSPACE_KEY = "__default_workspace__";

// Auto-derived workspace detection (frontend-only — the sessions API exposes
// project_root but not the gateway's `oxagent.auto_workspace` metadata flag).
// The gateway creates these as direct children of its configured workspace
// (`/api/v1/info` → `workspace`) named `<slug>-<16-hex>` (its
// stable_workspace_suffix). An explicit "New Project…" binding only
// matches if the user picked a folder directly inside the configured workspace
// with exactly that name shape — a cosmetic mis-group, not data loss.
export function isAutoDerivedWorkspace(path) {
  const base = String(state.info?.workspace || "").trim();
  if (!base) return false;
  // Compare segment-wise so leading slashes / trailing separators can't skew
  // the parent match ("/ws/…" vs "/ws").
  const segments = (path || "").replace(/\\/g, "/").split("/").filter(Boolean);
  const baseSegments = base.replace(/\\/g, "/").split("/").filter(Boolean);
  if (segments.length !== baseSegments.length + 1) return false;
  const name = segments[segments.length - 1];
  const parent = segments.slice(0, -1);
  const sameParent = parent.every((segment, i) => segment === baseSegments[i]);
  return sameParent && /-[0-9a-f]{16}$/.test(name);
}

/// One-pass index of swarm children by parent id, computed once per sidebar
/// render. A per-card `childSessionsFor` call is a full sessions scan —
/// O(rows²) per render, freezing thread search
/// and list mutations once the session count grows. Exported for tests.
export function indexChildrenByParent(sessions) {
  const byParent = new Map();
  for (const s of sessions) {
    const parentId = s.parent_session_id;
    if (!parentId) continue;
    if (!byParent.has(parentId)) byParent.set(parentId, []);
    byParent.get(parentId).push(s);
  }
  return byParent;
}

/// The rail's stable live-order memory. A live thread's rail position is
/// pinned to when THIS client first saw the run live — not its `updated_at`,
/// which bumps on every turn and made two busy threads (or the two project
/// groups holding them) swap places on every poll while the operator watched.
/// The stamp lands once per run (live now, not live last render), so a new
/// run still bubbles to the top exactly once and then holds still for the
/// run's duration; entries drop when the run ends and the row falls back to
/// plain recency.
const liveSinceMs = new Map();
let lastSeenLiveIds = new Set();

/// Test-only: clear the live-order memory so a test starts with no stamps.
export function _resetLiveRailOrderForTests() {
  liveSinceMs.clear();
  lastSeenLiveIds = new Set();
}

function noteLiveRailOrder(sessions) {
  const nowMs = Date.now();
  const liveNow = new Set();
  for (const session of sessions) {
    if (threadIsLive(session)) liveNow.add(session.session_id);
  }
  for (const sessionId of liveNow) {
    if (!lastSeenLiveIds.has(sessionId)) liveSinceMs.set(sessionId, nowMs);
  }
  for (const sessionId of liveSinceMs.keys()) {
    if (!liveNow.has(sessionId)) liveSinceMs.delete(sessionId);
  }
  lastSeenLiveIds = liveNow;
}

/// One clock domain for the rail's sort key: a live thread's run-start stamp,
/// else the row's last update — both epoch ms, so the within-band compare and
/// the per-group strongest-row compare stay comparable.
function railOrderKeyMs(session) {
  const since = liveSinceMs.get(session.session_id);
  if (since !== undefined) return since;
  const parsed = Date.parse(session.updated_at || "");
  return Number.isNaN(parsed) ? 0 : parsed;
}

function renderProjectSections(sessions, childrenByParent) {
  noteLiveRailOrder(sessions);
  // key → { label, path, rows }
  const buckets = new Map();
  for (const session of sessions) {
    const path = String(session.project_root || "").trim();
    const isDefault = isAutoDerivedWorkspace(path);
    const key = isDefault ? DEFAULT_WORKSPACE_KEY : path || UNSORTED_KEY;
    if (!buckets.has(key)) {
      buckets.set(key, {
        label: isDefault ? "Default workspace" : path ? projectGroupLabel(path) : "Unsorted",
        // The default bucket has no real path: no pin, no context menu, and
        // its inline "+" creates a plain thread (same as Unsorted).
        path: isDefault ? "" : path,
        rows: [],
      });
    }
    buckets.get(key).rows.push(session);
  }
  // Sort keys: live threads by run-start stamp, idle threads by recency —
  // the stable pair the live-order memory above exists for.
  const byRailOrder = (a, b) => railOrderKeyMs(b) - railOrderKeyMs(a);
  const strongestIn = (rows) => rows.reduce((m, s) => Math.max(m, railOrderKeyMs(s)), 0);
  const groups = [...buckets.entries()].sort(([aKey, a], [bKey, b]) => {
    // "Unsorted" (legacy no-root sessions) always last, regardless of
    // pin/recency; the Default-workspace bucket sorts by recency like any
    // real project so fresh plain threads surface at the top.
    if (aKey === UNSORTED_KEY) return 1;
    if (bKey === UNSORTED_KEY) return -1;
    const aPinned = state.pinnedProjects.has(a.path);
    const bPinned = state.pinnedProjects.has(b.path);
    if (aPinned !== bPinned) return aPinned ? -1 : 1;
    if (aPinned) return a.label.localeCompare(b.label);
    // Unpinned: most-recent-on-top by each bucket's strongest row. A live
    // row's strength is its run-start stamp (stable for the run), so two
    // busy projects hold their order instead of trading places every poll.
    return strongestIn(b.rows) - strongestIn(a.rows);
  });
  return groups.map(([rawKey, { label, path, rows }]) => {
    // Each project group shows its 3 most-recent threads by default, with the
    // header chip revealing the rest. Live threads sort ahead of
    // idle ones: a thread with a run in flight updates its timestamp on every
    // frame, so pure recency let two busy projects swap places (and pushed each
    // other's active threads past the cap) while the operator was watching
    // them. The group header keeps the honest total either way.
    const THREAD_CAP = 3;
    // Running first so the cap never hides the threads that are actually
    // doing work; within each band the stable rail order (live = run-start
    // stamp, idle = recency) holds positions instead of churning them.
    const isLive = (session) => threadIsLive(session);
    const all = [...rows].sort((a, b) => (isLive(b) === isLive(a) ? byRailOrder(a, b) : (isLive(b) ? 1 : -1)));
    const key = `project:${rawKey}`;
    const showAll = state.sidebarThreadCapsOpen.has(key);
    const shown = showAll ? all : all.slice(0, THREAD_CAP);
    const hiddenCount = all.length - shown.length;
    // Collapse key is the full path (or the unsorted sentinel) so same-basename
    // folders don't share state.
    const collapsed = state.collapsedProviderGroups.has(key);
    const title = path || label;
    const pinned = path && state.pinnedProjects.has(path);
    // Real project groups (not the "Unsorted" sentinel) get the inline "+"
    // (new thread here) and pin buttons, and opt into the context menu so a
    // user can right-click → "New Thread here" to start a sibling thread. The
    // Unsorted bucket — where most new threads land — still gets a "+" so the
    // group users see most often has the same inline create affordance (it
    // creates a plain thread, the same as the top-level New Thread button).
    // Real project groups get the hover cluster: the pin mirrors its menu
    // entry and the accent "+" is the primary "New Thread in <project>"
    // affordance — rightmost. The full project menu (new thread, pin, reveal,
    // collapse) is right-click-only: the header row is too narrow to spend a
    // permanent slot on a control one click away. The reveal flow
    // (un-collapse, scroll, toast) confirms where the thread landed.
    const headerActions = path
      ? `<div class="provider-group-actions">
          <button type="button" class="icon provider-group-action${pinned ? " is-on" : ""}" data-action="toggle-pinned-project" data-project-root="${esc(path)}" title="${pinned ? "Unpin" : "Pin"} ${esc(label)}" aria-label="${pinned ? "Unpin" : "Pin"} ${esc(label)}" aria-pressed="${pinned}">${icon(pinned ? "pin-filled" : "pin")}</button>
          <button type="button" class="icon provider-group-action provider-new-here" data-action="create-session-here" data-project-root="${esc(path)}" title="New Thread in ${esc(label)}" aria-label="New Thread in ${esc(label)}">${icon("plus")}</button>
        </div>`
      : rawKey === UNSORTED_KEY || rawKey === DEFAULT_WORKSPACE_KEY
        ? `<div class="provider-group-actions">
            <button type="button" class="icon provider-group-action" data-action="create-session" title="New Thread" aria-label="New Thread">${icon("plus")}</button>
          </div>`
        : "";
    const contextAttrs = path
      ? ` data-context="project-group" data-project-root="${esc(path)}"`
      : "";
    // DeepSeek's folder-accent trick: the group's folder icon tints the brand
    // color when it contains the active session — the quiet selected signal,
    // instead of a loud bar on the row itself.
    const containsActive = rows.some((s) => s.session_id === state.selectedSessionId);
    // The thread-cap toggle rides the group's header row as a LABELED pill —
    // "+N more" while capped, "show less" once open — because a cap toggle
    // must both cost no rail line and name what it does; a bare count read as
    // just another action button. Visible whenever there is anything to
    // reveal OR the cap is currently lifted — gating this on `hiddenCount`
    // alone would strand the open state (an expanded group has nothing
    // hidden, so it would have no way back to the compact view). A collapsed
    // group hides the pill: expanding the group comes first, and the honest
    // count already reads on the head.
    const capToggle = !collapsed && (showAll || hiddenCount > 0)
      ? `<button type="button" class="rail-cap-toggle" data-action="toggle-sidebar-thread-cap" data-provider="${esc(key)}" title="${showAll ? `Show ${THREAD_CAP} most recent only` : `Show ${hiddenCount} more threads`}" aria-label="${showAll ? `Show ${THREAD_CAP} most recent only` : `Show ${hiddenCount} more threads`}" aria-pressed="${showAll}">${showAll ? "show less" : `+${hiddenCount} more`}</button>`
      : "";
    // The group is a labelled role="group" (not a listitem): its children are
    // the collapse toggle, the thread-cap chip, the pin/new-thread actions,
    // and the nested thread list. role="presentation" would flatten the group
    // into the outer container and its buttons would then violate the outer
    // list's required-children rule — the group keeps its own semantics, and
    // the nested role=list owns only listitems (aria-required-children).
    return `<div class="provider-group${collapsed ? " collapsed" : ""}${pinned ? " pinned" : ""}" role="group" aria-label="${esc(label)}" data-provider="${esc(key)}"${contextAttrs}>
      <div class="provider-group-head">
        <button type="button" class="rail-section-label provider-group-label${containsActive ? " contains-active" : ""}" data-action="toggle-provider-group" data-provider="${esc(key)}" title="${collapsed ? "Expand" : "Collapse"} ${esc(title)}" aria-expanded="${!collapsed}"><span class="group-caret">${icon("caret-right")}</span><span class="group-folder">${icon("folder")}</span><span class="provider-group-name">${esc(label)}</span><small>${all.length}</small></button>
        ${capToggle}
        ${headerActions}
      </div>
      <div class="provider-group-list" role="list">${shown.map((session) => threadRailCard(session, childrenByParent.get(session.session_id) || [])).join("")}</div>
    </div>`;
  }).join("");
}

/// Whether a thread row should read as working right now — the ONE liveness
/// resolver for every rail surface (the badge, the live-first ordering, the
/// swarm pill's accent).
///
/// `session.active` alone was the old truth, and it is only as fresh as the
/// last `GET /api/v1/sessions`: a run started from another client (a phone,
/// the CLI, a goal drain) or from this window's own send sat invisible for up
/// to a whole background-refresh interval, which the operator reads as a dead
/// thread. So OR the polled flag with the liveness this client ALREADY holds —
/// a live stream on that session, a send still in flight, a swarm or router
/// run. Local truth is immediate and never lies about its own runs; the polled
/// flag is what covers runs started elsewhere.
///
/// Every signal is session-scoped except the polled flag, so a busy thread
/// never lights its neighbours.
export function threadIsLive(session) {
  const sessionId = session.session_id;
  if (session.active === true) return true;
  if (isStreaming(sessionId)) return true;
  if ((state.sendingSessions || []).includes(sessionId)) return true;
  return isSwarmActive(sessionId) || isRouterActive(sessionId);
}

function threadRailCard(session, children = []) {
  const active = session.session_id === (state.selectedSessionId || "");
  const preview = session.preview || (session.message_count || session.messages_count ? `${session.message_count || session.messages_count} messages` : "No messages");
  const sessionId = esc(session.session_id);
  // The rail's recency follows the compact convention: relative
  // while fresh ("now"/"5m"/"3h"/"2d"), calendar date once it ages; the hover
  // carries the full instant. A bare "Aug 12" made a five-minute-old thread
  // Read the same as yesterday's.
  const when = railTimeText(session.updated_at);
  const fullWhen = session.updated_at
    ? fullInstantText(session.updated_at)
    : "";
  // Swarm children badge: a parent with child sessions shows a pill that
  // expands to reveal the children inline (they're otherwise hidden from the
  // sidebar). Clicking the badge toggles the `swarm:<parentId>` entry in
  // `state.swarmChildrenOpen` — children default COLLAPSED so a parent's
  // worker roster doesn't dominate the rail (and, before the dedicated set,
  // default-expanded child lists overflowed the 260px row horizontally).
  const swarmBadge = children.length
    ? renderSwarmChildrenBadge(session, children)
    : "";
  // Fork lineage chip: a forked row cites its source — the persisted title
  // snapshot when present (it survives renames of either thread), else the
  // source id's uuid head. Hover carries the full source id. Without this a
  // fork is indistinguishable from an original once renamed (the "(fork)"
  // title suffix erases, the lineage keys persist). The chip is also a
  // Navigable control: it carries the same select-session contract
  // as the row but with data-session pointing at the SOURCE thread, so a
  // click jumps to the origin instead of re-selecting the fork. It must stay
  // a <span role="button">, never a <button> — it renders inside the row's
  // own <button>, and nested interactive elements are invalid HTML that
  // browsers hoist into the document body, breaking the row layout. The
  // delegated dispatcher handles the click; actions.js's capture listener
  // stops it before the outer button's native activation can double-fire.
  const forkChip = session.forked_from
    ? (() => {
        const shortId = String(session.forked_from).replace(/^session-/, "").slice(0, 8);
        const label = session.forked_from_title || shortId;
        const hover = `Forked from ${session.forked_from_title ? `${session.forked_from_title} — ` : ""}${session.forked_from}`;
        return `<span class="thread-card-fork" role="button" tabindex="0" data-action="select-session" data-session="${esc(session.forked_from)}" title="${esc(hover)}" aria-label="${esc(`Jump to source thread: ${label}`)}">${icon("fork")}<span class="thread-card-fork-label">${esc(label)}</span></span>`;
      })()
    : "";
  const expandedChildren = children.length && state.swarmChildrenOpen.has(`swarm:${session.session_id}`)
    ? `<div class="swarm-children" role="list" aria-label="Swarm children">${children.map(swarmChildCard).join("")}</div>`
    : "";
  return `<div class="thread-card ${active ? "active" : ""}${threadJustSettled(session.session_id) ? " is-settled" : ""}" role="listitem" data-context="thread" data-session="${sessionId}">
    <button type="button" class="thread-card-body" data-action="select-session" data-session="${sessionId}" title="${esc(preview)}"${active ? ' aria-current="true"' : ""}>
      <span class="thread-card-title"><strong title="${esc(session.title || session.session_id || "New Thread")}">${esc(session.title || session.session_id || "New Thread")}</strong>${forkChip}${threadIsLive(session)
        ? (approvalsForSession(sessionId).length
          ? `<span class="thread-awaiting" role="status" aria-label="waiting for your approval" title="A run is stopped here until you decide — the agent has requested permission"><span class="thread-awaiting-dot" aria-hidden="true"></span>needs you</span>`
          : `<span class="thread-running" role="status" aria-label="running" title="A run is live on this thread"><span class="thread-running-dot" aria-hidden="true"></span>running</span>`)
        : queuedChip(sessionId)}${when ? `<time title="${esc(fullWhen)}">${esc(when)}</time>` : ""}</span>
    </button>
    ${threadCardKebab(sessionId)}
    ${swarmBadge}${expandedChildren}
  </div>`;
}

// The queued marker on a thread card. A delivery is silent, and its trace — the
// composer's queue rows, the inbox — only renders on the thread that made it,
// so a thread with work in flight is invisible from anywhere else. Both counts
// already live in per-session state (the client-side queue, and the inbox count
// cached on the thread's last visit), so this needs no polling of its own: it
// is the last-known truth, and it retires the moment the work leaves.
function queuedChip(sessionId) {
  const count = (state.messageQueue?.[sessionId] || []).length + (state.inboxPending?.[sessionId] || 0);
  if (!count) return "";
  const plural = count === 1 ? "message" : "messages";
  return `<span class="thread-queued" role="status" aria-label="${count} ${plural} queued on this thread" title="${count} queued on this thread">${count} queued</span>`;
}

// The rail thread-card kebab (audit D8): rename/archive/delete were
// right-click-only on rail cards — invisible to anyone who doesn't know the
// convention. The kebab opens the SAME shared item list as the right-click
// menu (threadMenuItems) as the FIXED floating context menu, anchored at the
// button — one menu system, never clipped by the scrolling thread list (the
// earlier in-list dropdown rendered inside the card and was cut off by the
// list's scroll bounds). Hover reveals the button; the menu opens on click.
function threadCardKebab(sessionId) {
  return `<div class="menu-wrap thread-card-kebab">
    <button type="button" class="icon" data-action="open-thread-menu" data-session="${esc(sessionId)}" aria-label="More actions" aria-haspopup="menu" title="More — rename, archive, delete">⋯</button>
  </div>`;
}

// The badge on a swarm-parent thread card. Children default collapsed;
// clicking toggles the `swarm:<parentId>` entry in `state.swarmChildrenOpen`
// (session-only — see core.js), never the persisted project-group collapse set.
// Liveness decides the pill's look, not its function: a live swarm (the true
// swarm signal on the selected thread, the row's run flag otherwise — a swarm
// turn IS an OxLoop turn on the parent, so the parent row reports active)
// keeps today's accent; a finished swarm dims to history. In both states the
// expand/collapse behavior and a11y attributes are identical.
function renderSwarmChildrenBadge(session, children) {
  const parentId = session.session_id;
  const key = `swarm:${parentId}`;
  const expanded = state.swarmChildrenOpen.has(key);
  const count = children.length;
  // The headline counts what is RUNNING. A settled child keeps its row (the
  // operator reopens finished work), but all of them counted together overstate
  // the swarm in flight — four rows beside one working child read as four.
  const active = children.filter((child) => childRunStatus(child) === "running").length;
  const live = threadIsLive(session) || active > 0;
  const noun = (n) => (n === 1 ? "child" : "children");
  const label =
    active > 0
      ? `${active} active swarm ${noun(active)}`
      : `${count} swarm ${noun(count)}`;
  const settled = active > 0 && active < count ? ` — ${count} total, ${count - active} settled` : "";
  return `<button type="button" class="swarm-children-badge${live ? "" : " swarm-children-badge--idle"}" data-action="toggle-provider-group" data-provider="${esc(key)}" title="${expanded ? "Hide" : "Show"} ${count} swarm ${noun(count)}${settled}" aria-expanded="${expanded}">${icon("swarm")}${label}</button>`;
}

/// A swarm child's run status, read from the CHILD RUN's own truth: this
/// client's live state for that session first (a stream, an in-flight send, a
/// swarm/router run, or the polled `active` flag), then the terminal status the
/// run itself settled (`last_run_status`, written by the runner's terminal
/// path). Deliberately never the parent's activity and never the currently
/// selected chat — a busy parent must not make an idle child look live, and a
/// done child must not look busy because another thread is running.
///
/// `""` means "no claim": a child that never finished a run and is not in
/// flight renders no badge at all. Missing data is never guessed as Done.
export function childRunStatus(child) {
  const sessionId = child?.session_id;
  if (!sessionId) return "";
  if (threadIsLive(child)) return "running";
  const status = String(child.last_run_status || "").trim().toLowerCase();
  if (!status) return "";
  if (status === "completed" || status === "succeeded" || status === "complete") return "Done";
  if (status === "failed" || status === "error" || status === "llm_error" || status === "timed_out") return "Failed";
  // A child that spent its whole turn budget settled mid-work with a report in
  // hand — "Stopped" would claim the operator (or a crash) ended it, which is
  // the one thing that did not happen.
  if (status === "max_iterations" || status === "out_of_turns") return "Out of turns";
  // The driving process died (gateway restart). Distinct from a stop: the work
  // is resumable and the row should say why it ended.
  if (status === "interrupted") return "Interrupted";
  // Cancelled / stopped / blocked — and any terminal status this build does
  // not know: settled, not running, not done.
  return "Stopped";
}

// A nested swarm-child row. The label is the child's generated name under its
// wave (`w1 · Ada`); the name is picked at spawn and survives a resume, so the
// operator tracks a child across a retry. A row that predates the naming (or a
// chat child with a different title family) has no name in its title, and the
// compact `child {n}` slot label stands in — a literal "w?" reads as a broken
// template, a bare slot number reads as the child's seat.
//
// Status rides the row itself (a parent badge is not a substitute): the same
// running indicator a top-level thread wears while it works, replaced at
// termination by a quiet text status — Done / Failed / Stopped — so a child
// that stopped cannot spin forever on a stale launch record.
export function childTitleParts(title) {
  const raw = String(title || "").trim();
  // Three title families share the row: a wave seat ("swarm child: Ada · grug")
  // and the two one-off `grug_agent` seats ("grug agent: Ada · grug" on the
  // parent's tree, "grug direct-write: Ada · grug" on the operator's). Only the
  // wave seat earned a wave number, so the grug seats never wear a `w1 ·`
  // prefix, and every family is stripped here or its name never renders.
  const subagent = /^grug (agent|direct-write):/i.test(raw);
  const tail = raw
    .replace(/^grug (agent|direct-write):\s*/i, "")
    .replace(/^swarm child:\s*/i, "")
    .trim();
  const separator = tail.indexOf(" · ");
  if (separator < 0) return { name: "", specialist: tail, subagent };
  return {
    name: tail.slice(0, separator).trim(),
    specialist: tail.slice(separator + 3).trim(),
    subagent,
  };
}

/// The tooltip behind a child's status word: what actually happened, in the
/// runner's own terms, so "Out of turns" is never read as a stop.
function childStatusTitle(runState) {
  switch (runState) {
    case "Done":
      return "This child's run completed";
    case "Failed":
      return "This child's run failed";
    case "Out of turns":
      return "This child used its whole turn budget (max_iterations) and handed back what it had";
    case "Interrupted":
      return "This child's run was interrupted when the process driving it went away — it can be resumed";
    default:
      return "This child's run was stopped before it finished";
  }
}

/// A class-safe slug for the status word ("Out of turns" → `out-of-turns`).
function childStatusClass(runState) {
  return runState
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

function swarmChildCard(child, index) {
  const sessionId = esc(child.session_id);
  const active = child.session_id === (state.selectedSessionId || "");
  const { name, specialist, subagent } = childTitleParts(child.title);
  // A subagent seat wears its own family, never a wave number it never had.
  const seatPrefix = subagent
    ? "grug · "
    : child.wave_index != null
      ? `w${child.wave_index} · `
      : "";
  const label = `${seatPrefix}${name || `child ${index + 1}`}`;
  const hover = specialist ? `${label} — ${specialist}` : label;
  const runState = childRunStatus(child);
  const statusBadge = runState === "running"
    ? `<span class="thread-running" role="status" aria-label="running" title="This child is working right now"><span class="thread-running-dot" aria-hidden="true"></span>running</span>`
    : runState
      ? `<span class="thread-child-status thread-child-status--${childStatusClass(runState)}" role="status" title="${esc(childStatusTitle(runState))}">${esc(runState)}</span>`
      : "";
  // Children are sessions with updated_at — compact rail recency like their
  // Parent row, so a cluster's current worker is identifiable at
  // a glance.
  const when = railTimeText(child.updated_at);
  const fullWhen = child.updated_at
    ? fullInstantText(child.updated_at)
    : "";
  return `<div class="thread-card thread-card--child ${active ? "active" : ""}" role="listitem" data-context="thread" data-session="${sessionId}">
    <button type="button" class="thread-card-body" data-action="select-session" data-session="${sessionId}" title="${esc(hover)} (${esc(child.session_id)})"${active ? ' aria-current="true"' : ""}>
      <span class="thread-card-title"><strong title="${esc(label)}">${esc(label)}</strong>${statusBadge}${when ? `<time title="${esc(fullWhen)}">${esc(when)}</time>` : ""}</span>
    </button>
    ${threadCardKebab(child.session_id)}
  </div>`;
}
