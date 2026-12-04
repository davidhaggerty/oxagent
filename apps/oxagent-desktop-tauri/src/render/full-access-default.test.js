// Tests for the new-thread Full Access default (Settings → Advanced):
//   - `applyFullAccessDefault` persists the PREFERENCE only — it touches no
//     session, so switching it off can never disarm a thread that already
//     carries the pair.
//   - `armNewThreadFullAccess` writes the SAME per-session pair the composer
//     pill writes (both PATCH routes — no third write path) and re-derives the
//     pill from server truth; with the preference off it writes nothing.
//   - The thread-create handlers stamp a just-created thread when the
//     preference is on, and leave the create untouched when it is off.
//   - The Advanced card arms only through the consent modal (the grants list
//     the operator accepts for every future thread) and disarms immediately,
//     because clearing the preference changes no existing thread.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import { closeModal } from "../render.js";
import "../actions.js";
import { applyFullAccessDefault } from "../state/core.js";
import { armNewThreadFullAccess } from "../api.js";
import { settingsModal } from "./providers.js";
import { getFullAccess } from "../state.js";

function jsonResponse(body) {
  return { status: 200, body: JSON.stringify(body) };
}

/// Route the dial GETs at a scripted server-side pair and fold every PATCH into
/// it, so a derived pill reading true proves the writes landed (not just that
/// they were attempted).
function mockDials({ approval = null, sandbox = null } = {}) {
  const dials = {
    approval: { override: approval, configured: "prompt" },
    sandbox: { override: sandbox, configured: "non-main" },
  };
  invokeMock.mockImplementation((_cmd, opts) => {
    if (opts.method === "GET" && opts.path.endsWith("/approval-policy")) {
      return Promise.resolve(jsonResponse({
        approval_policy: dials.approval.override ?? null,
        configured_approval_policy: dials.approval.configured,
      }));
    }
    if (opts.method === "GET" && opts.path.endsWith("/sandbox")) {
      return Promise.resolve(jsonResponse({
        sandbox_mode: dials.sandbox.override ?? null,
        configured_sandbox_mode: dials.sandbox.configured,
      }));
    }
    if (opts.method === "PATCH") {
      const body = JSON.parse(opts.body);
      if ("approval_policy" in body) dials.approval.override = body.approval_policy;
      if ("sandbox_mode" in body) dials.sandbox.override = body.sandbox_mode;
      return Promise.resolve(jsonResponse({}));
    }
    return Promise.resolve(jsonResponse({}));
  });
  return dials;
}

const patches = () =>
  invokeMock.mock.calls
    .filter(([, opts]) => opts.method === "PATCH")
    .map(([, opts]) => ({ path: opts.path, body: JSON.parse(opts.body) }));

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
  state.toasts = [];
  state.fullAccess = {};
  state.approvalPolicies = {};
  state.selectedSessionId = null;
  state.info = { workspace: "/ws" };
  applyFullAccessDefault(false);
  localStorage.removeItem("oxagent.fullAccessDefault");
  invokeMock.mockResolvedValue(jsonResponse({}));
});

describe("applyFullAccessDefault — a preference, never session state", () => {
  it("persists on/off and mirrors the flag", () => {
    applyFullAccessDefault(true);
    expect(state.fullAccessDefault).toBe(true);
    expect(localStorage.getItem("oxagent.fullAccessDefault")).toBe("on");
    applyFullAccessDefault("off");
    expect(state.fullAccessDefault).toBe(false);
    expect(localStorage.getItem("oxagent.fullAccessDefault")).toBe("off");
  });
});

describe("armNewThreadFullAccess — the pill's own write pair, at create time", () => {
  it("writes nothing when the default is off", async () => {
    const armed = await armNewThreadFullAccess("s-new");
    expect(armed).toBe(false);
    expect(patches()).toHaveLength(0);
  });

  it("stamps unattended + full-access on the created thread and derives the pill", async () => {
    mockDials();
    applyFullAccessDefault(true);
    const armed = await armNewThreadFullAccess("s-new");
    expect(armed).toBe(true);
    const written = patches();
    expect(written).toHaveLength(2);
    expect(written.map((entry) => entry.path)).toContain("/api/v1/sessions/s-new/approval-policy");
    expect(written.map((entry) => entry.path)).toContain("/api/v1/sessions/s-new/sandbox");
    expect(written.map((entry) => entry.body)).toContainEqual({ approval_policy: "unattended" });
    expect(written.map((entry) => entry.body)).toContainEqual({ sandbox_mode: "full-access" });
    // Derived from server truth after the round-trip, not assumed.
    expect(getFullAccess("s-new")).toBe(true);
  });
});

describe("thread create stamps the new thread", () => {
  it("create-session arms the new thread when the default is on", async () => {
    mockDials();
    applyFullAccessDefault(true);
    invokeMock.mockImplementation((_cmd, opts) => {
      if (opts.method === "POST" && opts.path === "/api/v1/sessions") {
        return Promise.resolve(jsonResponse({ session_id: "s-new", created: true }));
      }
      if (opts.method === "PATCH") {
        const body = JSON.parse(opts.body);
        if ("approval_policy" in body) return Promise.resolve(jsonResponse({ approval_policy: body.approval_policy }));
        return Promise.resolve(jsonResponse({ sandbox_mode: body.sandbox_mode }));
      }
      if (opts.path.endsWith("/approval-policy")) {
        return Promise.resolve(jsonResponse({
          approval_policy: "unattended",
          configured_approval_policy: "prompt",
        }));
      }
      if (opts.path.endsWith("/sandbox")) {
        return Promise.resolve(jsonResponse({
          sandbox_mode: "full-access",
          configured_sandbox_mode: "non-main",
        }));
      }
      return Promise.resolve(jsonResponse({}));
    });

    const { clicks } = await import("../actions/sessions.js");
    clicks["create-session"]();
    await vi.waitFor(() => {
      expect(patches().length).toBe(2);
    });
    const written = patches();
    expect(written.map((entry) => entry.path)).toContain("/api/v1/sessions/s-new/approval-policy");
    expect(written.map((entry) => entry.path)).toContain("/api/v1/sessions/s-new/sandbox");
    expect(written.map((entry) => entry.body)).toContainEqual({ approval_policy: "unattended" });
    expect(written.map((entry) => entry.body)).toContainEqual({ sandbox_mode: "full-access" });
    expect(getFullAccess("s-new")).toBe(true);
  });

  it("create-session writes no override when the default is off", async () => {
    invokeMock.mockImplementation((_cmd, opts) => {
      if (opts.method === "POST" && opts.path === "/api/v1/sessions") {
        return Promise.resolve(jsonResponse({ session_id: "s-new", created: true }));
      }
      return Promise.resolve(jsonResponse({}));
    });

    const { clicks } = await import("../actions/sessions.js");
    clicks["create-session"]();
    await vi.waitFor(() => {
      expect(invokeMock.mock.calls.some(([, opts]) => opts.method === "POST")).toBe(true);
    });
    // Long enough for a stamp to have fired had the default been armed.
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(patches()).toHaveLength(0);
    expect(state.fullAccessDefault).toBe(false);
  });
});

describe("the Advanced card — consent to arm, one click to disarm", () => {
  it("renders the switch from the stored preference", () => {
    state.settingsTab = "advanced";
    settingsModal();
    const on = document.querySelector('[data-action="full-access-default"][data-enabled="on"]');
    const off = document.querySelector('[data-action="full-access-default"][data-enabled="off"]');
    expect(on).not.toBeNull();
    expect(off).not.toBeNull();
    expect(off.classList.contains("active")).toBe(true);
    expect(document.querySelector("#modalContent").textContent).toContain("New threads start in Full Access");
  });

  it("arming waits for the consent modal, then persists and re-renders the card", async () => {
    state.settingsTab = "advanced";
    settingsModal();
    const { clicks } = await import("../actions/shell.js");
    clicks["full-access-default"]({ target: { dataset: { enabled: "on" } } });

    // The consent is the moment of enablement: grants list up, nothing stored.
    const content = document.querySelector("#modalContent").textContent;
    expect(content).toContain("I understand — arm new threads");
    expect(content).toContain("unsandboxed on the host");
    expect(content).toContain("land gate");
    expect(localStorage.getItem("oxagent.fullAccessDefault")).not.toBe("on");

    const form = document.querySelector('#modal form[data-form="confirm"]');
    expect(form).not.toBeNull();
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await vi.waitFor(() => {
      expect(state.fullAccessDefault).toBe(true);
    });
    expect(localStorage.getItem("oxagent.fullAccessDefault")).toBe("on");
    // The Settings modal re-rendered onto the Advanced tab with On selected.
    const on = document.querySelector('[data-action="full-access-default"][data-enabled="on"]');
    expect(on?.classList.contains("active")).toBe(true);
  });

  it("disarming persists immediately — no consent, no session writes", async () => {
    applyFullAccessDefault(true);
    state.settingsTab = "advanced";
    settingsModal();
    const { clicks } = await import("../actions/shell.js");
    clicks["full-access-default"]({ target: { dataset: { enabled: "off" } } });
    expect(document.querySelector('#modal form[data-form="confirm"]')).toBeNull();
    expect(state.fullAccessDefault).toBe(false);
    expect(localStorage.getItem("oxagent.fullAccessDefault")).toBe("off");
    // Nothing server-side is touched: existing threads keep their own pair.
    expect(patches()).toHaveLength(0);
  });
});
