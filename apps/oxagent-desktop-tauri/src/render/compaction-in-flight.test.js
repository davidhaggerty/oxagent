// The transcript's in-flight compaction row. The durable receipt is a system
// divider that lands only once the command finishes, so the chat needs its own
// signal for the seconds an LLM summary takes — and it has to read the SAME
// claim the strip, the board's rows, and the Context window read, or the
// surfaces drift apart again.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";
import {
  noteCompactionStarted,
  noteCompactionSettled,
  resetContextStoreForTest,
} from "../state/context-usage.js";

const ROW = '[data-tkey="compaction-in-flight"]';

/// A minimal live stream, matching what the renderer needs to mount the live
/// bubble (the row's ordering contract is relative to that bubble).
function liveState() {
  return {
    sessionId: "s1",
    status: "streaming",
    content: "partial",
    reasoning: "",
    activity: null,
    activeTool: null,
    toolTimeline: [],
    events: [{ kind: "text", text: "partial", parsedText: "<p>partial</p>" }],
    pendingApprovals: [],
    pendingApproval: null,
    usage: null,
    filesChanged: null,
    commits: null,
    error: null,
  };
}

beforeEach(() => {
  // The compaction store is module-level and keyed by session: a claim left by
  // one case would render the row in the next one.
  resetContextStoreForTest();
  state.centerTab = "chat";
  state.viewMode = "chat";
  state.theme = "dark";
  state.historyLoading = false;
  state.messageFeedback = {};
  state.feedbackNoteSaved = {};
  state.oxloop = null;
  state.streaming = null;
  state.lastRun = null;
  state.history = [
    { id: 1, role: "user", content: "persisted question" },
    { id: 2, role: "assistant", content: "persisted answer" },
  ];
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.selectedSessionId = "s1";
});

describe("the transcript's in-flight compaction row", () => {
  it("appears on the claim and leaves when it settles", () => {
    renderChat();
    expect(chat.querySelector(ROW)).toBeNull();

    noteCompactionStarted("s1");
    renderChat();
    const row = chat.querySelector(ROW);
    expect(row).not.toBeNull();
    expect(row.textContent).toContain("Compacting context…");
    // A live region, so a screen reader is told the wait started; the spinner
    // is the running glyph a live tool row carries.
    expect(row.getAttribute("role")).toBe("status");
    expect(row.querySelector(".loading-spinner")).not.toBeNull();

    noteCompactionSettled("s1");
    renderChat();
    expect(chat.querySelector(ROW)).toBeNull();
  });

  it("is the harness's voice, never a chat bubble", () => {
    noteCompactionStarted("s1");
    renderChat();
    const row = chat.querySelector(ROW);
    expect(row.classList.contains("iteration-divider")).toBe(true);
    expect(row.classList.contains("message")).toBe(false);
    // The bubble family is untouched: two persisted turns, two bubbles.
    expect(chat.querySelectorAll(".message").length).toBe(2);
  });

  it("is scoped to the thread on screen", () => {
    // Another thread compacting is that thread's business: this transcript
    // must not claim work it is not doing.
    state.sessions = [
      { session_id: "s1", title: "Test" },
      { session_id: "s2", title: "Other" },
    ];
    noteCompactionStarted("s2");
    renderChat();
    expect(chat.querySelector(ROW)).toBeNull();

    state.selectedSessionId = "s2";
    renderChat();
    expect(chat.querySelector(ROW)).not.toBeNull();
  });

  it("takes the seat its durable receipt will land in", () => {
    // The receipt is persisted at the tail of the history — ahead of the live
    // bubble — so the optimistic row sits there too; otherwise it would jump
    // down the list the moment the receipt replaced it.
    state.streaming = liveState();
    noteCompactionStarted("s1");
    renderChat();
    const keys = [...chat.querySelector(".message-list").children].map((n) => n.getAttribute("data-tkey"));
    expect(keys).toContain("compaction-in-flight");
    expect(keys.indexOf("compaction-in-flight")).toBeLessThan(keys.indexOf("live-bubble"));
  });
});
