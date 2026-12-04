// Resizable docked panels (sidebar + inspector): the pure width math, the
// var/localStorage contract, and the delegated drag/keyboard/reset wiring from
// panel-resize.js. The terminal row handle (actions.js) and floating-window
// corner handles have their own contracts; this covers the two column handles.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "./test/_harness.js";
import {
  clampPanelWidth,
  panelWidth,
  applyPanelWidth,
  persistPanelWidth,
  resetPanelWidth,
  restorePanelWidths,
  panelResizeHandle,
  initPanelResize,
  RESIZABLE_PANELS,
  PANEL_RESIZE_STEP,
} from "./panel-resize.js";
import { renderSidebar } from "./render/nav.js";
import { renderSidePanel } from "./render/side-panel.js";

// happy-dom defaults window.innerWidth to 1024; pin a wide viewport per test
// so the static [min, max] range is what bites (not the viewport fraction).
function setViewport(width) {
  Object.defineProperty(window, "innerWidth", { value: width, configurable: true });
}

function freshHandle(kind) {
  const pane = document.createElement("aside");
  pane.className = kind === "sidebar" ? "thread-sidebar" : "inspector-pane"; // the side panel reuses the inspector-pane grid slot
  const handle = document.createElement("div");
  handle.dataset.action = `${kind}-resize`;
  pane.appendChild(handle);
  document.body.appendChild(pane);
  return { pane, handle };
}

// pointer events: prefer the real PointerEvent when the environment has it,
// else a MouseEvent with the pointer type (carries clientX the same way);
// key events need KeyboardEvent — a MouseEvent silently drops the `key`.
function fire(el, type, opts = {}) {
  const Ctor = type.startsWith("key")
    ? window.KeyboardEvent
    : (type.startsWith("pointer") && typeof window.PointerEvent === "function"
      ? window.PointerEvent
      : window.MouseEvent);
  el.dispatchEvent(new Ctor(type, { bubbles: true, cancelable: true, ...opts }));
}

beforeEach(() => {
  setViewport(1600);
  for (const kind of Object.keys(RESIZABLE_PANELS)) {
    resetPanelWidth(kind);
    localStorage.removeItem(RESIZABLE_PANELS[kind].storageKey);
  }
});

describe("clampPanelWidth", () => {
  it("clamps below the minimum and above the static maximum", () => {
    expect(clampPanelWidth("sidebar", 40, 1600)).toBe(220);
    expect(clampPanelWidth("sidebar", 9999, 1600)).toBe(460);
    expect(clampPanelWidth("sidepanel", 200, 1600)).toBe(320);
    // 1600px isn't wide enough for the inspector's static max to bite
    // (0.42 × 1600 = 672), so assert it against a wider viewport.
    expect(clampPanelWidth("sidepanel", 9999, 2000)).toBe(720);
  });

  it("caps at a fraction of the viewport on narrow windows", () => {
    expect(clampPanelWidth("sidebar", 9999, 1000)).toBe(340); // 0.34 × 1000
    expect(clampPanelWidth("sidepanel", 9999, 1000)).toBe(420); // 0.42 × 1000
  });

  it("never lets the viewport cap push below the minimum", () => {
    // 0.42 × 700 = 294 < the 320 floor — the floor wins.
    expect(clampPanelWidth("sidepanel", 9999, 700)).toBe(320);
  });

  it("falls back for non-finite input and unknown panels", () => {
    expect(clampPanelWidth("sidebar", NaN, 1600)).toBe(300);
    expect(clampPanelWidth("nope", 400, 1600)).toBeNull();
  });
});

describe("var + persistence", () => {
  it("reports the layout default until a width is applied", () => {
    expect(panelWidth("sidebar")).toBe(300);
    expect(panelWidth("sidepanel")).toBe(480);
  });

  it("applies a clamped width to the CSS var", () => {
    expect(applyPanelWidth("sidebar", 380)).toBe(380);
    expect(panelWidth("sidebar")).toBe(380);
    expect(document.documentElement.style.getPropertyValue("--sidebar-w")).toBe("380px");
    // Clamped on the way in.
    expect(applyPanelWidth("sidebar", 9999)).toBe(460);
    expect(panelWidth("sidebar")).toBe(460);
  });

  it("persists the applied width and reset clears var + storage", () => {
    applyPanelWidth("sidepanel", 600);
    persistPanelWidth("sidepanel");
    expect(localStorage.getItem("oxagent.sidePanelW")).toBe("600px");
    resetPanelWidth("sidepanel");
    expect(localStorage.getItem("oxagent.sidePanelW")).toBeNull();
    expect(panelWidth("sidepanel")).toBe(480);
  });

  it("restores valid stored widths, clamped to the current window", () => {
    localStorage.setItem("oxagent.sidebarW", "420px");
    localStorage.setItem("oxagent.sidePanelW", "5000px"); // saved on a huge display
    localStorage.setItem("oxagent.bogus", "1px");
    restorePanelWidths();
    expect(panelWidth("sidebar")).toBe(420);
    // 0.42 × 1600 = 672 caps the absurd restore.
    expect(panelWidth("sidepanel")).toBe(672);
  });

  it("ignores malformed stored widths", () => {
    localStorage.setItem("oxagent.sidebarW", "wide");
    restorePanelWidths();
    expect(panelWidth("sidebar")).toBe(300);
  });
});

describe("panelResizeHandle markup", () => {
  it("renders an accessible separator bound to the panel's action", () => {
    const html = panelResizeHandle("sidebar");
    expect(html).toContain('data-action="sidebar-resize"');
    expect(html).toContain('role="separator"');
    expect(html).toContain('aria-orientation="vertical"');
    expect(html).toContain('tabindex="0"');
    expect(html).toContain('aria-valuemin="220"');
    expect(html).toContain('aria-valuemax="460"');
    expect(html).toContain('aria-valuenow="300"');
  });

  it("reflects the applied width in aria-valuenow", () => {
    applyPanelWidth("sidepanel", 600);
    expect(panelResizeHandle("sidepanel")).toContain('aria-valuenow="600"');
  });
});

describe("drag wiring", () => {
  it("drag tracks the pointer, toggles drag mode, and persists on release", () => {
    initPanelResize();
    const { pane, handle } = freshHandle("sidebar");
    pane.getBoundingClientRect = () => ({ left: 0, right: 300, top: 0, bottom: 800, width: 300, height: 800 });
    fire(handle, "pointerdown");
    fire(handle, "pointermove", { clientX: 380 });
    expect(panelWidth("sidebar")).toBe(380);
    // Drag mode is live while the pointer is down…
    expect(document.documentElement.classList.contains("panel-resizing")).toBe(true);
    expect(document.documentElement.classList.contains("panel-resizing-col")).toBe(true);
    fire(handle, "pointerup");
    // …and cleared + persisted on release.
    expect(document.documentElement.classList.contains("panel-resizing")).toBe(false);
    expect(localStorage.getItem("oxagent.sidebarW")).toBe("380px");
    expect(handle.getAttribute("aria-valuenow")).toBe("380");
  });

  it("sidepanel drag grows leftward and clamps to the pane range", () => {
    initPanelResize();
    const { pane, handle } = freshHandle("sidepanel");
    pane.getBoundingClientRect = () => ({ left: 1120, right: 1600, top: 0, bottom: 800, width: 480, height: 800 });
    fire(handle, "pointerdown");
    fire(handle, "pointermove", { clientX: 1000 }); // 600 from the right edge
    expect(panelWidth("sidepanel")).toBe(600);
    fire(handle, "pointermove", { clientX: 1600 }); // pinned to zero width → floor
    expect(panelWidth("sidepanel")).toBe(320);
    fire(handle, "pointerup");
    expect(localStorage.getItem("oxagent.sidePanelW")).toBe("320px");
  });
});

describe("keyboard wiring", () => {
  it("arrow keys step the width and persist; Home resets to the default", () => {
    initPanelResize();
    const { handle } = freshHandle("sidebar");
    fire(handle, "keydown", { key: "ArrowRight" });
    expect(panelWidth("sidebar")).toBe(300 + PANEL_RESIZE_STEP);
    fire(handle, "keydown", { key: "ArrowRight" });
    expect(panelWidth("sidebar")).toBe(300 + 2 * PANEL_RESIZE_STEP);
    expect(localStorage.getItem("oxagent.sidebarW")).toBe(`${300 + 2 * PANEL_RESIZE_STEP}px`);
    fire(handle, "keydown", { key: "Home" });
    expect(panelWidth("sidebar")).toBe(300);
    expect(localStorage.getItem("oxagent.sidebarW")).toBeNull();
  });

  it("the arrow that visually moves the divider is the one that grows the pane", () => {
    initPanelResize();
    const sidebar = freshHandle("sidebar").handle;
    fire(sidebar, "keydown", { key: "ArrowLeft" }); // sidebar divider: ← shrinks
    expect(panelWidth("sidebar")).toBe(300 - PANEL_RESIZE_STEP);
    const inspector = freshHandle("sidepanel").handle;
    fire(inspector, "keydown", { key: "ArrowLeft" }); // inspector divider: ← grows
    expect(panelWidth("sidepanel")).toBe(480 + PANEL_RESIZE_STEP);
  });

  it("double-click resets a resized pane to the layout default", () => {
    initPanelResize();
    const { handle } = freshHandle("sidebar");
    applyPanelWidth("sidebar", 420);
    persistPanelWidth("sidebar");
    fire(handle, "dblclick");
    expect(panelWidth("sidebar")).toBe(300);
    expect(localStorage.getItem("oxagent.sidebarW")).toBeNull();
  });
});

describe("pane templates embed the handles", () => {
  it("renderSidebar mounts the sidebar separator", () => {
    state.sidebarMode = "threads";
    state.centerTab = "chat";
    state.sidebarOpen = true;
    state.sessions = [];
    renderSidebar();
    const handle = document.querySelector("#threadSidebar [data-action='sidebar-resize']");
    expect(handle).not.toBeNull();
    expect(handle.getAttribute("role")).toBe("separator");
    expect(handle.parentElement.id).toBe("threadSidebar");
  });

  it("renderSidePanel mounts the side-panel separator", () => {
    state.sidePanel.open = true;
    state.sidePanel.tabs = [{ id: "files", type: "files" }];
    state.sidePanel.activeTabId = "files";
    renderSidePanel();
    const handle = document.querySelector("#inspectorPane [data-action='sidepanel-resize']");
    expect(handle).not.toBeNull();
    expect(handle.getAttribute("role")).toBe("separator");
    expect(handle.parentElement.id).toBe("inspectorPane");
  });
});
