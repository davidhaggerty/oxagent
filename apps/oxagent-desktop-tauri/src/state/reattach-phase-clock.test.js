// The live "thinking… · Ns" clock after a mid-phase attach.
//
// A bench cell transcript (and a reloaded window attaching to a live run)
// builds a FRESH stream when the surface opens, so the reasoning row showing a
// phase already in progress is folded at subscribe time — long after the model
// started thinking. The emitter stamps each delta with `elapsed_ms` (time since
// that phase's first chunk) precisely so the row can date the phase by when it
// began; without it the clock restarts at ~0s on every open and a ten-minute
// thought reads as if it just started.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, chat } from "../test/_harness.js";
import { freshStreamingState, applyStreamActivityPayload } from "./streaming.js";
import { renderChat } from "../render/chat.js";
import { patch } from "../render/_internal.js";

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "deepseek-v4-flash" };
  state.streaming = null;
  state.streams = {};
  state.history = [];
  state.attachments = [];
  state.messageQueue = {};
  state.drafts = {};
  state.editingMessageIndex = null;
  state.error = null;
  state.lastRun = null;
  state.swarm = null;
  state.router = null;
  state.oxloop = null;
  state.todos = [];
  state.objective = null;
  state.fleet = { selected_agent_id: null };
  patch(chat, "");
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

let seq = 0;

function feed(s, activity) {
  return applyStreamActivityPayload(s, {
    sequence: ++seq,
    session_id: s.sessionId,
    run_id: "r1",
    activity,
  });
}

describe("phase clock survives a mid-phase attach", () => {
  it("dates the row from the emitter's phase age, not from the frame that opened the pane", async () => {
    // 172s of thinking already happened before this client subscribed.
    const now = 1_700_000_000_000;
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(now);
    try {
      const s = freshStreamingState("s1");
      feed(s, {
        type: "reasoning_delta",
        delta: "the intake curve needs control points",
        accumulated: "the intake curve needs control points",
        accumulated_truncated: false,
        delta_only: false,
        elapsed_ms: 172_000,
      });
      const [row] = s.events.filter((r) => r.kind === "reasoning");
      // The phase began 172s ago, even though this fold is the first frame
      // this stream ever saw.
      expect(row.stats.startedAt).toBe(now - 172_000);
      expect(row.stats.lastDeltaAt).toBe(now);
      // The run-level mirror the live label reads follows the row.
      expect(s.reasoningStats).toBe(row.stats);
    } finally {
      nowSpy.mockRestore();
    }
  });

  it("keeps counting from the phase start as live deltas continue", () => {
    const t0 = 1_700_000_000_000;
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(t0);
    try {
      const s = freshStreamingState("s1");
      feed(s, {
        type: "reasoning_delta", delta: "a", accumulated: "a",
        accumulated_truncated: false, delta_only: false, elapsed_ms: 120_000,
      });
      nowSpy.mockReturnValue(t0 + 4_000);
      feed(s, {
        type: "reasoning_delta", delta: "b", accumulated: "ab",
        accumulated_truncated: false, delta_only: false, elapsed_ms: 124_000,
      });
      const [row] = s.events.filter((r) => r.kind === "reasoning");
      // The row's own start wins on a continuation: the span is the phase's
      // real 124s, never 4s.
      expect(row.stats.startedAt).toBe(t0 - 120_000);
      expect(row.stats.lastDeltaAt - row.stats.startedAt).toBe(124_000);
    } finally {
      nowSpy.mockRestore();
    }
  });

  it("starts the clock at the first delta when the frame carries no phase age", () => {
    // A producer that does not stamp the age keeps the historical reading:
    // the clock starts when this client first saw the phase.
    const now = 1_700_000_000_000;
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(now);
    try {
      const s = freshStreamingState("s1");
      feed(s, {
        type: "reasoning_delta", delta: "x", accumulated: "x",
        accumulated_truncated: false, delta_only: false,
      });
      const [row] = s.events.filter((r) => r.kind === "reasoning");
      expect(row.stats.startedAt).toBe(now);
    } finally {
      nowSpy.mockRestore();
    }
  });

  it("renders the true phase age in the collapsed think row", () => {
    const now = 1_700_000_000_000;
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(now);
    try {
      const s = freshStreamingState("s1");
      feed(s, {
        type: "reasoning_delta",
        delta: "Let me think through the marble circuit.",
        accumulated: "Let me think through the marble circuit.",
        accumulated_truncated: false,
        delta_only: false,
        elapsed_ms: 258_000,
      });
      state.streaming = s;
      renderChat();
      const trace = chat.querySelector("details.reasoning-trace");
      expect(trace).not.toBeNull();
      // 258s since the phase's first chunk — not "thinking… · 1s" because the
      // operator just reopened the transcript.
      expect(trace.querySelector("summary").textContent).toContain("thinking… · 4m 18s");
    } finally {
      nowSpy.mockRestore();
    }
  });
});
