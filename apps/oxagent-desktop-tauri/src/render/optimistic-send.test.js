// The operator's own turn, echoed while the run is in flight.
//
// The composer clears the draft on send and the persisted row only lands with
// the terminal history reload, so the transcript omitted the message the
// operator just sent for the whole run — sometimes for good (a failed reload).
// The echo stands down the moment history grows past the send snapshot, the
// same handoff the live assistant bubble rides, so the turn never doubles.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";

const SENT = "hello from the operator";

/// The transcript pane's HTML after a full render.
function transcriptHtml() {
  renderChat();
  return chat.innerHTML;
}

/// The rendered user bubbles' text, in order.
function userBubbles() {
  renderChat();
  return [...chat.querySelectorAll(".message.user")].map((node) =>
    node.querySelector(".message-content")?.textContent?.trim()
  );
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

/// A live stream for the selected session, as streamSend leaves it.
const liveStream = (extra = {}) => ({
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
    content: SENT,
    attachments: [],
    timestamp: "2026-09-20T12:00:00Z",
  },
  sendHistoryLength: 0,
  ...extra,
});

describe("the optimistic send echo", () => {
  it("renders the sent message while the run has produced nothing yet", () => {
    state.streaming = liveStream();
    expect(userBubbles()).toEqual([SENT]);
    // Not the empty state — the thread has a turn in it now.
    expect(transcriptHtml()).not.toContain("Start a conversation");
  });

  it("carries the attachments that were sent with it", () => {
    state.streaming = liveStream({
      optimisticUser: {
        role: "user",
        content: SENT,
        attachments: [{ path: "/ws/notes.txt" }],
        timestamp: "2026-09-20T12:00:00Z",
      },
    });
    renderChat();
    expect(chat.textContent).toContain("notes.txt");
  });

  it("sits below the history and above the live bubble", () => {
    state.history = [
      { id: 1, role: "user", content: "earlier question", timestamp: "2026-09-20T11:00:00Z" },
      { id: 2, role: "assistant", content: "earlier answer", timestamp: "2026-09-20T11:00:01Z" },
    ];
    state.streaming = liveStream({ sendHistoryLength: 2 });
    const html = transcriptHtml();
    const earlier = html.indexOf("earlier answer");
    const echo = html.indexOf(SENT);
    const live = html.indexOf('data-tkey="live-bubble"');
    expect(earlier).toBeGreaterThan(-1);
    expect(echo).toBeGreaterThan(earlier);
    expect(live).toBeGreaterThan(echo);
  });

  it("yields to the persisted row once history grows past the send snapshot", () => {
    state.streaming = liveStream({ sendHistoryLength: 0 });
    expect(userBubbles()).toEqual([SENT]);

    // The run ended and the reload landed the real row.
    state.history = [
      { id: 7, role: "user", content: SENT, timestamp: "2026-09-20T12:00:00Z" },
      { id: 8, role: "assistant", content: "hi", timestamp: "2026-09-20T12:00:01Z" },
    ];
    // Exactly one copy — and it is the persisted row's block, not the echo's:
    // the echo keys off a null index (`msg-null`), the real row off its id.
    expect(userBubbles()).toEqual([SENT]);
    const html = transcriptHtml();
    expect(html).toContain('data-tkey="msg-7"');
    expect(html).not.toContain('data-tkey="msg-null"');
  });

  it("survives history that grew without the operator's row", () => {
    // The loop's own voice lands in the transcript mid-run: a goal iteration
    // note, a force-loaded skill directive, a hold's harness note. Those rows
    // grow the same counter an index-based handoff watches, so it retires the
    // operator's message before their own row is ever loaded — their send
    // simply is not on screen for the rest of the run.
    state.streaming = liveStream({ sendHistoryLength: 0 });
    state.history = [
      { id: 7, role: "system", content: "Loop hold: completion gate", timestamp: "2026-09-20T12:00:01Z" },
    ];
    expect(userBubbles()).toEqual([SENT]);

    // The operator's own row arrives: now the echo yields, exactly one copy.
    state.history.push({ id: 8, role: "user", content: SENT, timestamp: "2026-09-20T12:00:02Z" });
    state.history.push({ id: 9, role: "assistant", content: "on it", timestamp: "2026-09-20T12:00:03Z" });
    expect(userBubbles()).toEqual([SENT]);
    expect(transcriptHtml()).not.toContain('data-tkey="msg-null"');
  });

  it("hands off on the operator's row inside a windowed transcript", () => {
    // The window slid past the send snapshot (older pages backfilled), so the
    // persisted row's absolute index is below the snapshot's window-relative
    // position — the handoff must still find it rather than keep the echo.
    state.historyOffset = 10;
    state.history = [
      { id: 7, role: "user", content: SENT, timestamp: "2026-09-20T12:00:00Z" },
      { id: 8, role: "assistant", content: "hi", timestamp: "2026-09-20T12:00:01Z" },
    ];
    state.streaming = liveStream({ sendHistoryLength: 9 });
    expect(userBubbles()).toEqual([SENT]);
    expect(transcriptHtml()).not.toContain('data-tkey="msg-null"');
  });

  it("advertises no message context while the row is still only echoed", () => {
    // The context menu's items come from the persisted index, and the
    // contextmenu handler preventDefaults as soon as it sees a `[data-context]`
    // card — so an echo carrying the message context suppressed the native menu
    // and rendered nothing in its place. A bubble without an index must not
    // claim the context; the persisted row keeps it.
    state.streaming = liveStream({ sendHistoryLength: 0 });
    renderChat();
    const echo = chat.querySelector("article.message.user");
    expect(echo.textContent).toContain(SENT);
    expect(echo.hasAttribute("data-context")).toBe(false);
    expect(echo.hasAttribute("data-message-index")).toBe(false);

    state.history = [
      { id: 7, role: "user", content: SENT, timestamp: "2026-09-20T12:00:00Z" },
      { id: 8, role: "assistant", content: "hi", timestamp: "2026-09-20T12:00:01Z" },
    ];
    renderChat();
    const persisted = chat.querySelector("article.message.user");
    expect(persisted.getAttribute("data-context")).toBe("message");
    expect(persisted.getAttribute("data-message-index")).toBe("0");
  });

  it("stays hidden when the send never reached the gateway", () => {
    // Transport-dead: the durable card is up, the draft holds the words again
    // (restoreSwallowedDraft), and the echo would double them.
    state.streaming = liveStream({
      status: "error",
      error: { message: "connection refused", category: "network" },
    });
    state.drafts = { s1: SENT };
    expect(userBubbles()).toEqual([]);
    // The durable card owns the failure (and the composer holds the words).
    expect(transcriptHtml()).toContain('data-action="retry-stream"');
  });

  it("keeps the echo through a dropped stream, where the row IS persisted", () => {
    state.streaming = liveStream({
      status: "error",
      error: { message: "The connection dropped", category: "dropped" },
      lastSequence: 4,
      content: "half an answer",
    });
    expect(userBubbles()).toEqual([SENT]);
  });

  it("leaves edit & resend to the edited turn", () => {
    state.history = [
      { id: 1, role: "user", content: "original text", timestamp: "2026-09-20T11:00:00Z" },
    ];
    state.streaming = liveStream({
      editMessageIndex: 0,
      editedMessage: { role: "user", content: "corrected text", attachments: [] },
      sendHistoryLength: 1,
    });
    expect(userBubbles()).toEqual(["corrected text"]);
    expect(transcriptHtml()).not.toContain(SENT);
  });

  it("renders nothing when the stream outlived its session selection", () => {
    state.streaming = liveStream({ sessionId: "s2" });
    expect(userBubbles()).toEqual([]);
  });

  it("shows for a send that auto-created its thread", () => {
    // streamSend created the session, so history is empty and there is nothing
    // else on screen — the echo is the whole transcript.
    state.streaming = liveStream({ sendHistoryLength: 0 });
    const html = transcriptHtml();
    expect(html).toContain(SENT);
    expect(html).not.toContain("Start a conversation");
  });
});
