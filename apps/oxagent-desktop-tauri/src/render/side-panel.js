// The generic side panel — the right dock as a tabbed container. One pane,
// N open surfaces as tabs over the SIDE_PANEL_TYPES registry, a "+" riding at
// the end of the tab strip (a standard tier-90 menu) while tabs are open, and
// a quiet launcher grid as the empty state. Nothing is "taken over": the
// Canvas is just a tab that opened, and closing it reveals the next tab (the
// desktop-ui-refresh design §5). The whole panel can float — the float window
// carries the same tab strip, so a floated panel can still switch its own tab.
//
// Content builders live with their features: canvas → render/canvas.js,
// review/activity/files → render/project.js. This module is the chrome +
// dispatch. The live-content viewport (canvas iframes) mounts after the
// patch from src/canvas.js into #panelViewportHost, keyed by the
// [data-panel-viewport] placeholder — the terminal pattern, stated once.

import { state, esc, inspector } from "../state.js";
import { patch } from "./_internal.js";
import { icon } from "../lib/icons.js";
import { panelResizeHandle } from "../panel-resize.js";
import {
  SIDE_PANEL_TYPES,
  activeSidePanelTab,
  closeSidePanel,
  closeSidePanelTab,
  floatSidePanel,
  returnSidePanelToDock,
  sidePanelVisible,
} from "../state/side-panel.js";
import { floatWindowChrome } from "./float-window.js";
import { canvasPanelBody } from "./canvas.js";
import { explorerPanelBody, reviewPanelBody } from "./project.js";

/// The active tab's content, or the launcher grid when nothing is open.
function panelBodyHtml() {
  const active = activeSidePanelTab();
  if (!active) return launcherGridHtml();
  switch (active.type) {
    case "canvas": return canvasPanelBody();
    case "review": return reviewPanelBody();
    case "explorer": return explorerPanelBody();
    default: return launcherGridHtml();
  }
}

/// The panel's tab strip: icon + short label per open tab (11px muted — the
/// reference's tab treatment), close × per tab, middle-click closes. A
/// second open of the same type focuses the existing tab (one per type).
/// Semantics: a group of pressed buttons, not an ARIA tab widget. Each chip
/// carries its own close button, which a tablist may not own, and the strip
/// has never implemented the widget's arrow-key/roving-tabindex contract — so
/// declaring tablist/tab described keyboard behavior that did not exist (axe
/// flagged the required-children mismatch on the inspector and terminal
/// surfaces). This mirrors the analytics two-tab control's group+aria-pressed.
function panelTabStripHtml() {
  const tabs = state.sidePanel.tabs;
  if (!tabs.length) return "";
  return `<div class="panel-tabstrip" role="group" aria-label="Open panels">${tabs.map((tab) => {
    const def = SIDE_PANEL_TYPES[tab.type] || {};
    const label = def.label || tab.type;
    const active = tab.id === state.sidePanel.activeTabId;
    return `<span class="panel-tab${active ? " active" : ""}">
      <button type="button" class="panel-tab-btn" aria-pressed="${active}" data-action="activate-panel-tab" data-tab-id="${esc(tab.id)}" data-panel-tab-id="${esc(tab.id)}" title="${esc(label)}">
        <span class="panel-tab-icon">${icon(def.icon || "file")}</span>
        <span class="panel-tab-label">${esc(label)}</span>
      </button>
      <button type="button" class="icon panel-tab-close" data-action="close-panel-tab" data-tab-id="${esc(tab.id)}" aria-label="Close ${esc(label)} tab" title="Close tab">×</button>
    </span>`;
  }).join("")}</div>`;
}

/// The Open-tab affordance: a plain "+" hugging the end of the tab strip (the
/// tab bar's own convention), carrying the launcher menu — tier 90 through the
/// shared overflow-menu classes, one described row per registered type;
/// opening an already-open type focuses its tab. Rendered only while a tab is
/// open: with none, the launcher grid below IS the add affordance, and a
/// button here would put the same three choices on screen twice.
function openTabMenuHtml() {
  if (!state.sidePanel.tabs.length) return "";
  const open = state.menuOpen === "panel-launcher";
  const items = Object.entries(SIDE_PANEL_TYPES).map(([type, def]) =>
    `<button type="button" role="menuitem" data-menu-item data-action="open-panel-tab" data-panel-type="${type}">
      <span class="panel-menu-icon">${icon(def.icon)}</span>
      <span class="panel-menu-name">${esc(def.label)}</span>
      <span class="panel-menu-desc">${esc(def.description)}</span>
    </button>`,
  );
  const menu = open
    ? `<div class="overflow-menu panel-open-menu" data-menu role="menu" aria-label="Open a tab">${items.join("")}</div>`
    : "";
  return `<div class="menu-wrap panel-tab-add-wrap">
    <button type="button" class="icon panel-tab-add" data-action="toggle-panel-launcher" aria-label="Open a tab" aria-haspopup="menu" aria-expanded="${open}" title="Open a tab">${icon("plus")}</button>
    ${menu}
  </div>`;
}

/// The header's whole-panel verbs, as words. They were a glyph cluster — an
/// add-a-tab panel, a near-identical float rectangle, and a close × that sat
/// beside the tab's own × — so the row read as three copies of one control and
/// none of them said what it did. Words cannot be misread, and they leave the
/// glyph budget to the controls that state something: the per-type tab icons
/// and the dock handle's direction.
function panelHeaderActionsHtml() {
  return `<span class="panel-header-actions">
    ${!state.sidePanel.floating ? `<button type="button" class="panel-action" data-action="float-panel" title="Float — detach into a keep-on-top window">Float</button>` : ""}
    <button type="button" class="panel-action" data-action="close-side-panel" title="Close the panel — reopen starts again from the launcher, not these tabs">Close</button>
  </span>`;
}

/// The launcher grid — the empty state (panel open, no tabs) and the
/// reference's "Open tab" card: a quiet grid of type buttons with one-line
/// descriptions.
function launcherGridHtml() {
  const cards = Object.entries(SIDE_PANEL_TYPES).map(([type, def]) =>
    `<button type="button" class="panel-launch-card" data-action="open-panel-tab" data-panel-type="${type}">
      <span class="panel-launch-icon">${icon(def.icon)}</span>
      <span class="panel-launch-text"><strong>${esc(def.label)}</strong><small>${esc(def.description)}</small></span>
    </button>`,
  );
  return `<div class="panel-launcher">
    <p class="panel-launcher-title">Open a tab</p>
    <div class="panel-launch-grid">${cards.join("")}</div>
  </div>`;
}

/// The docked panel chrome (or "" when the panel isn't showing). While the
/// panel is floating the dock collapses to a stub — the float window owns
/// the content (and exactly one [data-panel-viewport] exists).
export function sidePanelDockHtml() {
  if (!sidePanelVisible()) return "";
  if (state.sidePanel.floating) {
    return `${panelResizeHandle("sidepanel")}<div class="inspector-inner panel-inner">
      <div class="inspector-header panel-header">
        <span class="panel-title">${icon("columns")} Panel</span>
      </div>
      <div class="inspector-body">
        <div class="inspector-empty"><p>The panel is floating.</p>
          <button type="button" data-action="return-panel-to-dock">Return to dock</button></div>
      </div>
    </div>`;
  }
  return `${panelResizeHandle("sidepanel")}<div class="inspector-inner panel-inner">
    <div class="inspector-header panel-header">
      <div class="panel-tabrow">${panelTabStripHtml()}${openTabMenuHtml()}</div>
      ${panelHeaderActionsHtml()}
    </div>
    <div class="inspector-body">
      ${panelBodyHtml()}
    </div>
  </div>`;
}

/// Paint the docked panel (main.js's render tail). Chrome only — live
/// content syncs after the patch from src/canvas.js.
export function renderSidePanel() {
  patch(inspector, sidePanelDockHtml());
}

/// The floated panel window (renderFloatWindows in main.js): the generic
/// float chrome around the panel's own header (tab strip + launcher) and
/// body, so a floated panel can still switch its own tab.
export function sidePanelFloatWindow() {
  if (!state.sidePanel.floating) return "";
  const active = activeSidePanelTab();
  const def = active ? SIDE_PANEL_TYPES[active.type] : null;
  return floatWindowChrome({
    id: "canvas",
    title: def ? def.label : "Panel",
    titleIcon: def ? def.icon : "columns",
    label: "Side panel",
    body: () => `<div class="panel-float-body">
      <div class="inspector-header panel-header panel-header--float">
        <div class="panel-tabrow">${panelTabStripHtml()}${openTabMenuHtml()}</div>
      </div>
      <div class="inspector-body">${panelBodyHtml()}</div>
    </div>`,
  });
}

// Middle-click closes a panel tab (the tab-strip convention). A dedicated
// listener — the delegated click dispatch never sees auxclick.
document.addEventListener("auxclick", (event) => {
  if (event.button !== 1) return;
  const el = event.target?.closest?.("[data-panel-tab-id]");
  if (!el) return;
  event.preventDefault();
  closeSidePanelTab(el.dataset.panelTabId);
});

// Re-exported so main.js/actions can reach the state mutators through this
// module's surface without a second import site.
export { floatSidePanel, returnSidePanelToDock, closeSidePanel };

/// The edge rail — the closed dock's full-height handle on the window's right
/// edge. The header toggle is a ~28px glyph at the header's far end; the rail
/// is the whole vertical strip, so any click along it runs the shared
/// toggle-side-panel action: opens the dock on its launcher grid, or recalls a
/// floated panel — the one reachable target when a float lands mostly
/// off-window. Pure gesture affordance (aria-hidden, no tab stop): the header
/// toggle stays the keyboard/AT entry point.
export function panelEdgeRailHtml() {
  if (state.sidePanel.open) return "";
  return `<div class="panel-edge-rail" data-action="toggle-side-panel" aria-hidden="true" title="Panel — Canvas, Review, Explorer"></div>`;
}

/// Paint the rail into its body-level fixed host (the floatWindowHost
/// pattern): lazily created, removed when the dock opens, so nothing lingers.
export function renderPanelEdgeRail() {
  const html = panelEdgeRailHtml();
  let host = document.getElementById("panelEdgeRailHost");
  if (!html) {
    if (host) host.remove();
    return;
  }
  if (!host) {
    host = document.createElement("div");
    host.id = "panelEdgeRailHost";
    document.body.appendChild(host);
  }
  patch(host, html);
}
