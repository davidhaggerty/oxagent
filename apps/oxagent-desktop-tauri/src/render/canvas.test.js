import { describe, it, expect, beforeEach, vi } from "vitest";

// Full api.js mock (the context-window.test pattern): the mock replaces the
// module BEFORE the harness mounts the DOM skeleton — loading the real
// api.js here would resolve state.js's element bindings against an empty
// document. Every function the import graph touches needs an entry.
vi.mock("../api.js", () => ({
  gateway: vi.fn(),
  mutate: vi.fn(),
  getCanvas: vi.fn(async () => ({ tabs: [], tab_count: 0 })),
  pushCanvasTab: vi.fn(async () => ({ tab: {} })),
  closeCanvasTab: vi.fn(async () => true),
  canvasArtifact: vi.fn(async () => ({
    data_base64: "",
    mime: "application/octet-stream",
    size: 0,
  })),
  getCanvasRawText: vi.fn(async () => "<p>doc</p>"),
  // HTML artifacts are loaded from a URL rather than injected: the stub
  // returns the shape the real helper builds so the src assertion is
  // meaningful.
  canvasArtifactDocumentUrl: vi.fn((_sessionId, tab) => (
    tab.artifact_token
      ? `http://127.0.0.1:18789/api/v1/canvas/artifacts/s1/${tab.id}/${tab.artifact_token}`
      : null
  )),
  // Pulled in by actions/project.js → float-windows.js (the panel toggle's
  // close-hooks module), unused by these tests.
  stopCommandCenterPoll: vi.fn(),
}));
import { getCanvas, canvasArtifact, getCanvasRawText, pushCanvasTab } from "../api.js";

import { state, parse } from "../test/_harness.js";
import { inspector } from "../state.js";
import { openSidePanelTab, sidePanelTabByType, activeSidePanelTab, floatSidePanel } from "../state/side-panel.js";
import { patch } from "./_internal.js";
import { chatHeader } from "./chat.js";
import { clicks as projectClicks } from "../actions/project.js";
import {
  canvasPanelBody,
  canvasKindIcon,
  viewportCaptureAvailable,
} from "./canvas.js";
import { sidePanelDockHtml, sidePanelFloatWindow, renderSidePanel } from "./side-panel.js";
import { icon } from "../lib/icons.js";
import {
  activeCanvasTab,
  handleCanvasActivity,
  canvasSessionChanged,
  pruneCanvasContent,
  registerCanvasContentLifecycle,
  floatCanvas,
  unsetCanvasFloat,
  navigateCanvasTab,
  openFileInCanvas,
  openCanvas,
  openUrlInCanvas,
  closeCanvas,
  isPreviewTab,
} from "../state/canvas.js";
import {
  disposeCanvasContent,
  staleCanvasContentIds,
  syncPanelViewport,
  hidePanelViewport,
} from "../canvas.js";
import { clicks as canvasClicks, submits as canvasSubmits } from "../actions/canvas.js";

const TABS = [
  {
    id: "t-html",
    session_id: "s1",
    kind: "html",
    title: "Landing page",
    content_path: ".oxagent/canvas/s1/t-html.html",
    artifact_token: "tok-html",
    source: "agent",
    created_at: "2026-09-02T10:00:00Z",
    updated_at: "2026-09-02T10:00:00Z",
  },
  {
    id: "t-browser",
    session_id: "s1",
    kind: "browser",
    title: "Dev server",
    url: "http://127.0.0.1:5173/",
    source: "agent",
    created_at: "2026-09-02T10:00:05Z",
    updated_at: "2026-09-02T10:00:05Z",
  },
  {
    id: "t-image",
    session_id: "s1",
    kind: "image",
    title: "chart.png",
    content_path: ".oxagent/canvas/s1/t-image.png",
    source: "operator",
    created_at: "2026-09-02T10:00:10Z",
    updated_at: "2026-09-02T10:00:10Z",
  },
];

function primeCanvas() {
  state.selectedSessionId = "s1";
  state.canvas.sessionId = "s1";
  state.canvas.tabs = TABS.map((tab) => ({ ...tab }));
  state.canvas.activeTabId = "t-html";
  state.sidePanel.floating = false;
  openSidePanelTab("canvas");
}

/// The production content mount lives in main.js's render tail (one owner
/// for dock and float geometry alike); tests call the same two primitives.
function renderCanvasChrome() {
  renderSidePanel();
  const active = state.canvas.tabs.find((tab) => tab.id === state.canvas.activeTabId) || null;
  syncPanelViewport(active, state.selectedSessionId);
}

function viewportHost() {
  return document.getElementById("panelViewportHost");
}

function resetPanel() {
  state.sidePanel.open = false;
  state.sidePanel.tabs = [];
  state.sidePanel.activeTabId = null;
  state.sidePanel.floating = false;
  state.menuOpen = false;
}

describe("canvas tab content", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    state.uiLevel = "advanced";
    state.streaming = null;
    primeCanvas();
    // Reset through patch (the production close path) — a bare
    // replaceChildren would desync patch's identical-HTML fast path and the
    // next identical chrome would be skipped, leaving the panel empty.
    patch(inspector, "");
    disposeCanvasContent(staleCanvasContentIds());
    hidePanelViewport();
  });

  it("renders the canvas tab strip per kind with the active tab marked", () => {
    const html = canvasPanelBody();
    expect(html).toContain("data-action=\"select-canvas-tab\" data-tab-id=\"t-html\"");
    expect(html).toContain("data-action=\"select-canvas-tab\" data-tab-id=\"t-browser\"");
    expect(html).toContain("data-action=\"close-canvas-tab\" data-tab-id=\"t-image\"");
    // Kind icons resolve to real svg (not the empty fallback).
    expect(canvasKindIcon("browser")).toContain("<svg");
    expect(canvasKindIcon("markdown")).toContain("<svg");
    expect(canvasKindIcon("image")).toContain("<svg");
    expect(canvasKindIcon("pdf")).toContain("<svg");
    expect(canvasKindIcon("mystery")).toContain("<svg");
  });

  it("the canvas is one panel tab among others — no takeover, no back-stack", () => {
    resetPanel();
    // Opening a file tab, then the canvas: both tabs coexist; the canvas is
    // active because it opened last.
    state.sidePanel.open = true;
    state.sidePanel.tabs = [{ id: "files", type: "files" }];
    state.sidePanel.activeTabId = "files";
    openCanvas();
    expect(state.sidePanel.tabs.map((t) => t.type)).toEqual(["files", "canvas"]);
    expect(state.sidePanel.activeTabId).toBe("canvas");
    // Closing the canvas reveals the tab underneath — nothing to "go back" to.
    closeCanvas();
    expect(state.sidePanel.activeTabId).toBe("files");
    expect(sidePanelTabByType("canvas")).toBeNull();
    // The dock keeps no back affordance — the old takeover button is gone.
    expect(sidePanelDockHtml()).not.toContain("canvas-back");
  });

  it("renders the panel chrome (tab strip + launcher + close) around the canvas", () => {
    const html = sidePanelDockHtml();
    expect(html).toContain('data-action="activate-panel-tab" data-tab-id="canvas"');
    expect(html).toContain('data-action="close-panel-tab" data-tab-id="canvas"');
    expect(html).toContain('data-action="toggle-panel-launcher"');
    expect(html).toContain('data-action="close-side-panel"');
    expect(html).toContain('data-action="float-panel"');
  });

  it("renders the browser toolbar only for browser tabs (nav + URL bar + reload + external)", () => {
    state.canvas.activeTabId = "t-browser";
    let html = canvasPanelBody();
    expect(html).toContain("data-form=\"canvas-navigate\"");
    expect(html).toContain("data-action=\"refresh-canvas-tab\"");
    expect(html).toContain("data-action=\"canvas-nav-back\"");
    expect(html).toContain("data-action=\"canvas-nav-forward\"");
    expect(html).toContain("data-action=\"open-canvas-in-browser\"");
    expect(html).toContain("http://127.0.0.1:5173/");

    state.canvas.activeTabId = "t-html";
    html = canvasPanelBody();
    expect(html).not.toContain("data-form=\"canvas-navigate\"");
    // Artifacts get the refresh button too — a stale document is the thing a
    // refresh exists for — but no URL bar and no nav buttons.
    expect(html).toContain("data-action=\"refresh-canvas-tab\"");
    expect(html).not.toContain("data-action=\"canvas-nav-back\"");
    expect(html).toContain(".oxagent/canvas/s1/t-html.html");
  });

  it("shows the Screenshot affordance on macOS browsers and hides it elsewhere", () => {
    state.canvas.activeTabId = "t-browser";
    const realDescriptor = Object.getOwnPropertyDescriptor(Navigator.prototype, "userAgent");
    const setUA = (ua) => Object.defineProperty(Navigator.prototype, "userAgent", {
      value: ua,
      configurable: true,
    });
    try {
      setUA("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15");
      expect(viewportCaptureAvailable()).toBe(true);
      expect(canvasPanelBody()).toContain("data-action=\"canvas-screenshot\"");

      setUA("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36");
      expect(viewportCaptureAvailable()).toBe(false);
      expect(canvasPanelBody()).not.toContain("data-action=\"canvas-screenshot\"");
    } finally {
      if (realDescriptor) Object.defineProperty(Navigator.prototype, "userAgent", realDescriptor);
    }
  });

  it("shows the empty state when a session has no tabs", () => {
    state.canvas.tabs = [];
    state.canvas.activeTabId = null;
    const html = canvasPanelBody();
    expect(html).toContain("No canvas tabs.");
  });

  it("mounts the content viewport in the fixed overlay host — an iframe survives a full re-patch", () => {
    renderCanvasChrome();
    // The placeholder (chrome) lives in the panel; the content lives in the
    // <body>-level overlay host positioned over it.
    expect(inspector.querySelector("[data-panel-viewport]")).toBeTruthy();
    const host = viewportHost();
    expect(host).toBeTruthy();
    let frame = host.querySelector("iframe");
    expect(frame).toBeTruthy();
    expect(frame.tagName).toBe("IFRAME");
    const first = frame;
    // A second full render (streaming tick, any state change) re-patches the
    // chrome; the live document inside the iframe must be untouched — the
    // node is neither rebuilt nor re-inserted.
    renderCanvasChrome();
    frame = host.querySelector("iframe");
    expect(frame).toBe(first);
    // The document is LOADED from the artifact route, not injected: a framed
    // artifact gets its own origin — and therefore its own policy — which is
    // what lets a generated page pull the libraries it references. The
    // sandbox stays on, so it still cannot reach the gateway origin's storage.
    expect(frame.getAttribute("src")).toBe(
      "http://127.0.0.1:18789/api/v1/canvas/artifacts/s1/t-html/tok-html"
    );
    expect(frame.getAttribute("srcdoc")).toBeNull();
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
  });

  it("switching tabs display-toggles mounted nodes and never re-inserts an iframe", async () => {
    getCanvasRawText.mockResolvedValue("# hello");
    renderCanvasChrome();
    const host = viewportHost();
    const htmlFrame = host.querySelector("iframe");
    expect(htmlFrame.style.display).toBe("");

    state.canvas.activeTabId = "t-browser";
    renderCanvasChrome();
    expect(host.querySelectorAll("iframe").length).toBe(2, "one node per tab, no rebuilds");
    const browserFrame = host.querySelector("iframe[src='http://127.0.0.1:5173/']");
    expect(browserFrame).toBeTruthy();
    expect(browserFrame).not.toBe(htmlFrame, "different tab → different node");
    expect(browserFrame.style.display).toBe("");
    expect(htmlFrame.style.display).toBe("none", "hidden, not removed — no reload");
    expect(htmlFrame.parentNode).toBe(host, "never re-inserted");

    // Back to the html tab: the SAME node re-shows (no rebuild → no reload).
    state.canvas.activeTabId = "t-html";
    renderCanvasChrome();
    expect(host.querySelectorAll("iframe").length).toBe(2);
    expect(htmlFrame.style.display).toBe("");
    expect(browserFrame.style.display).toBe("none");
  });

  it("switching to a non-canvas PANEL tab hides the host (nodes stay mounted)", () => {
    renderCanvasChrome();
    expect(viewportHost().style.display).not.toBe("none");
    state.sidePanel.activeTabId = "activity";
    renderSidePanel();
    syncPanelViewport(activeCanvasTab(), state.selectedSessionId);
    expect(viewportHost().style.display).toBe("none");
  });

  it("hides the host when the chrome has no placeholder (empty/loading states)", () => {
    renderCanvasChrome();
    expect(viewportHost().style.display).not.toBe("none");
    state.canvas.tabs = [];
    state.canvas.activeTabId = null;
    renderCanvasChrome();
    expect(viewportHost().style.display).toBe("none");
  });

  it("image tabs render a blob <img> and dispose revokes the URL", async () => {
    const created = [];
    const revoked = [];
    globalThis.URL.createObjectURL = (blob) => {
      created.push(blob);
      return `blob:mock-${created.length}`;
    };
    globalThis.URL.revokeObjectURL = (url) => revoked.push(url);
    canvasArtifact.mockResolvedValue({
      data_base64: btoa("pngbytes"),
      mime: "image/png",
      size: 8,
    });

    state.canvas.activeTabId = "t-image";
    renderCanvasChrome();
    await vi.waitFor(() => {
      expect(
        viewportHost().querySelector("img")?.getAttribute("src"),
      ).toBe("blob:mock-1");
    });
    expect(created.length).toBe(1);

    // Tab closed server-side → prune + dispose must revoke the blob URL.
    disposeCanvasContent(["t-image"]);
    expect(revoked).toEqual(["blob:mock-1"]);
    expect(viewportHost().querySelector("img")).toBeNull();
  });
});

describe("panel float (detach to window)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    state.uiLevel = "advanced";
    state.streaming = null;
    primeCanvas();
    state.floatWindows.canvas.open = false;
    resetPanel();
    openSidePanelTab("canvas");
    patch(inspector, "");
    disposeCanvasContent(staleCanvasContentIds());
    hidePanelViewport();
  });

  it("floating collapses the dock to a stub and moves the placeholder into the float window", () => {
    renderCanvasChrome();
    expect(inspector.querySelector("[data-panel-viewport]")).toBeTruthy();

    floatCanvas();
    expect(state.sidePanel.floating).toBe(true);
    expect(state.floatWindows.canvas.open).toBe(true);

    const dockHtml = sidePanelDockHtml();
    // The stub's sentence and its remedy ship as ONE unit (c25's pairing
    // lesson): two independent toContain's would pass a rewrite that keeps
    // both strings but moves the button out of the empty — a sentence with
    // no next to it is the silent-dead-end class (c35).
    expect(dockHtml).toMatch(
      /<p>The panel is floating\.<\/p>\s*<button type="button" data-action="return-panel-to-dock">Return to dock<\/button>/,
    );
    expect(dockHtml).not.toContain("data-panel-viewport", "exactly one placeholder may exist");

    const floatHtml = sidePanelFloatWindow();
    expect(floatHtml).toContain("data-panel-viewport");
    expect(floatHtml).toContain("data-action=\"select-canvas-tab\"");
    // The floated panel carries its own tab strip — it can switch its own tab.
    expect(floatHtml).toContain('data-action="activate-panel-tab" data-tab-id="canvas"');
  });

  it("returning to the dock restores the full dock chrome", () => {
    floatCanvas();
    state.sidePanel.floating = false;
    expect(sidePanelDockHtml()).toContain("data-panel-viewport");
  });

  it("the float window's close hook detaches to the dock instead of destroying tabs", () => {
    floatCanvas();
    unsetCanvasFloat();
    expect(state.sidePanel.floating).toBe(false);
    expect(state.canvas.tabs.length).toBe(TABS.length);
  });
});

describe("canvas URL-bar navigation", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    state.uiLevel = "advanced";
    state.streaming = null;
    primeCanvas();
    patch(inspector, "");
    disposeCanvasContent(staleCanvasContentIds());
    hidePanelViewport();
  });

  it("navigates the active browser tab in place through the gateway policy", async () => {
    state.canvas.activeTabId = "t-browser";
    getCanvas.mockResolvedValue({
      tabs: TABS.map((t) => (t.id === "t-browser"
        ? { ...t, url: "http://localhost:3000/" }
        : { ...t })),
      tab_count: TABS.length,
    });
    const navigated = await navigateCanvasTab("t-browser", "localhost:3000");
    expect(navigated).toBeTruthy();
    expect(pushCanvasTab).toHaveBeenCalledWith("s1", {
      action: "show_url",
      url: "http://localhost:3000",
      tab_id: "t-browser",
      title: "Dev server",
    });
  });

  it("refuses artifact tabs and empty input without a gateway call", async () => {
    expect(await navigateCanvasTab("t-html", "http://localhost:9")).toBeNull();
    expect(await navigateCanvasTab("t-browser", "   ")).toBeNull();
    expect(pushCanvasTab).not.toHaveBeenCalled();
  });

  it("the submit handler: an unproven URL waits — a live URL bumps the reload nonce", async () => {
    state.canvas.activeTabId = "t-browser";
    getCanvas.mockResolvedValue({
      tabs: TABS.map((t) => (t.id === "t-browser"
        ? { ...t, url: "http://localhost:3000/" }
        : { ...t })),
      tab_count: TABS.length,
    });
    // The waiting probe's fetch: refuse, so the loop re-arms until the test
    // clears the waiting slot (a live probe would flip the card mid-assert).
    const realFetch = globalThis.fetch;
    globalThis.fetch = vi.fn(async () => {
      throw new Error("connection refused");
    });
    renderCanvasChrome();
    const host = viewportHost();
    const firstFrame = host.querySelector("iframe");

    try {
      // An unproven URL: the push navigates, but no iframe rebuild happens —
      // the waiting card holds the pane until the probe answers.
      await canvasSubmits["canvas-navigate"]({ data: { url: "http://localhost:3000" } });
      expect(pushCanvasTab).toHaveBeenCalledTimes(1);
      expect(state.canvas.waiting?.tabId).toBe("t-browser");
      renderCanvasChrome();
      expect(canvasPanelBody()).toContain("Waiting for a server at");
      expect(host.querySelector("iframe")).toBe(firstFrame);
      expect(host.style.display).toBe("none", "no placeholder while waiting");

      // Probe answered: the waiting slot clears, and a navigate to the
      // now-live URL takes the nonce path — a fresh iframe with the new URL.
      state.canvas.liveUrls.add("http://localhost:3000");
      state.canvas.waiting = null;
      await canvasSubmits["canvas-navigate"]({ data: { url: "http://localhost:3000" } });
      renderCanvasChrome();
      const secondFrame = host.querySelector("iframe");
      expect(secondFrame).not.toBe(firstFrame);
      expect(secondFrame.src).toBe("http://localhost:3000/");
      expect(canvasPanelBody()).toContain("http://localhost:3000/");
    } finally {
      state.canvas.waiting = null;
      globalThis.fetch = realFetch;
    }
  });
});

describe("operator file push — Show in Canvas (no model turn)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    state.uiLevel = "advanced";
    state.streaming = null;
    state.toasts = [];
    state.canvasEnabled = true;
    resetPanel();
    state.canvas.tabs = [];
    state.canvas.activeTabId = null;
    state.selectedSessionId = "s1";
    getCanvas.mockResolvedValue({ tabs: [], tab_count: 0 });
  });

  it("pushes show_file with the workspace path and opens the new tab", async () => {
    pushCanvasTab.mockResolvedValue({
      session_id: "s1",
      tab: { id: "t-new", kind: "html", title: "guide.html" },
    });
    // The snapshot the push made durable — loadCanvasTabs validates the
    // active selection against it, so an empty mock would reset the tab.
    getCanvas.mockResolvedValue({
      tabs: [{ id: "t-new", session_id: "s1", kind: "html", title: "guide.html", source: "operator" }],
      tab_count: 1,
    });
    const tabId = await openFileInCanvas("docs/guide.html");
    expect(pushCanvasTab).toHaveBeenCalledWith("s1", {
      action: "show_file",
      path: "docs/guide.html",
    });
    expect(tabId).toBe("t-new");
    // The panel opened on the fresh tab — the operator sees the render.
    expect(state.sidePanel.tabs.some((t) => t.type === "canvas")).toBe(true);
    // Let the openCanvas-triggered snapshot refresh settle before reading
    // the selection (loadCanvasTabs is fire-and-forget by design).
    await Promise.resolve();
    await Promise.resolve();
    expect(state.canvas.activeTabId).toBe("t-new");
    expect(state.toasts).toHaveLength(0);
  });

  it("refuses silently-but-visibly when Canvas is off — toast, no push", async () => {
    state.canvasEnabled = false;
    expect(await openFileInCanvas("docs/guide.html")).toBeNull();
    expect(pushCanvasTab).not.toHaveBeenCalled();
    expect(state.toasts.at(-1)?.message).toMatch(/Canvas is off/);
    expect(state.sidePanel.tabs.some((t) => t.type === "canvas")).toBe(false);
  });

  it("empty paths and missing sessions never reach the gateway", async () => {
    expect(await openFileInCanvas("   ")).toBeNull();
    state.selectedSessionId = null;
    expect(await openFileInCanvas("docs/guide.html")).toBeNull();
    expect(pushCanvasTab).not.toHaveBeenCalled();
  });

  it("a failed push lands as a toast — a click never dies silently", async () => {
    pushCanvasTab.mockRejectedValue(new Error("file too large"));
    expect(await openFileInCanvas("docs/guide.html")).toBeNull();
    expect(state.toasts.at(-1)?.message).toMatch(/Couldn't open in Canvas: file too large/);
    expect(state.sidePanel.tabs.some((t) => t.type === "canvas")).toBe(false);
  });
});

describe("canvas activity fold", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    state.uiLevel = "advanced";
    state.streaming = null;
    state.selectedSessionId = "s1";
    resetPanel();
    state.canvas.tabs = [];
    state.canvas.activeTabId = null;
    state.floatWindows.canvas.open = false;
    getCanvas.mockResolvedValue({ tabs: TABS.map((t) => ({ ...t })), tab_count: TABS.length });
    patch(inspector, "");
  });

  it("a show action for the viewed session opens the panel on the pushed tab", async () => {
    // An agent show is the operator asking to see something: the Canvas tab
    // opens/focuses and selects the pushed tab. A background session's push
    // never hijacks the view (the test below).
    handleCanvasActivity(
      { action: "show_html", tab_id: "t-html", kind: "html", title: "Landing" },
      "s1",
    );
    expect(sidePanelTabByType("canvas")).not.toBeNull();
    expect(state.sidePanel.open).toBe(true);
    await vi.waitFor(() => {
      expect(getCanvas).toHaveBeenCalledWith("s1");
      expect(state.canvas.activeTabId).toBe("t-html");
    });

    // With the Canvas tab already open on another tab, the next push switches
    // the strip selection to the pushed tab.
    state.canvas.activeTabId = "t-image";
    getCanvas.mockClear();
    handleCanvasActivity(
      { action: "show_html", tab_id: "t-html", kind: "html", title: "Landing" },
      "s1",
    );
    await vi.waitFor(() => {
      expect(getCanvas).toHaveBeenCalledWith("s1");
      expect(state.canvas.activeTabId).toBe("t-html");
    });
    expect(state.sidePanel.open).toBe(true);
  });

  it("never hijacks the view for a background session", () => {
    handleCanvasActivity({ action: "show_url", tab_id: "t-browser" }, "other-session");
    expect(state.sidePanel.open).toBe(false);
    expect(getCanvas).not.toHaveBeenCalled();
  });

  it("panel disabled: a show action neither opens nor loads (tab stays server-side)", () => {
    state.canvasEnabled = false;
    handleCanvasActivity({ action: "show_html", tab_id: "t-html", kind: "html", title: "Landing" }, "s1");
    expect(state.sidePanel.open).toBe(false);
    expect(getCanvas).not.toHaveBeenCalled();
    state.canvasEnabled = true;
  });

  it("a close action refreshes the snapshot but keeps the panel", async () => {
    primeCanvas();
    handleCanvasActivity({ action: "close", tab_id: "t-html" }, "s1");
    await vi.waitFor(() => {
      expect(state.canvas.tabs.length).toBe(3);
    });
    expect(sidePanelTabByType("canvas")).not.toBeNull("the operator closes the tab, not the agent");
  });

  it("session switch resets the strip; reopening reloads for the new session", async () => {
    primeCanvas();
    state.selectedSessionId = "s2";
    canvasSessionChanged();
    expect(state.canvas.tabs).toEqual([]);
    expect(state.canvas.activeTabId).toBeNull();
  });

  it("pruneCanvasContent drops content for tabs the server no longer lists", () => {
    primeCanvas();
    // Hold content for a closed tab + a live one.
    renderCanvasChrome();
    // Spy lifecycle: two stale content ids, one of which the tab strip keeps.
    const disposed = [];
    registerCanvasContentLifecycle({
      dispose: (ids) => disposed.push(...ids),
      staleIds: () => ["t-html", "t-image"],
    });
    state.canvas.tabs = state.canvas.tabs.filter((tab) => tab.id !== "t-html");
    pruneCanvasContent(state.canvas.tabs.map((tab) => tab.id));
    // The closed tab's content is disposed; the live tab's content survives.
    expect(disposed).toEqual(["t-html"]);
    // Restore the real lifecycle for the imperative-module tests.
    registerCanvasContentLifecycle({
      dispose: disposeCanvasContent,
      staleIds: staleCanvasContentIds,
    });
  });
});

describe("client-only preview tab + link destination", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    state.uiLevel = "advanced";
    state.streaming = null;
    resetPanel();
    state.selectedSessionId = "s1";
    state.canvas.sessionId = "s1";
    state.canvas.tabs = [];
    state.canvas.activeTabId = null;
    state.canvas.waiting = null;
    state.canvas.liveUrls = new Set(["http://localhost:4173"]);
    state.canvasEnabled = true;
    state.toasts = [];
    localStorage.removeItem("oxagent.canvasUrl");
    getCanvas.mockResolvedValue({ tabs: [], tab_count: 0 });
    patch(inspector, "");
    disposeCanvasContent(staleCanvasContentIds());
    hidePanelViewport();
  });

  it("opening the panel with no tabs installs a preview without persisting a row", async () => {
    const realFetch = globalThis.fetch;
    globalThis.fetch = vi.fn(async () => {
      throw new Error("connection refused");
    });
    state.canvas.liveUrls.clear();
    try {
      openCanvas();
      await vi.waitFor(() => expect(state.canvas.tabs.length).toBe(1));
      const preview = state.canvas.tabs[0];
      expect(isPreviewTab(preview)).toBe(true);
      expect(preview.kind).toBe("browser");
      expect(preview.title).toBe("Preview");
      expect(state.canvas.activeTabId).toBe(preview.id);
      expect(pushCanvasTab).not.toHaveBeenCalled();
      expect(state.sidePanel.open).toBe(true);
      expect(canvasPanelBody()).toContain("Waiting for a server at");
    } finally {
      pruneCanvasContent([]);
      globalThis.fetch = realFetch;
    }
  });

  it("navigating the preview mints a durable tab and the strip swaps to it", async () => {
    openCanvas();
    await vi.waitFor(() => expect(state.canvas.tabs.length).toBe(1));
    const preview = state.canvas.tabs[0];
    state.canvas.liveUrls.add("http://localhost:3000");
    pushCanvasTab.mockResolvedValue({
      tab: {
        id: "t-new",
        session_id: "s1",
        kind: "browser",
        title: "localhost:3000",
        url: "http://localhost:3000/",
        source: "operator",
      },
    });
    getCanvas.mockResolvedValue({
      tabs: [{
        id: "t-new",
        session_id: "s1",
        kind: "browser",
        title: "localhost:3000",
        url: "http://localhost:3000/",
        source: "operator",
      }],
      tab_count: 1,
    });
    await navigateCanvasTab(preview.id, "localhost:3000");
    expect(pushCanvasTab).toHaveBeenCalledWith("s1", {
      action: "show_url",
      url: "http://localhost:3000",
    });
    expect(state.canvas.tabs.map((tab) => tab.id)).toEqual(["t-new"]);
    expect(state.canvas.activeTabId).toBe("t-new");
  });

  it("opening the Canvas tab from the launcher loads the snapshot and installs the preview", async () => {
    state.sidePanel.open = true;
    state.sidePanel.tabs = [];
    state.sidePanel.activeTabId = null;
    projectClicks["open-panel-tab"]({ target: { dataset: { panelType: "canvas" } } });
    expect(sidePanelTabByType("canvas")).not.toBeNull();
    await vi.waitFor(() => expect(getCanvas).toHaveBeenCalledWith("s1"));
    await vi.waitFor(() => expect(isPreviewTab(state.canvas.tabs[0])).toBe(true));
  });

  it("closing the preview drops it locally without a server delete", async () => {
    openCanvas();
    await vi.waitFor(() => expect(state.canvas.tabs.length).toBe(1));
    const preview = state.canvas.tabs[0];
    await canvasClicks["close-canvas-tab"]({ target: { dataset: { tabId: preview.id } } });
    expect(state.canvas.tabs).toEqual([]);
    expect(state.canvas.activeTabId).toBeNull();
  });

  it("Open in Canvas focuses an already-open tab at that URL instead of forking", async () => {
    state.canvas.tabs = [{
      id: "t-browser",
      session_id: "s1",
      kind: "browser",
      title: "127.0.0.1:4173/oxagent",
      url: "http://127.0.0.1:4173/oxagent",
      source: "operator",
    }];
    state.canvas.activeTabId = null;
    getCanvas.mockResolvedValue({ tabs: state.canvas.tabs, tab_count: 1 });
    const tabId = await openUrlInCanvas("http://127.0.0.1:4173/oxagent");
    expect(tabId).toBe("t-browser");
    expect(pushCanvasTab).not.toHaveBeenCalled();
    expect(state.sidePanel.open).toBe(true);
    expect(state.sidePanel.activeTabId).toBe("canvas");
    await vi.waitFor(() => expect(state.canvas.activeTabId).toBe("t-browser"));
  });

  it("Open in Canvas pushes a fresh tab without a host-only title", async () => {
    pushCanvasTab.mockResolvedValue({
      tab: { id: "t-new", session_id: "s1", kind: "browser", title: "127.0.0.1:4173/oxagent", url: "http://127.0.0.1:4173/oxagent" },
    });
    getCanvas.mockResolvedValue({
      tabs: [{ id: "t-new", session_id: "s1", kind: "browser", title: "127.0.0.1:4173/oxagent", url: "http://127.0.0.1:4173/oxagent" }],
      tab_count: 1,
    });
    const tabId = await openUrlInCanvas("http://127.0.0.1:4173/oxagent");
    expect(tabId).toBe("t-new");
    expect(pushCanvasTab).toHaveBeenCalledWith("s1", {
      action: "show_url",
      url: "http://127.0.0.1:4173/oxagent",
    });
  });
});

describe("chat header panel toggle (canvas entry via the panel)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    state.streaming = null;
    resetPanel();
    state.selectedSessionId = "s1";
    state.canvas.sessionId = "s1";
    state.canvas.tabs = TABS.map((tab) => ({ ...tab }));
    state.canvasEnabled = true;
    state.sessions = [{ session_id: "s1", title: "T" }];
  });

  const headerHtml = () => chatHeader(state.sessions[0]);

  it("renders the glyph toggle regardless of canvas or panel state", () => {
    // The panel's own chrome only exists while it is open; the header toggle
    // is the always-available entry point — even canvas-disabled, even closed.
    state.canvasEnabled = false;
    expect(headerHtml()).toContain("toggle-side-panel");
    state.canvasEnabled = true;
    expect(headerHtml()).toContain("toggle-side-panel");
    openSidePanelTab("canvas");
    expect(headerHtml()).toContain("toggle-side-panel");
  });

  it("pressed state tracks the panel and the action toggles it", () => {
    const closed = parse(headerHtml()).querySelector(".panel-toggle");
    expect(closed.getAttribute("aria-pressed")).toBe("false");
    projectClicks["toggle-side-panel"]();
    expect(state.sidePanel.open).toBe(true);
    const open = parse(headerHtml()).querySelector(".panel-toggle");
    expect(open.getAttribute("aria-pressed")).toBe("true");
    projectClicks["toggle-side-panel"]();
    expect(state.sidePanel.open).toBe(false);
  });

  it("the handle flips with the panel's state — left to pull it in, right to push it out", () => {
    const toggle = () => parse(headerHtml()).querySelector(".panel-toggle");
    // Parsed both sides: the DOM normalizes `<path/>` to `<path></path>`, so
    // the icon string and the rendered glyph are only comparable as innerHTML.
    const glyph = (name) => parse(icon(name)).querySelector("svg").innerHTML;
    // One direction rule for the pair: closed or floating, the click pulls the
    // panel in; open, it pushes it out. The glyph changed nothing before, so
    // the button said the same thing whether the dock was showing or not.
    expect(toggle().querySelector("svg").innerHTML).toBe(glyph("chevrons-left"));
    expect(toggle().getAttribute("title")).toContain("Open the panel");

    openSidePanelTab("canvas");
    expect(toggle().querySelector("svg").innerHTML).toBe(glyph("chevrons-right"));
    expect(toggle().getAttribute("title")).toBe("Close the panel");

    floatSidePanel();
    expect(toggle().querySelector("svg").innerHTML).toBe(glyph("chevrons-left"));
    expect(toggle().getAttribute("title")).toBe("Bring the panel back to the dock");
  });

  it("opening the panel exposes Canvas through the launcher grid", () => {
    projectClicks["toggle-side-panel"]();
    const dock = parse(sidePanelDockHtml());
    const canvasCard = dock.querySelector('[data-action="open-panel-tab"][data-panel-type="canvas"]');
    expect(canvasCard).not.toBeNull();
    // And the launcher card opens the Canvas tab (single entry point — the
    // dedicated header Canvas button is gone).
    openSidePanelTab("canvas");
    expect(sidePanelTabByType("canvas")).not.toBeNull();
  });

  it("a floated panel is recalled to the dock by the header toggle", () => {
    floatSidePanel();
    projectClicks["toggle-side-panel"]();
    expect(state.sidePanel.floating).toBe(false);
    expect(state.sidePanel.open).toBe(false);
  });
});
