// C4/C6 transcript legibility: a held turn renders the muted
// "held — the loop asked it to finish" note (never as ordinary prose), the
// advisory ladder renders as one coalesced muted note, and ordinary rows
// carry neither.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "gpt-4o" };
  state.streaming = null;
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
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

describe("held-turn marking (C4)", () => {
  it("renders the muted held note on an assistant row flagged held", () => {
    state.history = [
      { role: "user", content: "fix it", timestamp: "2026-09-23T19:00:00Z" },
      {
        role: "assistant",
        content: "Done.",
        timestamp: "2026-09-23T19:00:05Z",
        held: true,
      },
    ];
    renderChat();
    const note = chat.querySelector(".message-held");
    expect(note).not.toBeNull();
    expect(note.textContent).toContain("held — the loop asked it to finish");
    expect(note.getAttribute("role")).toBe("note");
    // The held note rides the assistant row that carried the flag.
    const article = note.closest("article");
    expect(article?.classList.contains("assistant")).toBe(true);
  });

  it("ordinary assistant rows carry no held note", () => {
    state.history = [
      { role: "user", content: "fix it", timestamp: "2026-09-23T19:00:00Z" },
      { role: "assistant", content: "Done.", timestamp: "2026-09-23T19:00:05Z" },
    ];
    renderChat();
    expect(chat.querySelector(".message-held")).toBeNull();
  });
});
