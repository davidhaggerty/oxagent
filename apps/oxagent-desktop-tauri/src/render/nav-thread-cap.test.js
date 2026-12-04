// The project group's default thread cap (top 3 + the header chip), and the
// live-first ordering that keeps a running thread from being pushed past the
// cap or swapped out from under the operator.
//
// Two real shapes this covers:
//   - a project with a long history showed ALL its threads, burying the few
//     that mattered;
//   - two projects both running agents kept trading places, because recency is
//     `updated_at` and a live run bumps that on every frame.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderSidebar, _resetLiveRailOrderForTests } from "./nav.js";

const ROOT = "/work/proj";

function setup(sessions) {
  state.sessions = sessions;
  state.search = "";
  state.selectedSessionId = null;
  state.pinnedProjects = new Set();
  state.collapsedProviderGroups = new Set();
  state.sidebarThreadCapsOpen = new Set();
  state.messageHits = [];
  state.messageSearchQuery = "";
  state.messageSearching = false;
  state.loading = false;
  state.centerTab = "chat";
  renderSidebar();
}

/// One project with `count` threads, newest-last so recency ordering is
/// predictable by index.
function threads(count, extra = {}) {
  return Array.from({ length: count }, (_, i) => ({
    session_id: `s${i + 1}`,
    title: `Thread ${i + 1}`,
    project_root: ROOT,
    updated_at: `2026-08-01T00:00:${String(i).padStart(2, "0")}Z`,
    preview: "p",
    message_count: 1,
    ...extra,
  }));
}

function projGroup() {
  return [...document.querySelectorAll('.provider-group[role="group"]')]
    .find((g) => g.getAttribute("aria-label") === "proj");
}

function renderedTitles() {
  return [...projGroup().querySelectorAll(".thread-card-title strong")]
    .map((n) => n.textContent);
}

beforeEach(() => {
  _resetLiveRailOrderForTests();
  state.sessions = [];
});

describe("project group thread cap", () => {
  it("shows the 3 most-recent threads by default", () => {
    setup(threads(7));
    expect(renderedTitles()).toEqual(["Thread 7", "Thread 6", "Thread 5"]);
  });

  it("offers a labeled pill naming the hidden count", () => {
    setup(threads(7));
    const btn = projGroup().querySelector('[data-action="toggle-sidebar-thread-cap"]');
    expect(btn).not.toBeNull();
    expect(btn.textContent).toBe("+4 more");
    // The pill rides the group's header row — it must not be a separate
    // full-width row below the thread list.
    expect(btn.closest(".provider-group-head")).not.toBeNull();
    expect(btn.getAttribute("aria-pressed")).toBe("false");
  });

  it("renders every thread once the cap is expanded", () => {
    setup(threads(7));
    state.sidebarThreadCapsOpen = new Set([`project:${ROOT}`]);
    renderSidebar();
    expect(renderedTitles()).toHaveLength(7);
    // The way back to the compact view stays reachable: the pill flips to
    // "show less" (aria-pressed=true), not gated on the hidden count.
    const btn = projGroup().querySelector('[data-action="toggle-sidebar-thread-cap"]');
    expect(btn).not.toBeNull();
    expect(btn.textContent).toBe("show less");
    expect(btn.getAttribute("aria-pressed")).toBe("true");
    expect(btn.getAttribute("aria-label")).toBe("Show 3 most recent only");
  });

  it("hides the cap chip while the group is collapsed", () => {
    setup(threads(7));
    state.collapsedProviderGroups = new Set([`project:${ROOT}`]);
    renderSidebar();
    expect(projGroup().querySelector('[data-action="toggle-sidebar-thread-cap"]')).toBeNull();
  });

  it("keeps the honest total in the group header either way", () => {
    setup(threads(7));
    expect(projGroup().querySelector("small").textContent).toBe("7");
    state.sidebarThreadCapsOpen = new Set([`project:${ROOT}`]);
    renderSidebar();
    expect(projGroup().querySelector("small").textContent).toBe("7");
  });

  it("shows no View more button when the group fits under the cap", () => {
    setup(threads(2));
    expect(projGroup().querySelector('[data-action="toggle-sidebar-thread-cap"]')).toBeNull();
    expect(renderedTitles()).toHaveLength(2);
  });

  it("caps each project independently", () => {
    state.sessions = [
      ...threads(5).map((s) => ({ ...s, project_root: "/work/alpha" })),
      ...threads(5).map((s) => ({ ...s, session_id: `b${s.session_id}`, project_root: "/work/beta" })),
    ];
    state.search = "";
    state.selectedSessionId = null;
    state.pinnedProjects = new Set();
    state.collapsedProviderGroups = new Set();
    state.sidebarThreadCapsOpen = new Set();
    state.messageHits = [];
    state.messageSearchQuery = "";
    state.messageSearching = false;
    state.loading = false;
    state.centerTab = "chat";
    renderSidebar();
    for (const label of ["alpha", "beta"]) {
      const group = [...document.querySelectorAll('.provider-group[role="group"]')]
        .find((g) => g.getAttribute("aria-label") === label);
      expect(group.querySelectorAll(".thread-card-title").length).toBe(3);
    }
  });
});

describe("live threads sort ahead of idle ones", () => {
  it("keeps a running thread visible even when older than the cap", () => {
    // The oldest thread is the only live one — pure recency would hide it.
    const list = threads(6);
    list[0] = { ...list[0], active: true, updated_at: "2026-08-01T00:00:00Z" };
    setup(list);
    expect(renderedTitles()).toContain("Thread 1");
    expect(renderedTitles()).toHaveLength(3);
  });

  it("leads with the newest RUN inside the live band and holds that order", () => {
    // The in-band order is run-start order: a run seen live later leads, and
    // the band holds that order while both threads keep updating — a row's
    // `updated_at` bump must not re-sort the band.
    const list = threads(6);
    list[1] = { ...list[1], active: true };
    setup(list);
    expect(renderedTitles()).toContain("Thread 2");
    // Thread 4's run starts a beat later: it lifts above Thread 2 once…
    list[3] = { ...list[3], active: true };
    setup([...list]);
    expect(renderedTitles()).toEqual(["Thread 4", "Thread 2", "Thread 6"]);
    // …and both live rows bumping holds the start order.
    list[1] = { ...list[1], active: true, updated_at: "2026-08-01T09:00:05Z" };
    setup([...list]);
    expect(renderedTitles()).toEqual(["Thread 4", "Thread 2", "Thread 6"]);
  });

  it("does not reorder a group with no live threads", () => {
    setup(threads(6));
    expect(renderedTitles()).toEqual(["Thread 6", "Thread 5", "Thread 4"]);
  });
});