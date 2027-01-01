// The bus watcher's reducer (state/bus-watch.js). Two channel-level events
// fold into `state` and return "changed" so the caller re-renders:
// `approval.resolved` drops the banners on surfaces without a run stream —
// swarm child cards hydrated from snapshots, the chat floater's live mirror for
// the resolved session, and recovered cards — and `session.title` renames the
// thread row the moment the gateway's auto-title generator names a run's
// first turn (which happens mid-run, so this is what makes an early title
// visible at all). Everything else folds to a no-op.

import { beforeEach, describe, expect, it, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { applyBusEvent, startBusWatch, _resetBusWatchForTests } from "./bus-watch.js";

const resolved = (overrides = {}) => ({
  name: "approval.resolved",
  seq: 7,
  data: { session_id: "child-1", approval_id: "ap-1", status: "approved", resolved_by: "phone" },
  ...overrides,
});

function swarmWithCard(card, sessionId = "parent") {
  return {
    sessionId,
    waves: {
      1: { waveIndex: 1, size: 2, children: [{ childIndex: 1, pendingApproval: card }] },
      2: { waveIndex: 2, size: 1, children: [{ childIndex: 2, pendingApproval: null }] },
    },
  };
}

describe("applyBusEvent", () => {
  beforeEach(() => {
    state.swarms.clear();
    state.selectedSessionId = "parent";
  });
  it("drops a swarm child card whose approval a phone answered", () => {
    state.swarm = swarmWithCard({
      approvalId: "ap-1",
      childSessionId: "child-1",
      toolName: "process_exec",
    });
    expect(applyBusEvent(state, resolved())).toBe(true);
    expect(state.swarm.waves[1].children[0].pendingApproval).toBeNull();
  });

  it("keeps the card when the event names a different child session", () => {
    state.swarm = swarmWithCard({
      approvalId: "ap-1",
      childSessionId: "child-2",
      toolName: "process_exec",
    });
    expect(applyBusEvent(state, resolved())).toBe(false);
    expect(state.swarm.waves[1].children[0].pendingApproval).not.toBeNull();
  });

  it("matches on approval id alone when the card has no child session yet", () => {
    state.swarm = swarmWithCard({ approvalId: "ap-1", childSessionId: null, toolName: "edit" });
    expect(applyBusEvent(state, resolved())).toBe(true);
    expect(state.swarm.waves[1].children[0].pendingApproval).toBeNull();
  });

  it("clears the live floater mirror only for the resolved session", () => {
    state.selectedSessionId = "child-1";
    state.streaming = {
      sessionId: "child-1",
      pendingApprovals: [{ approvalId: "ap-1", toolName: "process_exec" }],
      pendingApproval: { approvalId: "ap-1", toolName: "process_exec" },
      resolvingApproval: null,
    };
    expect(applyBusEvent(state, resolved())).toBe(true);
    expect(state.streaming.pendingApprovals).toEqual([]);
    expect(state.streaming.pendingApproval).toBeNull();

    // A different session's resolve leaves this thread's floater alone.
    state.streaming.pendingApprovals = [{ approvalId: "ap-9", toolName: "edit" }];
    expect(
      applyBusEvent(state, resolved({ data: { session_id: "other", approval_id: "ap-9" } })),
    ).toBe(false);
    expect(state.streaming.pendingApprovals).toHaveLength(1);
  });

  it("folds everything else to a no-op", () => {
    state.swarm = swarmWithCard({ approvalId: "ap-1", childSessionId: "child-1" });
    expect(applyBusEvent(state, resolved({ name: "run.completed", seq: 8 }))).toBe(false);
    expect(applyBusEvent(state, resolved({ data: { session_id: "child-1" } }))).toBe(false);
    expect(applyBusEvent(state, null)).toBe(false);
    // The card survives the no-ops.
    expect(state.swarm.waves[1].children[0].pendingApproval).not.toBeNull();
  });
});

beforeEach(() => {
  _resetBusWatchForTests();
  state.sessions = [];
});
describe("session.title — the auto-title generator names a thread mid-run", () => {
  const named = (overrides = {}) => ({
    name: "session.title",
    seq: 11,
    data: { session_id: "s1", title: "Cargo Release Prep" },
    ...overrides,
  });

  it("renames the row so the rail and the header leave the placeholder", () => {
    state.sessions = [
      { session_id: "s1", title: "New Thread · 09:05", updated_at: "2026-10-03T09:05:00Z" },
      { session_id: "s2", title: "Other Thread", updated_at: "2026-10-03T09:04:00Z" },
    ];
    expect(applyBusEvent(state, named())).toBe(true);
    expect(state.sessions[0].title).toBe("Cargo Release Prep");
    expect(state.sessions[1].title).toBe("Other Thread");
  });

  it("replaces the array so the sidebar's render signature invalidates", () => {
    // The rail caches on the slice's identity; an in-place title write would
    // leave every row on the placeholder until something else re-rendered.
    state.sessions = [{ session_id: "s1", title: "New Thread · 09:05" }];
    const before = state.sessions;
    applyBusEvent(state, named());
    expect(state.sessions).not.toBe(before);
    // The row object is fresh too, so nothing holds a stale reference.
    expect(state.sessions[0]).not.toBe(before[0]);
  });

  it("keeps the rest of the row, so updated_at and counts do not reset", () => {
    state.sessions = [{ session_id: "s1", title: "New Thread · 09:05", updated_at: "T", message_count: 7 }];
    applyBusEvent(state, named());
    expect(state.sessions[0]).toMatchObject({ updated_at: "T", message_count: 7 });
  });

  it("folds to a no-op when the title is unchanged or the thread is unknown", () => {
    state.sessions = [{ session_id: "s1", title: "Cargo Release Prep" }];
    expect(applyBusEvent(state, named())).toBe(false);
    expect(applyBusEvent(state, named({ data: { session_id: "ghost", title: "Nowhere" } }))).toBe(false);
    // An empty title would blank the header's headline — never apply one.
    expect(applyBusEvent(state, named({ data: { session_id: "s1", title: "   " } }))).toBe(false);
    expect(state.sessions[0].title).toBe("Cargo Release Prep");
  });
});

describe("run-lifecycle side-folds — the badge heals from the bus, not the poll", () => {
  // Drive the real watcher over fake timers: one tick reads the replay ring,
  // the fold fires ONE light sessions read per batch, and an open Command
  // Center re-snapshots too.
  function busWith(events) {
    invokeMock.mockImplementation(async (_command, args) => {
      if (args.path.startsWith("/api/v1/events/replay")) {
        return { status: 200, body: JSON.stringify({ events, last_seq: events.at(-1)?.seq ?? 0 }) };
      }
      if (args.path === "/api/v1/sessions") {
        return {
          status: 200,
          body: JSON.stringify({
            sessions: [{ session_id: "s1", title: "T", active: false, updated_at: "2026-10-03T09:05:00Z" }],
          }),
        };
      }
      if (args.path.startsWith("/api/v1/command-center")) {
        return { status: 200, body: JSON.stringify({ runs: [], recently_ended: [] }) };
      }
      return { status: 200, body: "{}" };
    });
  }

  beforeEach(() => {
    state.floatWindows.command = { open: false, pinned: false, x: null, y: null, w: 420, h: 480, z: 0 };
  });

  it("fires one light sessions read when a run terminal lands", async () => {
    vi.useFakeTimers();
    invokeMock.mockClear();
    try {
      busWith([
        { name: "run.completed", seq: 3, data: { session_id: "s1", status: "completed" } },
      ]);
      startBusWatch({ intervalMs: 4000 });
      await vi.advanceTimersByTimeAsync(4100);
      expect(state.sessions).toHaveLength(1);
      const sessionReads = invokeMock.mock.calls.filter(([, args]) => args.path === "/api/v1/sessions");
      expect(sessionReads).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("collapses a batch of terminals into one sessions read", async () => {
    vi.useFakeTimers();
    invokeMock.mockClear();
    try {
      busWith([
        { name: "run.completed", seq: 3, data: { session_id: "s1", status: "completed" } },
        { name: "swarm.completed", seq: 4, data: { session_id: "s2", status: "completed" } },
        { name: "router.completed", seq: 5, data: { session_id: "s3", status: "failed" } },
      ]);
      startBusWatch({ intervalMs: 4000 });
      await vi.advanceTimersByTimeAsync(4100);
      const sessionReads = invokeMock.mock.calls.filter(([, args]) => args.path === "/api/v1/sessions");
      expect(sessionReads).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("re-snapshots the Command Center with the window open, skips it closed", async () => {
    vi.useFakeTimers();
    invokeMock.mockClear();
    try {
      busWith([{ name: "run.completed", seq: 3, data: { session_id: "s1", status: "completed" } }]);
      startBusWatch({ intervalMs: 4000 });
      await vi.advanceTimersByTimeAsync(4100);
      let centerReads = invokeMock.mock.calls.filter(([, args]) => args.path.startsWith("/api/v1/command-center"));
      expect(centerReads).toHaveLength(0);

      state.floatWindows.command.open = true;
      await vi.advanceTimersByTimeAsync(4000);
      centerReads = invokeMock.mock.calls.filter(([, args]) => args.path.startsWith("/api/v1/command-center"));
      expect(centerReads).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });
});

it("routes a phone resolution to the background swarm only", () => {
  state.selectedSessionId = "front";
  const back = swarmWithCard({ approvalId: "ap-1", childSessionId: "child-1" }, "back");
  const front = swarmWithCard({ approvalId: "ap-2", childSessionId: "child-2" }, "front");
  state.swarms.set("back", back);
  state.swarms.set("front", front);
  expect(applyBusEvent(state, resolved())).toBe(true);
  expect(back.waves[1].children[0].pendingApproval).toBeNull();
  expect(front.waves[1].children[0].pendingApproval.approvalId).toBe("ap-2");
});
