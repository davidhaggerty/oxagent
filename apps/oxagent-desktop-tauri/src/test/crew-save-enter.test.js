// Enter in the Workers modal's Crew name field must save the Crew, not
// submit the roster form: the field sits inside the swarm-settings form whose
// submit path ends in closeModal(), so the implicit submit used to close the
// modal without saving the Crew. Drives the real modal DOM, the real global
// keydown listener, and the real delegated crew-save handler.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal, invokeMock } from "./_harness.js";
import "../actions.js";
import { clicks } from "../actions/swarm.js";

function stubGateway(routes) {
  invokeMock.mockImplementation((cmd, options) => {
    const path = options?.path || "";
    for (const fragment of Object.keys(routes)) {
      if (path.includes(fragment)) {
        return Promise.resolve(typeof routes[fragment] === "string" ? routes[fragment] : JSON.stringify(routes[fragment]));
      }
    }
    return Promise.resolve("{}");
  });
}
function flush() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}
function called(path, method) {
  return invokeMock.mock.calls.some(([, options]) => options?.path?.includes(path) && options?.method === method);
}

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) modal.close();
  state.selectedSessionId = "sess-1";
  state.sessions = [{ session_id: "sess-1" }];
  state.providerConfig = { providers: [
    { agent_id: "planner", model: "p", role: "big", max_iterations: 15 },
    { agent_id: "worker", model: "w", role: "small" },
  ] };
  state.swarmCrews = [];
  state.swarmLoadedCrew = {};
});

describe("Crew name field — Enter saves the Crew", () => {
  it("saves the Crew and keeps the roster modal open", async () => {
    stubGateway({ "/swarm-presets": JSON.stringify({ crews: [] }) });
    const { swarmSettingsModal } = await import("../render.js");
    swarmSettingsModal();
    expect(modal.open).toBe(true);

    const input = modal.querySelector('input[name="crew_name"]');
    expect(input).not.toBeNull();
    input.value = "Probe Crew";
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    await flush();
    await flush();

    expect(called("/swarm-presets", "POST")).toBe(true);
    // The modal is still open and still the roster modal — the form's
    // save-and-close submit path never ran.
    expect(modal.open).toBe(true);
    expect(modal.querySelector('input[name="worker_count"]')).not.toBeNull();
  });
});
