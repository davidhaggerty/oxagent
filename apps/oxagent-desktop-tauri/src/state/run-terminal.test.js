// Terminal-run fold tests: the summary event's
// files_changed lands on the streaming state for the bubble's "what did this
// run touch" line, and a terminal run populates state.lastRun so the durable
// run-status banner (with the max_iterations Continue affordance) actually
// renders — state.lastRun existed but was never assigned before. F16 adds the
// transcript-depth fold + one-shot drift nudge and the request↔files overlap
// guard.

import { describe, it, expect, beforeEach } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import {
  freshStreamingState,
  applyStreamActivityPayload,
  handleStreamEvent,
  isEfficiencyFrame,
  runEfficiencyFor,
} from "./streaming.js";
import { filesChangedLine, driftWarning, committedLine } from "../render/chat.js";

beforeEach(() => {
  invokeMock.mockReset();
  state.lastRun = null;
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.history = [];
  state.streaming = null;
  state.toasts = [];
});

const liveStream = () => {
  const s = freshStreamingState("s1");
  state.streaming = s;
  // Skip the history reload finalize triggers; the fold under test runs before it.
  s.finalizing = true;
  return s;
};

describe("terminal run state", () => {
  it("records a max_iterations terminal on state.lastRun so the banner renders", () => {
    const s = liveStream();
    applyStreamActivityPayload(s, {
      sequence: 1,
      activity: {
        type: "run_completed",
        status: "max_iterations",
        content: "I stopped after reaching the iteration limit.",
        error: "Iteration limit reached",
      },
    });
    expect(state.lastRun).toEqual({ status: "max_iterations", error: "Iteration limit reached" });
  });

  it("clears the stale run when a new one starts", () => {
    const s = liveStream();
    state.lastRun = { status: "max_iterations", error: null };
    applyStreamActivityPayload(s, {
      sequence: 1,
      activity: { type: "run_started", label: "Working" },
    });
    expect(state.lastRun).toBe(null);
  });
});

describe("summary event fold", () => {
  it("stores files_changed from the terminal summary", () => {
    const s = liveStream();
    handleStreamEvent({
      type: "summary",
      agent: "or_small_grug",
      tokens_used: 42,
      files_changed: [],
    });
    expect(s.filesChanged).toEqual([]);
  });

  it("keeps filesChanged null for gateways that do not send it", () => {
    const s = liveStream();
    handleStreamEvent({ type: "summary", agent: "a", tokens_used: 1 });
    expect(s.filesChanged).toBe(null);
  });
});

describe("filesChangedLine", () => {
  it("renders nothing when the signal is absent", () => {
    expect(filesChangedLine(null)).toBe("");
    expect(filesChangedLine(undefined)).toBe("");
  });

  it("flags an explicit empty list as the no-op signal", () => {
    const html = filesChangedLine([]);
    expect(html).toContain("no files changed");
    expect(html).toContain("streaming-files--empty");
  });

  it("lists the changed files with a count", () => {
    const html = filesChangedLine(["src/main.js", "src/units.js"]);
    expect(html).toContain("changed 2 files");
    expect(html).toContain("src/main.js");
    expect(html).toContain("src/units.js");
    expect(html).not.toContain("streaming-files--empty");
  });

  it("caps the visible list and names the remainder", () => {
    const files = ["a.js", "b.js", "c.js", "d.js", "e.js"];
    const html = filesChangedLine(files);
    expect(html).toContain("changed 5 files");
    expect(html).toContain(": a.js, b.js, c.js +2 more");
    // The full list rides the hover title only — the visible label is capped.
    expect(html).toContain('title="a.js');
    expect(html).toContain('d.js');
  });
});

describe("commits fold + committedLine", () => {
  it("stores commits from the terminal summary", () => {
    const s = liveStream();
    handleStreamEvent({
      type: "summary",
      agent: "a",
      tokens_used: 42,
      commits: ["1a2b3c4 Add demo change"],
    });
    expect(s.commits).toEqual(["1a2b3c4 Add demo change"]);
  });

  it("keeps commits null for gateways that do not send it", () => {
    const s = liveStream();
    handleStreamEvent({ type: "summary", agent: "a", tokens_used: 1 });
    expect(s.commits).toBe(null);
  });

  it("renders nothing when the signal is absent or empty", () => {
    expect(committedLine(null)).toBe("");
    expect(committedLine(undefined)).toBe("");
    expect(committedLine([])).toBe("");
  });

  it("lists the landed commits", () => {
    const html = committedLine(["1a2b3c4 Add demo change", "9f8e7d6 Fix units"]);
    expect(html).toContain("streaming-commits");
    expect(html).toContain("committed:");
    expect(html).toContain("1a2b3c4 Add demo change");
    expect(html).toContain("9f8e7d6 Fix units");
  });

  it("caps the visible list at three and names the remainder", () => {
    const commits = ["a1 One", "b2 Two", "c3 Three", "d4 Four"];
    const html = committedLine(commits);
    expect(html).toContain("a1 One, b2 Two, c3 Three +1 more");
    expect(html).not.toContain("d4 Four,");
    // The full list rides the hover title only — the visible label is capped.
    expect(html).toContain('title="a1 One\nb2 Two\nc3 Three\nd4 Four"');
  });
});

describe("history depth fold + drift nudge", () => {
  const driftToasts = () => state.toasts.filter((t) => t.message.includes("messages deep"));

  it("folds history_messages and nudges once per session past the threshold", () => {
    const s = liveStream();
    handleStreamEvent({
      type: "summary",
      agent: "a",
      tokens_used: 1,
      files_changed: [],
      history_messages: 262,
    });
    expect(s.historyMessages).toBe(262);
    expect(driftToasts()).toHaveLength(1);
    // A later terminal on the SAME session is latched — no repeat nudge.
    handleStreamEvent({
      type: "summary",
      agent: "a",
      tokens_used: 1,
      files_changed: [],
      history_messages: 264,
    });
    expect(driftToasts()).toHaveLength(1);
    // A different session carries its own latch budget. Routing is by
    // session id — the same summary on another thread latches separately.
    const s2 = freshStreamingState("other-session");
    state.streams["other-session"] = s2;
    handleStreamEvent({
      type: "summary",
      agent: "a",
      tokens_used: 1,
      files_changed: [],
      history_messages: 300,
    }, "other-session");
    expect(driftToasts()).toHaveLength(2);
  });

  it("stays silent below the threshold and without the field", () => {
    const s = liveStream();
    handleStreamEvent({ type: "summary", agent: "a", tokens_used: 1, history_messages: 42 });
    expect(s.historyMessages).toBe(42);
    expect(driftToasts()).toHaveLength(0);

    const s2 = freshStreamingState("legacy-gateway");
    state.streaming = s2;
    s2.finalizing = true;
    handleStreamEvent({ type: "summary", agent: "a", tokens_used: 1 });
    expect(s2.historyMessages).toBe(null);
    expect(driftToasts()).toHaveLength(0);
  });
});

describe("driftWarning", () => {
  it("stays silent when the request names no files or the signal is unknown", () => {
    expect(driftWarning("make the A key do attack move", ["src/main.js"])).toBe("");
    expect(driftWarning("fix units.js please", null)).toBe("");
    expect(driftWarning(null, [])).toBe("");
    expect(driftWarning(undefined, undefined)).toBe("");
  });

  it("flags a run whose changed files miss every file the request named", () => {
    const html = driftWarning("fix the bug in units.js and main.js", ["scratch/notes.txt"]);
    expect(html).toContain("streaming-files--drift");
    expect(html).toContain("units.js");
  });

  it("flags the empty-changed case when the request named files", () => {
    const html = driftWarning("fix units.js", []);
    expect(html).toContain("streaming-files--drift");
    expect(html).toContain("no files changed");
  });

  it("stays silent when the run touched a file the request named", () => {
    expect(
      driftWarning("fix the bug in src/units.js", ["src/units.js", "src/main.js"]),
    ).toBe("");
  });
});

describe("oxloop gate frames reach the screen (C1)", () => {
  it("folds raw oxloop.* frames into the nudge ledger and latches the hold label", () => {
    const s = liveStream();
    handleStreamEvent({
      type: "activity",
      payload: {
        session_id: "s1",
        name: "oxloop.verification.nudge",
        iteration: 4,
        message: "Holding completion: source changed but no executed command ran tests",
        payload: {},
      },
    });
    expect(s.nudges["oxloop.verification.nudge"]).toMatchObject({
      count: 1,
      iteration: 4,
      mode: null,
    });
    expect(s.hold).toMatchObject({ name: "oxloop.verification.nudge", iteration: 4 });

    // The LIVE wire nests the event under `event:{...}` beside scalar
    // session/run fields — the fold normalizes both shapes.
    handleStreamEvent({
      type: "activity",
      payload: {
        session_id: "s1",
        run_id: "r1",
        event: {
          name: "oxloop.completion_gate.nudge",
          iteration: 2,
          message: "Holding completion: todo list has open items",
          payload: {},
        },
      },
    });
    expect(s.nudges["oxloop.completion_gate.nudge"]).toMatchObject({ count: 1, iteration: 2 });
    expect(s.hold.name).toBe("oxloop.completion_gate.nudge");

    // A repeat counts up; an advisory frame never latches a hold.
    handleStreamEvent({
      type: "activity",
      payload: { session_id: "s1", name: "oxloop.verification.nudge", iteration: 5, message: "again" },
    });
    expect(s.nudges["oxloop.verification.nudge"].count).toBe(2);
    handleStreamEvent({
      type: "activity",
      payload: {
        session_id: "s1",
        name: "oxloop.repeated_tool_success.nudge",
        iteration: 6,
        message: "Advisory",
        payload: { mode: "advisory", repeat_count: 3 },
      },
    });
    expect(s.nudges["oxloop.repeated_tool_success.nudge"].mode).toBe("advisory");
    expect(s.hold.name).toBe("oxloop.verification.nudge");

    // C6: an advisory frame renders as ONE coalesced transcript row that
    // updates in place as the ladder advances — and never latches a hold.
    handleStreamEvent({
      type: "activity",
      payload: {
        session_id: "s1",
        event: {
          name: "oxloop.repeated_tool_success.nudge",
          iteration: 3,
          message: "Advisory",
          payload: { mode: "advisory", repeat_count: 3 },
        },
      },
    });
    let advisoryRows = s.events.filter((row) => row.kind === "advisory");
    expect(advisoryRows).toHaveLength(1);
    expect(advisoryRows[0].text).toContain("3 identical calls");
    handleStreamEvent({
      type: "activity",
      payload: {
        session_id: "s1",
        event: {
          name: "oxloop.repeated_tool_success.nudge",
          iteration: 5,
          message: "Advisory",
          payload: { mode: "advisory", repeat_count: 5 },
        },
      },
    });
    advisoryRows = s.events.filter((row) => row.kind === "advisory");
    expect(advisoryRows).toHaveLength(1, "the ladder coalesces into one row");
    expect(advisoryRows[0].text).toContain("5 identical calls");

    // D2: a retried provider call is its own advisory observation — one
    // row per event kind, never overwriting the thrash note (and its own
    // repeats coalesce in place).
    handleStreamEvent({
      type: "activity",
      payload: {
        session_id: "s1",
        event: {
          name: "oxloop.llm.retry",
          iteration: 4,
          message: "The provider retried this call 2 time(s) after transient failures",
          payload: { mode: "advisory", attempts: 3, provider_retry_count: 2 },
        },
      },
    });
    advisoryRows = s.events.filter((row) => row.kind === "advisory");
    expect(advisoryRows).toHaveLength(2, "retry and thrash are separate rows");
    expect(advisoryRows[1].text).toContain("retried this call 2 time(s)");
    handleStreamEvent({
      type: "activity",
      payload: {
        session_id: "s1",
        event: {
          name: "oxloop.llm.retry",
          iteration: 6,
          message: "The provider retried this call 4 time(s) after transient failures",
          payload: { mode: "advisory", attempts: 5, provider_retry_count: 4 },
        },
      },
    });
    advisoryRows = s.events.filter((row) => row.kind === "advisory");
    expect(advisoryRows).toHaveLength(2, "retries coalesce into their own row");
    expect(advisoryRows[1].text).toContain("retried this call 4 time(s)");
    expect(s.hold.name).toBe("oxloop.verification.nudge");

    // The next content delta clears the hold — the model answered it.
    handleStreamEvent({
      type: "activity",
      payload: { activity: { type: "content_delta", delta: "ok" } },
    });
    expect(s.hold).toBeNull();
    expect(s.nudges["oxloop.verification.nudge"].count).toBe(2);
  });

  it("ignores frames that are neither activity variants nor oxloop events", () => {
    const s = liveStream();
    handleStreamEvent({ type: "activity", payload: { something: "else" } });
    expect(Object.keys(s.nudges)).toHaveLength(0);
    expect(s.hold).toBeNull();
  });

  it("mirrors oxloop.iteration.started into the live turn counter", () => {
    const s = liveStream();
    expect(s.turn).toBe(0);
    // Both wire shapes — flat and event-nested — advance the mirror.
    handleStreamEvent({
      type: "activity",
      payload: {
        session_id: "s1",
        name: "oxloop.iteration.started",
        iteration: 10,
        message: "Starting model call",
      },
    });
    expect(s.turn).toBe(10);
    handleStreamEvent({
      type: "activity",
      payload: {
        session_id: "s1",
        event: { name: "oxloop.iteration.started", iteration: 11 },
      },
    });
    expect(s.turn).toBe(11);
    // Gate frames carry an iteration too but never move the turn mirror.
    handleStreamEvent({
      type: "activity",
      payload: { session_id: "s1", name: "oxloop.verification.nudge", iteration: 99, message: "hold" },
    });
    expect(s.turn).toBe(11);
  });
});

describe("summary terminal truth reaches the banner (C3)", () => {
  it("folds budget_unverified_suites onto the stream and state.lastRun", () => {
    const s = liveStream();
    handleStreamEvent({
      type: "activity",
      payload: { activity: { type: "run_completed", status: "max_iterations", error: null } },
    });
    expect(state.lastRun?.status).toBe("max_iterations");
    handleStreamEvent({
      type: "summary",
      agent: "glm",
      tokens_used: 10,
      budget_unverified_suites: ["tests/app.test.js"],
    });
    expect(s.budgetUnverifiedSuites).toEqual(["tests/app.test.js"]);
    expect(state.lastRun.budgetUnverifiedSuites).toEqual(["tests/app.test.js"]);
  });
});

describe("efficiency frame capture (run inspector)", () => {
  const frame = (name, extra = {}) => ({
    type: "activity",
    payload: { name, iteration: 2, message: `${name} fired`, payload: {}, ...extra },
  });

  it("classifies the efficiency family and keeps gate frames out", () => {
    expect(isEfficiencyFrame("oxloop.prefix.changed")).toBe(true);
    expect(isEfficiencyFrame("oxloop.compaction.pruned")).toBe(true);
    expect(isEfficiencyFrame("oxloop.request.shrunk")).toBe(true);
    expect(isEfficiencyFrame("oxloop.context.pressure")).toBe(true);
    expect(isEfficiencyFrame("oxloop.tool_output.truncation_pressure")).toBe(true);
    expect(isEfficiencyFrame("oxloop.completion_gate.nudge")).toBe(false);
    expect(isEfficiencyFrame("oxloop.tool.completed")).toBe(false);
  });

  it("accumulates efficiency rows per session with level preserved", () => {
    const s = freshStreamingState("eff-s1");
    state.streaming = s;
    const streamFrame = (name, extra = {}) => handleStreamEvent(frame(name, extra), "eff-s1");
    streamFrame("oxloop.context.pressure", {
      message: "context pressure amber (84%)",
      payload: { level: "amber" },
    });
    streamFrame("oxloop.prefix.changed");
    streamFrame("oxloop.completion_gate.nudge"); // gate noise: ignored
    const rows = runEfficiencyFor("eff-s1");
    expect(rows).toHaveLength(2);
    expect(rows[0]).toMatchObject({
      name: "oxloop.context.pressure",
      iteration: 2,
      level: "amber",
      message: "context pressure amber (84%)",
    });
    expect(rows[1].name).toBe("oxloop.prefix.changed");
    expect(runEfficiencyFor("eff-s2")).toEqual([]);
    expect(s.sessionId).toBe("eff-s1");
  });

  it("caps the buffer so a soak session cannot grow unbounded", () => {
    state.streaming = freshStreamingState("eff-cap");
    for (let i = 0; i < 405; i += 1) {
      handleStreamEvent(frame("oxloop.request.shrunk", { iteration: i }), "eff-cap");
    }
    const rows = runEfficiencyFor("eff-cap");
    expect(rows).toHaveLength(400);
    expect(rows[0].iteration).toBe(5);
    expect(rows[rows.length - 1].iteration).toBe(404);
  });
});

describe("usage_captured keeps tokens, never money", () => {
  const frame = (payload) => ({
    type: "activity",
    payload: { activity: { type: "usage_captured", ...payload } },
  });

  // Provider frames still carry `estimated_cost_usd`; the client drops it on
  // the floor so no surface can print a figure only the provider knows — a
  // list-price estimate cannot know peak tiers, cache premiums, or plan quota.
  it("folds tokens and calls while dropping the provider's cost estimate", () => {
    const s = freshStreamingState("cost-s1");
    state.streaming = s;
    handleStreamEvent(frame({ prompt_tokens: 100, completion_tokens: 10, estimated_cost_usd: 0.5 }), "cost-s1");
    handleStreamEvent(frame({ prompt_tokens: 100, completion_tokens: 10, estimated_cost_usd: 0.25 }), "cost-s1");
    expect(s.usage.prompt).toBe(200);
    expect(s.usage.completion).toBe(20);
    expect(s.usage.calls).toBe(2);
    expect(s.usage).not.toHaveProperty("costUsd");
    expect(s.usage).not.toHaveProperty("pricedCalls");
  });

  it("counts a turn that reported no cost estimate, still carrying no money", () => {
    const s = freshStreamingState("cost-s2");
    state.streaming = s;
    handleStreamEvent(frame({ prompt_tokens: 50, completion_tokens: 5, estimated_cost_usd: null }), "cost-s2");
    expect(s.usage.calls).toBe(1);
    handleStreamEvent(frame({ prompt_tokens: 50, completion_tokens: 5, estimated_cost_usd: 0.1 }), "cost-s2");
    expect(s.usage.calls).toBe(2);
    expect(s.usage).not.toHaveProperty("costUsd");
  });
});

describe("cancelled terminal (harness note stays out of the bubble)", () => {
  const CANCEL_NOTE = "Cancelled before the next model call. The task in progress was NOT completed — treat it as abandoned and work on the user's next message instead of resuming it.";
  const cancelledFrame = () => ({
    sequence: 1,
    activity: { type: "run_completed", status: "cancelled", content: CANCEL_NOTE, reasoning: null, error: null },
  });

  it("keeps the streamed text rows and never adopts the cancel note", () => {
    const s = liveStream();
    s.events.push({
      kind: "text", text: "Partial answer so far", parsedText: "<p>Partial answer so far</p>", textDirty: true,
    });
    applyStreamActivityPayload(s, cancelledFrame());
    expect(s.status).toBe("stopped");
    const textRows = s.events.filter((row) => row.kind === "text");
    expect(textRows).toHaveLength(1);
    expect(textRows[0].text).toBe("Partial answer so far");
    expect(textRows[0].textDirty).toBe(false);
    // The whole-run mirror carries the run's words, never the harness note.
    expect(s.content).toBe("Partial answer so far");
  });

  it("toasts a stop this client did not click", () => {
    const s = liveStream();
    applyStreamActivityPayload(s, cancelledFrame());
    expect(state.toasts.some((t) => String(t.message).includes("Run stopped"))).toBe(true);
  });

  it("stays quiet when the operator stopped it here", () => {
    const s = liveStream();
    s.stopRequested = true;
    applyStreamActivityPayload(s, cancelledFrame());
    expect(state.toasts).toHaveLength(0);
  });
});
