// Tests for the ESC-pauses-goal wiring and the goal overlay's operator actions.
//
// The ESC contract is split across layers by design — the keydown dispatch
// lands on `POST /sessions/:id/oxloop/cancel`, and the cancel ROUTE pauses an
// active goal server-side (proven by the gateway test
// `stop_pauses_an_active_goal_only_when_a_run_was_cancelled`). What the
// frontend must get right is:
//   - the hint says `esc pauses goal` while a goal-driven run is live
//     (vs a plain `esc stop` without a goal)
//   - ESC during a live run still reaches the cancel route through the
//     keydown dispatcher
//   - the Progress HUD's goal actions hit the goal routes:
//     Pause → PATCH {status}, Clear → confirm dialog → DELETE,
//     Replace… → modal → PATCH {objective}

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import "../actions.js"; // wires the document keydown + submit listeners
import { renderChat } from "../render.js";
import { progressFloatWindow } from "./progress-window.js";
import { setGoalPendingAction } from "../state/goal.js";

function goalRow(overrides = {}) {
  return {
    session_id: "s1",
    objective: "impl goal mode",
    status: "active",
    token_budget: 50_000,
    tokens_used: 12_400,
    iteration: 3,
    ...overrides,
  };
}

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.composingSlashCommand = {};
  state.drafts = {};
  state.editingMessageIndex = null;
  state.streaming = null;
  state.oxloop = null;
  state.history = [];
  state.attachments = [];
  state.objective = null;
  state.todos = [];
  state.goal = null;
  // The operator actions live in the Progress HUD's goal panel
  // (render/progress-window.js), a body-level float window. Left closed here:
  // an open float window peels before run-interrupt on Escape (actions.js), so
  // the ESC tests below must not have one up. Tests that click a verb mount it.
  state.floatWindows.progress = { open: false, pinned: false, minimized: false, x: null, y: null, w: 320, h: 380, z: 0 };
  document.getElementById("floatWindowHost")?.remove();
  // The in-flight marker is module state like `state.goal`: a test that ends
  // while its PATCH is resolving must not leave the next test's buttons
  // disabled.
  setGoalPendingAction(null);
  invokeMock.mockReset();
  invokeMock.mockResolvedValue({ status: 200, body: "{}" });
});

describe("parked-goal composer offer", () => {
  it("renders the one-click resume while a parked goal exists on an idle composer", () => {
    state.goal = { sessionId: "s1", ...goalRow({ status: "paused", paused_reason: "operator_stop" }) };
    renderChat();
    const hint = document.querySelector(".goal-parked-hint");
    expect(hint).toBeTruthy();
    expect(hint.textContent).toContain("This goal is paused");
    expect(hint.querySelector('[data-action="goal-resume"]')).toBeTruthy();
  });

  it("offers nothing for an active goal", () => {
    state.goal = { sessionId: "s1", ...goalRow({ status: "active" }) };
    renderChat();
    expect(document.querySelector(".goal-parked-hint")).toBeNull();
  });

  it("its Resume button dispatch lands on the goal route", async () => {
    state.goal = { sessionId: "s1", ...goalRow({ status: "paused" }) };
    renderChat();
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify(goalRow({ status: "active", changed: true })),
    });
    document.querySelector(".goal-parked-hint [data-action=\"goal-resume\"]").click();
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "gateway_request",
        expect.objectContaining({ path: "/api/v1/sessions/s1/goal", method: "PATCH" }),
      );
    });
  });
});

describe("ESC-pauses-goal surfacing", () => {
  it("the composer carries no hint line — the one pill owns the run state", () => {
    state.goal = { sessionId: "s1", ...goalRow() };
    state.streaming = { sessionId: "s1", status: "thinking", todos: [] };
    renderChat();
    expect(document.querySelector(".composer-hint")).toBeNull();
    // Run live + empty box: the one pill is Stop (esc/cancel pauses the goal
    // — the ESC wiring tests below own that behavior).
    expect(document.querySelector('[data-action="stop-stream"]')).not.toBeNull();
  });
});

describe("ESC wiring during a goal-driven run", () => {
  it("ESC dispatches the oxloop cancel — the route that pauses the goal", () => {
    state.goal = { sessionId: "s1", ...goalRow() };
    state.streaming = { sessionId: "s1", status: "thinking", todos: [] };
    renderChat();
    // Focus must not sit in an editable field (the interrupt guard).
    document.activeElement?.blur();
    document.body.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
    );
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({
        path: "/api/v1/sessions/s1/oxloop/cancel",
        method: "POST",
      }),
    );
  });
});

// main.js's renderFloatWindows mounts float windows into a body-level host;
// the unit test mounts the Progress HUD the same way, so the goal panel's
// verbs are reachable exactly as the app renders them.
function mountHud() {
  state.floatWindows.progress = { open: true, pinned: false, minimized: false, x: null, y: null, w: 320, h: 380, z: 0 };
  let host = document.getElementById("floatWindowHost");
  if (!host) {
    host = document.createElement("div");
    host.id = "floatWindowHost";
    document.body.appendChild(host);
  }
  host.innerHTML = progressFloatWindow();
}

describe("goal actions hit the goal routes", () => {
  it("Pause PATCHes {status: paused} and folds the row back into state", async () => {
    state.goal = { sessionId: "s1", ...goalRow() };
    mountHud();
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify(goalRow({ status: "paused", changed: true })),
    });

    document.querySelector('#floatWindowHost [data-action="goal-pause"]').click();
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "gateway_request",
        expect.objectContaining({
          path: "/api/v1/sessions/s1/goal",
          method: "PATCH",
          body: JSON.stringify({ status: "paused" }),
        }),
      );
    });
    await vi.waitFor(() => {
      expect(state.goal.status).toBe("paused");
    });
  });

  it("Resume PATCHes {status: active} from a paused row and re-arms the stream", async () => {
    state.goal = { sessionId: "s1", ...goalRow({ status: "paused" }) };
    mountHud();
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify(goalRow({ status: "active", changed: true, granted_iterations: 25 })),
    });

    document.querySelector('#floatWindowHost [data-action="goal-resume"]').click();
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "gateway_request",
        expect.objectContaining({
          method: "PATCH",
          body: JSON.stringify({ status: "active" }),
        }),
      );
    });
    // The subscription is re-armed on the resume path: without it the card
    // stays a snapshot of the clicked moment (the literal "nothing happens").
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "goal_subscribe",
        expect.objectContaining({ path: "/api/v1/sessions/s1/goal/progress" }),
      );
    });
  });

  it("a changed:false answer says 'already active' instead of claiming a resume", async () => {
    // The card never offers Resume on an active goal, but the server can
    // answer `changed: false` for a race (the goal went active between the
    // render and the click) — the toast must not claim a resume happened.
    state.goal = { sessionId: "s1", ...goalRow({ status: "paused" }) };
    mountHud();
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify(goalRow({ status: "active", changed: false })),
    });

    document.querySelector('#floatWindowHost [data-action="goal-resume"]').click();
    // The newest toast is the durable record of what the operator was just
    // told (the stack is capped, so index maths is not an identity).
    await vi.waitFor(() => {
      expect(state.toasts.at(-1)?.message).toBe("Goal is already active.");
    });
    // The effect contract is the point: the `changed: false` branch is the one
    // that ran, so no resume claim was made for a no-op.
    expect(state.toasts.at(-1).type).toBe("warn");
  });

  it("disables the clicked action until the PATCH resolves", async () => {
    // Six clicks in six seconds was itself a symptom: the card gave no sign
    // an action was in flight, so the operator clicked again.
    let release;
    const inflight = new Promise((resolve) => {
      release = resolve;
    });
    state.goal = { sessionId: "s1", ...goalRow({ status: "paused" }) };
    mountHud();
    invokeMock.mockImplementation(() => inflight);

    document.querySelector('#floatWindowHost [data-action="goal-resume"]').click();
    await vi.waitFor(() => {
      // The handler repaints through the full render (the HUD is a body-level
      // window); in the unit test that repaint is this re-mount.
      mountHud();
      expect(document.querySelector('#floatWindowHost [data-action="goal-resume"]').disabled).toBe(true);
    });

    release({ status: 200, body: JSON.stringify(goalRow({ status: "active", changed: true })) });
    await vi.waitFor(() => {
      mountHud();
      expect(document.querySelector('#floatWindowHost [data-action="goal-resume"]')?.disabled ?? false).toBe(false);
    });
  });

  it("Mark complete writes the operator acceptance with its note", async () => {
    state.goal = { sessionId: "s1", ...goalRow() };
    mountHud();
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify(goalRow({ status: "complete" })),
    });

    document.querySelector('#floatWindowHost [data-action="goal-complete"]').click();
    const form = document.querySelector('[data-form="goal-complete"]');
    expect(form).toBeTruthy();
    form.querySelector('input[name="note"]').value = "checked by hand";
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "gateway_request",
        expect.objectContaining({
          path: "/api/v1/sessions/s1/goal",
          method: "PATCH",
          body: JSON.stringify({ status: "complete", note: "checked by hand" }),
        }),
      );
    });
    await vi.waitFor(() => {
      expect(state.goal.status).toBe("complete");
    });
  });

  it("Retry verification POSTs the verify route (no turn spent)", async () => {
    state.goal = {
      sessionId: "s1",
      ...goalRow({ status: "paused", paused_reason: "verifier_unavailable" }),
    };
    mountHud();
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify(goalRow({ status: "active" })),
    });

    document.querySelector('#floatWindowHost [data-action="goal-verify"]').click();
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "gateway_request",
        expect.objectContaining({
          path: "/api/v1/sessions/s1/goal/verify",
          method: "POST",
        }),
      );
    });
  });

  it("Raise budget opens the modal and PATCHes the new cap", async () => {
    state.goal = {
      sessionId: "s1",
      ...goalRow({ status: "budget_limited", tokens_used: 60_000, token_budget: 50_000 }),
    };
    mountHud();
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify(goalRow({ status: "active", token_budget: 200_000 })),
    });

    document.querySelector('#floatWindowHost [data-action="goal-budget"]').click();
    const form = document.querySelector('[data-form="goal-budget"]');
    expect(form).toBeTruthy();
    form.querySelector('input[name="budget"]').value = "200000";
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "gateway_request",
        expect.objectContaining({
          path: "/api/v1/sessions/s1/goal",
          method: "PATCH",
          body: JSON.stringify({ token_budget: 200_000 }),
        }),
      );
    });
  });

  it("Clear opens the confirm dialog and DELETEs on confirm", async () => {
    state.goal = { sessionId: "s1", ...goalRow() };
    mountHud();
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ session_id: "s1", cleared: true }),
    });

    document.querySelector('#floatWindowHost [data-action="goal-clear"]').click();
    // Destructive confirm dialog first — Clear never deletes silently.
    const confirmForm = document.querySelector('[data-form="confirm"]');
    expect(confirmForm).toBeTruthy();

    confirmForm.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "gateway_request",
        expect.objectContaining({
          path: "/api/v1/sessions/s1/goal",
          method: "DELETE",
        }),
      );
    });
    await vi.waitFor(() => {
      expect(state.goal).toBeNull();
    });
  });

  it("Replace… opens the editor modal and PATCHes the new objective", async () => {
    state.goal = { sessionId: "s1", ...goalRow() };
    mountHud();
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify(goalRow({ objective: "a better goal" })),
    });

    document.querySelector('#floatWindowHost [data-action="goal-replace"]').click();
    const form = document.querySelector('[data-form="goal-replace"]');
    expect(form).toBeTruthy();

    form.querySelector('textarea[name="objective"]').value = "a better goal";
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await vi.waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "gateway_request",
        expect.objectContaining({
          path: "/api/v1/sessions/s1/goal",
          method: "PATCH",
          body: JSON.stringify({ objective: "a better goal" }),
        }),
      );
    });
  });
});
