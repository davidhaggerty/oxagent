// Continue-nudge portrayal (origin: "continue").
//
// A Continue button / retry fallback sends the continuation prompt through
// the ordinary send path, so the row persists as a user message — but it is
// the app's own voice, not the operator's chat. Provenance rides the row
// (`messages.origin`, schema v85); the transcript renders it as a centered
// nudge chip, never as a You-bubble, live (the optimistic echo) and reloaded
// (the persisted row).

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";

const NUDGE = "Continue from where you stopped, and finish the task.";

function transcriptHtml() {
  renderChat();
  return chat.innerHTML;
}

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.history = [];
  state.historyLoading = false;
  state.historyOffset = 0;
  state.streaming = null;
  state.sendingSessionId = null;
  state.drafts = {};
  state.attachments = [];
  state.oxloop = null;
  state.todos = [];
  state.error = null;
  state.providerConfig = { providers: [] };
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
});

describe("continue-nudge portrayal", () => {
  it("renders a persisted nudge row as a chip, not a You-bubble", () => {
    state.history = [
      { id: 3, role: "user", content: NUDGE, origin: "continue", timestamp: "2026-09-20T12:00:00Z" },
      { id: 4, role: "assistant", content: "on it", timestamp: "2026-09-20T12:00:01Z" },
    ];
    const html = transcriptHtml();
    expect(html).toContain("message--nudge");
    expect(html).toContain("Continue nudge");
    // No "You" head on the nudge row — it must not read as operator chat.
    const nudge = chat.querySelector(".message--nudge");
    expect(nudge.querySelector(".message-author")).toBeNull();
    expect(nudge.querySelector(".message-content")).toBeNull();
    // The chip names the prompt body.
    expect(nudge.querySelector(".nudge-body")?.textContent).toContain(NUDGE);
    // The operator bubble in the same transcript is untouched.
    expect(chat.querySelectorAll(".message.user:not(.message--nudge)")).toHaveLength(0);
  });

  it("keeps an ordinary operator send a full You-bubble", () => {
    state.history = [
      { id: 1, role: "user", content: "fix the thing", timestamp: "2026-09-20T12:00:00Z" },
    ];
    const html = transcriptHtml();
    expect(html).not.toContain("message--nudge");
    expect(html).not.toContain("Continue nudge");
  });

  it("renders the in-flight nudge echo as a chip too", () => {
    state.streaming = {
      sessionId: "s1",
      status: "thinking",
      content: "",
      events: [],
      toolTimeline: [],
      lastSequence: null,
      editMessageIndex: null,
      finalizing: false,
      optimisticUser: {
        role: "user",
        content: NUDGE,
        attachments: [],
        timestamp: "2026-09-20T12:00:00Z",
        origin: "continue",
      },
      sendHistoryLength: 0,
    };
    const html = transcriptHtml();
    expect(html).toContain("message--nudge");
    expect(html).toContain("Continue nudge");
  });

  it("never styles an operator message that merely contains the continue text", () => {
    // Origin is the only signal — a person typing the same sentence keeps
    // their bubble (content matching would lie about who spoke).
    state.history = [
      { id: 2, role: "user", content: NUDGE, timestamp: "2026-09-20T12:00:00Z" },
    ];
    const html = transcriptHtml();
    expect(html).not.toContain("message--nudge");
  });
});
