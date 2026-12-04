// The thread bar's create affordances: the section head owns the two compact
// entry points ("+ New Thread" and the folder "New Project…"), and the swarm
// children index is a one-pass map so the render never scans the session list
// per card.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderSidebar, indexChildrenByParent, childTitleParts } from "./nav.js";

function setup(sessions) {
  state.sessions = sessions;
  state.search = "";
  state.selectedSessionId = null;
  state.pinnedProjects = new Set();
  state.collapsedProviderGroups = new Set();
  state.sidebarThreadCapsOpen = new Set();
  state.swarmChildrenOpen = new Set();
  state.messageHits = [];
  state.messageSearchQuery = "";
  state.messageSearching = false;
  state.loading = false;
  state.centerTab = "chat";
  renderSidebar();
}

beforeEach(() => {
  state.sessions = [];
});

describe("threads section head create affordances", () => {
  it("offers both create paths as compact icon buttons", () => {
    setup([{ session_id: "s1", title: "T", project_root: "", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 1 }]);
    const head = document.querySelector("#threadSidebar .rail-section-threads .thread-head-actions");
    expect(head).not.toBeNull();
    const plus = head.querySelector('button[data-action="create-session"]');
    expect(plus).not.toBeNull();
    expect(plus.getAttribute("aria-label")).toBe("New Thread");
    const project = head.querySelector('button[data-action="create-project"]');
    expect(project).not.toBeNull();
    expect(project.getAttribute("aria-label")).toBe("New Project…");
  });

  it("keeps the head affordances on the empty state too", () => {
    setup([]);
    const head = document.querySelector("#threadSidebar .rail-section-threads .thread-head-actions");
    expect(head.querySelector('button[data-action="create-session"]')).not.toBeNull();
    expect(head.querySelector('button[data-action="create-project"]')).not.toBeNull();
  });
});

describe("indexChildrenByParent", () => {
  it("groups children by parent id in one pass", () => {
    const sessions = [
      { session_id: "root", parent_session_id: null },
      { session_id: "c1", parent_session_id: "root" },
      { session_id: "c2", parent_session_id: "root" },
      { session_id: "orphan" },
      { session_id: "c3", parent_session_id: "other" },
    ];
    const index = indexChildrenByParent(sessions);
    expect(index.get("root").map((s) => s.session_id)).toEqual(["c1", "c2"]);
    expect(index.get("other").map((s) => s.session_id)).toEqual(["c3"]);
    expect(index.has("c1")).toBe(false);
  });

  it("returns an empty map for a flat list", () => {
    const index = indexChildrenByParent([{ session_id: "a" }, { session_id: "b" }]);
    expect(index.size).toBe(0);
  });
});

describe("swarm children via the shared index", () => {
  it("renders the parent badge; children stay collapsed until the badge opens them", () => {
    setup([
      { session_id: "parent", title: "Swarm parent", project_root: "/work/proj", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 1 },
      { session_id: "child1", title: "swarm child: alpha", parent_session_id: "parent", project_root: "/work/proj", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 0 },
    ]);
    const badge = document.querySelector('#threadSidebar .swarm-children-badge[data-provider="swarm:parent"]');
    expect(badge).not.toBeNull();
    expect(badge.textContent).toContain("1 swarm child");
    // Children default collapsed — a parent's worker roster must not dominate
    // (or overflow) the rail.
    expect(document.querySelector('#threadSidebar .thread-card--child[data-session="child1"]')).toBeNull();
    // Opening the badge reveals the child row from the one-pass index (no
    // per-card scan).
    state.swarmChildrenOpen.add("swarm:parent");
    renderSidebar();
    expect(document.querySelector('#threadSidebar .thread-card--child[data-session="child1"]')).not.toBeNull();
  });

  it("labels a child with its generated name, and an older row with its slot", () => {
    // Session titles are `swarm child: {name} · {specialist}` (see
    // shared::swarm's child_session_title). A name is picked at spawn and
    // survives a resume, so `w1 · Ada` stays `w1 · Ada`; a row written before
    // the naming carries the bare specialist, and the slot label stands in
    // rather than rendering a nameless row.
    expect(childTitleParts("swarm child: Ada · grug")).toEqual({ name: "Ada", specialist: "grug", subagent: false });
    expect(childTitleParts("grug agent: Ada · grug")).toEqual({ name: "Ada", specialist: "grug", subagent: true });
    // The direct-write seat is the third family: it is a one-off grug agent,
    // not a wave seat, and its prefix must be stripped or the row loses its
    // name (`grug direct-write: Ada · grug` read as a nameless `grug` row).
    expect(childTitleParts("grug direct-write: Ada · grug")).toEqual({ name: "Ada", specialist: "grug", subagent: true });
    expect(childTitleParts("swarm child: grug")).toEqual({ name: "", specialist: "grug", subagent: false });
    expect(childTitleParts("")).toEqual({ name: "", specialist: "", subagent: false });

    setup([
      { session_id: "parent", title: "Swarm parent", project_root: "/work/proj", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 1 },
      { session_id: "c1", title: "swarm child: Ada · grug", parent_session_id: "parent", wave_index: 1, project_root: "/work/proj", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 0 },
      { session_id: "c2", title: "swarm child: grug", parent_session_id: "parent", wave_index: 1, project_root: "/work/proj", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 0 },
    ]);
    state.swarmChildrenOpen.add("swarm:parent");
    renderSidebar();
    const labels = [...document.querySelectorAll("#threadSidebar .thread-card--child .thread-card-title strong")]
      .map((node) => node.textContent);
    expect(labels).toEqual(["w1 · Ada", "w1 · child 2"]);
  });
});

describe("swarm badge liveness", () => {
  const parentRows = () => [
    { session_id: "parent", title: "Swarm parent", project_root: "/work/proj", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 1 },
    { session_id: "child1", title: "swarm child: alpha", parent_session_id: "parent", project_root: "/work/proj", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 0 },
  ];
  const badge = () => document.querySelector('#threadSidebar .swarm-children-badge[data-provider="swarm:parent"]');

  it("a finished swarm's badge dims to the idle modifier", () => {
    // A swarm that ended weeks ago must not read as delegating right now —
    // every badge rendered at full accent made the whole rail look active.
    setup(parentRows());
    expect(badge().classList.contains("swarm-children-badge--idle")).toBe(true);
  });

  it("headlines the children still running and keeps the settled rows listed", () => {
    // A swarm outlives its finished seats: three children here, one still
    // working. The row count is history (`4 swarm children` beside one live
    // row overstates the work in flight), so the headline counts the running
    // ones while every settled child keeps its row in the list.
    const rows = parentRows();
    rows.push(
      { session_id: "child2", title: "swarm child: Lumen · grug", parent_session_id: "parent", last_run_status: "completed", project_root: "/work/proj", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 1 },
      { session_id: "child3", title: "swarm child: Wren · grug", parent_session_id: "parent", last_run_status: "interrupted", project_root: "/work/proj", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 1 },
    );
    rows[1].active = true;
    setup(rows);
    expect(badge().textContent).toContain("1 active swarm child");
    expect(badge().getAttribute("title")).toContain("3 swarm children");
    // A running child keeps the pill live even when the parent's turn settled.
    expect(badge().classList.contains("swarm-children-badge--idle")).toBe(false);
    state.swarmChildrenOpen.add("swarm:parent");
    renderSidebar();
    const rendered = [...document.querySelectorAll("#threadSidebar .thread-card--child")]
      .map((node) => node.getAttribute("data-session"));
    expect(rendered).toEqual(["child1", "child2", "child3"]);
  });

  it("counts every child once they have all settled", () => {
    const rows = parentRows();
    rows[1].last_run_status = "completed";
    setup(rows);
    expect(badge().textContent).toContain("1 swarm child");
    expect(badge().classList.contains("swarm-children-badge--idle")).toBe(true);
  });

  it("the parent row's run flag reads live", () => {
    // A swarm turn IS an OxLoop turn on the parent, so a live swarm keeps its
    // parent row active — the row flag covers the unselected-thread case
    // where the one-session swarm slice can't speak.
    const rows = parentRows();
    rows[0].active = true;
    setup(rows);
    expect(badge().classList.contains("swarm-children-badge--idle")).toBe(false);
  });

  it("a live swarm on the selected thread reads live (launching or running)", () => {
    setup(parentRows());
    state.selectedSessionId = "parent";
    state.swarm = { sessionId: "parent", status: "launching" };
    renderSidebar();
    expect(badge().classList.contains("swarm-children-badge--idle")).toBe(false);
    state.swarm = { sessionId: "parent", status: "running" };
    renderSidebar();
    expect(badge().classList.contains("swarm-children-badge--idle")).toBe(false);
    state.swarm = { sessionId: "parent", status: "complete" };
    renderSidebar();
    expect(badge().classList.contains("swarm-children-badge--idle")).toBe(true);
    state.swarm = null;
  });

  it("idle dims the look, never the function: the disclosure contract is identical", () => {
    setup(parentRows());
    const idle = badge();
    expect(idle.getAttribute("aria-expanded")).toBe("false");
    expect(idle.getAttribute("data-action")).toBe("toggle-provider-group");
    // The same toggle contract the live badge has (the delegated click path
    // itself is pinned in shell.test.js): open it and the child row appears —
    // and a history badge STAYS idle while open. Dimming is paint-only.
    state.swarmChildrenOpen.add("swarm:parent");
    renderSidebar();
    const opened = badge();
    expect(opened.getAttribute("aria-expanded")).toBe("true");
    expect(opened.classList.contains("swarm-children-badge--idle")).toBe(true);
    expect(document.querySelector('#threadSidebar .thread-card--child[data-session="child1"]')).not.toBeNull();
  });
});
