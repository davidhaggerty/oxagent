// Swarm-child status in the sidebar rail. A nested child row answers "is THIS
// child working, finished, or stopped" from the child run's own state — never
// the parent's activity and never whichever chat happens to be selected.
//
// The regression this file exists for: `swarm_children` still said "started"
// while the matching child run had already been interrupted, so the row spun
// forever on a stale launch record.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderSidebar, childRunStatus, childTitleParts } from "./nav.js";

function setup(sessions, { expanded = true, selected = null } = {}) {
  state.sessions = sessions;
  state.selectedSessionId = selected;
  state.search = "";
  state.pinnedProjects = new Set();
  state.collapsedProviderGroups = new Set();
  state.sidebarThreadCapsOpen = new Set();
  state.swarmChildrenOpen = new Set(
    expanded ? ["swarm:parent"] : [],
  );
  state.messageHits = [];
  state.messageSearchQuery = "";
  state.messageSearching = false;
  state.loading = false;
  state.centerTab = "chat";
  state.streams = {};
  state.sendingSessions = [];
  state.swarm = null;
  state.router = null;
  renderSidebar();
}

const parent = { session_id: "parent", title: "Swarm parent", project_root: "", updated_at: "2026-08-01T00:05:00Z", preview: "p", message_count: 1 };
const child = (id, overrides = {}) => ({
  session_id: id,
  title: "swarm child: grug",
  parent_session_id: "parent",
  wave_index: 1,
  project_root: "",
  updated_at: "2026-08-01T00:01:00Z",
  preview: "p",
  message_count: 0,
  active: false,
  ...overrides,
});

const childRow = (id) => document.querySelector(`.thread-card--child[data-session="${id}"]`);

beforeEach(() => {
  state.sessions = [];
  state.swarmChildrenOpen = new Set();
});

describe("swarm-child status rows", () => {
  it("shows Interrupted for a child whose run was interrupted even though the launch record says started", () => {
    // The observed failure, reproduced: the launch-side record is stale
    // ("started"), the child run's own terminal settle says interrupted, and
    // the row must not keep spinning. The word is its own: the process that
    // drove the child died, which is not the operator stopping it.
    setup([
      parent,
      child("c1", { swarm_child_status: "started", last_run_status: "interrupted" }),
    ]);
    const row = childRow("c1");
    expect(row).not.toBeNull();
    expect(row.querySelector(".thread-child-status").textContent).toBe("Interrupted");
    expect(row.querySelector(".thread-running")).toBeNull();
    // Text carries the state — an accessible label, not colour alone.
    expect(row.querySelector(".thread-child-status").getAttribute("role")).toBe("status");
  });

  it("shows Done for a completed child and Failed for a failed one", () => {
    setup([
      parent,
      child("c1", { last_run_status: "completed" }),
      child("c2", { last_run_status: "failed" }),
    ]);
    expect(childRow("c1").querySelector(".thread-child-status").textContent).toBe("Done");
    expect(childRow("c2").querySelector(".thread-child-status").textContent).toBe("Failed");
  });

  it("keeps a mixed group correct: one running, one done, one stopped", () => {
    setup([
      parent,
      child("c1", { active: true }),
      child("c2", { last_run_status: "completed" }),
      child("c3", { last_run_status: "interrupted" }),
    ]);
    expect(childRow("c1").querySelector(".thread-running")).not.toBeNull();
    expect(childRow("c1").querySelector(".thread-running-dot")).not.toBeNull();
    expect(childRow("c1").querySelector(".thread-child-status")).toBeNull();
    expect(childRow("c2").querySelector(".thread-child-status").textContent).toBe("Done");
    expect(childRow("c3").querySelector(".thread-child-status").textContent).toBe("Interrupted");
    // Children stay nested under their parent — the parent badge is not a
    // substitute for the per-child state.
    expect(document.querySelector('.swarm-children .thread-card--child[data-session="c1"]')).not.toBeNull();
  });

  it("stays correct when another chat is selected", () => {
    state.sessions = [
      parent,
      child("c1", { active: true }),
      child("c2", { last_run_status: "completed" }),
      child("c3", { last_run_status: "interrupted" }),
      { session_id: "other", title: "Another chat", project_root: "", updated_at: "2026-08-01T00:09:00Z", preview: "p", message_count: 2, active: true },
    ];
    setup(state.sessions, { selected: "other" });
    // The selected thread's own liveness never leaks onto the children.
    expect(childRow("c1").querySelector(".thread-running")).not.toBeNull();
    expect(childRow("c2").querySelector(".thread-child-status").textContent).toBe("Done");
    expect(childRow("c3").querySelector(".thread-child-status").textContent).toBe("Interrupted");
    expect(childRow("other")).toBeNull();
  });

  it("keeps the group correct after collapse and reopen", () => {
    const sessions = [
      parent,
      child("c1", { active: true }),
      child("c2", { last_run_status: "completed" }),
      child("c3", { last_run_status: "interrupted" }),
    ];
    setup(sessions);
    expect(childRow("c2").querySelector(".thread-child-status").textContent).toBe("Done");
    // Collapse: rows unmount, parent keeps its badge.
    state.swarmChildrenOpen = new Set();
    renderSidebar();
    expect(childRow("c1")).toBeNull();
    // Reopen: the same three states come back.
    state.swarmChildrenOpen = new Set(["swarm:parent"]);
    renderSidebar();
    expect(childRow("c1").querySelector(".thread-running")).not.toBeNull();
    expect(childRow("c2").querySelector(".thread-child-status").textContent).toBe("Done");
    expect(childRow("c3").querySelector(".thread-child-status").textContent).toBe("Interrupted");
  });

  it("reports the reloaded truth after a reconnect (a fresh session list)", () => {
    setup([parent, child("c1", { active: true })]);
    expect(childRow("c1").querySelector(".thread-running")).not.toBeNull();
    // Reconnect: the same child, now settled, arrives on a fresh list object
    // (what applySessionsList does) — no client-side stream state involved.
    setup([
      parent,
      child("c1", { active: false, last_run_status: "interrupted" }),
    ]);
    expect(childRow("c1").querySelector(".thread-running")).toBeNull();
    expect(childRow("c1").querySelector(".thread-child-status").textContent).toBe("Interrupted");
  });

  it("does not spin when a child finishes before its parent", () => {
    // The parent run is still live; that must not make the finished child
    // look busy.
    setup([
      { ...parent, active: true },
      child("c1", { last_run_status: "completed" }),
    ]);
    expect(childRow("c1").querySelector(".thread-child-status").textContent).toBe("Done");
    expect(childRow("c1").querySelector(".thread-running")).toBeNull();
  });

  it("shows no claim when a child has neither a live run nor a settled status", () => {
    // Missing data is not "Done", and it is not a spinner either.
    setup([parent, child("c1")]);
    expect(childRow("c1").querySelector(".thread-running")).toBeNull();
    expect(childRow("c1").querySelector(".thread-child-status")).toBeNull();
    expect(childRunStatus({ session_id: "c1" })).toBe("");
  });

  it("names the ending it actually had instead of folding every one into Stopped", () => {
    // A child that spent its turn budget settled mid-work with a report in
    // hand — nobody stopped it. A child whose driver died was interrupted and
    // is resumable. Only a real stop (cancel/blocked) reads "Stopped".
    const ended = (status) => childRunStatus({ session_id: "c1", last_run_status: status });
    expect(ended("completed")).toBe("Done");
    expect(ended("max_iterations")).toBe("Out of turns");
    expect(ended("interrupted")).toBe("Interrupted");
    expect(ended("cancelled")).toBe("Stopped");
    expect(ended("blocked")).toBe("Stopped");
  });

  it("tells a subagent seat apart from a wave seat", () => {
    // Both families share the nested row; only the wave seat has a wave index
    // to wear, so the subagent must not be labelled `w1 ·`.
    expect(childTitleParts("swarm child: Ada · mimo")).toEqual({
      name: "Ada",
      specialist: "mimo",
      subagent: false,
    });
    expect(childTitleParts("grug agent: Basalt · mimo")).toEqual({
      name: "Basalt",
      specialist: "mimo",
      subagent: true,
    });
  });
});

describe("childRunStatus", () => {
  it("prefers live state over a stale terminal status", () => {
    state.streams = { c1: { sessionId: "c1", status: "streaming", content: "" } };
    expect(childRunStatus(child("c1", { last_run_status: "interrupted" }))).toBe("running");
    state.streams = {};
  });

  it("says Stopped for cancelled and for unknown terminal statuses", () => {
    expect(childRunStatus(child("c1", { last_run_status: "cancelled" }))).toBe("Stopped");
    expect(childRunStatus(child("c1", { last_run_status: "weird" }))).toBe("Stopped");
  });

  it("answers both spellings of an exhausted budget", () => {
    // `max_iterations` is the runner's own word; `out_of_turns` is what a
    // provider-side report can carry. Both are the wall, never a failure.
    expect(childRunStatus(child("c1", { last_run_status: "max_iterations" }))).toBe("Out of turns");
    expect(childRunStatus(child("c1", { last_run_status: "out_of_turns" }))).toBe("Out of turns");
  });
});
