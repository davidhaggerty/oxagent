// The rail's live-run badge must light the moment a run starts, not one
// sessions poll later.
//
// The badge used to read `session.active` alone — a field that only arrives
// with the next `GET /api/v1/sessions`. A run started from another client (a
// phone, the CLI, a goal drain) or from this window's own send therefore sat
// invisible for up to a full idle poll, and the operator read the delay as a
// dead thread. The badge now reads a local resolver that ORs the polled flag
// with every liveness signal this client already holds (a live stream, an
// in-flight send, a swarm or router run), so the animation starts with the run.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderSidebar } from "./nav.js";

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
    updated_at: "2026-08-01T00:00:00Z",
    preview: "p",
    message_count: 1,
    ...extra,
  };
}

function badge(sessionId) {
  return document.querySelector(`.thread-card[data-session="${sessionId}"] .thread-running`);
}

beforeEach(() => {
  state.sessions = [];
  state.selectedSessionId = null;
  // Every local liveness signal the resolver reads, cleared per case.
  state.streams = {};
  state.sendingSessions = [];
  state.swarms.clear();
  state.router = null;
});

describe("rail running badge lights without waiting for the sessions poll", () => {
  it("shows running on a thread with a live client stream before the poll lands", () => {
    setup([thread("s1")]);
    expect(badge("s1")).toBeNull();

    // The operator hit send: the stream is attached, but no /sessions poll has
    // run yet, so `active` is still absent from the row.
    state.streams = { s1: { sessionId: "s1", status: "reasoning" } };
    renderSidebar();

    expect(badge("s1")).not.toBeNull();
    expect(badge("s1").textContent).toContain("running");
  });

  it("shows running while a send is in flight before the stream attaches", () => {
    // The window between "send clicked" and the stream entry landing — the
    // very first frames of a run, where the badge must already be lit.
    setup([thread("s1")]);
    state.sendingSessions = ["s1"];
    renderSidebar();
    expect(badge("s1")).not.toBeNull();
  });

  it("shows running for a swarm or router run the client launched", () => {
    setup([thread("s1"), thread("s2")]);
    state.swarm = { sessionId: "s1", status: "running" };
    state.router = { sessionId: "s2", status: "launching" };
    renderSidebar();
    expect(badge("s1")).not.toBeNull();
    expect(badge("s2")).not.toBeNull();
  });

  it("still honors the polled active flag for a run this client never saw", () => {
    // A phone-initiated run has no local signal — the poll is all there is,
    // so that path must keep working.
    setup([thread("s1", { active: true })]);
    expect(badge("s1")).not.toBeNull();
  });

  it("clears when the run's local signals are gone and the poll agrees", () => {
    setup([thread("s1", { active: false })]);
    state.streams = { s1: { sessionId: "s1", status: "reasoning" } };
    renderSidebar();
    expect(badge("s1")).not.toBeNull();

    state.streams = {};
    renderSidebar();
    expect(badge("s1")).toBeNull();
  });

  it("keeps a terminal stream entry from lighting the badge", () => {
    // A finished stream lingers in a keep-alive window; that is not a run.
    setup([thread("s1")]);
    state.streams = { s1: { sessionId: "s1", status: "done" } };
    renderSidebar();
    expect(badge("s1")).toBeNull();
  });
});

describe("a run starting repaints the rail (the badge-latency guard)", () => {
  it("re-renders the badge when a stream starts without any sessions poll", () => {
    // The signature half of the fix: renderSidebar SKIPS its entire patch
    // when sidebarSignature() is unchanged, so a fingerprint missing local
    // liveness means a run starting here repaints nothing and the animation
    // waits for the next `GET /api/v1/sessions` — the reported "the running
    // animation comes super late compared to when a thread starts".
    setup([thread("s1")]);
    expect(badge("s1")).toBeNull();

    state.streams = { s1: { sessionId: "s1", status: "reasoning" } };
    renderSidebar();

    expect(badge("s1")).not.toBeNull();
  });

  it("re-renders when a send enters flight before its stream attaches", () => {
    setup([thread("s1")]);
    expect(badge("s1")).toBeNull();
    state.sendingSessions = ["s1"];
    renderSidebar();
    expect(badge("s1")).not.toBeNull();
  });

  it("re-renders when the run's status advances to a new live phase", () => {
    // Same liveness, different status: without status in the signature the
    // repaint is skipped and the row keeps whatever it last drew.
    setup([thread("s1")]);
    state.streams = { s1: { sessionId: "s1", status: "reasoning" } };
    renderSidebar();
    expect(badge("s1")).not.toBeNull();

    state.streams = { s1: { sessionId: "s1", status: "executing" } };
    renderSidebar();
    expect(badge("s1")).not.toBeNull();
  });
});

describe("live threads sort ahead of idle ones on local signals too", () => {
  function renderedTitles() {
    return [...document.querySelectorAll(".provider-group[role=\"group\"]")]
      .find((g) => g.getAttribute("aria-label") === "proj")
      .querySelectorAll(".thread-card-title strong");
  }

  it("keeps a streaming thread visible under the cap without a polled active flag", () => {
    // The oldest thread is the only live one and the poll has not landed:
    // pure recency would hide it behind the cap.
    const list = Array.from({ length: 6 }, (_, i) =>
      thread(`s${i + 1}`, { updated_at: `2026-08-01T00:00:0${i}Z` }));
    list[0] = { ...list[0], updated_at: "2026-08-01T00:00:00Z" };
    setup(list);
    expect([...renderedTitles()].map((n) => n.textContent)).not.toContain("Thread s1");

    state.streams = { s1: { sessionId: "s1", status: "reasoning" } };
    renderSidebar();

    expect([...renderedTitles()].map((n) => n.textContent)).toContain("Thread s1");
    expect(renderedTitles()).toHaveLength(3);
  });
});