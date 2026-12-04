// Tests for the message-feedback surface:
// the 👍/👎 thumbs render only on persisted assistant messages, aria-pressed
// reflects the hydrated rating, the note input appears once rated (and saves
// via the change handler), and the rate/clear/note actions hit the right
// gateway routes and keep the local map in sync.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat, invokeMock } from "../test/_harness.js";
import { renderChat } from "./chat.js";
import { clicks } from "../actions/sessions.js";

beforeEach(() => {
  invokeMock.mockReset();
  state.sessions = [{ session_id: "s1", title: "T", updated_at: "2026-06-20T01:00:00Z", message_count: 0 }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "local" };
  state.streaming = null;
  state.history = [];
  state.attachments = [];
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
  state.messageFeedback = {};
});

function mount(history) {
  state.history = history;
  renderChat();
  return chat;
}

const SAMPLE_HISTORY = [
  { id: 1, role: "user", content: "first user turn", timestamp: "2026-06-20T01:00:00Z" },
  { id: 2, role: "assistant", content: "first answer", timestamp: "2026-06-20T01:00:01Z" },
  { id: 3, role: "user", content: "second user turn", timestamp: "2026-06-20T01:00:02Z" },
  { id: 4, role: "assistant", content: "second answer", timestamp: "2026-06-20T01:00:03Z" },
];

describe("message feedback render", () => {
  it("renders thumbs on persisted assistant messages and nothing on user messages", () => {
    const root = mount(SAMPLE_HISTORY);
    const rows = root.querySelectorAll(".message-feedback");
    expect(rows.length).toBe(2, "only the two assistant messages get feedback rows");
    const first = rows[0];
    expect(first.querySelectorAll(".feedback-thumb").length).toBe(2);
    expect(first.querySelector('[data-rating="positive"]').getAttribute("aria-label")).toContain("helpful");
    expect(first.querySelector('[data-rating="negative"]').getAttribute("aria-pressed")).toBe("false");
    // No note input until a rating exists.
    expect(first.querySelector(".feedback-note")).toBeNull();
    // The user bubbles carry no feedback control.
    expect(root.querySelector('.message.user .message-feedback')).toBeNull();
  });

  it("skips unsaved (id-less) assistant bubbles — live streaming has no row id", () => {
    const root = mount([
      { id: 1, role: "user", content: "hi", timestamp: "2026-06-20T01:00:00Z" },
      { role: "assistant", content: "thinking…", timestamp: "2026-06-20T01:00:01Z" },
    ]);
    expect(root.querySelectorAll(".message-feedback").length).toBe(0);
  });

  it("reflects the hydrated rating via aria-pressed and shows the stored note", () => {
    state.messageFeedback["s1"] = new Map([[4, { message_id: 4, rating: "negative", note: "late", created_at: "2026-06-20T01:00:04Z", updated_at: "2026-06-20T01:00:04Z" }]]);
    const root = mount(SAMPLE_HISTORY);
    const rows = root.querySelectorAll(".message-feedback");
    expect(rows.length).toBe(2);
    const second = rows[1];
    expect(second.querySelector('[data-rating="negative"]').getAttribute("aria-pressed")).toBe("true");
    expect(second.querySelector('[data-rating="positive"]').getAttribute("aria-pressed")).toBe("false");
    const note = second.querySelector(".feedback-note");
    expect(note).not.toBeNull();
    expect(note.value).toBe("late");
    // The unrated first assistant message still has no note input.
    expect(rows[0].querySelector(".feedback-note")).toBeNull();
  });
});

describe("message feedback actions", () => {
  it("rate-message PUTs a new rating and updates the local map (no note yet — the body omits it)", async () => {
    invokeMock.mockResolvedValue(JSON.stringify({
      session_id: "s1",
      feedback: { message_id: 2, rating: "positive", note: null, created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:05Z" },
    }));
    await clicks["rate-message"]({ target: { dataset: { messageId: "2", rating: "positive" } } });
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(call[1].method).toBe("PUT");
    expect(call[1].path).toContain("/api/v1/sessions/s1/messages/2/feedback");
    // First-time rating: no note exists yet, so the body omits the key
    // entirely (the gateway's put contract: omitted = clear — a no-op here).
    expect(JSON.parse(call[1].body)).toEqual({ rating: "positive" });
    expect(state.messageFeedback["s1"].get(2).rating).toBe("positive");
  });

  it("clicking the active rating DELETEs it and drops the local entry", async () => {
    state.messageFeedback["s1"] = new Map([[2, { message_id: 2, rating: "positive", note: null, created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:05Z" }]]);
    invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", message_id: 2, deleted: true }));
    await clicks["rate-message"]({ target: { dataset: { messageId: "2", rating: "positive" } } });
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(call[1].method).toBe("DELETE");
    expect(state.messageFeedback["s1"].get(2)).toBeUndefined();
  });

  it("switching to the other rating PUTs the new value", async () => {
    state.messageFeedback["s1"] = new Map([[2, { message_id: 2, rating: "positive", note: null, created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:05Z" }]]);
    invokeMock.mockResolvedValue(JSON.stringify({
      session_id: "s1",
      feedback: { message_id: 2, rating: "negative", note: null, created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:06Z" },
    }));
    await clicks["rate-message"]({ target: { dataset: { messageId: "2", rating: "negative" } } });
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(call[1].method).toBe("PUT");
    expect(JSON.parse(call[1].body).rating).toBe("negative");
    expect(state.messageFeedback["s1"].get(2).rating).toBe("negative");
  });

  it("switching ratings on a row with a stored note carries the note through (no silent erase)", async () => {
    state.messageFeedback["s1"] = new Map([[2, { message_id: 2, rating: "negative", note: "howdidthathappen?", created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:06Z" }]]);
    invokeMock.mockResolvedValue(JSON.stringify({
      session_id: "s1",
      feedback: { message_id: 2, rating: "positive", note: "howdidthathappen?", created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:07Z" },
    }));
    await clicks["rate-message"]({ target: { dataset: { messageId: "2", rating: "positive" } } });
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(call[1].method).toBe("PUT");
    // The stored note rides the switch — omitting it would clear it
    // server-side (gateway put contract) and silently erase the operator's
    // words on a mere 👎→👍 correction.
    expect(JSON.parse(call[1].body)).toEqual({ rating: "positive", note: "howdidthathappen?" });
    expect(state.messageFeedback["s1"].get(2).note).toBe("howdidthathappen?");
  });

  it("feedback-note PUTs the note with the preserved rating", async () => {
    state.messageFeedback["s1"] = new Map([[2, { message_id: 2, rating: "negative", note: null, created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:05Z" }]]);
    invokeMock.mockResolvedValue(JSON.stringify({
      session_id: "s1",
      feedback: { message_id: 2, rating: "negative", note: "explain the fix", created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:07Z" },
    }));
    await clicks["feedback-note"]({ target: { value: "explain the fix", dataset: { messageId: "2" } } });
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(call[1].method).toBe("PUT");
    expect(JSON.parse(call[1].body)).toEqual({ rating: "negative", note: "explain the fix" });
    expect(state.messageFeedback["s1"].get(2).note).toBe("explain the fix");
  });

  it("feedback-note skips the PUT when the value equals the already-saved note", async () => {
    state.messageFeedback["s1"] = new Map([[2, { message_id: 2, rating: "negative", note: "howdidthathappen?", created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:06Z" }]]);
    await clicks["feedback-note"]({ target: { value: "howdidthathappen?", dataset: { messageId: "2" } } });
    expect(invokeMock.mock.calls.filter((c) => c[0] === "gateway_request").length).toBe(0);
  });

  it("feedback-note is a no-op when the field is empty and no note is stored", async () => {
    state.messageFeedback["s1"] = new Map([[2, { message_id: 2, rating: "negative", note: null, created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:06Z" }]]);
    await clicks["feedback-note"]({ target: { value: "", dataset: { messageId: "2" } } });
    expect(invokeMock.mock.calls.filter((c) => c[0] === "gateway_request").length).toBe(0);
  });

  it("Enter-style save followed by the blur change is exactly one PUT (unchanged guard)", async () => {
    state.messageFeedback["s1"] = new Map([[2, { message_id: 2, rating: "negative", note: null, created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:06Z" }]]);
    invokeMock.mockResolvedValue(JSON.stringify({
      session_id: "s1",
      feedback: { message_id: 2, rating: "negative", note: "late", created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:07Z" },
    }));
    await clicks["feedback-note"]({ target: { value: "late", dataset: { messageId: "2" } } });
    await clicks["feedback-note"]({ target: { value: "late", dataset: { messageId: "2" } } });
    const puts = invokeMock.mock.calls.filter((c) => c[0] === "gateway_request");
    expect(puts.length).toBe(1);
    // The successful save marks the inline saved affordance (no toast).
    expect(state.feedbackNoteSaved["s1:2"]).toBe(true);
  });

  it("clearing a stored note still PUTs (empty is a real change when a note exists)", async () => {
    state.messageFeedback["s1"] = new Map([[2, { message_id: 2, rating: "negative", note: "old", created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:06Z" }]]);
    invokeMock.mockResolvedValue(JSON.stringify({
      session_id: "s1",
      feedback: { message_id: 2, rating: "negative", note: null, created_at: "2026-06-20T01:00:05Z", updated_at: "2026-06-20T01:00:07Z" },
    }));
    await clicks["feedback-note"]({ target: { value: "", dataset: { messageId: "2" } } });
    const puts = invokeMock.mock.calls.filter((c) => c[0] === "gateway_request");
    expect(puts.length).toBe(1);
    expect(JSON.parse(puts[0][1].body)).toEqual({ rating: "negative", note: "" });
    expect(state.messageFeedback["s1"].get(2).note).toBeNull();
  });

  it("a failed rating save surfaces an error toast and keeps the map unchanged", async () => {
    invokeMock.mockRejectedValue(new Error("gateway down"));
    await clicks["rate-message"]({ target: { dataset: { messageId: "2", rating: "positive" } } });
    expect(state.messageFeedback["s1"]).toBeUndefined();
  });
});

describe("Regenerate last answer", () => {
  function rendered(history, extra = {}) {
    state.history = history;
    state.streaming = extra.streaming ?? null;
    state.oxloop = extra.oxloop ?? null;
    renderChat();
    return chat;
  }

  it("offers Regenerate only on the newest persisted assistant message", () => {
    const root = rendered(SAMPLE_HISTORY);
    const buttons = root.querySelectorAll(".message-regenerate-btn");
    expect(buttons.length).toBe(1, "only the last assistant message gets it");
    const btn = buttons[0];
    expect(btn.dataset.action).toBe("retry-stream", "same mechanism as the failed-run Retry");
    // Icon-only affordance: refresh glyph + aria-label carry the name.
    expect(btn.getAttribute("aria-label")).toBe("Regenerate this answer");
    expect(btn.querySelector("svg.icon")).not.toBeNull();
    // It rides the feedback row, right after the thumbs — one aligned row of
    // message controls, not a stray block floating below them.
    expect(btn.closest(".message-feedback")).not.toBeNull();
    expect(btn.previousElementSibling?.dataset.rating).toBe("negative");
    // The button rides on the last message's bubble (history index 3).
    expect(btn.dataset.messageIndex).toBe("3");
  });

  it("hides Regenerate while a run is active (the resend would 409)", () => {
    const root = rendered(SAMPLE_HISTORY, { streaming: { sessionId: "s1", status: "streaming" } });
    expect(root.querySelectorAll(".message-regenerate-btn").length).toBe(0);
    const root2 = rendered(SAMPLE_HISTORY, { oxloop: { run_id: "run-1" } });
    expect(root2.querySelectorAll(".message-regenerate-btn").length).toBe(0);
  });

  it("hides Regenerate when the newest message is not an assistant answer", () => {
    const root = rendered([
      { id: 1, role: "user", content: "first turn", timestamp: "2026-06-20T01:00:00Z" },
      { id: 2, role: "assistant", content: "first answer", timestamp: "2026-06-20T01:00:01Z" },
      { id: 3, role: "user", content: "second turn", timestamp: "2026-06-20T01:00:02Z" },
    ]);
    expect(root.querySelectorAll(".message-regenerate-btn").length).toBe(0);
  });

  it("hides Regenerate on an unsaved (id-less) live bubble", () => {
    const root = rendered([
      { id: 1, role: "user", content: "hi", timestamp: "2026-06-20T01:00:00Z" },
      { role: "assistant", content: "thinking…", timestamp: "2026-06-20T01:00:01Z" },
    ]);
    expect(root.querySelectorAll(".message-regenerate-btn").length).toBe(0);
  });
});

describe("Copy a bubble", () => {
  it("puts a copy glyph on every persisted bubble — assistant and user", () => {
    state.historyOffset = 0;
    const root = mount(SAMPLE_HISTORY);
    const copies = [...root.querySelectorAll(".message-copy-btn")];
    expect(copies.length).toBe(4, "one per persisted message, both roles");
    expect(copies.map((btn) => btn.dataset.messageIndex)).toEqual(["0", "1", "2", "3"]);
    for (const button of copies) {
      expect(button.dataset.action).toBe("copy-message");
      expect(button.getAttribute("aria-label")).toBe("Copy message");
      expect(button.querySelector("svg.icon")).not.toBeNull();
      // Both marks ship in the markup, so the acknowledged state is one class.
      expect(button.querySelector(".copy-glyph-copy")).not.toBeNull();
      expect(button.querySelector(".copy-glyph-check")).not.toBeNull();
    }
    // Assistant: it heads the feedback strip, ahead of the thumbs.
    const assistant = root.querySelector("article.message.assistant .message-copy-btn");
    expect(assistant.closest(".message-feedback")).not.toBeNull();
    expect(assistant.nextElementSibling?.dataset.rating).toBe("positive");
    // User: it heads the action strip, beside Edit & resend.
    const user = root.querySelector("article.message.user .message-copy-btn");
    expect(user.closest(".message-actions")).not.toBeNull();
    expect(user.nextElementSibling?.dataset.action).toBe("edit-message");
  });

  it("keeps the copy glyph on a user turn while a run is active", () => {
    state.historyOffset = 0;
    state.streaming = { sessionId: "s1", status: "streaming" };
    const root = mount(SAMPLE_HISTORY);
    expect(root.querySelector("article.message.user .message-copy-btn")).not.toBeNull();
    // Edit & resend is the one a live run retires — its resend would 409.
    expect(root.querySelector(".message-edit-btn")).toBeNull();
  });

  it("omits the glyph where no persisted row exists yet", () => {
    // The echo of a send in flight carries no history index, so there is
    // nothing for the copy action to resolve the text from.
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
        content: "in flight",
        attachments: [],
        timestamp: "2026-06-20T01:00:00Z",
      },
      sendHistoryLength: 0,
    };
    const root = mount([]);
    expect(root.querySelector(".message-copy-btn")).toBeNull();
  });
});
