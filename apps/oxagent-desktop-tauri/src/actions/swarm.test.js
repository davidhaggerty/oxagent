// The Agents pill's one handler (set-agents-mode) replaced three composer
// controls: it is both the delegation-surface write (Solo → surface "auto",
// Subagents → surface "on") and the mode exit. R33: switching the
// composer mode by keyboard dropped focus to <body> — the mode switch rebuilds
// the composer footer (the per-mode extras unmount) and morphdom's rebuild
// leaves nothing focused, so the operator's next Tab restarted from the
// document top. The handler lands on the composer after the switch; a live run
// keeps the confirm modal's own focus-restore handling.

import { beforeEach, describe, expect, it } from "vitest";
import { invokeMock, modal, state } from "../test/_harness.js";
// The document-level submit listener (which runs confirmModal's stashed
// onConfirm) lives in actions.js — import it for its side effect.
import "../actions.js";

beforeEach(() => {
  invokeMock.mockReset();
  state.selectedSessionId = "s1";
  state.swarm = null;
  state.router = null;
  state.agentsMode = {};
  state.pickerAuto = {};
  state.grugRosters = {};
  state.error = null;
  state.lastFailedOp = null;
  state.toasts = [];
  document.body.innerHTML = '<textarea data-input="draft"></textarea><button type="button" data-action="set-agents-mode" data-value="solo">Solo</button>';
});

const nextFrame = () => new Promise((resolve) => requestAnimationFrame(() => setTimeout(resolve, 0)));

// A pill item node carrying the mode it selects.
function modeTarget(value) {
  const button = document.createElement("button");
  button.dataset.value = value;
  return button;
}

// The confirm dialog's form lives in the harness's #modal, which the
// file-level beforeEach detaches from the document — a submit on a detached
// node never reaches the document-level listener. Re-attach it to confirm.
function confirmSwitch() {
  if (!modal.isConnected) document.body.appendChild(modal);
  modal.querySelector('form[data-form="confirm"]').dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
}

describe("set-agents-mode focus contract (R33)", () => {
  it("lands focus on the composer textarea after the immediate switch", async () => {
    const { clicks } = await import("./swarm.js");
    const { getAgentsMode, setAgentsMode } = await import("../state.js");
    // Arm a non-Off mode so the switch has somewhere to come back from.
    setAgentsMode("on", "s1");
    state.grugRosters = { s1: { surface: "on" } };
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ surface: "off" }) });
    document.activeElement?.blur?.();

    await clicks["set-agents-mode"]({ target: modeTarget("off") });
    await nextFrame();

    expect(getAgentsMode("s1")).toBe("off");
    expect(document.activeElement).toBe(document.querySelector('textarea[data-input="draft"]'));
  });

  it("does not steal focus behind the live-run confirm (the modal owns it)", async () => {
    const { clicks } = await import("./swarm.js");
    const { getAgentsMode, setAgentsMode } = await import("../state.js");
    setAgentsMode("on", "s1");
    state.swarm = { sessionId: "s1", status: "running", swarmRunId: "run-1", goal: "g", waves: {}, seq: 0 };
    document.activeElement?.blur?.();

    await clicks["set-agents-mode"]({ target: modeTarget("off") });
    await nextFrame();

    // The confirm modal is up, focus is NOT on the composer behind it, and
    // nothing was torn down — the switch is the confirm's to run.
    expect(modal.open).toBe(true);
    expect(document.activeElement).not.toBe(document.querySelector('textarea[data-input="draft"]'));
    expect(getAgentsMode("s1")).toBe("on");
    expect(state.swarm).not.toBeNull();
  });
});

describe("swarm child launch dials — consent flow", () => {
  beforeEach(() => {
    state.swarmChildSandbox = {};
    state.swarmApplyPolicy = {};
    // The file-level beforeEach wipes document.body, which detaches the modal
    // dialog — events on a detached node never bubble to the document-level
    // submit listener. Re-attach the same element the harness bound.
    if (!modal.isConnected) document.body.appendChild(modal);
  });

  // A select whose value happy-dom can actually hold (options must exist).
  const dial = (action, value) => {
    const select = document.createElement("select");
    select.dataset.action = action;
    for (const v of ["", "full-access", "agent", "manual"]) {
      const opt = document.createElement("option");
      opt.value = v;
      select.appendChild(opt);
    }
    select.value = value;
    return select;
  };

  it("arming full-access children requires the red consent before it persists", async () => {
    const { swarmChildSandboxChange } = await import("./swarm.js");
    const { swarmChildSandbox } = await import("../state/swarm.js");

    swarmChildSandboxChange(dial("swarm-child-sandbox", "full-access"));

    // Consent modal is up (content lives in the bound modal element — the
    // file-level beforeEach may have wiped the dialog out of the DOM);
    // nothing persisted yet.
    expect(modal.open).toBe(true);
    expect(modal.textContent).toContain("full access?");
    expect(modal.textContent).toContain("no Seatbelt/bubblewrap/Landlock");
    expect(swarmChildSandbox("s1")).toBe("");

    // Confirm arms it.
    modal.querySelector('form[data-form="confirm"]').dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    expect(swarmChildSandbox("s1")).toBe("full-access");
    expect(JSON.parse(localStorage.getItem("oxagent.swarmChildSandbox"))).toEqual({ s1: "full-access" });
  });

  it("disarming needs no consent and re-opens the settings modal; re-arming an armed session doesn't re-prompt", async () => {
    const { swarmChildSandboxChange } = await import("./swarm.js");
    const { swarmChildSandbox, setSwarmChildSandbox } = await import("../state/swarm.js");

    swarmChildSandboxChange(dial("swarm-child-sandbox", ""));
    expect(swarmChildSandbox("s1")).toBe("");
    // No consent stop — the Workers screen's re-render is what's showing.
    expect(modal.open).toBe(true);
    expect(modal.textContent).toContain("Workers");

    setSwarmChildSandbox("full-access", "s1");
    swarmChildSandboxChange(dial("swarm-child-sandbox", ""));
    expect(swarmChildSandbox("s1")).toBe("");
  });

  it("apply policy persists on change without a consent stop", async () => {
    const { swarmApplyPolicyChange } = await import("./swarm.js");
    const { swarmApplyPolicy } = await import("../state/swarm.js");
    swarmApplyPolicyChange(dial("swarm-apply-policy", "manual"));
    expect(swarmApplyPolicy("s1")).toBe("manual");
    swarmApplyPolicyChange(dial("swarm-apply-policy", "agent"));
    expect(swarmApplyPolicy("s1")).toBe("agent");
  });
});

describe("set-agents-mode — the Grug pill's delegation control", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ updated: true }) });
  });

  it("On stores the mode and PATCHes the delegation surface on", async () => {
    const { clicks } = await import("./swarm.js");
    const { grugSurface, getAgentsMode } = await import("../state.js");

    await clicks["set-agents-mode"]({ target: modeTarget("on") });

    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");
    expect(call).toBeTruthy();
    expect(call[1].path).toBe("/api/v1/sessions/s1/grug-roster");
    expect(call[1].method).toBe("PATCH");
    expect(JSON.parse(call[1].body)).toEqual({ roster: { surface: "on" } });
    expect(grugSurface("s1")).toBe("on");
    expect(getAgentsMode("s1")).toBe("on");
  });

  it("Off writes an explicit off — never auto — so a stale launch stamp loses", async () => {
    const { clicks } = await import("./swarm.js");
    const { grugSurface, getAgentsMode } = await import("../state.js");
    state.grugRosters = { s1: { surface: "on" } };

    await clicks["set-agents-mode"]({ target: modeTarget("off") });

    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");
    expect(JSON.parse(call[1].body)).toEqual({ roster: { surface: "off" } });
    expect(grugSurface("s1")).toBe("off");
    expect(getAgentsMode("s1")).toBe("off");

    // Already off the wire: Off is a pure mode write, no network.
    invokeMock.mockClear();
    await clicks["set-agents-mode"]({ target: modeTarget("off") });
    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "gateway_request")).toHaveLength(0);
  });

  it("the launch arm loads the launch data without moving the toggle or the surface", async () => {
    const { clicks } = await import("./swarm.js");
    const { getAgentsMode, getSwarmLaunchArmed } = await import("../state.js");

    await clicks["arm-swarm-launch"]();

    expect(getSwarmLaunchArmed("s1")).toBe(true);
    expect(getAgentsMode("s1")).toBe("off");
    const paths = invokeMock.mock.calls
      .filter(([cmd]) => cmd === "gateway_request")
      .map(([, opts]) => opts.path);
    // The launch bar appears next, so its data is pulled now: the gateway's
    // max_workers, the saved Crews, and the workspace's git probe.
    expect(paths).toContain("/api/v1/swarm-settings");
    expect(paths).toContain("/api/v1/swarm-presets");
    expect(paths).toContain("/api/v1/sessions/s1/git-status");
    // A deliberate launch is not a permission change — the surface and the
    // toggle stay exactly where the operator put them.
    expect(paths).not.toContain("/api/v1/sessions/s1/grug-roster");

    await clicks["disarm-swarm-launch"]();
    expect(getSwarmLaunchArmed("s1")).toBe(false);
  });

  it("keeps the stored roster when only the surface moves (merge PATCH)", async () => {
    const { clicks } = await import("./swarm.js");
    const { grugRosterMirror } = await import("../state.js");
    state.grugRosters = {
      s1: { surface: "auto", roster: { workers: ["flash"] } },
    };

    await clicks["set-agents-mode"]({ target: modeTarget("on") });

    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");
    const payload = JSON.parse(call[1].body);
    // The body carries ONLY the surface axis — the server merges, so the
    // saved workers survive.
    expect(payload.roster).toEqual({ surface: "on" });
    expect(grugRosterMirror("s1").roster.workers).toEqual(["flash"]);
  });

  it("restores the mirror and toasts on a failed PATCH", async () => {
    const { clicks } = await import("./swarm.js");
    const { grugSurface, getAgentsMode } = await import("../state.js");
    state.grugRosters = { s1: { surface: "auto", roster: null } };
    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ status: 500, body: JSON.stringify({ error: "boom" }) });

    await clicks["set-agents-mode"]({ target: modeTarget("on") });

    // A failed save must not leave a local pin that masks the gateway default.
    expect(getAgentsMode("s1")).toBe("off");
    expect(state.agentsMode.s1).toBeUndefined();
    expect(grugSurface("s1")).toBe("auto");
    expect(state.toasts.some((toast) => toast.message === "boom")).toBe(true);
  });

  it("ignores an unknown mode value without a network call", async () => {
    const { clicks } = await import("./swarm.js");
    const { getAgentsMode } = await import("../state.js");
    await clicks["set-agents-mode"]({ target: modeTarget("loud") });
    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "gateway_request")).toHaveLength(0);
    expect(getAgentsMode("s1")).toBe("off");
  });

  it("confirms before tearing down a live swarm, and applies only on confirm", async () => {
    const { clicks } = await import("./swarm.js");
    const { getAgentsMode, setAgentsMode } = await import("../state.js");
    setAgentsMode("on", "s1");
    state.swarm = { sessionId: "s1", status: "running", swarmRunId: "run-1", goal: "g", waves: {}, seq: 0 };

    await clicks["set-agents-mode"]({ target: modeTarget("off") });

    expect(modal.open).toBe(true);
    expect(modal.textContent).toContain("Turn Grug swarm off?");
    expect(modal.textContent).toContain("Stop swarm and switch");
    // Nothing applied yet — the live run is untouched and no cancel fired.
    expect(getAgentsMode("s1")).toBe("on");
    expect(state.swarm).not.toBeNull();
    expect(invokeMock.mock.calls.filter(([, opts]) => opts?.path?.includes("/cancel"))).toHaveLength(0);

    confirmSwitch();
    await nextFrame();

    const cancel = invokeMock.mock.calls.find(([, opts]) => opts?.path?.includes("/cancel"));
    expect(cancel[1].path).toBe("/api/v1/sessions/s1/swarm/runs/run-1/cancel");
    expect(getAgentsMode("s1")).toBe("off");
    expect(state.swarm).toBeNull();
  });

  it("confirms before tearing down a live Auto run", async () => {
    const { clicks } = await import("./swarm.js");
    const { getAgentsMode, setAgentsMode } = await import("../state.js");
    setAgentsMode("off", "s1");
    state.router = { sessionId: "s1", status: "running", routerRunId: "r1", seq: 0 };

    await clicks["set-agents-mode"]({ target: modeTarget("on") });

    expect(modal.open).toBe(true);
    expect(modal.textContent).toContain("Turn Grug swarm on?");
    expect(modal.textContent).toContain("Stop Auto and switch");
    expect(getAgentsMode("s1")).toBe("off");

    confirmSwitch();
    await nextFrame();

    const cancel = invokeMock.mock.calls.find(([, opts]) => opts?.path?.includes("/cancel"));
    expect(cancel[1].path).toBe("/api/v1/sessions/s1/router/runs/r1/cancel");
    expect(getAgentsMode("s1")).toBe("on");
    expect(state.router).toBeNull();
  });

  it("re-picking On while that swarm is live never prompts", async () => {
    const { clicks } = await import("./swarm.js");
    const { getAgentsMode, setAgentsMode } = await import("../state.js");
    setAgentsMode("on", "s1");
    state.swarm = { sessionId: "s1", status: "running", swarmRunId: "run-1", goal: "g", waves: {}, seq: 0 };

    await clicks["set-agents-mode"]({ target: modeTarget("on") });

    // Re-picking the state you are already in is the one live case that never
    // prompts: the confirm exists to guard against stopping your own run with
    // a switch.
    expect(modal.open).toBe(false);
    expect(getAgentsMode("s1")).toBe("on");
  });
});

describe("clear-picker-auto — the error banner's Stop Auto", () => {
  it("disarms the picker's Auto arm and drops the failed router state", async () => {
    const { clicks } = await import("./swarm.js");
    const { getPickerAuto, setPickerAuto } = await import("../state.js");
    // render/chat.js's inline error card renders
    // data-action="clear-picker-auto" while the picker's Auto arm is live; the
    // dispatch table is keyed by that same name.
    setPickerAuto(true, "s1");
    state.router = { sessionId: "s1", status: "failed", routerRunId: "r1", error: "boom", seq: 0 };
    state.selectedSessionId = "s1";

    clicks["clear-picker-auto"]();

    expect(getPickerAuto("s1")).toBe(false);
    expect(state.router).toBeNull();
    // The arm is in-memory only — nothing ever lands in localStorage.
    expect(localStorage.getItem("oxagent.pickerAuto")).toBeNull();
  });

  it("no-ops without a selected session", async () => {
    const { clicks } = await import("./swarm.js");
    const { getPickerAuto, setPickerAuto } = await import("../state.js");
    setPickerAuto(true, "s1");
    state.router = { sessionId: "s1", status: "failed", routerRunId: "r1", error: "boom", seq: 0 };
    state.selectedSessionId = null;

    clicks["clear-picker-auto"]();

    // The arm and the failed run are session-scoped: with no session there is
    // nothing to disarm and nothing to drop.
    expect(getPickerAuto("s1")).toBe(true);
    expect(state.router).not.toBeNull();
  });
});

describe("retry-swarm", () => {
  it("re-arms one launch on the session and relaunches the stored goal", async () => {
    const { clicks } = await import("./swarm.js");
    const { getAgentsMode, getSwarmLaunchArmed } = await import("../state.js");
    state.lastUserMessageBySession = {};
    state.swarm = { sessionId: "s1", status: "failed", goal: "decompose it", waves: {}, seq: 1 };

    clicks["retry-swarm"]();

    expect(getSwarmLaunchArmed("s1")).toBe(true);
    expect(getAgentsMode("s1")).toBe("on");
    expect(state.swarm.goal).toBe("decompose it");
    delete state.lastUserMessageBySession.s1;
    const launch = invokeMock.mock.calls.find(([, opts]) => opts?.path?.endsWith("/swarm"));
    expect(launch[1].method).toBe("POST");
    expect(JSON.parse(launch[1].body).goal).toBe("decompose it");
  });

  it("falls back to the session's last message and no-ops with neither", async () => {
    const { clicks } = await import("./swarm.js");
    state.swarm = null;
    state.lastUserMessageBySession = {};
    clicks["retry-swarm"]();
    expect(invokeMock.mock.calls.filter(([, opts]) => opts?.path?.endsWith("/swarm"))).toHaveLength(0);

    state.lastUserMessageBySession = { s1: "the earlier goal", s2: "another thread's goal" };
    clicks["retry-swarm"]();
    const launch = invokeMock.mock.calls.find(([, opts]) => opts?.path?.endsWith("/swarm"));
    expect(JSON.parse(launch[1].body).goal).toBe("the earlier goal");
  });
});

describe("stop-child (P3 per-child cancel)", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ status: 202, body: JSON.stringify({}) });
  });

  it("posts to the child session's oxloop cancel route", async () => {
    const { clicks } = await import("./swarm.js");
    const target = document.createElement("button");
    target.dataset.session = "11111111-1111-4111-8111-111111111111";
    await clicks["stop-child"]({ target });
    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");
    expect(call).toBeTruthy();
    expect(call[1].path).toBe("/api/v1/sessions/11111111-1111-4111-8111-111111111111/oxloop/cancel");
    expect(call[1].method).toBe("POST");
  });

  it("ignores a non-UUID session id without a network call", async () => {
    const { clicks } = await import("./swarm.js");
    const target = document.createElement("button");
    target.dataset.session = "not-a-uuid";
    await clicks["stop-child"]({ target });
    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "gateway_request")).toHaveLength(0);
  });
});

describe("reset-subagent-roster — the thread's pins back to the configured defaults", () => {
  it("clears the workers axis and drops the legacy local selection", async () => {
    const { clicks } = await import("./swarm.js");
    state.grugRosters = { s1: { surface: "on", roster: { workers: ["flash"], direct_writes: true } } };
    state.swarmWorkerRosters = { s1: ["flash"] };
    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ surface: "on" }) });

    await clicks["reset-subagent-roster"]({ target: document.createElement("button") });

    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");
    expect(call[1].path).toBe("/api/v1/sessions/s1/grug-roster");
    expect(call[1].method).toBe("PATCH");
    // An empty array is the documented per-axis clear: every other axis rides
    // untouched, so resetting pins never drops the surface or the arms.
    expect(JSON.parse(call[1].body)).toEqual({ roster: { workers: [] } });
    // The local fallback must not resurrect the pins the server just cleared.
    expect(state.swarmWorkerRosters.s1).toEqual([]);
  });
});

describe("toggle-subagent-model — the composer's roster picker", () => {
  const modelTarget = (agentId) => {
    const box = document.createElement("input");
    box.type = "checkbox";
    box.dataset.value = agentId;
    return box;
  };

  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ updated: true }) });
    state.providerConfig = {
      providers: [
        { agent_id: "glm", model: "glm-5.3", role: "big" },
        { agent_id: "flash", model: "deepseek-flash", role: "small" },
      ],
    };
  });

  it("adds a Big-marked profile to the session roster (a pick outranks roles)", async () => {
    const { clicks } = await import("./swarm.js");
    state.grugRosters = { s1: { surface: "on", roster: { workers: ["flash"] } } };

    await clicks["toggle-subagent-model"]({ target: modelTarget("glm") });

    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");
    expect(call[1].path).toBe("/api/v1/sessions/s1/grug-roster");
    expect(JSON.parse(call[1].body)).toEqual({ roster: { workers: ["flash", "glm"] } });
  });

  it("removes a pick and keeps the rest, sorted", async () => {
    const { clicks } = await import("./swarm.js");
    state.grugRosters = { s1: { surface: "on", roster: { workers: ["flash", "glm"] } } };

    await clicks["toggle-subagent-model"]({ target: modelTarget("flash") });

    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");
    expect(JSON.parse(call[1].body)).toEqual({ roster: { workers: ["glm"] } });
  });

  it("refuses to remove the last pick without a network call", async () => {
    const { clicks } = await import("./swarm.js");
    state.grugRosters = { s1: { surface: "on", roster: { workers: ["flash"] } } };
    const target = modelTarget("flash");
    target.checked = false;

    await clicks["toggle-subagent-model"]({ target });

    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "gateway_request")).toHaveLength(0);
    expect(target.checked).toBe(true);
    expect(state.toasts.some((toast) => toast.message.includes("at least one"))).toBe(true);
  });

  it("seeds from the effective roster when no server picks are stored", async () => {
    const { clicks } = await import("./swarm.js");
    state.grugRosters = { s1: { surface: "on", roster: null } };

    await clicks["toggle-subagent-model"]({ target: modelTarget("glm") });

    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");
    expect(JSON.parse(call[1].body)).toEqual({ roster: { workers: ["flash", "glm"] } });
  });
});

describe("toggle-grug-arm — the privileged-children arms", () => {
  const armTarget = (axis, checked) => {
    const box = document.createElement("input");
    box.type = "checkbox";
    box.dataset.value = axis;
    box.checked = checked;
    return box;
  };

  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ updated: true }) });
    state.providerConfig = {
      providers: [{ agent_id: "glm", model: "glm-5.3", role: "big" }],
    };
  });

  it("arms full-access children on the roster axis", async () => {
    const { clicks } = await import("./swarm.js");
    state.grugRosters = { s1: { surface: "on", roster: { workers: ["glm"] } } };

    await clicks["toggle-grug-arm"]({ target: armTarget("full_access_children", true) });

    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");
    expect(call[1].path).toBe("/api/v1/sessions/s1/grug-roster");
    expect(JSON.parse(call[1].body)).toEqual({ roster: { full_access_children: true } });
  });

  it("arms direct writes and disarms it symmetrically", async () => {
    const { clicks } = await import("./swarm.js");
    state.grugRosters = { s1: { surface: "on", roster: { direct_writes: true } } };

    await clicks["toggle-grug-arm"]({ target: armTarget("direct_writes", false) });

    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");
    expect(JSON.parse(call[1].body)).toEqual({ roster: { direct_writes: false } });
  });

  it("ignores an unknown axis without a network call", async () => {
    const { clicks } = await import("./swarm.js");
    await clicks["toggle-grug-arm"]({ target: armTarget("yolo", true) });
    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "gateway_request")).toHaveLength(0);
  });
});

describe("swarm-settings submit — the dials delegated waves read", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ roster: { workers: [], worker_count: 24 }, surface: "on" }),
    });
    state.swarmConfig = {
      max_workers: 64,
      default_workers: 3,
      child_channel: true,
      max_iterations: null,
    };
    state.swarmWorkerCounts = {};
  });

  it("raises the live slot bound without changing the selected count", async () => {
    const { submits } = await import("./swarm.js");
    const slots = { max: "64", value: "3" };
    const form = { elements: { max_workers: { value: "2049" } },
      parentElement: { querySelector: () => slots } };
    await submits["swarm-ceiling"]({ form });
    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "gateway_request")).toHaveLength(0);
    form.elements.max_workers.value = "1500";
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ max_workers: 1500 }) });
    await submits["swarm-ceiling"]({ form });
    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");
    expect(JSON.parse(call[1].body)).toEqual({ max_workers: 1500 });
    expect(slots).toEqual({ max: "1500", value: "3" });
    expect(state.swarmConfig.max_workers).toBe(1500);
  });

  function settingsForm({ workerCount = "24", maxIterations = "" } = {}) {
    return {
      elements: {
        worker_count: { value: workerCount },
        approval_policy: { value: "workspace" },
        child_channel: { checked: true },
        swarm_max_iterations: { value: maxIterations },
      },
      querySelectorAll(selector) {
        if (selector.startsWith('input[name="swarm-worker"]')) return [{ value: "grug" }];
        return [];
      },
      querySelector() {
        return null;
      },
    };
  }

  it("persists the worker slot count onto the session roster", async () => {
    const { submits } = await import("./swarm.js");
    await submits["swarm-settings"]({ form: settingsForm({ workerCount: "24" }) });
    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");
    expect(call[1].path).toBe("/api/v1/sessions/s1/grug-roster");
    expect(call[1].method).toBe("PATCH");
    expect(JSON.parse(call[1].body).roster.worker_count).toBe(24);
  });

  it("sends the 0 clear for max_iterations even before the settings cache loads", async () => {
    // A null cache must not make `want === have` (0 === 0) skip the PATCH:
    // the server's saved override would survive a 0 save.
    const { submits } = await import("./swarm.js");
    state.swarmConfig = null;
    await submits["swarm-settings"]({ form: settingsForm({ workerCount: "4", maxIterations: "0" }) });
    const settingsCall = invokeMock.mock.calls.find(
      ([cmd, opts]) => cmd === "gateway_request" && opts.path === "/api/v1/swarm-settings",
    );
    expect(settingsCall).toBeTruthy();
    expect(JSON.parse(settingsCall[1].body)).toEqual({ max_iterations: 0 });
  });
});
