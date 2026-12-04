// Harness ticks: transcript rows that exist for the MODEL's context, not as
// operator-facing chat. The goal family's persisted system notes (continuation
// markers, "Goal complete · …", "Goal replaced · …") and the persisted cancel
// note ("Cancelled … NOT completed …") ride the transcript because the
// next run compiles it as its context tail — but the operator's channels for
// both are elsewhere (Progress HUD, terminal frame + toast). They render as
// the quiet `harnessTick` mark; loop holds and /skill directives keep the
// centered divider; real user/assistant turns stay bubbles.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat, harnessTickLabel, harnessTick } from "./chat.js";

// The exact assistant row the runner persists on cancel (mid-model-call path):
// finalize_cancelled_run sheds the "Run " diagnostic prefix and capitalizes,
// so the note opens "Cancelled …", not "Run cancelled …".
const CANCEL_NOTE = "Cancelled during the model call. The task in progress was NOT completed — treat it as abandoned and work on the user's next message instead of resuming it.";

describe("harnessTickLabel classification", () => {
  it("classifies the goal family's system notes", () => {
    expect(harnessTickLabel({ role: "system", content: "Iteration 3 · working toward the goal" })).toBe("Iteration 3 · working toward the goal");
    expect(
      harnessTickLabel({ role: "system", content: "Iteration 2 · verification failed — tests still red\n\nContinue working toward the session goal." }),
    ).toBe("Iteration 2 · verification failed — tests still red");
    expect(harnessTickLabel({ role: "system", content: "Goal complete · verified by the suite" })).toBe("Goal complete · verified by the suite");
    expect(harnessTickLabel({ role: "system", content: "Goal replaced · prior objective closed; new objective armed; verification restarts" })).toContain("Goal replaced");
  });

  it("classifies the persisted cancel note, not a real sentence that opens the same way", () => {
    expect(harnessTickLabel({ role: "assistant", content: CANCEL_NOTE })).toBe("Run cancelled");
    // The other producer path strips "Run " the same way.
    expect(
      harnessTickLabel({
        role: "assistant",
        content: "Cancelled before the next model call. The task in progress was NOT completed — treat it as abandoned and work on the user's next message instead of resuming it.",
      }),
    ).toBe("Run cancelled");
    // The raw reason form (as a live frame carries it) classifies too.
    expect(
      harnessTickLabel({
        role: "assistant",
        content: "Run cancelled while waiting for the model. The task in progress was NOT completed — treat it as abandoned and work on the user's next message instead of resuming it.",
      }),
    ).toBe("Run cancelled");
    // A genuine assistant turn may open with the same words — without the
    // abandonment sentence it is chat and stays a bubble.
    expect(harnessTickLabel({ role: "assistant", content: "Run cancelled as you asked." })).toBeNull();
    // Nor does prose that merely mentions a thing being "not completed".
    expect(harnessTickLabel({ role: "assistant", content: "Cancelled the deploy. Not completed the migration yet." })).toBeNull();
  });

  it("leaves every other voice alone", () => {
    expect(harnessTickLabel({ role: "system", content: "Loop hold: completion gate" })).toBeNull();
    expect(harnessTickLabel({ role: "system", content: "/skill rust-review armed" })).toBeNull();
    expect(harnessTickLabel({ role: "user", content: "Goal complete · verified by the suite" })).toBeNull();
    expect(harnessTickLabel({ role: "assistant", content: "Working on it." })).toBeNull();
    expect(harnessTickLabel({ role: "system", content: "  " })).toBeNull();
  });

  it("ticks a stored goal-set receipt instead of bubbling it", () => {
    // A `/goal` set streams no reply at all; this voice covers a row already in
    // the store. It repeats the objective the operator's own command line
    // carries, so it is a chronology mark, never the agent talking.
    expect(
      harnessTickLabel({ role: "assistant", content: "Goal set: ship the API docs (status active, budget unbounded)" }),
    ).toBe("Goal set");
    expect(harnessTickLabel({ role: "assistant", content: "Goal set from @docs/plan.md" })).toBe("Goal set");
    // The role gate still holds: the operator's own row stays theirs.
    expect(harnessTickLabel({ role: "user", content: "Goal set: ship the API docs" })).toBeNull();
  });
});

describe("harnessTick markup", () => {
  it("renders the label with the full note on hover", () => {
    const html = harnessTick({ role: "system", content: "Iteration 2 · verification failed — tests still red\n\nhidden body" });
    expect(html).toContain("harness-tick");
    expect(html).toContain('role="note"');
    expect(html).toContain("Iteration 2 · verification failed — tests still red");
    expect(html).toContain("hidden body");
  });

  it("escapes the note text and renders nothing for a non-harness row", () => {
    const evil = harnessTick({ role: "system", content: "Iteration 1 · <img src=x onerror=alert(1)>" });
    expect(evil).not.toContain("<img");
    expect(harnessTick({ role: "assistant", content: "just chat" })).toBe("");
  });
});

describe("transcript routing (renderChat)", () => {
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

  const transcriptHtml = () => {
    renderChat();
    return chat.innerHTML;
  };

  it("ticks goal boundaries and the cancel note; keeps holds as dividers and real turns as bubbles", () => {
    state.history = [
      { id: 1, role: "user", content: "ship it", timestamp: "2026-09-20T12:00:00Z" },
      { id: 2, role: "assistant", content: "On it — running the suite.", timestamp: "2026-09-20T12:00:05Z" },
      { id: 3, role: "system", content: "Iteration 1 · working toward the goal", timestamp: "2026-09-20T12:00:10Z" },
      { id: 4, role: "assistant", content: CANCEL_NOTE, timestamp: "2026-09-20T12:00:15Z" },
      { id: 5, role: "system", content: "Loop hold: completion gate", timestamp: "2026-09-20T12:00:20Z" },
    ];
    const html = transcriptHtml();
    // Two ticks, keyed rows: the goal boundary and the cancel note.
    expect(html.match(/class="harness-tick"/g)?.length ?? 0).toBe(2);
    // The goal boundary left the divider slot — the only divider left is the
    // loop hold.
    const dividers = [...chat.querySelectorAll(".iteration-divider .iteration-divider__label")]
      .map((n) => n.textContent);
    expect(dividers).toEqual(["Loop hold: completion gate"]);
    // …and the cancel note never renders as an assistant bubble.
    const bubbles = [...chat.querySelectorAll(".message.assistant .message-content")].map((n) => n.textContent);
    expect(bubbles.some((text) => text.includes("NOT completed"))).toBe(false);
    expect(bubbles.some((text) => text.includes("On it — running the suite."))).toBe(true);
    // The loop hold keeps its centered divider.
    expect(html).toContain("iteration-divider");
    expect(html).toContain("Loop hold: completion gate");
  });

  it("renders a stored goal-set receipt as a tick, never an assistant bubble", () => {
    state.history = [
      { id: 1, role: "user", content: "/goal ship the parser rewrite", timestamp: "2026-09-20T12:00:00Z" },
      {
        id: 2,
        role: "assistant",
        content: "Goal set: ship the parser rewrite (status active, budget unbounded)",
        timestamp: "2026-09-20T12:00:01Z",
      },
    ];
    const html = transcriptHtml();
    expect(html.match(/class="harness-tick"/g)?.length ?? 0).toBe(1);
    // Nothing wears the agent's voice — the operator's command line above it
    // already says what was set.
    expect(chat.querySelectorAll(".message.assistant").length).toBe(0);
    expect(html).toContain("Goal set");
  });
});
