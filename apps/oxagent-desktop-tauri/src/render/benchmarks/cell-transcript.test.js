// A benchmark cell's transcript, in the Bench pane.
//
// A cell runs as a real supervised session (`benchmark-task:<run>:<target>:
// <task>`), so its persisted rows are ordinary history and they render through
// the SAME pipeline the chat transcript uses — same bubbles, same tool cells.
// These pins are about the other half of that contract: the pane carries none of
// the chat pane's conversation chrome. There is no composer (absent, not
// disabled), no input, and no read-only banner explaining a box that is not
// there — watching a scored cell is a reading surface with nothing to send.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../../test/_harness.js";
import { clicks } from "../../actions/benchmark-runs.js";
import { renderChat } from "../../render.js";

const CELL_SESSION = "benchmark-task:run-1:0:0";

const MESSAGES = [
  { id: 1, role: "user", content: "[Benchmark task 1/1: pagoda] Build the scene." },
  {
    id: 2,
    role: "assistant",
    content: "",
    tool_calls: [{ id: "call_1", function: { name: "process_exec", arguments: "{\"command\":\"node build.mjs\"}" } }],
  },
  { id: 3, role: "tool", tool_call_id: "call_1", content: "wrote pagoda.html" },
  { id: 4, role: "assistant", content: "Built the scene and verified it renders." },
];

beforeEach(() => {
  state.centerTab = "benchmarks";
  state.viewMode = "benchmark-cell";
  state.theme = "dark";
  state.streaming = null;
  state.oxloop = null;
  state.benchTranscript = {
    sessionId: CELL_SESSION,
    title: "pagoda · deepseek-flash",
    // The pane's second line names the RUN the cell belongs to (the
    // operator's own name for it, else its suite) — the model is already in
    // the title, so the line must add a fact, not repeat one.
    meta: "after-fix",
    messages: MESSAGES,
    loading: false,
    error: null,
  };
});

describe("benchmark cell transcript pane", () => {
  it("draws the cell's own trajectory with the chat transcript's rows", () => {
    renderChat();
    const list = chat.querySelector(".message-list");
    expect(list).not.toBeNull();
    expect(list.querySelectorAll(".message.user")).toHaveLength(1);
    expect(list.querySelectorAll(".message.assistant").length).toBeGreaterThan(0);
    // The tool call is a real cell, paired with the result it returned —
    // exactly the shape a chat thread shows for the same turn.
    expect(list.querySelectorAll("details.tool-call")).toHaveLength(1);
    expect(chat.textContent).toContain("wrote pagoda.html");
  });

  it("carries no composer, no input, and no read-only banner", () => {
    renderChat();
    expect(chat.querySelector(".composer")).toBeNull();
    expect(chat.querySelector("textarea")).toBeNull();
    expect(chat.querySelector(".chat-workspace > .composer")).toBeNull();
    expect(chat.textContent.toLowerCase()).not.toContain("read-only");
    expect(chat.textContent.toLowerCase()).not.toContain("read only");
  });

  it("titles the pane with the cell, names the run beside it, and offers the one way back", () => {
    renderChat();
    expect(chat.querySelector(".chat-title").textContent).toBe("pagoda · deepseek-flash");
    // The second line names the RUN the cell belongs to — the operator's own
    // name for it. The model belongs to the title, so this line must not
    // repeat it: the pane has to say which run is being read.
    expect(chat.querySelector(".meta").textContent).toBe("after-fix");
    expect(chat.querySelector('[data-action="back-to-lab"]')).not.toBeNull();
  });

  it("switches the displayed transcript without changing the selected chat thread", () => {
    state.selectedSessionId = "operator-thread";
    state.benchTranscript = { ...state.benchTranscript, samples: 2, sessionId: `${CELL_SESSION}:s0` };
    renderChat();
    const buttons = [...chat.querySelectorAll('[data-action="switch-benchmark-sample"]')];
    expect(buttons.map((button) => button.textContent)).toEqual(["Sample 1", "Sample 2"]);
    expect(buttons[0].getAttribute("aria-pressed")).toBe("true");
    clicks["switch-benchmark-sample"]({ target: buttons[1] });
    renderChat();
    expect(state.benchTranscript.sessionId).toBe(`${CELL_SESSION}:s1`);
    expect(chat.querySelector('[data-index="1"]').getAttribute("aria-pressed")).toBe("true");
    expect(chat.textContent).not.toContain("wrote pagoda.html");
    expect(state.selectedSessionId).toBe("operator-thread");
  });

  it("says so plainly before a cell has written anything", () => {
    state.benchTranscript = { ...state.benchTranscript, messages: [] };
    renderChat();
    expect(chat.textContent).toContain("has not written anything yet");
    expect(chat.querySelector(".message-list")).toBeNull();
    expect(chat.querySelector(".composer")).toBeNull();
  });

  it("surfaces a failed history read in place instead of an empty transcript", () => {
    state.benchTranscript = { ...state.benchTranscript, messages: [], error: "gateway unreachable" };
    renderChat();
    expect(chat.textContent).toContain("gateway unreachable");
  });
});
