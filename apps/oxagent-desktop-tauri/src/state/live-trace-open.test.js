// Live reasoning-trace expansion records + the live→persisted handoff carry
//: a thought the operator expands mid-stream re-keys
// at the run's terminal transition (`reasoning:live:…` → `reasoning:msg:<id>`)
// and must arrive open on the persisted row. The carry is armed from the
// user-opened live traces at finalize and consumed once by the persisted
// renderer — every guard here pins one way the carry could over-open (wrong
// message, stale carry, text that never persisted) or under-open (joined /
// split persistence, normalization).

import { describe, it, expect, vi, beforeEach, beforeAll } from "vitest";
import "../test/_harness.js";
import {
  markLiveTraceOpen,
  isLiveTraceOpen,
  resetLiveTraceOpen,
  armReasoningCarry,
  takeReasoningCarry,
} from "./live-trace-open.js";

beforeEach(() => {
  resetLiveTraceOpen();
});

describe("live trace expansion records", () => {
  it("records and reads expansions by key", () => {
    expect(isLiveTraceOpen("reasoning:live:s1:0")).toBe(false);
    markLiveTraceOpen("reasoning:live:s1:0");
    expect(isLiveTraceOpen("reasoning:live:s1:0")).toBe(true);
    expect(isLiveTraceOpen("reasoning:live:s1:1")).toBe(false);
    expect(isLiveTraceOpen("")).toBe(false);
  });

  it("resetLiveTraceOpen drops every record", () => {
    markLiveTraceOpen("reasoning:live:s1:0");
    resetLiveTraceOpen();
    expect(isLiveTraceOpen("reasoning:live:s1:0")).toBe(false);
  });
});

describe("handoff carry arm + consume", () => {
  it("consumes once: the matching persisted message opens, a second take does not", () => {
    armReasoningCarry("carry-a", ["Step one. Step two."], 2);
    expect(takeReasoningCarry("carry-a", "Step one. Step two.", 2)).toBe(true);
    expect(takeReasoningCarry("carry-a", "Step one. Step two.", 2)).toBe(false);
  });

  it("matches on containment either way and ignores whitespace shape", () => {
    armReasoningCarry("carry-b", ["  first   phase\ntext  "], 0);
    // Persisted reasoning joins/absorbs the live text with different spacing.
    expect(takeReasoningCarry("carry-b", "prefix first phase text suffix", 1)).toBe(true);
    armReasoningCarry("carry-c", ["whole persisted thought here"], 0);
    // The live row only ever saw a slice of what persisted.
    expect(takeReasoningCarry("carry-c", "persisted thought", 1)).toBe(true);
  });

  it("never opens a message below the finalize snapshot and keeps the carry", () => {
    armReasoningCarry("carry-d", ["fresh thought"], 5);
    expect(takeReasoningCarry("carry-d", "fresh thought", 4)).toBe(false);
    expect(takeReasoningCarry("carry-d", "fresh thought", 5)).toBe(true);
  });

  it("keeps the carry when a message's text never matched, so the right row can still claim it", () => {
    armReasoningCarry("carry-e", ["the real thought"], 3);
    expect(takeReasoningCarry("carry-e", "an unrelated message", 3)).toBe(false);
    expect(takeReasoningCarry("carry-e", "the real thought", 4)).toBe(true);
  });

  it("drains every armed head a single joined message absorbed", () => {
    armReasoningCarry("carry-f", ["phase one", "phase two"], 0);
    expect(takeReasoningCarry("carry-f", "phase one middle phase two tail", 0)).toBe(true);
    expect(takeReasoningCarry("carry-f", "phase one", 1)).toBe(false);
  });

  it("expires after the TTL so a stale carry can never open a later row", () => {
    vi.useFakeTimers();
    try {
      armReasoningCarry("carry-g", ["old thought"], 0);
      vi.advanceTimersByTime(60_001);
      expect(takeReasoningCarry("carry-g", "old thought", 0)).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it("a fresh arm replaces the session's previous carry", () => {
    armReasoningCarry("carry-h", ["run one thought"], 0);
    armReasoningCarry("carry-h", ["run two thought"], 9);
    expect(takeReasoningCarry("carry-h", "run one thought", 1)).toBe(false);
    expect(takeReasoningCarry("carry-h", "run two thought", 9)).toBe(true);
  });

  it("arm with no usable texts is a no-op, and carry bookkeeping is per session", () => {
    armReasoningCarry("carry-i", ["", "   "], 0);
    expect(takeReasoningCarry("carry-i", "anything", 0)).toBe(false);
    armReasoningCarry("carry-j", ["solo"], 0);
    expect(takeReasoningCarry("carry-k", "solo", 0)).toBe(false);
  });
});

describe("expandedTraceTexts — the finalize walk", () => {
  let expandedTraceTexts;
  beforeAll(async () => {
    ({ expandedTraceTexts } = await import("./streaming.js"));
  });

  it("collects only the user-opened reasoning rows, in arrival order", () => {
    markLiveTraceOpen("reasoning:live:s1:1");
    const stream = {
      sessionId: "s1",
      events: [
        { kind: "reasoning", traceKey: "reasoning:live:s1:0", text: "closed thought" },
        { kind: "reasoning", traceKey: "reasoning:live:s1:1", text: "open thought" },
        { kind: "tool", name: "read" },
        { kind: "text", text: "answer" },
      ],
    };
    expect(expandedTraceTexts(stream)).toEqual(["open thought"]);
  });

  it("falls back to the legacy whole-run reasoning when no rows folded", () => {
    markLiveTraceOpen("reasoning:live:s1");
    expect(expandedTraceTexts({ sessionId: "s1", events: [], reasoning: "legacy thought" }))
      .toEqual(["legacy thought"]);
  });

  it("arms nothing when every trace is closed", () => {
    const stream = {
      sessionId: "s1",
      events: [{ kind: "reasoning", traceKey: "reasoning:live:s1:0", text: "closed thought" }],
      reasoning: "closed thought",
    };
    expect(expandedTraceTexts(stream)).toEqual([]);
  });
});
