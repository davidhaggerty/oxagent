// The streaming freeze fix's render half: a transcript-scoped paint during an
// active stream patches ONLY the live-bubble subtree. Settled history blocks
// are byte-identical to the last paint, so walking them per delta was pure
// churn on top of the parse work that wedged the main thread.
// These tests pin the fast path (bubble updates, history untouched, INCLUDING
// while the scroll pin is released mid-read) and the section fallback (bubble
// creation).

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, chat, invokeMock } from "../test/_harness.js";
import { renderChat, renderTranscript, transcriptPin } from "./chat.js";

// The paint-pressure clock lives in transcript-repaint.js. Spy on its signal so
// a paint path that forgets to feed it fails HERE rather than in the operator's
// window, where a run's stale surfaces then survive until a reload.
vi.mock("../transcript-repaint.js", async (importOriginal) => {
  const actual = await importOriginal();
  return { ...actual, noteTranscriptPaint: vi.fn(actual.noteTranscriptPaint) };
});

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame"] });
  invokeMock.mockReset();
  invokeMock.mockImplementation(() => Promise.resolve("{}"));
  state.theme = "dark";
  state.centerTab = "chat";
  state.viewMode = "chat";
  state.selectedSessionId = "s1";
  state.oxloop = null;
  state.streaming = null;
  state.historyLoading = false;
  state.messageFeedback = {};
  state.feedbackNoteSaved = {};
  state.history = [
    { id: 1, role: "user", content: "persisted question" },
    { id: 2, role: "assistant", content: "persisted answer" },
  ];
  state.sessions = [{ session_id: "s1", title: "Test" }];
  transcriptPin.rePin("reset");
});

afterEach(() => {
  vi.useRealTimers();
});

function liveState() {
  return {
    sessionId: "s1",
    status: "streaming",
    content: "partial",
    reasoning: "",
    activity: null,
    activeTool: null,
    toolTimeline: [],
    events: [{ kind: "text", text: "partial", parsedText: "<p>partial</p>", parsedAt: Date.now() }],
    pendingApprovals: [],
    pendingApproval: null,
    usage: null,
    filesChanged: null,
    commits: null,
    error: null,
  };
}

describe("live-bubble fast-path paint", () => {
  it("updates the bubble without touching settled history", () => {
    state.streaming = liveState();
    renderChat();
    expect(chat.querySelector('[data-tkey="live-bubble"]')).not.toBeNull();
    // A canary attribute the template never carries: a section patch would
    // re-impose the template and strip it, so survival proves the history
    // blocks were not re-diffed.
    const historyNode = chat.querySelector('[data-tkey="msg-2"]');
    historyNode.setAttribute("data-canary", "1");

    state.streaming.events[0].text = "partial more";
    state.streaming.events[0].parsedText = "<p>partial more</p>";
    renderTranscript();

    expect(chat.querySelector('[data-tkey="live-bubble"]').textContent).toContain("partial more");
    expect(chat.querySelector('[data-canary]')).not.toBeNull();
  });

  it("keeps the fast path while the pin is released (jump pill syncs paint-side)", () => {
    state.streaming = liveState();
    renderChat();
    const historyNode = chat.querySelector('[data-tkey="msg-2"]');
    historyNode.setAttribute("data-canary", "1");

    transcriptPin.enabled = false;
    renderTranscript();

    // The pin state never gates the fast path: the pill is constant
    // markup (syncJumpPill flips `hidden`), so a release-while-reading must
    // not trade the bubble-only patch for a full-section diff per delta — the
    // canary survives, the pill unhides, and the bubble still updates.
    expect(chat.querySelector('[data-canary]')).not.toBeNull();
    const pill = chat.querySelector("[data-jump-latest]");
    expect(pill).not.toBeNull();
    expect(pill.hidden).toBe(false);

    // Re-pinned (the ↓ pill): the same paint path hides the pill again.
    transcriptPin.enabled = true;
    renderTranscript();
    expect(chat.querySelector("[data-jump-latest]").hidden).toBe(true);

    // Text and its accepted parse advance together in production (every
    // delta grows `text`; the parse covers it). The render derives the body
    // from `text`, so the fixture advances both.
    state.streaming.events[0].text = "partial after repin";
    state.streaming.events[0].parsedText = "<p>partial after repin</p>";
    renderTranscript();
    expect(chat.querySelector('[data-tkey="live-bubble"]').textContent).toContain("partial after repin");
  });

  it("creates the bubble through the section path when it is not in the DOM yet", () => {
    renderChat();
    expect(chat.querySelector('[data-tkey="live-bubble"]')).toBeNull();

    state.streaming = liveState();
    renderTranscript();

    const bubble = chat.querySelector('[data-tkey="live-bubble"]');
    expect(bubble).not.toBeNull();
    expect(bubble.textContent).toContain("partial");
  });

  it("feeds the paint-pressure clock from the tail-only bubble patch", async () => {
    const { noteTranscriptPaint } = await import("../transcript-repaint.js");
    state.streaming = liveState();
    // Create the bubble through the section paint (its guard signals
    // internally — covered in transcript-repaint.test.js).
    renderChat();
    expect(chat.querySelector('[data-tkey="live-bubble"]')).not.toBeNull();

    // The tail-only bubble patch returns BEFORE that guard, so it signals
    // itself — this is the path every streamed delta takes, i.e. exactly the
    // repaint load whose stale surfaces the lull rebuild discards.
    noteTranscriptPaint.mockClear();
    state.streaming.events[0].text = "partial more";
    state.streaming.events[0].parsedText = "<p>partial more</p>";
    renderTranscript();
    expect(noteTranscriptPaint).toHaveBeenCalledTimes(1);
  });
});
