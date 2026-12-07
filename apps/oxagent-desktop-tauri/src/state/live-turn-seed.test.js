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

  it("is a no-op when the session has no stream", () => {
    expect(() => seedLiveTurn("missing", snapshot())).not.toThrow();
  });
});
