// The settle's third surface (F-DEL-2): the persisted final assistant row.
// Gave the wash to the LIVE bubble, but the history reload that lands
// inside the settle window REPLACES that bubble with the persisted row — and
// a persisted row carries no wash, so the animation vanished exactly when the
// reload arrived. The class therefore has to survive the handoff, which means
// entering `cachedBlockHtml`'s input signature: the per-block memo would
// otherwise serve the pre-settle HTML on the frame that adds the wash and the
// post-settle HTML on the frame that clears it.
//
// Render-level through `renderChat()` — the memo is the thing under test, so
// a source pin would guard the wrong layer.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, chat } from "./_harness.js";
import { renderChat } from "../render/chat.js";
import {
  noteRunSettled,
  clearRunSettledForTest,
} from "../state/run-settled.js";
import { setTranscriptRenderCallback } from "../state/render-scheduling.js";

const FINAL_ANSWER = "final answer";

function paint() {
  renderChat();
  return chat.innerHTML;
}

function settledRows() {
  return chat.querySelectorAll(".message.is-settled");
}

beforeEach(() => {
  vi.useFakeTimers();
  clearRunSettledForTest();
  // main.js registers this once at boot; the settle's expiry repaints through
  // it, so the test drives the same path the app does.
  setTranscriptRenderCallback(() => renderChat());
  state.theme = "dark";
  state.selectedSessionId = "s1";
  state.oxloop = null;
  state.streaming = null;
  state.historyLoading = false;
  state.messageFeedback = {};
  state.feedbackNoteSaved = {};
  state.centerTab = "chat";
  state.history = [
    { id: 1, role: "user", content: "hello" },
    { id: 2, role: "assistant", content: FINAL_ANSWER },
  ];
  paint();
});

afterEach(() => {
  clearRunSettledForTest();
  setTranscriptRenderCallback(null);
  vi.useRealTimers();
});

describe("the persisted final row settles too", () => {
  it("rests with no settle at all", () => {
    expect(settledRows()).toHaveLength(0);
  });

  it("adds the class to the final assistant row once the run settles", () => {
    noteRunSettled("s1");
    paint();
    expect(settledRows()).toHaveLength(1);
    expect(settledRows()[0].textContent).toContain(FINAL_ANSWER);
  });

  it("keeps serving the settled HTML through the memo on a second paint", () => {
    noteRunSettled("s1");
    paint();
    const first = chat.innerHTML;
    // The memo holds the block now — a sig that forgot the settle would hand
    // back the pre-settle HTML here and silently drop the wash.
    expect(paint()).toBe(first);
    expect(settledRows()).toHaveLength(1);
  });

  it("never marks a neighbour thread's transcript", () => {
    noteRunSettled("s2");
    paint();
    expect(settledRows()).toHaveLength(0);
  });

  it("clears the class when its window expires, and only then", () => {
    noteRunSettled("s1");
    paint();
    expect(settledRows()).toHaveLength(1);

    vi.advanceTimersByTime(800);
    expect(settledRows()).toHaveLength(1);

    vi.advanceTimersByTime(200);
    expect(settledRows()).toHaveLength(0);
  });

  it("leaves the transcript byte-identical to one that never settled", () => {
    const resting = chat.innerHTML;
    noteRunSettled("s1");
    paint();
    expect(chat.innerHTML).not.toBe(resting);
    vi.advanceTimersByTime(2000);
    expect(chat.innerHTML).toBe(resting);
  });

  it("marks only the FINAL row — an older answer stays as it was", () => {
    state.history.push({ id: 3, role: "user", content: "follow-up" });
    state.history.push({ id: 4, role: "assistant", content: "second answer" });
    paint();
    const resting = chat.innerHTML;
    noteRunSettled("s1");
    paint();
    expect(settledRows()).toHaveLength(1);
    expect(settledRows()[0].textContent).toContain("second answer");
    // The first assistant answer carries no wash — only the row the settle
    // belongs to.
    expect(resting).not.toContain("is-settled");
  });

  it("does not wash a user row while the final answer has not landed", () => {
    // Pre-reload: the run just ended but history still ends on the operator's
    // own message. Nothing may settle until the answer arrives as the last row.
    state.history.push({ id: 3, role: "user", content: "sent mid-run" });
    paint();
    noteRunSettled("s1");
    paint();
    expect(settledRows()).toHaveLength(0);
  });
});
