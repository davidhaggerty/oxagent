// Attaching to a run mid-turn.
//
// Reasoning and content deltas are transient — nothing persists them — so a
// client that joins a live run the ordinary way paints an empty bubble until the
// next token arrives, and the first delta it does get carries only the agent's
// bounded prefix, so the text appears to start mid-stream. The gateway keeps a
// closed copy of the in-flight turn per session (`GET /oxloop/live`); the
// reducer seeds the live bubble from it, with the phase's real age, and never
// clobbers text a live delta already delivered.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, chat } from "../test/_harness.js";
import { freshStreamingState, applyStreamActivityPayload, seedLiveTurn } from "./streaming.js";
import { cellTranscriptComposition, renderChat } from "../render/chat.js";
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

function snapshot(overrides = {}) {
  return {
    session_id: "s1",
    active: true,
    run_id: "r1",
    phase: "reasoning",
    reasoning: "Let me think through the marble circuit.",
    reasoning_chars: 38,
    reasoning_truncated: false,
    content: "",
    content_chars: 0,
    content_truncated: false,
    elapsed_ms: 258_000,
    age_ms: 40,
    ...overrides,
  };
}

describe("live-turn seed", () => {
  it("paints the in-flight reasoning with the phase's real age", () => {
    const now = 1_700_000_000_000;
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(now);
    try {
      const s = freshStreamingState("s1");
      state.streams.s1 = s;
      seedLiveTurn("s1", snapshot());
      const [row] = s.events.filter((r) => r.kind === "reasoning");
      expect(row.text).toBe("Let me think through the marble circuit.");
      // The phase began 258s ago, not when this client attached.
      expect(row.stats.startedAt).toBe(now - 258_000);
      expect(row.stats.chars).toBe(38);
      expect(s.reasoningStats).toBe(row.stats);
      expect(s.status).toBe("reasoning");
    } finally {
      nowSpy.mockRestore();
    }
  });

  it("renders the seeded row as the whole thought, with its real span", () => {
    const now = 1_700_000_000_000;
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(now);
    try {
      const s = freshStreamingState("s1");
      state.streams.s1 = s;
      seedLiveTurn("s1", snapshot());
      state.streaming = s;
      renderChat();
      const trace = chat.querySelector("details.reasoning-trace");
      expect(trace).not.toBeNull();
      expect(trace.querySelector("summary").textContent).toContain("thinking… · 4m 18s");
      // The whole in-flight text is in the row (a collapsed live trace mounts
      // no body, so the one-line preview is its on-screen evidence) — not the
      // 1 KB prefix the first post-attach delta would have carried.
      expect(trace.querySelector("summary .reasoning-preview").textContent).toContain(
        "Let me think through the marble circuit.",
      );
    } finally {
      nowSpy.mockRestore();
    }
  });

  it("seeds answer text as a writing row", () => {
    const s = freshStreamingState("s1");
    state.streams.s1 = s;
    seedLiveTurn(
      "s1",
      snapshot({
        phase: "writing",
        reasoning: "",
        reasoning_chars: 0,
        content: "Here is the machine,<br>written mid-stream.",
        content_chars: 47,
        elapsed_ms: 12_000,
      }),
    );
    const [row] = s.events.filter((r) => r.kind === "text");
    expect(row.text).toContain("Here is the machine");
    expect(s.status).toBe("streaming");
  });

  it("never clobbers text a live delta already delivered", () => {
    const s = freshStreamingState("s1");
    state.streams.s1 = s;
    feed(s, {
      type: "reasoning_delta",
      delta: "newer live thought",
      accumulated: "newer live thought",
      accumulated_truncated: false,
      delta_only: false,
      elapsed_ms: 0,
    });
    seedLiveTurn("s1", snapshot());
    const rows = s.events.filter((r) => r.kind === "reasoning");
    expect(rows).toHaveLength(1);
    expect(rows[0].text).toBe("newer live thought");
  });

  it("paints every phase row of the turn, oldest first", () => {
    // A long think crosses phases: reasoning, prose, a tool, reasoning again.
    // Seeding only the open phase is what makes a reopened thought look like it
    // began mid-sentence, so every row has to come back.
    const now = 1_700_000_000_000;
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(now);
    try {
      const s = freshStreamingState("s1");
      state.streams.s1 = s;
      seedLiveTurn("s1", snapshot({
        rows: [
          { kind: "reasoning", text: "first thought", chars: 13, truncated: false, elapsed_ms: 120_000 },
          { kind: "content", text: "partial answer", chars: 14, truncated: false, elapsed_ms: 200_000 },
          { kind: "reasoning", text: "second thought", chars: 14, truncated: false, elapsed_ms: 90_000 },
        ],
        reasoning: "second thought",
        reasoning_chars: 14,
        elapsed_ms: 90_000,
        dropped_rows: 0,
        dropped_chars: 0,
      }));
      expect(s.events.map((row) => row.kind)).toEqual(["reasoning", "text", "reasoning"]);
      expect(s.events.map((row) => row.text)).toEqual(["first thought", "partial answer", "second thought"]);
      // Each row's clock reads its OWN first delta, not the open phase's.
      expect(s.events[0].stats.startedAt).toBe(now - 120_000);
      expect(s.events[2].stats.startedAt).toBe(now - 90_000);
      // No advisory: nothing was trimmed.
      expect(s.events.some((row) => row.kind === "advisory")).toBe(false);
    } finally {
      nowSpy.mockRestore();
    }
  });

  it("announces rows the gateway dropped instead of hiding the gap", () => {
    const s = freshStreamingState("s1");
    state.streams.s1 = s;
    seedLiveTurn("s1", snapshot({
      rows: [{ kind: "reasoning", text: "newest part", chars: 12, truncated: false, elapsed_ms: 10_000 }],
      dropped_rows: 2,
      dropped_chars: 90_000,
    }));
    expect(s.events[0].kind).toBe("advisory");
    expect(s.events[0].text).toContain("not retained");
    expect(s.events[1].text).toBe("newest part");
  });

  it("announces a single row the per-phase cap cut", () => {
    const s = freshStreamingState("s1");
    state.streams.s1 = s;
    seedLiveTurn("s1", snapshot({
      rows: [{ kind: "reasoning", text: "head of a huge thought", chars: 70_000, truncated: true, elapsed_ms: 0 }],
      reasoning_truncated: true,
      dropped_rows: 0,
    }));
    expect(s.events[0].kind).toBe("advisory");
    expect(s.events[1].kind).toBe("reasoning");
  });

  it("clocks a settled seeded thought to its own span, never its age", () => {
    // The operator's report: eleven `thought for 8m 10s → … → 1m 11s` rows whose
    // real thinking times were under 90 s each. The gateway reports the span; the
    // age is only where the row starts.
    const now = 1_700_000_000_000;
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(now);
    try {
      const s = freshStreamingState("s1");
      state.streams.s1 = s;
      state.streaming = s;
      seedLiveTurn("s1", snapshot({
        rows: [
          { kind: "reasoning", text: "first thought", chars: 13, truncated: false, elapsed_ms: 490_000, span_ms: 89_626 },
          { kind: "reasoning", text: "open thought", chars: 12, truncated: false, elapsed_ms: 2_000, span_ms: 0 },
        ],
        reasoning: "open thought",
        reasoning_chars: 12,
        dropped_rows: 0,
      }));
      renderChat();
      const traces = [...chat.querySelectorAll("details.reasoning-trace")];
      expect(traces).toHaveLength(2);
      expect(traces[0].querySelector("summary").textContent).toContain("thought for 1m 30s");
      // The open row still reads the live clock, not a settled span.
      expect(traces[1].querySelector("summary").textContent).toContain("thinking…");
    } finally {
      nowSpy.mockRestore();
    }
  });

  it("seeds the tool calls between the thoughts, in arrival order", () => {
    const now = 1_700_000_000_000;
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(now);
    try {
      const s = freshStreamingState("s1");
      state.streams.s1 = s;
      state.streaming = s;
      seedLiveTurn("s1", snapshot({
        rows: [
          { kind: "reasoning", text: "look at the tree", chars: 16, truncated: false, elapsed_ms: 30_000, span_ms: 4_000 },
          {
            kind: "tool",
            text: "",
            chars: 0,
            truncated: false,
            elapsed_ms: 22_000,
            span_ms: 40,
            tool_call_id: "c1",
            tool_name: "glob",
            tool_summary: "Listed 12 files",
            tool_done: true,
            tool_success: true,
            tool_duration_ms: 40,
          },
          { kind: "reasoning", text: "now read one", chars: 12, truncated: false, elapsed_ms: 1_000, span_ms: 0 },
        ],
        reasoning: "now read one",
        reasoning_chars: 12,
        dropped_rows: 0,
      }));
      expect(s.events.map((row) => row.kind)).toEqual(["reasoning", "tool", "reasoning"]);
      const [tool] = s.events.filter((row) => row.kind === "tool");
      expect(tool.toolCallId).toBe("c1");
      expect(tool.summary).toBe("Listed 12 files");
      expect(tool.done).toBe(true);
      expect(tool.success).toBe(true);
      expect(tool.durationMs).toBe(40);
      renderChat();
      const cells = [...chat.querySelectorAll(".tool-call")];
      expect(cells.length).toBe(1);
      expect(cells[0].textContent).toContain("Listed 12 files");
      // The call sits between the thought that made it and the one after it.
      const traces = [...chat.querySelectorAll("details.reasoning-trace")];
      expect(traces).toHaveLength(2);
      expect(
        traces[0].compareDocumentPosition(cells[0]) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      expect(
        cells[0].compareDocumentPosition(traces[1]) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    } finally {
      nowSpy.mockRestore();
    }
  });

  it("keeps a gateway-running call live instead of inventing a result", () => {
    const s = freshStreamingState("s1");
    state.streams.s1 = s;
    seedLiveTurn("s1", snapshot({
      phase: "executing",
      rows: [
        {
          kind: "tool",
          text: "",
          chars: 0,
          truncated: false,
          elapsed_ms: 12_000,
          tool_call_id: "c7",
          tool_name: "process_exec",
          tool_summary: "cargo test",
          tool_done: false,
        },
      ],
      dropped_rows: 0,
    }));
    const [tool] = s.events.filter((row) => row.kind === "tool");
    expect(tool.done).toBe(false);
    expect(tool.success).toBeNull();
    expect(s.status).toBe("executing");
  });

  it("is a no-op when the session has no stream", () => {
    expect(() => seedLiveTurn("missing", snapshot())).not.toThrow();
  });
});


describe("benchmark live transcript ownership", () => {
  const assistant = { id: 11, role: "assistant", content: "same", reasoning_content: "thinking",
    tool_calls: [{ id: "call_0", name: "read" }] };
  const result = { id: 12, role: "tool", tool_call_id: "call_0", content: "result" };
  const tail = (history, stream) => cellTranscriptComposition(history, stream).tail;

  it("uses the history slice that arrived, not just a committed ID", () => {
    const s = freshStreamingState("s1");
    state.streams.s1 = s;
    seedLiveTurn("s1", { phase: "executing", rows: [
      { kind: "reasoning", text: "thinking", transcript_attempt: 1, message_id: 11 },
      { kind: "content", text: "same", transcript_attempt: 1, message_id: 11 },
      { kind: "tool", tool_call_id: "call_0", transcript_attempt: 1, assistant_message_id: 11, tool_done: false },
    ] });
    expect(tail([], s)).toHaveLength(3);
    expect(tail([assistant], s).map((r) => r.kind)).toEqual(["tool"]);
    expect(cellTranscriptComposition([assistant], s).blocks.map((r) => r.kind)).toEqual(["message"]);
    applyStreamActivityPayload(s, { transcript_attempt: 1, activity: {
      type: "tool_completed", tool_call_id: "call_0", success: true,
    } });
    applyStreamActivityPayload(s, { transcript_attempt: 1, activity: {
      type: "transcript_committed", tool_call_id: "call_0", message_id: 12,
    } });
    expect(tail([assistant], s)).toHaveLength(1);
    expect(tail([assistant, result], s)).toEqual([]);
    expect(tail([result], s)).toHaveLength(3); // orphaned result isn't drawn
  });

  it("waits for proof when history arrives first; equal text and old metadata are not proof", () => {
    const s = { ...freshStreamingState("s1"), runId: "r1" };
    state.streams.s1 = s;
    const emit = (run_id, attempt, activity) => applyStreamActivityPayload(s, {
      run_id, transcript_attempt: attempt, activity,
    });
    emit("r1", 1, { type: "content_delta", accumulated: "same" });
    emit("r2", 1, { type: "transcript_committed", message_id: 11 });
    expect(tail([assistant], s)).toHaveLength(1);
    emit("r1", 1, { type: "transcript_committed", message_id: 11 });
    emit("r1", 2, { type: "content_delta", accumulated: "same" });
    expect(s.events).toHaveLength(2);
    expect(tail([assistant], s).map((r) => r.text)).toEqual(["same"]);
    expect(tail([assistant], { events: [{ kind: "text", text: "same" }] })).toHaveLength(1);
  });
});
