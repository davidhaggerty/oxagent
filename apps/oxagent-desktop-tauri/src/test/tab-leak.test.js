// Regression: switching the center tab Chat → Benchmarks (or Analytics) must
// never leave chat transcript blocks (message bubbles / tool cells) painted
// above or inside the benchmarks panel.
//
// Root cause of the leak this pins: provider tool-call ids are not unique
// across a session — some OpenAI-compatible endpoints restart their ids every
// turn (a real transcript carried `call_0` in 106 different turns). The keyed
// diff requires per-render unique keys: morphdom's cleanup pass removes only
// ONE node per key (its lookup keeps the last match), so every duplicate pair
// leaked the earlier cell out of the message list, and the next tab-switch
// morph smeared those cells above the Benchmarks panel.
import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "./_harness.js";
import { renderChat, renderTranscript } from "../render/chat.js";
import { setRenderCallback, setChatRenderCallback, setTranscriptRenderCallback } from "../state/render-scheduling.js";

setRenderCallback(renderChat);
setChatRenderCallback(renderChat);
setTranscriptRenderCallback(renderTranscript);

beforeEach(() => {
  state.centerTab = "chat";
  state.viewMode = "chat";
  state.historyLoading = false;
  state.error = null;
  state.gatewayDown = false;
  state.streaming = null;
  state.oxloop = null;
  state.sessions = [{
    session_id: "s1",
    title: "t",
    project_root: "/work",
    updated_at: new Date().toISOString(),
  }];
  state.selectedSessionId = "s1";
  state.history = [
    { role: "user", content: "run the checks" },
    {
      role: "assistant",
      content: "",
      tool_calls: [
        { id: "c1", function: { name: "process_exec", arguments: "{\"command\":\"node\"}" } },
        { id: "c2", function: { name: "process_exec", arguments: "{\"command\":\"git status\"}" } },
      ],
    },
    { role: "tool", tool_call_id: "c1", content: "ok" },
    { role: "tool", tool_call_id: "c2", content: "clean" },
    { role: "assistant", content: "all green" },
  ];
});

function expectBenchClean(where) {
  const leaked = chat.querySelectorAll("[data-tkey]");
  if (leaked.length) {
    console.log(`LEAKED (${where}):`, chat.innerHTML.slice(0, 3000));
  }
  expect(leaked.length, where).toBe(0);
  expect(chat.querySelectorAll(".message-list").length, where).toBe(0);
  expect(chat.querySelectorAll(".composer").length, where).toBe(0);
  expect(chat.querySelectorAll("#transcript").length, where).toBe(1);
  expect(chat.querySelector(".benchmark-panel"), where).toBeTruthy();
}

describe("center-tab switch chat → benchmarks", () => {
  it("plain switch leaves no transcript blocks behind", () => {
    renderChat();
    expect(chat.querySelectorAll("[data-tkey]").length).toBeGreaterThan(0);

    state.centerTab = "benchmarks";
    renderChat();
    expectBenchClean("plain switch");
  });

  it("mid-stream switch with scoped transcript paints interleaved", () => {
    renderChat();
    // A live run starts streaming on this session: scoped transcript paints.
    state.streaming = { sessionId: "s1", status: "streaming", events: [], toolTimeline: [] };
    renderChat();
    renderTranscript(); // streaming delta scope
    expect(chat.querySelectorAll("[data-tkey]").length).toBeGreaterThan(0);

    // Operator switches to Bench mid-run; the stream keeps firing scopes.
    state.centerTab = "benchmarks";
    renderChat();
    expectBenchClean("mid-stream switch");

    // More stream activity while on Bench: discrete → chat scope, delta → transcript scope.
    renderChat();
    renderTranscript();
    expectBenchClean("post-switch stream events");

    // The run finalizes while on Bench.
    state.streaming = null;
    renderChat();
    expectBenchClean("post-finalize");
  });

  it("per-turn-restarting tool-call ids (call_0 in every turn) keep every cell AND stay clean on tab switch", () => {
    // The user-visible shape: 5 turns each emitting call_0/call_1, as real
    // providers do. Every cell must still render (none collapsed into a
    // shared keyed identity), the keys must be unique per render, and the
    // Benchmarks switch must leave zero transcript nodes behind.
    const history = [{ role: "user", content: "optimize" }];
    for (let turn = 0; turn < 5; turn++) {
      history.push({
        role: "assistant",
        content: "",
        tool_calls: [
          { id: "call_0", function: { name: "process_exec", arguments: "{\"command\":\"node\"}" } },
          { id: "call_1", function: { name: "process_exec", arguments: "{\"command\":\"bash\"}" } },
        ],
      });
      history.push({ role: "tool", tool_call_id: "call_0", content: "ok" });
      history.push({ role: "tool", tool_call_id: "call_1", content: "ok" });
    }
    state.history = history;

    renderChat();
    // 5 turns × 2 calls all render as distinct cells…
    expect(chat.querySelectorAll(".tool-call").length).toBe(10);
    // …under per-render-unique keys (this is what the old `tool-call_0` key
    // violated — 5 cells sharing one key corrupted the keyed diff).
    const keys = [...chat.querySelectorAll("[data-tkey]")].map((el) => el.getAttribute("data-tkey"));
    expect(new Set(keys).size).toBe(keys.length);

    state.centerTab = "benchmarks";
    renderChat();
    expectBenchClean("duplicate-id transcript");

    // And back to Chat: every cell still there.
    state.centerTab = "chat";
    renderChat();
    expect(chat.querySelectorAll(".tool-call").length).toBe(10);
  });
});
