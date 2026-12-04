// Tests for the composer's Autonomous pill (render/composer.js):
//   - hidden until the autonomous mirror hydrates (never renders a guess),
//   - the summary is the toggle (icon button, aria state, set-autonomous)
//     and the popover holds the switch, the armed-but-inert note, and the
//     ordered roster editor,
//   - summary click semantics: closed popover → preventDefault + PATCH,
//     open popover → plain dismiss (no PATCH),
//   - the toggle PATCHes {autonomous: bool} and mirrors optimistically,
//   - roster add/remove/clear PATCH the whole ordered list ({roster} / null),
//   - a failed PATCH reverts the mirror and toasts.
// The pill is the per-session surface over oxagent.autonomous/oxagent.roster;
// the ladder order is the operator's click order, so edits write whole lists.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock, parse } from "../test/_harness.js";
import { autonomousPill, composerOverflowPill } from "./composer.js";
import { clicks } from "../actions/shell.js";

beforeEach(() => {
  invokeMock.mockReset();
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.autonomousModes = {};
  state.failoverRosters = {};
  state.providerConfig = {
    providers: [
      { agent_id: "primary", display_name: "Primary", role: "big" },
      { agent_id: "backup", display_name: "Backup", role: "big" },
    ],
  };
  state.toasts = [];
});

function pillNode() {
  return parse(autonomousPill("s1"));
}

function invokeCalls() {
  return invokeMock.mock.calls.filter((c) => c[0] === "gateway_request").map((c) => c[1]);
}

describe("autonomousPill render", () => {
  it("renders nothing until the mirror hydrates — never a guess", () => {
    expect(autonomousPill("s1")).toBe("");
  });

  it("renders the icon-toggle summary with the Off state and hides the roster editor", () => {
    state.autonomousModes.s1 = { value: false };
    const node = pillNode();
    const summary = node.querySelector("summary");
    expect(summary.dataset.action).toBe("set-autonomous");
    expect(summary.dataset.value).toBe("true");
    expect(summary.dataset.pressHold).toBeDefined();
    expect(summary.getAttribute("aria-label")).toBe("Autonomous: off");
    expect(summary.getAttribute("aria-haspopup")).toBe("menu");
    expect(node.querySelector("details.autonomous-pill").classList.contains("is-on")).toBe(false);
    const toggle = node.querySelector('.composer-menu-popover [data-action="set-autonomous"]');
    expect(toggle.textContent).toBe("Off");
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    expect(node.querySelector('[data-action="add-roster-entry"]')).toBeNull();
  });

  it("renders On — accent pill, armed switch, ordered roster, filtered adder, Clear", () => {
    state.autonomousModes.s1 = { value: true };
    state.failoverRosters.s1 = { value: ["primary"] };
    const node = pillNode();
    expect(node.querySelector("details.autonomous-pill").classList.contains("is-on")).toBe(true);
    expect(node.querySelector("summary").getAttribute("aria-label")).toBe("Autonomous: on");
    expect(node.querySelector("summary").dataset.value).toBe("false");
    const toggle = node.querySelector('.composer-menu-popover [data-action="set-autonomous"]');
    expect(toggle.textContent).toBe("On");
    expect(node.textContent).toContain("primary");
    expect(node.querySelector('[data-action="clear-roster"]')).not.toBeNull();
    const options = [...node.querySelectorAll('[data-action="add-roster-entry"] option')].map(
      (o) => o.value,
    );
    expect(options).toEqual(["", "backup"]);
    const remove = node.querySelector('[data-action="remove-roster-entry"]');
    expect(remove.dataset.index).toBe("0");
  });

  it("is gone from the ⋯ overflow — one surface, its own pill", () => {
    state.autonomousModes.s1 = { value: true };
    const overflow = parse(composerOverflowPill("s1"));
    expect(overflow.querySelector('[data-action="set-autonomous"]')).toBeNull();
    expect(overflow.querySelector('[data-action="add-roster-entry"]')).toBeNull();
  });
});

describe("summary click semantics (toggle vs dismiss)", () => {
  it("a click on the closed summary cancels the disclosure and PATCHes the flag", async () => {
    state.autonomousModes.s1 = { value: false };
    invokeMock.mockResolvedValue(
      JSON.stringify({ session_id: "s1", autonomous: true, previous: false }),
    );
    const summary = pillNode().querySelector("summary");
    const event = { preventDefault: vi.fn() };
    await clicks["set-autonomous"]({ target: summary, event });
    // The <details> must not open underneath the toggle.
    expect(event.preventDefault).toHaveBeenCalled();
    const call = invokeCalls().find((c) => c.path.includes("/autonomous"));
    expect(JSON.parse(call.body)).toEqual({ autonomous: true });
  });

  it("a click on the OPEN summary is a dismiss — no PATCH, native close runs", async () => {
    state.autonomousModes.s1 = { value: true };
    const node = pillNode().querySelector("details.autonomous-pill");
    node.open = true; // hold/right-click opened it (lib/press-hold.js)
    const event = { preventDefault: vi.fn() };
    await clicks["set-autonomous"]({ target: node.querySelector("summary"), event });
    expect(event.preventDefault).not.toHaveBeenCalled();
    expect(invokeCalls().filter((c) => c.path.includes("/autonomous"))).toHaveLength(0);
    expect(state.autonomousModes.s1.value).toBe(true);
  });

  it("the popover's own switch PATCHes without the summary dance", async () => {
    state.autonomousModes.s1 = { value: true };
    invokeMock.mockResolvedValue(
      JSON.stringify({ session_id: "s1", autonomous: false, previous: true }),
    );
    const toggle = pillNode().querySelector('.composer-menu-popover [data-action="set-autonomous"]');
    const event = { preventDefault: vi.fn() };
    await clicks["set-autonomous"]({ target: toggle, event });
    expect(event.preventDefault).not.toHaveBeenCalled();
    expect(JSON.parse(invokeCalls().at(-1).body)).toEqual({ autonomous: false });
  });
});

describe("the armed-but-inert warning", () => {
  // Arming the toggle arms the work driver, and that driver launches nothing
  // without a plan to work. Silence here is what made an "autonomous" thread
  // sit idle until the operator pressed Continue.
  it("says so when the worker has no plan to work", () => {
    state.autonomousModes.s1 = {
      value: true,
      work: { worker: { auto_run: true }, work_goal: null, open_items: 0 },
    };
    const text = pillNode().textContent;
    expect(text).toContain("no plan to work yet");
    expect(text).toContain("/goal");
  });

  it("says the plan has nothing open when a goal exists but no item is open", () => {
    state.autonomousModes.s1 = {
      value: true,
      work: { worker: { auto_run: true }, work_goal: "Ship it", open_items: 0 },
    };
    expect(pillNode().textContent).toContain("nothing open");
  });

  it("reports the open work when the plan has items", () => {
    state.autonomousModes.s1 = {
      value: true,
      work: { worker: { auto_run: true }, work_goal: "Ship it", open_items: 3 },
    };
    expect(pillNode().textContent).toContain("3 item(s) open");
  });

  it("stays quiet while the mirror carries no work facts — never a guess", () => {
    state.autonomousModes.s1 = { value: true };
    const text = pillNode().textContent;
    expect(text).not.toContain("no plan to work yet");
    expect(text).not.toContain("item(s) open");
  });

  it("says nothing about work while the mode is off", () => {
    state.autonomousModes.s1 = {
      value: false,
      work: { worker: { auto_run: false }, work_goal: null, open_items: 0 },
    };
    expect(pillNode().textContent).not.toContain("no plan to work yet");
  });
});

describe("autonomousPill actions", () => {
  it("set-autonomous PATCHes the flag and mirrors optimistically", async () => {
    state.autonomousModes.s1 = { value: false };
    invokeMock.mockResolvedValue(
      JSON.stringify({ session_id: "s1", autonomous: true, previous: false }),
    );
    await clicks["set-autonomous"]({ target: { dataset: { value: "true" } } });
    const call = invokeCalls().find((c) => c.path.includes("/autonomous"));
    expect(call.method).toBe("PATCH");
    expect(JSON.parse(call.body)).toEqual({ autonomous: true });
    expect(state.autonomousModes.s1).toEqual({ value: true, work: null });
  });

  it("keeps the work facts the PATCH echoes, so the popover can report them", async () => {
    state.autonomousModes.s1 = { value: false };
    invokeMock.mockResolvedValue(
      JSON.stringify({
        session_id: "s1",
        autonomous: true,
        previous: false,
        worker_auto_run: true,
        work: { worker: { auto_run: true }, work_goal: "Ship it", open_items: 2 },
      }),
    );
    await clicks["set-autonomous"]({ target: { dataset: { value: "true" } } });
    expect(state.autonomousModes.s1.work.work_goal).toBe("Ship it");
    expect(pillNode().textContent).toContain("2 item(s) open");
  });

  it("add-roster-entry appends in click order and PATCHes the whole list", async () => {
    state.autonomousModes.s1 = { value: true };
    state.failoverRosters.s1 = { value: ["primary"] };
    invokeMock.mockResolvedValue(
      JSON.stringify({ session_id: "s1", roster: ["primary", "backup"], previous: ["primary"] }),
    );
    await clicks["add-roster-entry"]({ target: { value: "backup" } });
    const call = invokeCalls().find((c) => c.path.includes("/roster"));
    expect(call.method).toBe("PATCH");
    expect(JSON.parse(call.body)).toEqual({ roster: ["primary", "backup"] });
    expect(state.failoverRosters.s1).toEqual({ value: ["primary", "backup"] });
  });

  it("remove-roster-entry drops by index and clear PATCHes null", async () => {
    state.failoverRosters.s1 = { value: ["primary", "backup"] };
    invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", roster: ["backup"] }));
    await clicks["remove-roster-entry"]({ target: { dataset: { index: "0" } } });
    expect(JSON.parse(invokeCalls().at(-1).body)).toEqual({ roster: ["backup"] });
    invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", roster: null }));
    await clicks["clear-roster"]();
    expect(JSON.parse(invokeCalls().at(-1).body)).toEqual({ roster: null });
    expect(state.failoverRosters.s1).toEqual({ value: [] });
  });

  it("a failed PATCH reverts the mirror and toasts", async () => {
    state.autonomousModes.s1 = { value: false };
    state.failoverRosters.s1 = { value: ["primary"] };
    invokeMock.mockRejectedValue(new Error("gateway down"));
    await clicks["add-roster-entry"]({ target: { value: "backup" } });
    expect(state.failoverRosters.s1).toEqual({ value: ["primary"] });
    expect(state.toasts.length).toBeGreaterThan(0);
  });
});
