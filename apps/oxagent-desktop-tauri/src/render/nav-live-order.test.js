// The rail's stable live-order memory (render/nav.js). A live thread's
// position is pinned to when THIS client first saw the run live — not its
// `updated_at`, which bumps on every turn of the run. Without the pin, two
// busy threads (or the two project groups holding them) traded places on
// every sessions poll while the operator watched, which read as the rail
// "refreshing" and never holding still.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderSidebar, _resetLiveRailOrderForTests } from "./nav.js";

const T0 = "2026-08-01T00:00:00Z";
const T8 = "2026-08-01T08:00:00Z";
const T9 = "2026-08-01T09:00:00Z";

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

function thread(id, extra = {}) {
  return {
    session_id: id,
    title: `Thread ${id}`,
    project_root: "/work/proj",
    updated_at: T0,
    preview: "p",
    message_count: 1,
    ...extra,
  };
}

function order() {
  return [...document.querySelectorAll(".provider-group-list .thread-card")].map(
    (el) => el.dataset.session,
  );
}

function groupOrder() {
  return [...document.querySelectorAll(".provider-group")].map((el) => el.dataset.provider);
}

beforeEach(() => {
  _resetLiveRailOrderForTests();
  state.sessions = [];
  state.selectedSessionId = null;
  state.streams = {};
  state.sendingSessions = [];
  state.swarm = null;
  state.router = null;
});

describe("stable live ordering", () => {
  it("two live threads hold their start order while both keep updating", () => {
    // a's run is seen live first; b starts a beat later.
    setup([thread("a", { active: true }), thread("b")]);
    expect(order()).toEqual(["a", "b"]);

    state.sessions = [thread("a", { active: true }), thread("b", { active: true })];
    renderSidebar();
    // b's later start lifts it above a — exactly once.
    expect(order()).toEqual(["b", "a"]);

    // Both rows bump every turn (a even overtakes b on recency): the start
    // order holds instead of trading places.
    state.sessions = [
      thread("b", { active: true, updated_at: T8 }),
      thread("a", { active: true, updated_at: T9 }),
    ];
    renderSidebar();
    expect(order()).toEqual(["b", "a"]);
  });

  it("a finished run falls back to plain recency without disturbing the live band", () => {
    setup([thread("a", { active: true }), thread("b")]);
    state.sessions = [thread("a", { active: false, updated_at: T8 }), thread("b")];
    renderSidebar();
    // a ended (its updated_at bumped at finalize) and b is idle: recency
    // orders the idle band, a on top of b.
    expect(order()).toEqual(["a", "b"]);
  });

  it("project groups hold their order while their live threads update", () => {
    setup([
      thread("a", { project_root: "/p1", active: true }),
      thread("b", { project_root: "/p2" }),
    ]);
    expect(groupOrder()).toEqual(["project:/p1", "project:/p2"]);

    // b's later start lifts /p2 above /p1 once…
    state.sessions = [
      thread("a", { project_root: "/p1", active: true }),
      thread("b", { project_root: "/p2", active: true }),
    ];
    renderSidebar();
    expect(groupOrder()).toEqual(["project:/p2", "project:/p1"]);

    // …and the update churn that used to swap busy groups cannot flip it back.
    state.sessions = [
      thread("a", { project_root: "/p1", active: true, updated_at: T9 }),
      thread("b", { project_root: "/p2", active: true, updated_at: T8 }),
    ];
    renderSidebar();
    expect(groupOrder()).toEqual(["project:/p2", "project:/p1"]);
  });
});
