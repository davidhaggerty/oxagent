// Side-panel state: the tabbed right dock. The panel is a generic container
// — N open surfaces as tabs (one per registered type), an Open-tab launcher,
// and a per-tab float — replacing the old inspectorKind enum where the
// Canvas "took over" the pane behind a back-stack hack. The desktop-ui-
// refresh design (§5) owns the model:
//
//   state.sidePanel = { open, tabs: [{ id, type }], activeTabId }
//
// One tab per type (a second open of the same type focuses the existing
// tab); a future multi-instance type (side conversations) mints distinct
// ids. Closing a tab reveals the next one; closing the last closes the
// panel. Floating detaches the whole panel — the float window carries the
// same tab strip, so a floated panel can still switch its own tab (the
// strict generalization of the old floated Canvas).

import { state } from "./core.js";
import { requestRender } from "./render-scheduling.js";
import { openFloatWindow } from "./float.js";

/// The registered panel types. `icon`/`label` render the tab strip and the
/// Open-tab menu; `description` is the launcher grid's one-liner; `float`
/// gates the Float affordance when that type is the active tab (every
/// registered type floats). Render-time `uiLevel` gating (advanced-only types)
/// would consult `advancedOnly` here — no registered type needs it yet.
export const SIDE_PANEL_TYPES = {
  canvas: {
    icon: "globe",
    label: "Canvas",
    float: true,
    description: "Live agent surfaces — browser panes, generated documents",
  },
  review: {
    icon: "diff",
    label: "Review",
    float: true,
    description: "Working-tree diff and swarm child artifacts",
  },
  explorer: {
    icon: "folder",
    label: "Explorer",
    float: true,
    description: "Workspace file tree + file viewer",
  },
  // Future (separate design, §5.6): "conversation" — a forked side session.
  // The icon pass already shipped its glyph (message-plus).
};

/// The active panel tab row, or null when the panel is closed or empty.
export function activeSidePanelTab() {
  if (!state.sidePanel.open) return null;
  return state.sidePanel.tabs.find((tab) => tab.id === state.sidePanel.activeTabId) || null;
}

/// The open tab row for a type, or null (single instance per type).
export function sidePanelTabByType(type) {
  return state.sidePanel.tabs.find((tab) => tab.type === type) || null;
}

/// Whether the panel is showing (docked or floated). A floated panel is
/// visible even if the dock slot itself is toggled off.
export function sidePanelVisible() {
  return state.sidePanel.open || state.sidePanel.floating;
}

/// Open (or focus) the tab for a type and open the panel. Returns the tab
/// row. Content-side effects (fetches, sub-tab activation) are the callers'.
export function openSidePanelTab(type) {
  if (!SIDE_PANEL_TYPES[type]) return null;
  state.sidePanel.open = true;
  let tab = sidePanelTabByType(type);
  if (!tab) {
    // Single instance per type today: the id IS the type. Multi-instance
    // types mint `type:n` ids and skip this dedup.
    tab = { id: type, type };
    state.sidePanel.tabs.push(tab);
  }
  state.sidePanel.activeTabId = tab.id;
  // Paint now — entry points that only flip state (the header toggle, the
  // Open-tab launcher) must not wait for the next unrelated render.
  requestRender();
  return tab;
}

/// Open the panel without forcing a tab: the body is the launcher grid
/// ("Open a tab") until a tab opens. The chat header's panel toggle entry
/// point — Canvas, Review, Activity, and Files are reached from there.
export function openSidePanel() {
  state.sidePanel.open = true;
  requestRender();
}

/// Activate an open tab by id. No-op for unknown ids.
export function activateSidePanelTab(tabId) {
  if (!state.sidePanel.tabs.some((tab) => tab.id === tabId)) return;
  state.sidePanel.activeTabId = tabId;
  requestRender();
}

/// Close a tab by id (or by type). The next open tab (same position) becomes
/// active; closing the last tab closes the panel. Returns true when a tab
/// was closed.
export function closeSidePanelTab(tabOrType) {
  const tabs = state.sidePanel.tabs;
  const index = tabs.findIndex((tab) => tab.id === tabOrType || tab.type === tabOrType);
  if (index === -1) return false;
  const [gone] = tabs.splice(index, 1);
  if (state.sidePanel.activeTabId === gone.id) {
    state.sidePanel.activeTabId = tabs.length ? tabs[Math.min(index, tabs.length - 1)].id : null;
  }
  if (!tabs.length) {
    state.sidePanel.open = false;
    state.sidePanel.activeTabId = null;
  }
  requestRender();
  return true;
}

/// Close the whole panel (dock). A float stays up — its close path ends the
/// float through the registered close hook. Renders only when the panel was
/// actually showing: resetting a session's explorer state ends here on EVERY
/// thread open, so a close that changes nothing must not re-diff the app.
export function closeSidePanel() {
  const wasShowing =
    state.sidePanel.open || state.sidePanel.tabs.length > 0 || state.sidePanel.activeTabId != null;
  state.sidePanel.open = false;
  state.sidePanel.activeTabId = null;
  state.sidePanel.tabs = [];
  if (wasShowing) requestRender();
}

/* ─── Float (the whole panel detaches; the float carries the tab strip) ─── */

/// Detach the panel into its keep-on-top float window (the old canvas float
/// id, so persisted geometry carries over).
export function floatSidePanel() {
  state.sidePanel.floating = true;
  openFloatWindow("canvas");
}

/// Return a floated panel to the dock (the dock stub's button; the float
/// window's close paths land on the same state through the close hook).
export function returnSidePanelToDock() {
  state.sidePanel.floating = false;
  requestRender();
}

/// The float-window close hook: every close path (×, outside click, Escape)
/// returns the floated panel to the dock — tabs are state, nothing is
/// destroyed. The repaint is the contract's other half: the generic close
/// path renders while `floating` is still true (the dock paints its stub),
/// so without this render the dock stays on the stub until an unrelated
/// repaint — visually stuck even though the state says docked.
export function unsetSidePanelFloat() {
  state.sidePanel.floating = false;
  requestRender();
}
