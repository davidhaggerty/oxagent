// Perf plan W4.1: selection is NOT part of the sidebar render signature — a
// thread click must move the active classes imperatively (two rows + the
// containing group's accent) instead of re-diffing the whole thread list.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderSidebar } from "./nav.js";

function setup(sessions) {
  state.sessions = sessions;
  state.search = "";
  state.pinnedProjects = new Set();
  state.collapsedProviderGroups = new Set();
  state.sidebarThreadCapsOpen = new Set();
  state.swarmChildrenOpen = new Set();
  state.messageHits = [];
  state.messageSearchQuery = "";
  state.messageSearching = false;
  state.loading = false;
  state.centerTab = "chat";
  state.menuOpen = false;
  state.cardMenu = null;
  state.floatWindows = { command: { open: false } };
  state.terminalOpen = false;
  state.sidebarOpen = true;
  renderSidebar();
}

const sessions = [
  { session_id: "aaa", title: "Thread A", project_root: "/work/proj", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 1 },
  { session_id: "bbb", title: "Thread B", project_root: "/work/proj", updated_at: "2026-08-01T00:01:00Z", preview: "p", message_count: 2 },
  { session_id: "ccc", title: "Thread C", project_root: "/work/other", updated_at: "2026-08-01T00:02:00Z", preview: "p", message_count: 3 },
];

const activeRow = () => document.querySelector(".thread-card.active");
const rowButton = (id) => document.querySelector(`.thread-card[data-session="${id}"] .thread-card-body`);
const activeGroupLabel = () => document.querySelector(".provider-group-label.contains-active");

beforeEach(() => {
  state.sessions = [];
  state.selectedSessionId = null;
});

describe("sidebar selection sync (perf W4.1)", () => {
  it("bakes the active row into a fresh render", () => {
    setup(sessions);
    state.selectedSessionId = "aaa";
    renderSidebar();
    expect(activeRow()?.dataset.session).toBe("aaa");
    expect(rowButton("aaa")?.getAttribute("aria-current")).toBe("true");
    expect(activeGroupLabel()?.textContent).toContain("proj");
  });

  it("moves selection imperatively when nothing else changed (no re-diff)", () => {
    setup(sessions);
    state.selectedSessionId = "aaa";
    renderSidebar();
    // Mark a row node: if the sidebar re-rendered (morphdom diff), the marked
    // node would be replaced and the marker lost. The sync path must keep it.
    const marker = document.createTextNode("marker");
    rowButton("bbb")?.appendChild(marker);

    state.selectedSessionId = "bbb";
    renderSidebar(); // signature unchanged — the sync path runs

    expect(marker.isConnected).toBe(true);
    expect(activeRow()?.dataset.session).toBe("bbb");
    expect(rowButton("aaa")?.getAttribute("aria-current")).toBeNull();
    expect(rowButton("bbb")?.getAttribute("aria-current")).toBe("true");
  });

  it("moves the containing group's accent across project groups", () => {
    setup(sessions);
    state.selectedSessionId = "aaa";
    renderSidebar();
    expect(activeGroupLabel()?.textContent).toContain("proj");
    state.selectedSessionId = "ccc";
    renderSidebar();
    expect(activeGroupLabel()?.textContent).toContain("other");
  });

  it("clears the active row when the selection empties", () => {
    setup(sessions);
    state.selectedSessionId = "bbb";
    renderSidebar();
    state.selectedSessionId = null;
    renderSidebar();
    expect(activeRow()).toBeNull();
    expect(rowButton("bbb")?.getAttribute("aria-current")).toBeNull();
    expect(activeGroupLabel()).toBeNull();
  });
});
