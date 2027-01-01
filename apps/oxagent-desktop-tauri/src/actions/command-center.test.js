// Command Center re-run actions (actions/command-center.js): the row-level
// Retry / Continue that replace the old "open the thread, then find the run
// banner's Retry" two-step. The load-bearing claims are the guards — a thread
// that already has a run in flight must not get a second send, a failed
// transcript read toasts instead of sending — plus the two facts that make
// Retry always work: the re-sent text comes from the DURABLE transcript,
// paged backward past a deep assistant tail rather than read from this
// client's in-memory capture (empty for a run another client sent or that
// predates the app's last restart), and a transcript that yields no user
// message falls back to the continuation nudge instead of refusing to send.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { contextFrame, compactionState, resetContextStoreForTest } from "../state/context-usage.js";

const HISTORY_PATH = "/api/v1/sessions/";

function body(payload) {
  return { status: 200, body: JSON.stringify(payload) };
}

describe("command-resume-idle — resuming a stalled loop from the board", () => {
  // The board's Resume is the same `PATCH {status:"active"}` the Progress HUD
  // sends; it only helps because the operator could not otherwise tell the
  // thread was stalled without opening it.
  it("PATCHes the goal active and refreshes the board", async () => {
    state.commandCenter = {
      runs: [],
      attention: [],
      recentlyEnded: [],
      loading: false,
      error: null,
      lastRefresh: null,
      viewers: {},
      endedFilter: "all",
      endedLimit: 40,
    };
    state.toasts = [];
    const calls = [];
    invokeMock.mockImplementation(async (command, args) => {
      if (command !== "gateway_request") return "{}";
      calls.push({ path: args.path, method: args.method, body: args.body });
      if (args.path.endsWith("/goal")) return body({ session_id: "s-low", status: "active" });
      return body({ runs: [], attention: [], recently_ended: [] });
    });
    const { clicks } = await import("./command-center.js");
    await clicks["command-resume-idle"]({ target: { dataset: { session: "s-low" } } });
    const patch = calls.find((call) => call.method === "PATCH" && call.path.endsWith("/goal"));
    expect(patch.path).toContain("/sessions/s-low/goal");
    expect(JSON.parse(patch.body)).toEqual({ status: "active" });
    // The board reloads so the row clears (or the refusal lands) immediately.
    expect(calls.some((call) => call.path.includes("/command-center"))).toBe(true);
  });

  it("no-ops without a session id", async () => {
    invokeMock.mockReset();
    const { clicks } = await import("./command-center.js");
    await clicks["command-resume-idle"]({ target: { dataset: {} } });
    expect(invokeMock).not.toHaveBeenCalled();
  });
});

/// Each test gets its OWN session id: the stream latch in state/streaming.js is
/// a module-level per-session set that only clears when the run settles, and a
/// harness stream never settles — so reusing one session would make the second
/// test's send bounce off the first test's latch.
let sessionCounter = 0;
function freshSession() {
  sessionCounter += 1;
  return `s${sessionCounter}`;
}

/// Serve the routes the restart path touches: the durable transcript, the
/// command-center snapshot, and the session-open reads loadSession fans out.
/// The activity stream never settles — it resolves when the RUN finishes.
function mockGateway(sessionId, history = [{ id: 2, role: "user", content: "fix the build" }]) {
  invokeMock.mockImplementation(async (command, args) => {
    if (command === "stream_agent_activity") return new Promise(() => {});
    if (command !== "gateway_request") return "{}";
    const path = args.path || "";
    if (path.startsWith(`${HISTORY_PATH}${sessionId}/history`)) return body({ history });
    if (path.startsWith("/api/v1/command-center")) {
      return body({ runs: [], recently_ended: [], generated_at: new Date().toISOString() });
    }
    if (path.endsWith("/oxloop")) return body({ active_run: null, runs: [] });
    return body({});
  });
}

function row(sessionId) {
  return { target: { dataset: { session: sessionId } } };
}

beforeEach(() => {
  invokeMock.mockReset();
  localStorage.clear();
  state.commandCenter = { runs: [], recentlyEnded: [], loading: false, error: null, lastRefresh: null };
  state.toasts = [];
  state.streams = {};
  state.sendingSessions = [];
  state.lastUserMessageBySession = {};
  state.selectedSessionId = null;
  state.history = [];
  state.historyOffset = 0;
  state.attachments = [];
  state.drafts = {};
  state.error = null;
});

describe("command-retry", () => {
  it("re-sends the thread's last user message and opens the thread", async () => {
    const sessionId = freshSession();
    state.sessions = [{ session_id: sessionId, title: "Fix the build", agent_id: "local" }];
    mockGateway(sessionId);
    const { clicks } = await import("./command-center.js");
    await clicks["command-retry"](row(sessionId));
    // The thread is on screen — the operator sees the run start.
    expect(state.selectedSessionId).toBe(sessionId);
    const send = invokeMock.mock.calls.find(([command]) => command === "stream_agent_activity");
    expect(send).toBeTruthy();
    expect(JSON.parse(send[1].body).message).toBe("fix the build");
    // A replayed operator message keeps its You-bubble — no nudge provenance.
    expect(JSON.parse(send[1].body).origin).toBeUndefined();
  });

  // The durable transcript is the source: `state.lastUserMessageBySession`
  // only records sends from THIS client in THIS process, so keying retry on it
  // made the button a silent no-op for a run the CLI, the phone, or a previous
  // app session sent.
  it("replays the durable transcript even with no in-memory capture", async () => {
    const sessionId = freshSession();
    state.sessions = [{ session_id: sessionId, title: "Fix the build", agent_id: "local" }];
    mockGateway(sessionId);
    const { clicks } = await import("./command-center.js");
    expect(state.lastUserMessageBySession[sessionId]).toBeUndefined();
    await clicks["command-retry"](row(sessionId));
    const send = invokeMock.mock.calls.find(([command]) => command === "stream_agent_activity");
    expect(JSON.parse(send[1].body).message).toBe("fix the build");
  });

  // Same rule as the thread banner's Retry: the failed attempt left its user
  // row in the transcript, so re-running it as a fresh send appended a copy on
  // every click. The turn's persisted index rides `edit_message_index`.
  it("re-runs the durable last turn in place so Retry never appends a copy", async () => {
    const sessionId = freshSession();
    state.sessions = [{ session_id: sessionId, title: "Fix the build", agent_id: "local" }];
    mockGateway(sessionId, [
      { id: 1, role: "user", content: "first ask" },
      { id: 2, role: "assistant", content: "answered" },
      { id: 3, role: "user", content: "fix the build" },
    ]);
    const { clicks } = await import("./command-center.js");
    await clicks["command-retry"](row(sessionId));
    const send = invokeMock.mock.calls.find(([command]) => command === "stream_agent_activity");
    const sent = JSON.parse(send[1].body);
    expect(sent.message).toBe("fix the build");
    expect(sent.edit_message_index).toBe(2);
  });

  it("refuses a second send while the thread already has a run in flight", async () => {
    const sessionId = freshSession();
    state.sessions = [{ session_id: sessionId, title: "Fix the build", agent_id: "local" }];
    state.commandCenter.runs = [{ run_id: "run-live", session_id: sessionId, status: "running" }];
    mockGateway(sessionId);
    const { clicks } = await import("./command-center.js");
    await clicks["command-retry"](row(sessionId));
    expect(invokeMock.mock.calls.some(([command]) => command === "stream_agent_activity")).toBe(false);
    expect(state.toasts.at(-1).type).toBe("bad");
    expect(state.toasts.at(-1).message).toMatch(/already has a run in flight/i);
  });

  // Retry must always move the work forward: a transcript with no replayable
  // user message gets the continuation nudge, so the red run starts again
  // instead of dead-ending on a refusal toast.
  it("sends a continue nudge when the transcript has no user message to re-send", async () => {
    const sessionId = freshSession();
    state.sessions = [{ session_id: sessionId, title: "Fix the build", agent_id: "local" }];
    mockGateway(sessionId, [{ id: 1, role: "assistant", content: "hi" }]);
    const { clicks } = await import("./command-center.js");
    await clicks["command-retry"](row(sessionId));
    const send = invokeMock.mock.calls.find(([command]) => command === "stream_agent_activity");
    expect(send).toBeTruthy();
    expect(JSON.parse(send[1].body).message).toMatch(/continue from where you stopped/i);
    // The fallback nudge is the app's voice — tagged so it renders as a chip.
    expect(JSON.parse(send[1].body).origin).toBe("continue");
    expect(state.selectedSessionId).toBe(sessionId);
    expect(state.toasts.at(-1).type).toBe("info");
    expect(state.toasts.at(-1).message).toMatch(/no user message to re-send/i);
  });

  // A long-horizon run buries the operator's message under its own
  // assistant/tool rows, so the newest-tail page alone finds no user row.
  // The read pages backward with the route's before_id cursor until the user
  // turn lands — Retry replays it instead of nudging.
  it("pages the durable transcript backward past a deep assistant tail", async () => {
    const sessionId = freshSession();
    state.sessions = [{ session_id: sessionId, title: "Fix the build", agent_id: "local" }];
    const deepTail = Array.from({ length: 100 }, (_, i) => ({ id: 101 + i, role: "assistant", content: `chunk ${i}` }));
    const older = [
      { id: 1, role: "user", content: "fix the deep build" },
      { id: 2, role: "assistant", content: "on it" },
    ];
    invokeMock.mockImplementation(async (command, args) => {
      if (command === "stream_agent_activity") return new Promise(() => {});
      if (command !== "gateway_request") return "{}";
      const path = args.path || "";
      if (path.startsWith("/api/v1/command-center")) return body({ runs: [], recently_ended: [] });
      if (path.startsWith(`${HISTORY_PATH}${sessionId}/history`)) {
        return body(path.includes("before_id") ? { history: older } : { history: deepTail });
      }
      if (path.endsWith("/oxloop")) return body({ active_run: null, runs: [] });
      return body({});
    });
    const { clicks } = await import("./command-center.js");
    await clicks["command-retry"](row(sessionId));
    const historyCalls = invokeMock.mock.calls.filter(([, args]) => String(args.path).includes("limit=100"));
    expect(historyCalls).toHaveLength(2);
    expect(String(historyCalls[1][1].path)).toContain("before_id=101");
    const send = invokeMock.mock.calls.find(([command]) => command === "stream_agent_activity");
    expect(JSON.parse(send[1].body).message).toBe("fix the deep build");
  });

  it("toasts a transcript read failure instead of sending nothing", async () => {
    const sessionId = freshSession();
    state.sessions = [{ session_id: sessionId, title: "Fix the build", agent_id: "local" }];
    invokeMock.mockImplementation(async (command, args) => {
      if (command === "stream_agent_activity") return new Promise(() => {});
      if (command !== "gateway_request") return "{}";
      const path = args.path || "";
      if (path.startsWith("/api/v1/command-center")) return body({ runs: [], recently_ended: [] });
      if (path.startsWith(`${HISTORY_PATH}${sessionId}/history`)) return { status: 500, body: "{}" };
      return body({});
    });
    const { clicks } = await import("./command-center.js");
    await clicks["command-retry"](row(sessionId));
    expect(invokeMock.mock.calls.some(([command]) => command === "stream_agent_activity")).toBe(false);
    expect(state.toasts.at(-1).type).toBe("bad");
  });
});

describe("command-continue", () => {
  // A max_iterations stop left its state persisted; re-sending the original
  // request would redo the work from scratch and hit the same budget.
  it("sends a continuation prompt instead of replaying the request", async () => {
    const sessionId = freshSession();
    state.sessions = [{ session_id: sessionId, title: "Fix the build", agent_id: "local" }];
    mockGateway(sessionId);
    const { clicks } = await import("./command-center.js");
    await clicks["command-continue"](row(sessionId));
    const send = invokeMock.mock.calls.find(([command]) => command === "stream_agent_activity");
    expect(JSON.parse(send[1].body).message).toMatch(/continue from where you stopped/i);
    // The Continue verb's prompt is the app's voice too — same provenance as
    // the thread banner's Continue, so it renders as the chip, not a You-bubble.
    expect(JSON.parse(send[1].body).origin).toBe("continue");
    expect(state.selectedSessionId).toBe(sessionId);
  });

  it("applies the same in-flight guard as Retry", async () => {
    const sessionId = freshSession();
    state.sessions = [{ session_id: sessionId, title: "Fix the build", agent_id: "local" }];
    state.commandCenter.runs = [{ run_id: "run-live", session_id: sessionId, status: "queued" }];
    mockGateway(sessionId);
    const { clicks } = await import("./command-center.js");
    await clicks["command-continue"](row(sessionId));
    expect(invokeMock.mock.calls.some(([command]) => command === "stream_agent_activity")).toBe(false);
    expect(state.toasts.at(-1).type).toBe("bad");
  });
});

describe("lastUserTurnFor", () => {
  it("skips past assistant and blank rows to the newest real user turn, with its index", async () => {
    mockGateway("s-hist", [
      { id: 1, role: "user", content: "first ask" },
      { id: 2, role: "user", content: "second ask" },
      { id: 3, role: "assistant", content: "working on it" },
      { id: 4, role: "user", content: "   " },
    ]);
    const { lastUserTurnFor } = await import("../api.js");
    const turn = await lastUserTurnFor("s-hist");
    expect(turn.content).toBe("second ask");
    expect(turn.index).toBe(1);
  });

  it("returns null when the transcript holds no user message", async () => {
    mockGateway("s-empty", [{ id: 1, role: "assistant", content: "unprompted" }]);
    const { lastUserTurnFor } = await import("../api.js");
    expect(await lastUserTurnFor("s-empty")).toBeNull();
  });
});

describe("command-compact", () => {
  beforeEach(() => {
    resetContextStoreForTest();
  });

  /// Serve the routes the board's Compact command touches: the compaction
  /// POST, the authoritative context read that lands the drop, and the
  /// snapshot refresh. `defer` holds the POST until `release()`, `fail`
  /// answers it with the gateway's error body.
  function compactGateway(sessionId, { defer = false, fail = false } = {}) {
    let release = null;
    invokeMock.mockImplementation(async (command, args) => {
      if (command !== "gateway_request") return body({});
      const path = args.path || "";
      if (path.endsWith("/compact")) {
        const respond = () =>
          fail
            ? { status: 500, body: JSON.stringify({ error: "compaction exploded" }) }
            : body({
                before: { estimated_tokens: 42_000 },
                after: { estimated_tokens: 12_000 },
                receipt: "Compacted: ~42000 → ~12000 estimated tokens (llm summary).",
              });
        if (defer) return new Promise((resolve) => { release = () => resolve(respond()); });
        return respond();
      }
      if (path.includes("/context")) {
        return body({
          context: { projected_total_tokens: 12_000, total_estimated_tokens: 12_000, budget_tokens: 210_000, context_window_tokens: 262_000 },
          compaction: { in_flight: false, last: { compacted_at: new Date().toISOString(), summarized_up_to: 12, window: 6 } },
        });
      }
      if (path.startsWith("/api/v1/command-center")) {
        return body({ runs: [], recently_ended: [], generated_at: new Date().toISOString() });
      }
      return body({});
    });
    return {
      async release() {
        await vi.waitFor(() => expect(typeof release).toBe("function"));
        release();
      },
    };
  }

  it("posts the compaction, reports the receipt, and drops the frame immediately", async () => {
    const sessionId = "s-compact-1";
    compactGateway(sessionId);
    const { clicks } = await import("./command-center.js");
    await clicks["command-compact"](row(sessionId));
    const post = invokeMock.mock.calls.find(([, args]) => String(args.path).endsWith("/compact"));
    expect(post[1].method).toBe("POST");
    expect(post[1].path).toBe(`/api/v1/sessions/${sessionId}/compact`);
    // The toast is the gateway's receipt text verbatim, so the toast and the
    // durable row it just wrote cannot report the event differently.
    expect(state.toasts.at(-1).type).toBe("info");
    expect(state.toasts.at(-1).message).toBe("Compacted: ~42000 → ~12000 estimated tokens (llm summary).");
    // The authoritative read lands the drop on the row's context-left frame
    // before the handler returns — and with it the compaction truth the row's
    // button reads.
    expect(contextFrame(sessionId)?.tokens).toBe(12_000);
    expect(compactionState(sessionId).in_flight).toBe(false);
    expect(compactionState(sessionId).last?.summarized_up_to).toBe(12);
  });

  it("refuses a second click while one compaction is in flight", async () => {
    const sessionId = "s-compact-2";
    const gate = compactGateway(sessionId, { defer: true });
    const { clicks } = await import("./command-center.js");
    const first = clicks["command-compact"](row(sessionId));
    await clicks["command-compact"](row(sessionId));
    // One compaction per SESSION — the second click is a no-op, not a queued
    // second POST. A different session's row stays live: the store is keyed by
    // session, so one thread compacting never greys out another's command.
    expect(invokeMock.mock.calls.filter(([, args]) => String(args.path).endsWith("/compact"))).toHaveLength(1);
    expect(compactionState(sessionId).in_flight).toBe(true);
    expect(compactionState("another-session").in_flight).toBe(false);
    await gate.release();
    await first;
    expect(compactionState(sessionId).in_flight).toBe(false);
  });

  it("toasts the gateway error and clears the in-flight state", async () => {
    const sessionId = "s-compact-3";
    compactGateway(sessionId, { fail: true });
    const { clicks } = await import("./command-center.js");
    await clicks["command-compact"](row(sessionId));
    expect(state.toasts.at(-1).type).toBe("bad");
    expect(state.toasts.at(-1).message).toContain("compaction exploded");
    // The local claim is released even on failure, so the button comes back.
    expect(compactionState(sessionId).in_flight).toBe(false);
  });
});

describe("command-section — folding a board section", () => {
  // The fold is state, not DOM: the board repaints every couple of seconds, so a
  // disclosure whose state the template does not carry would snap back on the
  // next poll. Persisting it is what makes "fold the tail once" hold across a
  // window close and an app restart.
  it("flips the fold into state and the store", async () => {
    const { clicks } = await import("./command-center.js");
    clicks["command-section"]({ target: { dataset: { section: "ended" } } });
    expect(state.commandCenter.sections.ended).toBe(false);
    expect(JSON.parse(localStorage.getItem("oxagent.ccSections")).ended).toBe(false);
    clicks["command-section"]({ target: { dataset: { section: "ended" } } });
    expect(state.commandCenter.sections.ended).toBe(true);
  });

  it("no-ops without a section name", async () => {
    invokeMock.mockReset();
    const { clicks } = await import("./command-center.js");
    clicks["command-section"]({ target: { dataset: {} } });
    expect(invokeMock).not.toHaveBeenCalled();
  });
});
