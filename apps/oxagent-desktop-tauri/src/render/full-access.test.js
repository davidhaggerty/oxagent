// Tests for the Full Access desktop surface (F1 +):
//   - `deriveFullAccess` composes the mode strictly from the EFFECTIVE pair —
//     approval_policy = "unattended" AND sandbox_mode = "full-access" — never
//     from a stored mode flag, and never from either half alone.
//   - `permissionPill` carries the composed state on the composer (red glyph
// + Full Access label) — moved it there from the removed header
//     banner.
//   - `hydrateAccessMirrors` composes from the RAW gateway shapes, so the
//     displayed state matches server truth after an app relaunch.
//   - The permission ladder steps down coherently: a rung chosen while Full
//     Access is active clears BOTH dials before stamping the rung.
//   - `setFullAccess` writes BOTH overrides through the existing PATCH routes
//     (enable stamps unattended + full-access; disable clears both).
//   - The "Full Access…" action gates the writes behind the consent modal's
//     confirm button — no PATCH fires until "I understand — enable Full
//     Access" (or "Disable Full Access") is submitted.
//   - The granular Session Settings selects are untouched.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, modal, parse, invokeMock } from "../test/_harness.js";
import { closeModal, showModal, popPendingConfirm } from "../render.js";
import "../actions.js";
import { deriveFullAccess, getFullAccessState, setFullAccess, hydrateAccessMirrors } from "../api.js";
import { permissionPill } from "./composer.js";
import { chatHeader } from "./chat.js";
import { setFullAccessMirror, getFullAccess } from "../state.js";

function jsonResponse(body) {
  return { status: 200, body: JSON.stringify(body) };
}

// Route the two Full Access GETs (and capture PATCHes) against a scripted
// approval-policy / sandbox-mode state.
function mockDials({ approval, sandbox }) {
  invokeMock.mockImplementation((_cmd, opts) => {
    if (opts.method === "GET" && opts.path.endsWith("/approval-policy")) {
      return Promise.resolve(jsonResponse({
        approval_policy: approval.override ?? null,
        configured_approval_policy: approval.configured,
      }));
    }
    if (opts.method === "GET" && opts.path.endsWith("/sandbox")) {
      return Promise.resolve(jsonResponse({
        sandbox_mode: sandbox.override ?? null,
        configured_sandbox_mode: sandbox.configured,
      }));
    }
    return Promise.resolve(jsonResponse({}));
  });
}

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
  state.selectedSessionId = "s1";
  state.sessionSettings = null;
  state.toasts = [];
  state.fullAccess = {};
});

describe("deriveFullAccess — the exact effective pair, nothing less", () => {
  it("is active only when both dials compose", () => {
    expect(
      deriveFullAccess({
        approval_policy: { value: "unattended", default: "prompt" },
        sandbox_mode: { value: "full-access", default: "non-main" },
      }),
    ).toBe(true);
  });

  it("stays off when only one half is overridden", () => {
    // YOLO + sandboxed: legitimate half-mode, NOT Full Access.
    expect(
      deriveFullAccess({
        approval_policy: { value: "unattended", default: "prompt" },
        sandbox_mode: { value: null, default: "non-main" },
      }),
    ).toBe(false);
    // Host exec + Ask: the other half-mode, also NOT Full Access.
    expect(
      deriveFullAccess({
        approval_policy: { value: null, default: "prompt" },
        sandbox_mode: { value: "full-access", default: "non-main" },
      }),
    ).toBe(false);
  });

  it("reads effective values — configured defaults compose when no override exists", () => {
    expect(
      deriveFullAccess({
        approval_policy: { value: null, default: "unattended" },
        sandbox_mode: { value: null, default: "full-access" },
      }),
    ).toBe(true);
  });

  it("is off for missing entries or other values", () => {
    expect(deriveFullAccess({})).toBe(false);
    expect(deriveFullAccess(null)).toBe(false);
    expect(
      deriveFullAccess({
        approval_policy: { value: "workspace", default: "prompt" },
        sandbox_mode: { value: "full-access", default: "non-main" },
      }),
    ).toBe(false);
  });
});

describe("permissionPill — the composer carries the composed state", () => {
  it("reads Full Access: red glyph state + composed name when active", () => {
    setFullAccessMirror(true, "s1");
    const node = parse(permissionPill("s1"));
    expect(node.querySelector(".perm-pill--full")).not.toBeNull();
    expect(node.querySelector(".perm-shield.is-full")).not.toBeNull();
    // Icon-only summary: the composed state names itself in the aria-label;
    // the hover title carries the land-gate disclosure (Full Access keeps it).
    expect(node.querySelector(".perm-pill > summary").getAttribute("aria-label")).toBe("Permissions: Full Access");
    expect(node.querySelector(".perm-pill > summary").getAttribute("title")).toContain("land gate");
    // The rungs stay listed, but none reads selected while Full Access
    // covers them — the composed state is the selected posture.
    expect(node.querySelector('[data-action="set-approval-policy-pill"].is-selected')).toBeNull();
  });

  it("reads the rung when the composed state is off", () => {
    setFullAccessMirror(false, "s1");
    state.approvalPolicies = { s1: { value: "workspace", default: "prompt" } };
    const html = permissionPill("s1");
    expect(html).not.toContain("perm-pill--full");
    expect(html).toContain("Workspace");
  });
});

describe("hydrateAccessMirrors — session-open hydration composes from RAW shapes", () => {
  it("derives the composed state after a relaunch (both dials set server-side)", async () => {
    mockDials({
      approval: { override: "unattended", configured: "prompt" },
      sandbox: { override: "full-access", configured: "non-main" },
    });
    await hydrateAccessMirrors("s1");
    expect(getFullAccess("s1")).toBe(true);
    // The approval mirror's default comes from configured_approval_policy.
    expect(state.approvalPolicies?.s1).toEqual({ value: "unattended", default: "prompt" });
  });

  it("stays off when only the approval half is overridden", async () => {
    mockDials({
      approval: { override: "unattended", configured: "prompt" },
      sandbox: { override: null, configured: "non-main" },
    });
    await hydrateAccessMirrors("s1");
    expect(getFullAccess("s1")).toBe(false);
  });
});

describe("the permission ladder steps down out of Full Access", () => {
  it("choosing a rung while Full Access is active clears BOTH dials, then stamps the rung", async () => {
    setFullAccessMirror(true, "s1");
    state.approvalPolicies = { s1: { value: "unattended", default: "prompt" } };
    const dialState = { approval: "unattended", sandbox: "full-access" };
    invokeMock.mockImplementation((_cmd, opts) => {
      if (opts.method === "PATCH") {
        const body = JSON.parse(opts.body);
        if ("approval_policy" in body) dialState.approval = body.approval_policy;
        if ("sandbox_mode" in body) dialState.sandbox = body.sandbox_mode;
      }
      if (opts.method === "GET" && opts.path.endsWith("/approval-policy")) {
        return Promise.resolve(jsonResponse({ approval_policy: dialState.approval, configured_approval_policy: "prompt" }));
      }
      if (opts.method === "GET" && opts.path.endsWith("/sandbox")) {
        return Promise.resolve(jsonResponse({ sandbox_mode: dialState.sandbox, configured_sandbox_mode: "non-main" }));
      }
      return Promise.resolve(jsonResponse({}));
    });
    const { clicks } = await import("../actions/composer.js");
    // The handler reads only target.dataset — a detached node keeps the
    // harness DOM (and every test after this one) intact.
    await clicks["set-approval-policy-pill"]({ target: { dataset: { policy: "workspace" } } });
    const bodies = invokeMock.mock.calls.filter(([, opts]) => opts.method === "PATCH").map(([, opts]) => JSON.parse(opts.body));
    // Step DOWN = the disable path (both dials clear) + the chosen rung. A
    // lingering full-access sandbox override would silently re-compose Full
    // Access the next time the policy reached unattended.
    expect(bodies).toContainEqual({ approval_policy: null });
    expect(bodies).toContainEqual({ sandbox_mode: null });
    expect(bodies).toContainEqual({ approval_policy: "workspace" });
    expect(getFullAccess("s1")).toBe(false);
  });
});

describe("setFullAccess — both PATCHes, no third write path", () => {
  it("enable stamps unattended + full-access", async () => {
    invokeMock.mockResolvedValue(jsonResponse({}));
    await setFullAccess("s1", true);
    const patches = invokeMock.mock.calls.filter(([, opts]) => opts.method === "PATCH");
    expect(patches).toHaveLength(2);
    const paths = patches.map(([, opts]) => opts.path);
    expect(paths).toContain("/api/v1/sessions/s1/approval-policy");
    expect(paths).toContain("/api/v1/sessions/s1/sandbox");
    const bodies = patches.map(([, opts]) => JSON.parse(opts.body));
    expect(bodies).toContainEqual({ approval_policy: "unattended" });
    expect(bodies).toContainEqual({ sandbox_mode: "full-access" });
  });

  it("disable clears both overrides (cascade restores configured defaults)", async () => {
    invokeMock.mockResolvedValue(jsonResponse({}));
    await setFullAccess("s1", false);
    const patches = invokeMock.mock.calls.filter(([, opts]) => opts.method === "PATCH");
    expect(patches).toHaveLength(2);
    const bodies = patches.map(([, opts]) => JSON.parse(opts.body));
    expect(bodies).toContainEqual({ approval_policy: null });
    expect(bodies).toContainEqual({ sandbox_mode: null });
  });
});

describe("getFullAccessState — throws on a failed dial so the mirror survives", () => {
  it("derives active from the effective pair", async () => {
    mockDials({
      approval: { override: "unattended", configured: "prompt" },
      sandbox: { override: null, configured: "full-access" },
    });
    const st = await getFullAccessState("s1");
    expect(st.active).toBe(true);
  });

  it("throws when a dial GET fails (caller keeps its previous mirror)", async () => {
    invokeMock.mockImplementation((_cmd, opts) => {
      if (opts.path.endsWith("/approval-policy")) {
        return Promise.resolve({ status: 500, body: "boom" });
      }
      return Promise.resolve(jsonResponse({ sandbox_mode: "full-access", configured_sandbox_mode: "non-main" }));
    });
    await expect(getFullAccessState("s1")).rejects.toThrow();
  });
});

describe("the full-access action — consent gates the writes", () => {
  it("shows the grants + confirm button and does NOT PATCH before it is submitted", async () => {
    mockDials({
      approval: { override: null, configured: "prompt" },
      sandbox: { override: null, configured: "non-main" },
    });
    const { clicks } = await import("../actions/shell.js");
    await clicks["full-access"]();
    // The consent modal is up with the grants list and the exact button.
    const content = document.querySelector("#modalContent").textContent;
    expect(content).toContain("I understand — enable Full Access");
    expect(content).toContain("unsandboxed on the host");
    expect(content).toContain("s1");
    // The consent names the one standing stop and its opt-outs — the modal is
    // the only pre-enable disclosure of what Full Access does NOT turn off.
    expect(content).toContain("land gate");
    expect(content).toContain("allow_full_access_land");
    // And no write happened yet — the consent IS the moment of enablement.
    expect(invokeMock.mock.calls.filter(([, opts]) => opts.method === "PATCH")).toHaveLength(0);
  });

  it("enable path: submitting the confirm PATCHes both overrides and flips the pill", async () => {
    const dialState = {
      approval: { override: null, configured: "prompt" },
      sandbox: { override: null, configured: "non-main" },
    };
    invokeMock.mockImplementation((_cmd, opts) => {
      if (opts.method === "GET" && opts.path.endsWith("/approval-policy")) {
        return Promise.resolve(jsonResponse({
          approval_policy: dialState.approval.override ?? null,
          configured_approval_policy: dialState.approval.configured,
        }));
      }
      if (opts.method === "GET" && opts.path.endsWith("/sandbox")) {
        return Promise.resolve(jsonResponse({
          sandbox_mode: dialState.sandbox.override ?? null,
          configured_sandbox_mode: dialState.sandbox.configured,
        }));
      }
      if (opts.method === "PATCH") {
        const body = JSON.parse(opts.body);
        if ("approval_policy" in body) dialState.approval.override = body.approval_policy;
        if ("sandbox_mode" in body) dialState.sandbox.override = body.sandbox_mode;
        return Promise.resolve(jsonResponse({}));
      }
      return Promise.resolve(jsonResponse({}));
    });

    const { clicks } = await import("../actions/shell.js");
    await clicks["full-access"]();
    const form = document.querySelector('#modal form[data-form="confirm"]');
    expect(form).not.toBeNull();
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    // onConfirm is async — let the PATCHes + re-derive settle.
    await vi.waitFor(() => {
      expect(getFullAccess("s1")).toBe(true);
    });
    const patches = invokeMock.mock.calls.filter(([, opts]) => opts.method === "PATCH");
    expect(patches).toHaveLength(2);
    const bodies = patches.map(([, opts]) => JSON.parse(opts.body));
    expect(bodies).toContainEqual({ approval_policy: "unattended" });
    expect(bodies).toContainEqual({ sandbox_mode: "full-access" });
    // The pill mirror reflects server truth after the round-trip — the
    // COMPOSER pill carries it.
    expect(permissionPill("s1")).toContain("perm-pill--full");
  });

  it("disable path: an active session gets a disable modal that clears both", async () => {
    const dialState = {
      approval: { override: "unattended", configured: "prompt" },
      sandbox: { override: "full-access", configured: "non-main" },
    };
    invokeMock.mockImplementation((_cmd, opts) => {
      if (opts.method === "GET" && opts.path.endsWith("/approval-policy")) {
        return Promise.resolve(jsonResponse({
          approval_policy: dialState.approval.override ?? null,
          configured_approval_policy: dialState.approval.configured,
        }));
      }
      if (opts.method === "GET" && opts.path.endsWith("/sandbox")) {
        return Promise.resolve(jsonResponse({
          sandbox_mode: dialState.sandbox.override ?? null,
          configured_sandbox_mode: dialState.sandbox.configured,
        }));
      }
      if (opts.method === "PATCH") {
        const body = JSON.parse(opts.body);
        if ("approval_policy" in body) dialState.approval.override = body.approval_policy;
        if ("sandbox_mode" in body) dialState.sandbox.override = body.sandbox_mode;
        return Promise.resolve(jsonResponse({}));
      }
      return Promise.resolve(jsonResponse({}));
    });

    const { clicks } = await import("../actions/shell.js");
    await clicks["full-access"]();
    const content = document.querySelector("#modalContent").textContent;
    expect(content).toContain("Disable Full Access");
    expect(content).not.toContain("I understand — enable");
    const form = document.querySelector('#modal form[data-form="confirm"]');
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await vi.waitFor(() => {
      expect(getFullAccess("s1")).toBe(false);
    });
    const bodies = invokeMock.mock.calls
      .filter(([, opts]) => opts.method === "PATCH")
      .map(([, opts]) => JSON.parse(opts.body));
    expect(bodies).toContainEqual({ approval_policy: null });
    expect(bodies).toContainEqual({ sandbox_mode: null });
    expect(permissionPill("s1")).not.toContain("perm-pill--full");
  });
});

describe("granular Session Settings selects are unchanged", () => {
  it("keeps the two dials as selects with their exact option sets", async () => {
    const { SETTING_DEFS } = await import("./session-settings.js");
    const approval = SETTING_DEFS.find((def) => def.field === "approval_policy");
    const sandbox = SETTING_DEFS.find((def) => def.field === "sandbox_mode");
    expect(approval.options.map((opt) => opt.value)).toEqual([
      null, "prompt", "workspace", "unattended",
    ]);
    expect(sandbox.options.map((opt) => opt.value)).toEqual([
      null, "off", "non-main", "full-access",
    ]);
    // The master toggle is sugar over the same two PATCHes — no third field.
    expect(SETTING_DEFS.some((def) => def.field === "full_access")).toBe(false);
  });
});

describe("session-settings modal names the composed mode", () => {
  it("subtitle states the composed recipe once and names the one manager", async () => {
    const { sessionSettingsModal } = await import("./session-settings.js");
    state.sessionSettings = {};
    showModal(sessionSettingsModal());
    const content = document.querySelector("#modalContent").textContent;
    expect(content).toContain(
      "Full Access = approval Full auto + host sandbox together",
    );
    expect(content).toContain("The composer's permission pill — Full Access… — manages it in one place.");
    // The old jargon arithmetic is gone.
    expect(content).not.toContain("YOLO + Full access together");
    // popPendingConfirm parity: the settings modal isn't a confirm form.
    expect(popPendingConfirm()).toBeNull();
  });
});

describe("the header footprint (calm-by-default A3)", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "My Thread", message_count: 3 }];
    state.selectedSessionId = "s1";
    state.fleet = { agents: [{ agent_id: "gpt-4o", display_name: "GPT-4o", healthy: true }] };
    state.providerConfig = { providers: [] };
    state.info = { model: "gpt-4o" };
    state.streaming = null;
    state.fullAccess = {};
    state.todos = [];
    state.objective = null;
  });

  it("the header carries no Full Access banner — the composer pill owns the state", () => {
    setFullAccessMirror(true, "s1");
    const node = parse(chatHeader(state.sessions[0]));
    const titleRow = node.querySelector(".chat-title-row");
    expect(titleRow).not.toBeNull();
    expect(titleRow.querySelector(".chat-title")).not.toBeNull();
    expect(node.querySelector(".full-access-pill")).toBeNull();
  });

  it("the header folds to two heading rows — no meta row, pill consumes no grid row", () => {
    state.sessions = [{ session_id: "s1", title: "My Thread", message_count: 3, project_root: "/repo" }];
    setFullAccessMirror(true, "s1");
    const node = parse(chatHeader(state.sessions[0]));
    const heading = node.querySelector(".chat-heading");
    // Rows: the title row + the agent row. The old meta <p> is gone, and the
    // plan strip is absent (no objective/todos).
    expect(heading.querySelector("p.meta")).toBeNull();
    // Exactly two heading rows: title row (pill inline) + agent row.
    expect([...heading.children].map((el) => el.className)).toEqual([
      "chat-title-row",
      "agent-row",
    ]);
    // The workspace chip lives in the agent row now.
    expect(heading.querySelector(".agent-row .workspace-signal")).not.toBeNull();
  });

  it("the composer pill keeps the loudness contract: review action + Full Access label", () => {
    setFullAccessMirror(true, "s1");
    const pill = parse(permissionPill("s1"));
    const fullItem = pill.querySelector('[data-action="full-access"]');
    expect(fullItem).not.toBeNull();
    expect(fullItem.textContent).toContain("Full Access");
    expect(pill.querySelector(".perm-pill--full")).not.toBeNull();
  });
});
