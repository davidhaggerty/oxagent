// Transcript link clicks (dead-link report): the webview IS the app shell, so a
// `target="_blank"` anchor had no window to open and the click died silently.
// A click now opens the shared context-menu surface with the two destinations a
// link has — the operator's browser always, the in-app Canvas for a loopback
// URL — plus Copy Link, and modified/middle clicks go straight to the browser.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { invokeMock, state, chat } from "../test/_harness.js";
import { renderChat } from "../render/chat.js";
import { isLoopbackLink, isWebLink, isWorkspaceLink, linkMenuItems, workspaceLinkPath } from "./links.js";
import "../actions.js"; // wires the capture-phase link menu + delegated dispatch

const history = [
  { role: "user", content: "open the page", timestamp: "2026-10-31T00:00:00Z" },
  {
    role: "assistant",
    content:
      "It renders: http://127.0.0.1:4173/pagoda.html and the PR is [here](https://github.com/davidhaggerty/oxagent/pull/9).",
    reasoning_content: "",
    timestamp: "2026-10-31T00:00:01Z",
  },
];

let clipboardSpy;

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T", message_count: 2 }];
  state.selectedSessionId = "s1";
  state.history = history;
  state.streaming = null;
  state.oxloop = null;
  state.attachments = [];
  state.contextMenu = null;
  state.canvasEnabled = true;
  state.canvas = {
    tabs: [],
    activeTabId: null,
    waiting: null,
    sessionId: "s1",
    liveUrls: new Set(),
    loading: false,
    error: null,
    viewportWidth: "full",
  };
  document.querySelector("#threadContextMenu")?.remove();
  invokeMock.mockReset();
  invokeMock.mockResolvedValue({ tab: { id: "t-new" } });
  clipboardSpy = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", {
    value: { writeText: clipboardSpy },
    configurable: true,
  });
  renderChat();
});

afterEach(() => {
  state.contextMenu = null;
  document.querySelector("#threadContextMenu")?.remove();
});

function anchors() {
  return [...chat.querySelectorAll("a[href]")];
}

function anchorFor(fragment) {
  return anchors().find((a) => (a.getAttribute("href") || "").includes(fragment));
}

function leftClick(el, init = {}) {
  el.dispatchEvent(
    new MouseEvent("click", {
      bubbles: true,
      cancelable: true,
      clientX: 12,
      clientY: 24,
      button: 0,
      ...init,
    }),
  );
}

function rightClick(el) {
  el.dispatchEvent(
    new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      clientX: 40,
      clientY: 50,
    }),
  );
}

function menuActions() {
  const menu = document.querySelector("#threadContextMenu");
  if (!menu) return null;
  return [...menu.querySelectorAll('[role="menuitem"]')].map((b) => b.dataset.action);
}

describe("transcript links", () => {
  it("renders the links as external anchors", () => {
    // The renderer's contract, asserted here so the click path below is about a
    // real anchor and not a styled span.
    const loopback = anchorFor("127.0.0.1:4173");
    expect(loopback).not.toBeNull();
    expect(loopback.getAttribute("target")).toBe("_blank");
  });

  it("a plain click on a loopback link opens it in the Canvas", async () => {
    leftClick(anchorFor("127.0.0.1:4173"));
    await vi.waitFor(() => {
      const call = invokeMock.mock.calls.find(([command]) => command === "gateway_request");
      expect(call?.[1]?.path).toBe("/api/v1/sessions/s1/canvas");
      // The gateway transport sends the body as JSON text.
      expect(JSON.parse(call?.[1]?.body)).toEqual({
        action: "show_url",
        url: "http://127.0.0.1:4173/pagoda.html",
      });
    });
    expect(document.querySelector("#threadContextMenu")).toBeNull();
  });

  it("a plain click on a public link opens the browser directly", () => {
    leftClick(anchorFor("github.com"));
    const call = invokeMock.mock.calls.find(([command]) => command === "open_in_browser");
    expect(call?.[1]).toEqual({ url: "https://github.com/davidhaggerty/oxagent/pull/9" });
    expect(document.querySelector("#threadContextMenu")).toBeNull();
  });

  it("right-click opens the menu: browser, Canvas for loopback, and copy", () => {
    rightClick(anchorFor("127.0.0.1:4173"));
    expect(menuActions()).toEqual(["link-open-browser", "link-open-canvas", "link-copy"]);
    state.contextMenu = null;
    document.querySelector("#threadContextMenu")?.remove();
    rightClick(anchorFor("github.com"));
    expect(menuActions()).toEqual(["link-open-browser", "link-copy"]);
  });

  it("Open in Browser hands the URL to the shell command", () => {
    rightClick(anchorFor("github.com"));
    document.querySelector('#threadContextMenu [data-action="link-open-browser"]').click();
    const call = invokeMock.mock.calls.find(([command]) => command === "open_in_browser");
    expect(call?.[1]).toEqual({ url: "https://github.com/davidhaggerty/oxagent/pull/9" });
  });

  it("Copy Link writes the URL to the clipboard", () => {
    rightClick(anchorFor("github.com"));
    document.querySelector('#threadContextMenu [data-action="link-copy"]').click();
    expect(clipboardSpy).toHaveBeenCalledWith("https://github.com/davidhaggerty/oxagent/pull/9");
  });

  it("Open in Canvas pushes a browser tab for a loopback URL", async () => {
    rightClick(anchorFor("127.0.0.1:4173"));
    document.querySelector('#threadContextMenu [data-action="link-open-canvas"]').click();
    await vi.waitFor(() => {
      const call = invokeMock.mock.calls.find(([command]) => command === "gateway_request");
      expect(call?.[1]?.path).toBe("/api/v1/sessions/s1/canvas");
      expect(JSON.parse(call?.[1]?.body)).toEqual({
        action: "show_url",
        url: "http://127.0.0.1:4173/pagoda.html",
      });
    });
  });

  it("with Canvas off, a loopback link falls back to the browser and the menu drops the Canvas", () => {
    state.canvasEnabled = false;
    leftClick(anchorFor("127.0.0.1:4173"));
    const call = invokeMock.mock.calls.find(([command]) => command === "open_in_browser");
    expect(call?.[1]).toEqual({ url: "http://127.0.0.1:4173/pagoda.html" });
    rightClick(anchorFor("127.0.0.1:4173"));
    expect(menuActions()).toEqual(["link-open-browser", "link-copy"]);
  });

  it("a modified click skips the menu and opens the browser directly", () => {
    leftClick(anchorFor("github.com"), { metaKey: true });
    expect(document.querySelector("#threadContextMenu")).toBeNull();
    const call = invokeMock.mock.calls.find(([command]) => command === "open_in_browser");
    expect(call?.[1]).toEqual({ url: "https://github.com/davidhaggerty/oxagent/pull/9" });
  });

  it("a mailto: href keeps its native behavior", () => {
    // mailto/#fragment are not ours to intercept — no menu, no swallowed click.
    const mail = document.createElement("a");
    mail.href = "mailto:dev@example.com";
    chat.appendChild(mail);
    const event = new MouseEvent("click", { bubbles: true, cancelable: true });
    mail.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(false);
    expect(document.querySelector("#threadContextMenu")).toBeNull();
  });
});

// A model's `[README](README.md)` is the ordinary shape in a reply, and its
// href has no scheme — so the web-link menu never saw it and the click was
// handed to native navigation, which the app shell does not have. The report
// read "I click the link and nothing opens".
describe("workspace links in the transcript", () => {
  const linkHistory = [
    { role: "user", content: "ship it", timestamp: "2026-11-30T07:00:00Z" },
    {
      role: "assistant",
      content:
        "The [README](README.md) is ready, the [checklist](docs/release.md#steps) is separate,"
        + " and the [PR](https://github.com/davidhaggerty/oxagent/pull/9) is open.",
      reasoning_content: "",
      timestamp: "2026-11-30T07:10:00Z",
    },
  ];

  beforeEach(() => {
    state.history = linkHistory;
    state.sidePanel = { open: false, tabs: [], activeTabId: null, floating: false };
    state.projectTree = { entries: [] };
    state.projectTreeLoading = false;
    state.projectTreeError = null;
    state.projectFileCache = {};
    state.projectFileError = null;
    state.selectedFilePath = null;
    renderChat();
  });

  function fileRequest() {
    return invokeMock.mock.calls
      .filter(([command]) => command === "gateway_request")
      .map(([, args]) => String(args?.path || ""))
      .find((path) => path.includes("/project/file?path="));
  }

  it("a click opens the file in the Explorer viewer instead of navigating nowhere", async () => {
    const anchor = anchorFor("README.md");
    expect(anchor).not.toBeNull();
    const event = new MouseEvent("click", {
      bubbles: true, cancelable: true, clientX: 12, clientY: 24, button: 0,
    });
    anchor.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
    expect(document.querySelector("#threadContextMenu")).toBeNull();
    await vi.waitFor(() =>
      expect(fileRequest()).toBe("/api/v1/sessions/s1/project/file?path=README.md"));
    expect(state.selectedFilePath).toBe("README.md");
    expect(state.sidePanel.activeTabId).toBe("explorer");
  });

  it("strips a #fragment and a ?query off the path it opens", async () => {
    anchorFor("docs/release.md").dispatchEvent(
      new MouseEvent("click", { bubbles: true, cancelable: true, button: 0 }));
    await vi.waitFor(() =>
      expect(fileRequest()).toBe("/api/v1/sessions/s1/project/file?path=docs%2Frelease.md"));
  });

  it("refuses a .. escape without fetching anything", async () => {
    const evil = document.createElement("a");
    evil.setAttribute("href", "../../etc/passwd");
    chat.appendChild(evil);
    const event = new MouseEvent("click", { bubbles: true, cancelable: true });
    evil.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
    expect(fileRequest()).toBeUndefined();
  });
});

describe("link destination rules", () => {
  it("only http(s) counts as a web link", () => {
    expect(isWebLink("https://example.com")).toBe(true);
    expect(isWebLink("http://127.0.0.1:4173/")).toBe(true);
    expect(isWebLink("mailto:dev@example.com")).toBe(false);
    expect(isWebLink("#")).toBe(false);
    expect(isWebLink("/relative")).toBe(false);
  });

  it("only loopback hosts may ride the Canvas", () => {
    expect(isLoopbackLink("http://127.0.0.1:4173/x")).toBe(true);
    expect(isLoopbackLink("http://localhost:5173/")).toBe(true);
    expect(isLoopbackLink("http://[::1]:4173/")).toBe(true);
    expect(isLoopbackLink("https://github.com/x")).toBe(false);
    expect(isLoopbackLink("not a url")).toBe(false);
  });

  it("an unsupported href yields no menu items at all", () => {
    expect(linkMenuItems("javascript:alert(1)")).toEqual([]);
  });

  it("a schemeless href is a workspace link, a fragment or mailto is not", () => {
    expect(isWorkspaceLink("README.md")).toBe(true);
    expect(isWorkspaceLink("./docs/guide.md")).toBe(true);
    expect(isWorkspaceLink("/docs/guide.md")).toBe(true);
    expect(isWorkspaceLink("#")).toBe(false);
    expect(isWorkspaceLink("#install")).toBe(false);
    expect(isWorkspaceLink("mailto:dev@example.com")).toBe(false);
    expect(isWorkspaceLink("https://example.com")).toBe(false);
    // Protocol-relative is a web URL that lost its scheme — never a workspace path.
    expect(isWorkspaceLink("//example.com/x")).toBe(false);
    expect(isWorkspaceLink("")).toBe(false);
  });

  it("resolves an href to a workspace-relative path", () => {
    const root = "/Users/dev/plugins/gain";
    expect(workspaceLinkPath(root, "README.md")).toBe("README.md");
    expect(workspaceLinkPath(root, "./README.md")).toBe("README.md");
    expect(workspaceLinkPath(root, "docs/a%20b.md")).toBe("docs/a b.md");
    expect(workspaceLinkPath(root, "docs/release.md#steps")).toBe("docs/release.md");
    expect(workspaceLinkPath(root, "docs/release.md?plain=1")).toBe("docs/release.md");
    // Root-relative reads workspace-relative (how a model writes docs links)…
    expect(workspaceLinkPath(root, "/docs/release.md")).toBe("docs/release.md");
    // …unless it names an absolute path that really is inside the workspace.
    expect(workspaceLinkPath(root, `${root}/docs/release.md`)).toBe("docs/release.md");
    expect(workspaceLinkPath(root, "../../etc/passwd")).toBeNull();
    expect(workspaceLinkPath(root, "docs/../../etc/passwd")).toBeNull();
    expect(workspaceLinkPath(root, "#fragment")).toBeNull();
    expect(workspaceLinkPath("", "README.md")).toBe("README.md");
  });
});
