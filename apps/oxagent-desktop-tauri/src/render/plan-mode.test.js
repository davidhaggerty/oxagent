// Tests for the plan-mode composer toggle and the plan-approval floater:
//   - `planModeToggle` is ARMED-ONLY: the idle entry is the `/plan` slash
//     command, and the amber pill renders exactly while plan mode is on,
//     emitting the `toggle-plan-mode` action + aria-pressed="true" (the way
//     out).
//   - `approvalFloater` (exercised via `chatTab`) renders the full proposed
//     plan (markdown) + an "Approve plan" button when the pending approval is a
//     plan approval (toolName === "plan"), and the command-preview body
//     otherwise.
// These lock the plan-mode UI contract so a refactor can't silently drop the
// plan branch or the armed toggle's active state.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../test/_harness.js";
import { planModeToggle, agentsPill } from "./swarm.js";
import { approvalFloater } from "./chat.js";
import { setPlanModeMirror, getPlanMode } from "../state.js";

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.planMode = {};
  state.agentsMode = {};
  state.pickerAuto = {};
  state.grugRosters = {};
  state.streaming = null;
});

describe("planModeToggle", () => {
  it("renders nothing while plan mode is off — /plan is the entry", () => {
    expect(planModeToggle("s1")).toBe("");
  });

  it("renders the active (amber) pill with the toggle action while armed", () => {
    setPlanModeMirror(true, "s1");
    expect(getPlanMode("s1")).toBe(true);
    const html = planModeToggle("s1");
    expect(html).toContain("toggle-plan-mode");
    expect(html).toContain(">Plan<");
    expect(html).toContain("is-active");
    expect(html).toContain('aria-pressed="true"');
    expect(html).toContain("/plan");
  });

  it("returns to nothing when the mirror is cleared", () => {
    setPlanModeMirror(true, "s1");
    setPlanModeMirror(false, "s1");
    expect(planModeToggle("s1")).toBe("");
    expect(getPlanMode("s1")).toBe(false);
  });

  it("returns empty when no session is selected", () => {
    state.selectedSessionId = null;
    expect(planModeToggle(null)).toBe("");
  });

  it("is distinct from the Grug pill (the delegation control)", () => {
    // Plan mode is orthogonal — enabling it must not change the Grug mode,
    // and the Grug pill must still render its two states independently.
    setPlanModeMirror(true, "s1");
    state.providerConfig = { providers: [{ agent_id: "planner", role: "big", max_iterations: 15 }] };
    const pill = agentsPill("s1");
    const items = [...parse(pill).querySelectorAll('[data-action="set-agents-mode"]')];
    expect(items.map((item) => item.dataset.value)).toEqual(["off", "on"]);
    expect(pill).not.toContain("toggle-plan-mode");
    expect(state.agentsMode.s1).toBeUndefined();
    // And the plan toggle must not echo the Agents-mode actions.
    const toggle = planModeToggle("s1");
    expect(toggle).not.toContain("set-agents-mode");
  });
});

describe("approvalFloater — plan approval", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
  });

  it("returns empty when there is no pending approval", () => {
    state.streaming = { sessionId: "s1", pendingApproval: null };
    expect(approvalFloater()).toBe("");
  });

  it("returns empty when the pending approval is on a different session", () => {
    state.streaming = {
      sessionId: "other",
      pendingApproval: { approvalId: "a1", toolName: "plan", reason: "p" },
    };
    expect(approvalFloater()).toBe("");
  });

  it("renders the full plan body + an 'Approve plan' button for a plan approval", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApproval: {
        approvalId: "a1",
        toolCallId: "plan-0",
        toolName: "plan",
        preview: "Refactor the auth module",
        reason: "## Goal\nRefactor auth.\n\n## Steps\n1. Extract token logic\n2. Add tests",
      },
    };
    const html = approvalFloater();
    // Plan branch: markdown body + summary label + plan modifier class.
    expect(html).toContain("approval-floater--plan");
    expect(html).toContain("approval-floater-plan-body");
    expect(html).toContain("Proposed plan");
    expect(html).toContain("Refactor the auth module");
    // The plan markdown is rendered (heading + list render to HTML tags).
    expect(html).toContain("Refactor auth.");
    expect(html).toContain("Extract token logic");
    // Approve label is plan-specific; deny stays generic.
    expect(html).toContain("Approve plan");
    expect(html).toContain(">Deny<");
    // The resolve action + approval id are wired.
    expect(html).toContain('data-action="resolve-oxloop"');
    expect(html).toContain('data-approval="a1"');
    expect(html).toContain('data-approved="true"');
  });

  it("renders an 'Allow plan mode' entry card when the agent asks to enter plan mode", () => {
    // enter_plan_mode's consent gate sends a SHORT reason (why the agent wants
    // to plan), not a full plan body. The floater must distinguish this from the
    // exit case: "Allow plan mode" verb, request framing, no markdown body.
    state.streaming = {
      sessionId: "s1",
      pendingApproval: {
        approvalId: "a3",
        toolCallId: "enter-plan-mode-0",
        toolName: "plan",
        preview: "Agent requested plan mode",
        reason: "Multi-file refactor — planning first will reduce rework",
      },
    };
    const html = approvalFloater();
    // Same plan surface (modifier class), but entry framing.
    expect(html).toContain("approval-floater--plan");
    expect(html).toContain("Plan mode request");
    expect(html).toContain("Allow plan mode");
    // The short rationale is echoed (not rendered as a markdown plan body).
    expect(html).toContain("Multi-file refactor");
    // NOT the exit framing.
    expect(html).not.toContain("Proposed plan");
    expect(html).not.toContain("Approve plan");
    // Resolve still wired the same way (approval-id-keyed).
    expect(html).toContain('data-approval="a3"');
  });

  it("renders the command preview body (not the plan body) for a command approval", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApproval: {
        approvalId: "a2",
        toolCallId: "c1",
        toolName: "process_exec",
        preview: "rm -rf /tmp/cache",
        reason: undefined,
      },
    };
    const html = approvalFloater();
    // Command path: no plan modifier, no plan body; the generic Approve label.
    expect(html).not.toContain("approval-floater--plan");
    expect(html).not.toContain("approval-floater-plan-body");
    expect(html).toContain("process_exec");
    expect(html).toContain("rm -rf /tmp/cache");
    expect(html).toContain(">Approve<");
    expect(html).not.toContain("Approve plan");
  });
});

describe("approvalFloater — file-write approvals carry the full patch", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
  });

  it("renders each operation's mode, path, and content from arguments_json", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApproval: {
        approvalId: "a4",
        toolCallId: "call-1",
        toolName: "workspace_patch",
        preview: "create hello.txt; update README.md",
        reason: undefined,
        argumentsJson: JSON.stringify({
          dry_run: false,
          operations: [
            { op: "create", path: "hello.txt", content: "hello world" },
            { op: "update", path: "README.md", old_text: "old line", new_text: "new line" },
            { op: "delete", path: "stale.txt" },
          ],
        }),
      },
    };
    const html = approvalFloater();
    expect(html).toContain("Will write:");
    expect(html).toContain("create hello.txt");
    expect(html).toContain("hello world");
    // Update ops show both sides labeled from/to.
    expect(html).toContain("update README.md");
    expect(html).toContain(">from<");
    expect(html).toContain("old line");
    expect(html).toContain(">to<");
    expect(html).toContain("new line");
    // Delete ops render the head only (no content block).
    expect(html).toContain("delete stale.txt");
    // Content is escaped, never raw.
    expect(html).not.toContain("<script>");
    // The preview one-liner + actions remain.
    expect(html).toContain("create hello.txt; update README.md");
    expect(html).toContain('data-approval="a4"');
  });

  it("stays a one-liner when the payload is absent or unparseable", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApproval: {
        approvalId: "a5",
        toolCallId: "call-2",
        toolName: "workspace_patch",
        preview: "create hello.txt",
        reason: undefined,
        argumentsJson: "not json{{{",
      },
    };
    const html = approvalFloater();
    expect(html).toContain("create hello.txt");
    expect(html).not.toContain("Will write:");
  });

  it("escapes operation content", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApproval: {
        approvalId: "a6",
        toolCallId: "call-3",
        toolName: "workspace_patch",
        preview: "create evil.txt",
        reason: undefined,
        argumentsJson: JSON.stringify({
          operations: [{ op: "create", path: "evil.txt", content: "<script>alert(1)</script>" }],
        }),
      },
    };
    const html = approvalFloater();
    expect(html).not.toContain("<script>alert(1)</script>");
    expect(html).toContain("&lt;script&gt;");
  });
});

describe("approvalFloater — question batches render one card per approval", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
  });

  it("renders every pending approval as its own card, each with its own resolve wiring", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApprovals: [
        {
          approvalId: "q1",
          toolCallId: "c1",
          toolName: "question",
          preview: "Approve moving the cache?",
          // The question tool packs "<question>\n 1. <opt>…" into reason; the
          // card renders the first line as the question.
          reason: "Approve moving the cache?",
        },
        {
          approvalId: "q2",
          toolCallId: "c2",
          toolName: "question",
          preview: "Approve the refactor order?",
          reason: "Approve the refactor order?",
        },
      ],
      pendingApproval: { approvalId: "q2", toolCallId: "c2", toolName: "question", preview: "Approve the refactor order?", reason: "Approve the refactor order?" },
    };
    const html = approvalFloater();
    // Two cards in the stack, both previews present.
    expect(html).toContain("approval-floater-stack");
    const cards = html.match(/class="approval-floater /g) || [];
    expect(cards.length).toBe(2);
    expect(html).toContain("Approve moving the cache?");
    expect(html).toContain("Approve the refactor order?");
    // Each card resolves its own approval id.
    expect(html).toContain('data-approval="q1"');
    expect(html).toContain('data-approval="q2"');
    // The 'question' tool gets the answer verbs (not plan verbs, not the
    // generic Approve/Deny pair — approving a question never fabricates an
    // answer; the card carries an input + option buttons instead).
    expect(html).toContain(">Send answer<");
    expect(html).toContain(">Decline<");
    expect(html).not.toContain(">Approve<");
  });

  it("renders a single card when only the singular mirror is set (back-compat)", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApprovals: [],
      pendingApproval: { approvalId: "a1", toolCallId: "c1", toolName: "process_exec", preview: "cargo check" },
    };
    const html = approvalFloater();
    const cards = html.match(/class="approval-floater /g) || [];
    expect(cards.length).toBe(1);
    expect(html).toContain("cargo check");
  });
});

describe("approvalFloater — network escalation badge", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
  });

  it("badges a command card whose arguments request network access", () => {
    // The server attaches the raw arguments json only when the agent asked
    // for connectivity (`network: true`); Approving opens the network, so the
    // card must say so above the command line.
    state.streaming = {
      sessionId: "s1",
      pendingApproval: {
        approvalId: "n1",
        toolCallId: "c1",
        toolName: "process_exec",
        preview: "npm install three",
        argumentsJson: JSON.stringify({ command: "npm", args: ["install", "three"], network: true }),
      },
    };
    const html = approvalFloater();
    expect(html).toContain("approval-floater-network");
    expect(html).toContain("Network access requested");
    expect(html).toContain("npm install three");
  });

  it("renders no network badge for an ordinary command approval", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApproval: {
        approvalId: "n2",
        toolCallId: "c2",
        toolName: "process_exec",
        preview: "cargo check",
        argumentsJson: null,
      },
    };
    const html = approvalFloater();
    expect(html).not.toContain("approval-floater-network");
    expect(html).toContain("cargo check");
  });
});
