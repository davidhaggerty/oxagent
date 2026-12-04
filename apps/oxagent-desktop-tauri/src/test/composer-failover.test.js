// The model picker names the agent actually serving a turn while a run's
// dispatch walked past the pinned agent onto a fallback (the
// `oxloop.agent.failover` mirror fed by state/streaming.js). The pin stays the
// selection — the chip is an indicator, not a re-pin — so the operator is never
// shown a pin that is silently not the brain answering.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat, invokeMock } from "./_harness.js";
import { renderChat } from "../render/chat.js";

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue("{}");
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", agent_id: "longcat_big", title: "T" }];
  state.providerConfig = {
    providers: [
      { agent_id: "longcat_big", display_name: "Longcat" },
      { agent_id: "ling_big", display_name: "Ling" },
    ],
    connections: [],
  };
  state.uiLevel = "advanced";
  state.streaming = null;
  state.history = [];
  state.attachments = [];
  state.drafts = {};
  state.messageQueue = {};
  state.error = null;
  state.lastRun = null;
  state.swarm = null;
  state.router = null;
  state.oxloop = null;
  state.todos = [];
  state.objective = null;
  state.composerMode = {};
  state.fleet = { selected_agent_id: null };
  state.servingAgent = {};
});

function pickerSummary() {
  return chat.querySelector(".model-picker > summary");
}

describe("model picker failover indicator", () => {
  it("shows the pinned model with no chip when nothing is failing over", () => {
    renderChat();
    const summary = pickerSummary();
    expect(summary).not.toBeNull();
    expect(summary.textContent).toContain("Longcat");
    expect(summary.querySelector(".composer-menu-failover")).toBeNull();
  });

  it("names the serving agent when a failover mirror is set, keeping the pin", () => {
    state.servingAgent = {
      s1: { requested_agent: "longcat_big", selected_agent: "ling_big" },
    };
    renderChat();
    const summary = pickerSummary();
    // The pin is still the selection...
    expect(summary.textContent).toContain("Longcat");
    // ...and the chip names who is actually answering.
    const chip = summary.querySelector(".composer-menu-failover");
    expect(chip).not.toBeNull();
    expect(chip.textContent).toContain("Ling");
  });

  it("clears the chip once the mirror is gone", () => {
    state.servingAgent = {
      s1: { requested_agent: "longcat_big", selected_agent: "ling_big" },
    };
    renderChat();
    expect(chat.querySelector(".composer-menu-failover")).not.toBeNull();
    state.servingAgent = {};
    renderChat();
    expect(chat.querySelector(".composer-menu-failover")).toBeNull();
  });
});
