// The composer's typing surface across a repaint.
//
// The composer form is a variable-length stack of rows — approval floater,
// run-activity strip, editing banner, queued chip, attachment tiles, goal /
// swarm / bench hints — ahead of the input row. morphdom matches children by
// position, so a row appearing or disappearing used to shift every later row:
// the input row was morphed INTO a neighbour's markup and the textarea was
// rebuilt. The text came back from state, so the draft looked intact, but a
// fresh textarea's caret sits at 0 — typing resumed at the start of the
// message. Reported as "when a thread finishes it skips my cursor to the
// beginning", because the run-activity strip is exactly such a row.
//
// The fix keys the two rows whose identity is the operator's, not the
// template's (data-node-key, read by transcriptNodeKey).

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "../render/chat.js";
import { setRenderCallback } from "../state/render-scheduling.js";

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "Thread", message_count: 2 }];
  state.selectedSessionId = "s1";
  state.centerTab = "chat";
  state.viewMode = "chat";
  state.error = null;
  state.info = { model: "gpt-4o" };
  state.fleet = { agents: [{ agent_id: "gpt-4o", display_name: "GPT-4o", healthy: true }] };
  state.providerConfig = { providers: [] };
  state.agentsMode = {};
  state.swarmLaunchArmed = {};
  state.pickerAuto = {};
  state.swarm = null;
  state.router = null;
  state.oxloop = null;
  state.attachments = [];
  state.drafts = { s1: "npm run build" };
  state.sendingSessionId = null;
  state.streaming = null;
  state.messageQueue = {};
  state.editingMessageIndex = null;
  state.historyLoading = false;
  state.history = [];
  state.lastRun = null;
  state.benchmarkMode = {};
  state.autonomousModes = {};
  state.failoverRosters = {};
  state.planMode = {};
  state.todos = [];
  state.objective = null;
  setRenderCallback(null);
});

const draftNode = () => chat.querySelector('textarea[data-input="draft"]');

/// A draft mid-edit: text present, focus in the textarea, caret after "npm".
function typeIntoDraft() {
  renderChat();
  const ta = draftNode();
  ta.focus();
  ta.setSelectionRange(3, 3);
  return ta;
}

describe("composer caret survives a row appearing or leaving", () => {  it("keeps the textarea node and caret when a notice row appears", () => {
    const before = typeIntoDraft();

    state.attachments = ["/tmp/x.txt"];
    renderChat();

    const after = draftNode();
    expect(after).toBe(before);
    expect(after.selectionStart).toBe(3);
    expect(after.value).toBe("npm run build");
  });

  it("keeps the textarea node and caret when a notice row leaves (run-finished direction)", () => {
    state.attachments = ["/tmp/x.txt"];
    const before = typeIntoDraft();

    // The row above the input row goes away — this is the shape of a run
    // finishing (the run-activity strip is released).
    state.attachments = [];
    renderChat();

    const after = draftNode();
    expect(after).toBe(before);
    expect(after.selectionStart).toBe(3);
    expect(after.value).toBe("npm run build");
  });

  it("keeps the footer (and any popover it holds) across the same shift", () => {
    renderChat();
    const footer = chat.querySelector(".composer-footer");
    expect(footer).not.toBeNull();

    state.attachments = ["/tmp/x.txt"];
    renderChat();

    expect(chat.querySelector(".composer-footer")).toBe(footer);
  });
});
