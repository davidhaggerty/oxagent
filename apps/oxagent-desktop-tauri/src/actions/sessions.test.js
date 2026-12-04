import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invokeMock, modal, state, chat } from "../test/_harness.js";
import { popPendingConfirm } from "../render.js";

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue(null);
  state.error = null;
  if (modal.open) modal.close();
});

describe("create-session in-flight latch (e2e audit F6)", () => {
  // A click that looked like it timed out can still have dispatched; the
  // retry then minted a second empty thread. While a create POST + refresh is
  // in flight, further create clicks must bounce — exactly one POST.
  it("a second click while the create POST is in flight is ignored", async () => {
    const { clicks } = await import("./sessions.js");
    state.info = { workspace: "/ws" };
    state.selectedSessionId = null;
    invokeMock.mockReset();
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "gateway_request") {
        return new Promise((resolve) =>
          setTimeout(
            () =>
              resolve({
                status: 200,
                body: JSON.stringify({ session_id: "s-new", ok: true }),
              }),
            20,
          ),
        );
      }
      return Promise.resolve(null);
    });

    clicks["create-session"]();
    clicks["create-session"]();
    clicks["create-session"]();

    await new Promise((resolve) => setTimeout(resolve, 150));
    const posts = invokeMock.mock.calls.filter(
      ([cmd, args]) =>
        cmd === "gateway_request" &&
        String(args?.path || "") === "/api/v1/sessions" &&
        (args?.method || "GET") === "POST",
    );
    expect(posts).toHaveLength(1);

    // The latch released after the refresh settled — a later click works.
    await new Promise((resolve) => setTimeout(resolve, 50));
    clicks["create-session"]();
    await new Promise((resolve) => setTimeout(resolve, 150));
    const total = invokeMock.mock.calls.filter(
      ([cmd, args]) =>
        cmd === "gateway_request" &&
        String(args?.path || "") === "/api/v1/sessions" &&
        (args?.method || "GET") === "POST",
    );
    expect(total).toHaveLength(2);
  });

  it("a hung create POST times out, releases the latch, and names the timeout", async () => {
    // 2026-09-18: a degraded app instance wedged thread creation — the latch
    // stayed held while the gateway request hung, and the POSTs that DID
    // succeed minted orphaned empty threads. The create POST races a client
    // timeout: the rejection must surface through mutate (state.error) and
    // release the latch for a retry click.
    vi.useFakeTimers();
    try {
      const { clicks } = await import("./sessions.js");
      state.info = { workspace: "/ws" };
      state.selectedSessionId = null;
      invokeMock.mockReset();
      invokeMock.mockImplementation((cmd, args) => {
        if (cmd === "gateway_request" && String(args?.path || "") === "/api/v1/sessions") {
          return new Promise(() => {}); // never answers
        }
        return Promise.resolve(null);
      });

      clicks["create-session"]();
      await vi.advanceTimersByTimeAsync(15_000);
      expect(state.error).toContain("timed out");

      // The latch released with the rejection: a retry click fires a fresh
      // POST, which now succeeds end to end. The list GET serves the new row
      // so applySessionsList's not-in-list fallback cannot drop the
      // selection (a mock artifact, not product behavior).
      invokeMock.mockImplementation((cmd, args) => {
        const path = String(args?.path || "");
        if (cmd === "gateway_request" && path === "/api/v1/sessions") {
          if ((args?.method || "GET") === "POST") {
            return Promise.resolve({ status: 200, body: JSON.stringify({ session_id: "s-retry" }) });
          }
          return Promise.resolve({ status: 200, body: JSON.stringify({ sessions: [{ session_id: "s-retry" }] }) });
        }
        return Promise.resolve(null);
      });
      clicks["create-session"]();
      await vi.runAllTimersAsync();
      const posts = invokeMock.mock.calls.filter(
        ([cmd, args]) =>
          cmd === "gateway_request" &&
          String(args?.path || "") === "/api/v1/sessions" &&
          (args?.method || "GET") === "POST",
      );
      expect(posts).toHaveLength(2);
      expect(state.selectedSessionId).toBe("s-retry");
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("New Thread in Folder location", () => {  it("creates the path under the selected parent folder", async () => {
    const { projectModal, setProjectModalField } = await import("./sessions.js");
    projectModal({ defaultWorkspace: "/Users/me/Developer" });
    setProjectModalField("title", "My App");
    setProjectModalField("newFolderName", "my-app");

    expect(document.querySelector('[name="title"]').value).toBe("My App");
    expect(document.querySelector('[name="project_root"]').value).toBe("/Users/me/Developer/my-app");
    expect(document.querySelector('[name="create_project_root"]').value).toBe("true");
    expect(document.querySelector('[data-form="create-project"] button[type="submit"]').disabled).toBe(false);
  });

  it("lets the user replace the default with a chosen parent folder", async () => {
    const { clicks, projectModal, setProjectModalField } = await import("./sessions.js");
    invokeMock.mockResolvedValueOnce("/Users/me/Developer");
    projectModal({ defaultWorkspace: "/Users/me/.oxagent/workspaces" });

    await clicks["project-pick-parent"]();
    setProjectModalField("newFolderName", "chosen-project");

    expect(invokeMock).toHaveBeenCalledWith("pick_project_folder", {
      title: "Choose where to create the new project",
    });
    expect(document.querySelector('[name="project_root"]').value).toBe("/Users/me/Developer/chosen-project");
  });

  it("rejects names that can escape the chosen parent", async () => {
    const { projectModal, setProjectModalField } = await import("./sessions.js");
    projectModal({ defaultWorkspace: "/Users/me/Developer" });
    setProjectModalField("newFolderName", "../elsewhere");

    expect(document.querySelector('[name="project_root"]').value).toBe("");
    expect(document.querySelector(".project-path-error")).not.toBeNull();
    expect(document.querySelector('[data-form="create-project"] button[type="submit"]').disabled).toBe(true);
  });
});

describe("edit-message — guards against an active run", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.streaming = null;
    state.oxloop = null;
    state.editingMessageIndex = null;
    state.history = [{ role: "user", content: "hi" }];
  });

  it("bails when a gateway-driven run is active (would 409 otherwise)", async () => {
    state.oxloop = { run_id: "r1", status: "running" };
    const { clicks } = await import("./sessions.js");
    clicks["edit-message"]({ target: { dataset: { messageIndex: "0" } } });
    // The edit was rejected: editingMessageIndex stays null.
    expect(state.editingMessageIndex).toBeNull();
  });

  it("proceeds when no run is active", async () => {
    const { clicks } = await import("./sessions.js");
    clicks["edit-message"]({ target: { dataset: { messageIndex: "0" } } });
    expect(state.editingMessageIndex).toBe(0);
  });
});

describe("select-session — warns when leaving a session with an active run", () => {
  beforeEach(() => {
    state.selectedSessionId = "child1";
    state.streaming = null;
    state.oxloop = null;
    state.swarm = null;
    state.router = null;
    state.toasts = [];
  });

  it("toasts a background-run warning when switching away from a streaming session", async () => {
    state.streaming = { sessionId: "child1", status: "streaming", content: "" };
    const { clicks } = await import("./sessions.js");
    clicks["select-session"]({ target: { dataset: { session: "parent" } } });
    expect(state.selectedSessionId).toBe("parent");
    expect(state.toasts.some((t) => /still active/i.test(t.message))).toBe(true);
  });

  it("warns when switching away from a session with a live swarm", async () => {
    state.swarm = { sessionId: "child1", status: "running" };
    const { clicks } = await import("./sessions.js");
    clicks["select-session"]({ target: { dataset: { session: "parent" } } });
    expect(state.toasts.some((t) => /still active/i.test(t.message))).toBe(true);
  });

  it("warns when switching away from a session with an active router run", async () => {
    state.router = { sessionId: "child1", status: "running" };
    const { clicks } = await import("./sessions.js");
    clicks["select-session"]({ target: { dataset: { session: "parent" } } });
    expect(state.toasts.some((t) => /still active/i.test(t.message))).toBe(true);
  });

  it("does not warn when switching from an idle session", async () => {
    const { clicks } = await import("./sessions.js");
    clicks["select-session"]({ target: { dataset: { session: "parent" } } });
    expect(state.toasts.some((t) => /still active/i.test(t.message))).toBe(false);
  });
});

describe("session creation — warns when the thread being left has an active run", () => {
  beforeEach(() => {
    state.selectedSessionId = "child1";
    state.streaming = null;
    state.oxloop = null;
    state.swarm = null;
    state.router = null;
    state.toasts = [];
  });

  it("toasts before create-session selects the new thread over a live run", async () => {
    state.streaming = { sessionId: "child1", status: "streaming", content: "" };
    invokeMock.mockImplementation(() => Promise.resolve({ session_id: "new1" }));
    const { clicks } = await import("./sessions.js");
    // create-session is the click handler; the toast fires synchronously.
    clicks["create-session"]();
    expect(state.toasts.some((t) => /still active/i.test(t.message))).toBe(true);
  });

  it("does not toast when creating a thread from an idle session", async () => {
    invokeMock.mockImplementation(() => Promise.resolve({ session_id: "new1" }));
    const { clicks } = await import("./sessions.js");
    clicks["create-session"]();
    expect(state.toasts.some((t) => /still active/i.test(t.message))).toBe(false);
  });
});

describe("session creation — refreshes the sidebar thread list", () => {
  // The create-session / create-session-here / create-project refreshes must
  // re-fetch GET /api/v1/sessions alongside loadSession. Without the list
  // fetch, a brand-new thread stays invisible in the sidebar ("No threads
  // yet", count 0) until an unrelated refreshAll — reproduced live against a
  // real gateway.
  beforeEach(() => {
    state.selectedSessionId = null;
    state.sessions = [];
    state.streaming = null;
    state.oxloop = null;
    state.swarm = null;
    state.router = null;
    state.toasts = [];
    localStorage.clear();
  });

  // Flush the mutate(work, refresh) chain: work() and the refresh both await
  // gateway calls backed by the mocked invoke; vi.waitFor polls until the
  // list lands (or the assertion times out with the failure).
  it("create-session re-fetches the thread list so the new row appears", async () => {
    invokeMock
      .mockImplementationOnce(() => Promise.resolve(JSON.stringify({ session_id: "new1" })))
      .mockImplementationOnce(() => Promise.resolve(JSON.stringify({ sessions: [{ session_id: "new1", title: "New Thread" }], total: 1 })));
    const { clicks } = await import("./sessions.js");
    clicks["create-session"]();

    await vi.waitFor(() => expect(state.sessions).toEqual([{ session_id: "new1", title: "New Thread" }]));
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({ path: "/api/v1/sessions", method: "GET" }));
    expect(state.selectedSessionId).toBe("new1");
  });

  it("create-session-here re-fetches the thread list too", async () => {
    invokeMock
      .mockImplementationOnce(() => Promise.resolve(JSON.stringify({ session_id: "new2" })))
      .mockImplementationOnce(() => Promise.resolve(JSON.stringify({ sessions: [{ session_id: "new2", title: "New Thread" }], total: 1 })));
    const { clicks } = await import("./sessions.js");
    clicks["create-session-here"]({ target: { dataset: { projectRoot: "/tmp/proj" } } });

    await vi.waitFor(() => expect(state.sessions).toEqual([{ session_id: "new2", title: "New Thread" }]));
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({ path: "/api/v1/sessions", method: "GET" }));
  });

  it("create-session-here un-collapses the target group and names the project", async () => {
    // Creating into a COLLAPSED group looked like nothing happened — the row
    // rendered inside a hidden list. The reveal flow must expand the group,
    // then confirm where the thread landed with a project-named toast.
    state.collapsedProviderGroups = new Set(["project:/tmp/proj"]);
    state.pinnedProjects = new Set();
    invokeMock
      .mockImplementationOnce(() => Promise.resolve(JSON.stringify({ session_id: "new4" })))
      .mockImplementationOnce(() => Promise.resolve(JSON.stringify({ sessions: [{ session_id: "new4", title: "New Thread" }], total: 1 })));
    const { clicks } = await import("./sessions.js");
    clicks["create-session-here"]({ target: { dataset: { projectRoot: "/tmp/proj" } } });

    // The toast fires at the END of the reveal flow — waiting on it proves
    // the expansion below already ran.
    await vi.waitFor(() => expect(state.toasts.some((t) => t.message.includes("proj"))).toBe(true));
    expect(state.collapsedProviderGroups.has("project:/tmp/proj")).toBe(false);
    expect(state.selectedSessionId).toBe("new4");
  });

  it("create-project re-fetches the thread list on submit", async () => {
    invokeMock
      .mockImplementationOnce(() => Promise.resolve(JSON.stringify({ session_id: "new3" })))
      .mockImplementationOnce(() => Promise.resolve(JSON.stringify({ sessions: [{ session_id: "new3", title: "proj" }], total: 1 })));
    const { submits } = await import("./sessions.js");
    submits["create-project"]({ data: { project_root: "/tmp/proj", title: "proj" } });

    await vi.waitFor(() => expect(state.sessions).toEqual([{ session_id: "new3", title: "proj" }]));
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({ path: "/api/v1/sessions", method: "GET" }));
  });
});

describe("clear-conversation — the /clear slash command's desktop sibling", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.contextMenu = null;
    state.toasts = [];
  });

  // Drive the click → confirm modal → confirm → clear API call, returning the
  // gateway_request call args captured by invokeMock.
  async function clearAndCapture() {
    const { clicks } = await import("./sessions.js");
    clicks["clear-conversation"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });
    const onConfirm = popPendingConfirm();
    if (!onConfirm) throw new Error("confirm modal was not opened");
    onConfirm();
    // mutate(work, refresh) is async; let the microtask queue drain.
    await Promise.resolve();
    await Promise.resolve();
    return invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
  }

  it("clears the transcript through the session clear route", async () => {
    invokeMock.mockResolvedValue({ cleared: true, message: "Conversation cleared." });
    const call = await clearAndCapture();
    expect(call).toBeTruthy();
    expect(call[1].path).toBe("/api/v1/sessions/s1/clear");
    expect(call[1].method).toBe("POST");
  });

  it("confirms before clearing — the goal and settings survive by design", async () => {
    invokeMock.mockResolvedValue({ cleared: true, message: "Conversation cleared." });
    const { clicks } = await import("./sessions.js");
    clicks["clear-conversation"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });
    // The confirm copy makes the destructive-lite contract explicit: only the
    // transcript is removed, unlike Delete Thread.
    expect(document.querySelector("#modalContent").textContent).toContain("Clear conversation?");
    expect(document.querySelector("#modalContent").textContent).toContain("goal, session settings, and workspace state survive");
    const onConfirm = popPendingConfirm();
    expect(onConfirm).toBeTruthy();
    onConfirm();
    await Promise.resolve();
    await Promise.resolve();
  });
});

describe("resolve-oxloop — a question batch resolves one card at a time", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      pendingApprovals: [
        { approvalId: "q1", toolCallId: "c1", toolName: "question", preview: "Q1", reason: "q1" },
        { approvalId: "q2", toolCallId: "c2", toolName: "question", preview: "Q2", reason: "q2" },
      ],
      pendingApproval: { approvalId: "q2", toolCallId: "c2", toolName: "question", preview: "Q2", reason: "q2" },
      resolvingApproval: null,
    };
    state.toasts = [];
  });

  it("clears only the resolved card and keeps the rest of the batch", async () => {
    invokeMock.mockResolvedValue("{}");
    const { clicks } = await import("./sessions.js");
    clicks["resolve-oxloop"]({ target: { dataset: { approved: "true", approval: "q1" } }, sessionId: "s1" });

    expect(state.streaming.pendingApprovals).toHaveLength(1);
    expect(state.streaming.pendingApprovals[0].approvalId).toBe("q2");
    expect(state.streaming.pendingApproval.approvalId).toBe("q2");
    expect(state.streaming.resolvingApproval).toEqual({ approvalId: "q1", approved: true });
    // The gateway resolve targets the resolved id only.
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ path: "/api/v1/sessions/s1/oxloop/approvals/q1", method: "POST" }),
    );
  });

  it("approve & unattended carries escalate and rehydrates the access mirrors", async () => {
    invokeMock.mockResolvedValue("{}");
    const { clicks } = await import("./sessions.js");
    clicks["resolve-oxloop"]({
      target: { dataset: { approved: "true", approval: "q1", escalate: "unattended" } },
      sessionId: "s1",
    });
    await Promise.resolve();
    await Promise.resolve();

    const resolve = invokeMock.mock.calls.find(
      ([, args]) => args.path === "/api/v1/sessions/s1/oxloop/approvals/q1",
    );
    expect(resolve).toBeTruthy();
    const sent = typeof resolve[1].body === "string" ? JSON.parse(resolve[1].body) : resolve[1].body;
    expect(sent).toEqual({ approved: true, resolved_by: "operator", escalate: "unattended" });

    // The escalation changed the session's approval-policy override, so the
    // permission pill and Full Access mirror re-derive from server truth —
    // the two GETs hydrateAccessMirrors issues.
    const mirrorPaths = invokeMock.mock.calls
      .map(([, args]) => args.path)
      .filter((path) => path.includes("approval-policy") || path.endsWith("/sandbox"));
    expect(mirrorPaths).toEqual([
      "/api/v1/sessions/s1/approval-policy",
      "/api/v1/sessions/s1/sandbox",
    ]);
  });

  it("clears the last card to null when the batch is exhausted", async () => {
    invokeMock.mockResolvedValue("{}");
    const { clicks } = await import("./sessions.js");
    clicks["resolve-oxloop"]({ target: { dataset: { approved: "false", approval: "q1" } }, sessionId: "s1" });
    clicks["resolve-oxloop"]({ target: { dataset: { approved: "false", approval: "q2" } }, sessionId: "s1" });

    expect(state.streaming.pendingApprovals).toHaveLength(0);
    expect(state.streaming.pendingApproval).toBeNull();
  });
});

describe("resolve-oxloop — the wire carries the operator's actual answer", () => {
  // The old handler posted a hard-coded resolved_by:"tauri" on every resolve.
  // For a question approval the backend reads resolved_by back as the
  // operator's free-text answer, so that fabricated "Operator answered:
  // tauri" into the model's context AND the transcript. The handler must send
  // the typed/chosen answer for questions and a truthful actor otherwise.
  function floaterCard(approval) {
    const card = document.createElement("div");
    card.className = "approval-floater";
    card.innerHTML = `
      <div class="approval-floater-body">
        <input type="text" data-question-answer value="${approval.input ?? ""}">
      </div>
      <div class="approval-floater-actions">
        <button type="button" class="primary" data-action="resolve-oxloop" data-approval="${approval.approvalId}" data-approved="true">Send answer</button>
      </div>`;
    document.body.appendChild(card);
    return card;
  }

  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      pendingApprovals: [],
      pendingApproval: null,
      resolvingApproval: null,
    };
    state.toasts = [];
  });

  afterEach(() => {
    document.querySelectorAll(".approval-floater").forEach((el) => el.remove());
  });

  it("sends the typed answer as resolved_by on a question approval", async () => {
    invokeMock.mockResolvedValue("{}");
    const { clicks } = await import("./sessions.js");
    const card = floaterCard({ approvalId: "q1", input: "Use SQLite" });
    const button = card.querySelector('button[data-action="resolve-oxloop"]');

    clicks["resolve-oxloop"]({ target: button, sessionId: "s1" });

    await Promise.resolve();
    const call = invokeMock.mock.calls.find((c) => c[1]?.path?.includes("approvals/q1"));
    expect(call).toBeTruthy();
    expect(JSON.parse(call[1].body)).toEqual({ approved: true, resolved_by: "Use SQLite" });
    expect(state.toasts.some((t) => /Answer sent/.test(t.message))).toBe(true);
  });

  it("sends a chosen option verbatim when an option button resolves", async () => {
    invokeMock.mockResolvedValue("{}");
    const { clicks } = await import("./sessions.js");
    const card = floaterCard({ approvalId: "q2", input: "typed but ignored" });
    const option = document.createElement("button");
    option.className = "approval-question-option";
    option.dataset.action = "resolve-oxloop";
    option.dataset.approval = "q2";
    option.dataset.approved = "true";
    option.dataset.answer = "PostgreSQL";
    card.querySelector(".approval-floater-actions").appendChild(option);

    clicks["resolve-oxloop"]({ target: option, sessionId: "s1" });

    await Promise.resolve();
    const call = invokeMock.mock.calls.find((c) => c[1]?.path?.includes("approvals/q2"));
    expect(JSON.parse(call[1].body)).toEqual({ approved: true, resolved_by: "PostgreSQL" });
  });

  it("sends an explicit empty answer when the operator approves without typing", async () => {
    // Empty is honest ("Operator approved." on the wire) — the fabrication was
    // a non-empty label the operator never wrote.
    invokeMock.mockResolvedValue("{}");
    const { clicks } = await import("./sessions.js");
    const card = floaterCard({ approvalId: "q3", input: "   " });
    const button = card.querySelector('button[data-action="resolve-oxloop"]');

    clicks["resolve-oxloop"]({ target: button, sessionId: "s1" });

    await Promise.resolve();
    const call = invokeMock.mock.calls.find((c) => c[1]?.path?.includes("approvals/q3"));
    expect(JSON.parse(call[1].body)).toEqual({ approved: true, resolved_by: "" });
  });

  it("records a truthful actor (not 'tauri') on shell and plan resolves", async () => {
    invokeMock.mockResolvedValue("{}");
    const { clicks } = await import("./sessions.js");
    clicks["resolve-oxloop"]({ target: { dataset: { approved: "true", approval: "sh1" } }, sessionId: "s1" });

    await Promise.resolve();
    const call = invokeMock.mock.calls.find((c) => c[1]?.path?.includes("approvals/sh1"));
    const body = JSON.parse(call[1].body);
    expect(body.resolved_by).toBe("operator");
    expect(body.resolved_by).not.toBe("tauri");
  });
});

describe("consults — the /consult slash command's desktop sibling", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.toasts = [];
    if (modal.open) modal.close();
  });

  it("opens the consult list through the session consults route", async () => {
    // The Tauri proxy returns a JSON string — resolve with one, like the
    // create-session tests.
    invokeMock.mockResolvedValue(JSON.stringify({
      session_id: "s1",
      consults: [
        {
          run_id: "run-c1",
          session_id: "child-1",
          status: "completed",
          started_at: "2026-08-13T15:30:00Z",
          model: "deepseek-v4",
          selected_agent: "deepseek-v4",
          prompt_tokens: 1200,
          completion_tokens: 300,
          total_tokens: 1500,
          final_response: "Use jittered backoff.",
        },
      ],
      turn_budget: null,
    }));
    const { clicks } = await import("./sessions.js");
    clicks["consults"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });

    // The action opens a loading modal, then swaps in the fetched list — wait
    // for the rendered content, not the open flag (which the loading modal
    // already satisfies).
    await vi.waitFor(() => expect(document.querySelector("#modalContent").textContent).toContain("Big Brain deepseek-v4"));
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ path: "/api/v1/sessions/s1/consults", method: "GET" }),
    );
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalContent").textContent).toContain("Use jittered backoff.");
  });

  it("falls back to a toast on failure instead of a dead modal", async () => {
    invokeMock.mockRejectedValue(new Error("gateway down"));
    const { clicks } = await import("./sessions.js");
    clicks["consults"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });

    await vi.waitFor(() => expect(modal.open).toBe(false));
    expect(state.toasts.some((t) => /Couldn't load consults/i.test(t.message))).toBe(true);
  });
});

describe("scheduled-tasks — the gateway /schedules routes' desktop sibling", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.toasts = [];
    if (modal.open) modal.close();
  });

  const schedulesPayload = (schedules) =>
    JSON.stringify({ session_id: "s1", schedules });

  it("opens the schedule list through the session schedules route", async () => {
    invokeMock.mockResolvedValue(schedulesPayload([
      { id: "sch-1", title: "Standup", prompt: "p", schedule: "30 8 * * mon-fri", delivery: "task", enabled: true, next_run_at: null, last_run_at: null, created_at: "2026-08-13T10:00:00Z", updated_at: "2026-08-13T10:00:00Z" },
    ]));
    const { clicks } = await import("./sessions.js");
    clicks["scheduled-tasks"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });

    await vi.waitFor(() => expect(document.querySelector("#modalContent").textContent).toContain("Standup"));
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ path: "/api/v1/sessions/s1/schedules", method: "GET" }),
    );
    expect(modal.open).toBe(true);
  });

  it("falls back to a toast on failure instead of a dead modal", async () => {
    invokeMock.mockRejectedValue(new Error("gateway down"));
    const { clicks } = await import("./sessions.js");
    clicks["scheduled-tasks"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });

    await vi.waitFor(() => expect(modal.open).toBe(false));
    expect(state.toasts.some((t) => /Couldn't load scheduled tasks/i.test(t.message))).toBe(true);
  });

  it("creates a schedule through POST and re-renders the list", async () => {
    invokeMock.mockResolvedValue(schedulesPayload([
      { id: "sch-new", title: "Standup", prompt: "Summarize.", schedule: "30 8 * * mon-fri", delivery: "task", enabled: true, next_run_at: null, last_run_at: null, created_at: "2026-08-13T10:00:00Z", updated_at: "2026-08-13T10:00:00Z" },
    ]));
    const { submits } = await import("./sessions.js");
    submits["schedule-create"]({
      data: { session_id: "s1", title: "Standup", prompt: "Summarize.", schedule: "30 8 * * mon-fri", delivery: "task" },
      id: "s1",
    });

    await vi.waitFor(() => expect(document.querySelector("#modalContent").textContent).toContain("Standup"));
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({
        path: "/api/v1/sessions/s1/schedules",
        method: "POST",
        body: JSON.stringify({ title: "Standup", prompt: "Summarize.", schedule: "30 8 * * mon-fri", delivery: "task" }),
      }),
    );
  });

  it("toggles a schedule through PATCH { enabled } and re-renders", async () => {
    invokeMock.mockResolvedValue(schedulesPayload([
      { id: "sch-1", title: "Standup", prompt: "p", schedule: "30 8 * * mon-fri", delivery: "task", enabled: false, next_run_at: null, last_run_at: null, created_at: "2026-08-13T10:00:00Z", updated_at: "2026-08-13T10:00:00Z" },
    ]));
    const { clicks } = await import("./sessions.js");
    clicks["schedule-toggle"]({ target: { dataset: { session: "s1", schedule: "sch-1", enabled: "true" } } });

    await vi.waitFor(() => expect(document.querySelector("#modalContent").textContent).toContain("disabled"));
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ path: "/api/v1/sessions/s1/schedules/sch-1", method: "PATCH", body: JSON.stringify({ enabled: false }) }),
    );
  });

  it("confirms before deleting, then DELETEs and re-renders", async () => {
    invokeMock.mockResolvedValue(schedulesPayload([]));
    const { clicks } = await import("./sessions.js");
    clicks["schedule-delete"]({ target: { dataset: { session: "s1", schedule: "sch-1" } } });

    // The confirm modal blocks; the DELETE fires only after confirmation.
    await vi.waitFor(() => expect(document.querySelector("#modalContent").textContent).toContain("Delete schedule?"));
    expect(invokeMock).not.toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ method: "DELETE" }),
    );
    popPendingConfirm()();
    await vi.waitFor(() => expect(document.querySelector("#modalContent").textContent).toContain("No scheduled tasks"));
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ path: "/api/v1/sessions/s1/schedules/sch-1", method: "DELETE" }),
    );
  });
});

describe("inbox — the work-state inbox read + dismiss route's desktop sibling", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.toasts = [];
    if (modal.open) modal.close();
  });

  it("opens the inbox through the session work-state route", async () => {
    invokeMock.mockResolvedValue(JSON.stringify({
      session_id: "s1",
      work: { inbox: [
        { id: "in-1", message: "Summarize the week.", source: "runtime_schedule", status: "pending", created_at: "2026-08-13T08:30:00Z", processed_at: null },
      ] },
    }));
    const { clicks } = await import("./sessions.js");
    clicks["inbox"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });

    await vi.waitFor(() => expect(document.querySelector("#modalContent").textContent).toContain("Summarize the week."));
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ path: "/api/v1/sessions/s1/work", method: "GET" }),
    );
    expect(modal.open).toBe(true);
  });

  it("falls back to a toast on failure instead of a dead modal", async () => {
    invokeMock.mockRejectedValue(new Error("gateway down"));
    const { clicks } = await import("./sessions.js");
    clicks["inbox"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });

    await vi.waitFor(() => expect(modal.open).toBe(false));
    expect(state.toasts.some((t) => /Couldn't load the inbox/i.test(t.message))).toBe(true);
  });

  it("confirms before dismissing, then DELETEs and re-renders the list", async () => {
    invokeMock.mockResolvedValue(JSON.stringify({
      session_id: "s1",
      item_id: "in-1",
      deleted: true,
      inbox: [],
    }));
    const { clicks } = await import("./sessions.js");
    clicks["inbox-dismiss"]({ target: { dataset: { session: "s1", item: "in-1" } } });

    await vi.waitFor(() => expect(document.querySelector("#modalContent").textContent).toContain("Remove inbox item?"));
    expect(invokeMock).not.toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ method: "DELETE" }),
    );
    popPendingConfirm()();
    await vi.waitFor(() => expect(document.querySelector("#modalContent").textContent).toContain("No inbox messages"));
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ path: "/api/v1/sessions/s1/inbox/in-1", method: "DELETE" }),
    );
  });
});

describe("fork-session — the /sessions/:id/fork desktop sibling", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.sessions = [];
    state.streaming = null;
    state.oxloop = null;
    state.swarm = null;
    state.router = null;
    state.toasts = [];
    localStorage.clear();
  });

  it("forks the thread, switches to the new session, and cites the source in the toast", async () => {
    invokeMock
      .mockImplementationOnce(() =>
        Promise.resolve(JSON.stringify({ session_id: "session-fork-1", title: "Thread (fork)", messages_copied: 3, messages_trimmed: 1, forked_from: "s1", forked_from_title: "Thread" })),
      )
      .mockImplementationOnce(() =>
        Promise.resolve(JSON.stringify({ sessions: [{ session_id: "session-fork-1", title: "Thread (fork)" }], total: 1 })),
      );
    const { clicks } = await import("./sessions.js");
    clicks["fork-session"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });

    await vi.waitFor(() => expect(state.selectedSessionId).toBe("session-fork-1"));
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ path: "/api/v1/sessions/s1/fork", method: "POST" }),
    );
    expect(localStorage.getItem("oxagent.selectedSession")).toBe("session-fork-1");
    expect(state.toasts.some((t) => /Thread forked/.test(t.message))).toBe(true);
    // Lineage: the toast cites the source thread by its fork-time title.
    expect(state.toasts.some((t) => /from “Thread”/.test(t.message))).toBe(true);
    expect(state.toasts.some((t) => /1 interrupted message\(s\) trimmed/.test(t.message))).toBe(true);
  });

  it("surfaces the error and keeps the current thread when the fork fails", async () => {
    localStorage.setItem("oxagent.selectedSession", "s1");
    invokeMock.mockRejectedValue(new Error("gateway down"));
    const { clicks } = await import("./sessions.js");
    clicks["fork-session"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });

    await vi.waitFor(() => expect(state.error).toMatch(/gateway down/));
    expect(state.selectedSessionId).toBe("s1");
    // The stored selection is untouched by the failed fork.
    expect(localStorage.getItem("oxagent.selectedSession")).toBe("s1");
  });
});

describe("export-session — the /sessions/:id/export desktop sibling", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.toasts = [];
    // jsdom has no blob URL factory; stub the download plumbing.
    URL.createObjectURL = vi.fn(() => "blob:mock");
    URL.revokeObjectURL = vi.fn();
    HTMLAnchorElement.prototype.click = vi.fn();
  });

  it("fetches the export and saves it as a client-side download", async () => {
    invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", message_count: 1, messages: [] }));
    const { clicks } = await import("./sessions.js");
    clicks["export-session"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });

    await vi.waitFor(() => expect(HTMLAnchorElement.prototype.click).toHaveBeenCalled());
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ path: "/api/v1/sessions/s1/export", method: "GET" }),
    );
    // The anchor is removed right after the click (by design); the click spy
    // + the toast are the download proof.
    expect(state.toasts.some((t) => /Session exported/i.test(t.message))).toBe(true);
  });

  it("falls back to a toast on failure", async () => {
    invokeMock.mockRejectedValue(new Error("gateway down"));
    const { clicks } = await import("./sessions.js");
    clicks["export-session"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });

    await vi.waitFor(() => expect(state.toasts.some((t) => /Couldn't export session/i.test(t.message))).toBe(true));
    expect(HTMLAnchorElement.prototype.click).not.toHaveBeenCalled();
  });
});

describe("markdown transfer targets the ROW's transcript (F-UI-151)", () => {
  // The markdown copy/save actions used to render state.history — the
  // OPEN session's transcript — under whatever row's name the menu carried.
  // Export modal made the non-selected path more reachable, so
  // the guard is pinned: a non-selected row fetches ITS transcript; the
  // selected row keeps the no-fetch fast path.
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.toasts = [];
    state.history = [{ role: "user", content: "open thread words" }];
    state.sessions = [
      { session_id: "s1", title: "Open thread" },
      { session_id: "s2", title: "Other thread" },
    ];
    // jsdom has no blob URL factory; stub the download plumbing.
    URL.createObjectURL = vi.fn(() => "blob:mock");
    URL.revokeObjectURL = vi.fn();
    HTMLAnchorElement.prototype.click = vi.fn();
  });

  const serveOtherThread = () => {
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.path === "/api/v1/sessions/s2/history") {
        return Promise.resolve(JSON.stringify({ history: [{ role: "user", content: "other thread words" }] }));
      }
      return Promise.resolve("{}");
    });
  };

  it("copy on a non-selected row copies THAT row's transcript, not the open one", async () => {
    serveOtherThread();
    const { clicks } = await import("./sessions.js");
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    await clicks["copy-transcript-markdown"]({ target: { dataset: { session: "s2" } }, sessionId: "s2" });
    expect(writeText).toHaveBeenCalledTimes(1);
    const copied = writeText.mock.calls[0][0];
    expect(copied).toContain("# Other thread");
    expect(copied).toContain("other thread words");
    expect(copied).not.toContain("open thread words");
  });

  it("save on a non-selected row downloads THAT row's transcript", async () => {
    serveOtherThread();
    const { clicks } = await import("./sessions.js");
    await clicks["export-thread-markdown"]({ target: { dataset: { session: "s2" } }, sessionId: "s2" });
    await vi.waitFor(() => expect(HTMLAnchorElement.prototype.click).toHaveBeenCalled());
    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ path: "/api/v1/sessions/s2/history", method: "GET" }),
    );
    expect(state.toasts.some((t) => /Markdown export downloaded/i.test(t.message))).toBe(true);
  });

  it("the selected row keeps the fast path — no history fetch", async () => {
    const { clicks } = await import("./sessions.js");
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    await clicks["copy-transcript-markdown"]({ target: { dataset: { session: "s1" } }, sessionId: "s1" });
    expect(invokeMock).not.toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({ path: "/api/v1/sessions/s1/history" }),
    );
    const copied = writeText.mock.calls[0][0];
    expect(copied).toContain("open thread words");
  });

  it("a failed history fetch surfaces a toast, never a silent no-op", async () => {
    invokeMock.mockRejectedValue(new Error("gateway down"));
    const { clicks } = await import("./sessions.js");
    await clicks["copy-transcript-markdown"]({ target: { dataset: { session: "s2" } }, sessionId: "s2" });
    expect(state.toasts.some((t) => /Couldn't load the transcript/i.test(t.message))).toBe(true);
  });
});

describe("steer-active-run — mid-run steering", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.toasts = [];
    state.drafts = { s1: "steer me now" };
  });

  it("posts the draft with delivery inject, clears it, and says nothing", async () => {
    invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", steered: true }));
    const { clicks } = await import("./sessions.js");
    await clicks["steer-active-run"]({ sessionId: "s1" });

    expect(invokeMock).toHaveBeenCalledWith(
      "gateway_request",
      expect.objectContaining({
        path: "/api/v1/sessions/s1/message",
        method: "POST",
        body: '{"message":"steer me now","delivery":"inject"}',
      }),
    );
    expect(state.drafts.s1).toBe("");
    // The steered message is in the transcript before this resolves — that is
    // the receipt. A toast here restates an outcome the operator just watched
    // happen, which is the popup noise the delivery family was generating on
    // every single delivery.
    expect(state.toasts).toEqual([]);
  });

  it("does nothing for an empty draft and toasts on failure", async () => {
    state.drafts = { s1: "   " };
    const { clicks } = await import("./sessions.js");
    clicks["steer-active-run"]({ sessionId: "s1" });
    expect(invokeMock).not.toHaveBeenCalled();

    state.drafts = { s1: "steer" };
    invokeMock.mockRejectedValue(new Error("gateway down"));
    clicks["steer-active-run"]({ sessionId: "s1" });
    await vi.waitFor(() => expect(state.toasts.some((t) => /Couldn't steer/i.test(t.message))).toBe(true));
  });

  it("puts the operator's words back when the steer fails", async () => {
    invokeMock.mockRejectedValue(new Error("gateway down"));
    const { clicks } = await import("./sessions.js");
    await clicks["steer-active-run"]({ sessionId: "s1" });

    expect(state.drafts.s1).toBe("steer me now");
    expect(state.toasts.some((t) => /back in the composer/i.test(t.message))).toBe(true);
  });

  it("never overwrites a replacement the operator typed while the steer was in flight", async () => {
    let release;
    invokeMock.mockImplementation(() => new Promise((resolve) => { release = resolve; }));
    const { clicks } = await import("./sessions.js");
    const pending = clicks["steer-active-run"]({ sessionId: "s1" });
    expect(state.drafts.s1).toBe("");           // cleared at dispatch
    state.drafts.s1 = "something else entirely"; // the operator kept typing
    release({ status: 500, body: JSON.stringify({ error: "nope" }) });
    await pending;

    expect(state.drafts.s1).toBe("something else entirely");
  });
});

describe("busy-send — the mid-run Send interrupts and delivers", () => {
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.toasts = [];
    state.drafts = { s1: "do this instead" };
    state.attachments = [];
    state.messageQueue = {};
    state.streams = {};
    state.sendingSessions = [];
    state.lastUserMessageBySession = {};
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.history = [];
    state.historyOffset = 0;
    state.oxloop = { run_id: "r1" };
  });

  it("stops the run and queues the draft for the terminal drain", async () => {
    // A Send's one meaning mid-run: interrupt — the cancel goes out, the
    // partial output stays, and the words wait in the session queue for the
    // run's terminal drain to fire them as the fresh turn. The queue is the
    // delivery vehicle because a direct send would race the finalize (a
    // mid-run submit 409s).
    invokeMock.mockResolvedValue(JSON.stringify({}));
    const { clicks } = await import("./sessions.js");
    await clicks["busy-send"]({ sessionId: "s1", message: "do this instead" });

    expect(invokeMock.mock.calls.some(([, args]) => String(args?.path || "").endsWith("/oxloop/cancel"))).toBe(true);
    expect(state.messageQueue.s1).toHaveLength(1);
    expect(state.messageQueue.s1[0].message).toBe("do this instead");
    expect(state.messageQueue.s1[0].kind).toBe("queued");
    // No inject went out: steer is ⌘Enter's path now, not Send's.
    expect(invokeMock.mock.calls.some(([, args]) => String(args?.body || "").includes('"delivery":"inject"'))).toBe(false);
  });

  it("a desktop-owned stream stops through the same interrupt", async () => {
    state.oxloop = null;
    state.streams = { s1: { sessionId: "s1", status: "streaming" } };
    invokeMock.mockResolvedValue(JSON.stringify({}));
    const { clicks } = await import("./sessions.js");
    await clicks["busy-send"]({ sessionId: "s1", message: "interrupt and send" });

    expect(state.messageQueue.s1).toHaveLength(1);
    expect(state.messageQueue.s1[0].message).toBe("interrupt and send");
    // The stop went out for the streaming session (the stream terminal's own
    // drain delivers the queued turn).
    expect(invokeMock.mock.calls.some(([, args]) => String(args?.path || "").endsWith("/oxloop/cancel"))).toBe(true);
  });

  it("queues words + files together — the two never split", async () => {
    state.attachments = ["/tmp/plan.md"];
    invokeMock.mockResolvedValue(JSON.stringify({}));
    const { clicks } = await import("./sessions.js");
    await clicks["busy-send"]({ sessionId: "s1", message: "look at this" });

    // The whole message waits in the client queue for the run's terminal
    // drain, files riding with the words.
    expect(state.messageQueue.s1).toHaveLength(1);
    expect(state.messageQueue.s1[0].message).toBe("look at this");
    expect(state.messageQueue.s1[0].attachments).toEqual(["/tmp/plan.md"]);
    // The box is the queued message — syncQueuedDraft is the truth-keeper, so
    // clearing the draft here would strip the entry on the next keystroke.
    expect(state.drafts.s1).toBe("do this instead");
  });

  it("does nothing for an empty draft", async () => {
    state.drafts = { s1: "   " };
    const { clicks } = await import("./sessions.js");
    await clicks["busy-send"]({ sessionId: "s1" });
    expect(invokeMock).not.toHaveBeenCalled();
    expect(state.messageQueue.s1 ?? []).toHaveLength(0);
  });

  it("a failed stop leaves the message queued and the failure surfaced", async () => {
    // The queue entry is written BEFORE the stop is requested, so a refused
    // cancel never drops the message — it stays visible (the chip) and
    // delivers at the run's actual end; cancelActiveRun surfaces the failure
    // through state.error.
    invokeMock.mockImplementation((cmd, args) => {
      if (cmd !== "gateway_request") return Promise.resolve(null);
      if (String(args?.path || "").endsWith("/oxloop/cancel")) return Promise.reject(new Error("gateway down"));
      return Promise.resolve(JSON.stringify({}));
    });
    const { clicks } = await import("./sessions.js");
    await clicks["busy-send"]({ sessionId: "s1", message: "do this instead" });

    expect(state.messageQueue.s1).toHaveLength(1);
    expect(state.error).toContain("gateway down");
  });
});

describe("busy-send — Queue as the stored default leaves the run alone", () => {
  // Settings → Advanced picks what a mid-run Send does. Queue means the run
  // keeps going and the draft waits for its natural end; the same terminal
  // drain that serves an interrupt delivers it, so the queue is the delivery
  // vehicle either way.
  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.toasts = [];
    state.drafts = { s1: "send this when you finish" };
    state.attachments = [];
    state.messageQueue = {};
    state.streams = {};
    state.sendingSessions = [];
    state.lastUserMessageBySession = {};
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.history = [];
    state.historyOffset = 0;
    state.oxloop = { run_id: "r1" };
    invokeMock.mockResolvedValue(JSON.stringify({}));
  });

  afterEach(() => {
    // Leave the suite on the shipped default.
    state.sendWhileRunning = "interrupt";
    localStorage.removeItem("oxagent.sendWhileRunning");
  });

  function cancelWentOut() {
    return invokeMock.mock.calls.some(([, args]) => String(args?.path || "").endsWith("/oxloop/cancel"));
  }

  it("queues the draft and sends NO cancel while the default is queue", async () => {
    state.sendWhileRunning = "queue";
    const { clicks } = await import("./sessions.js");
    await clicks["busy-send"]({ sessionId: "s1", message: "send this when you finish" });

    expect(state.messageQueue.s1).toHaveLength(1);
    expect(state.messageQueue.s1[0].message).toBe("send this when you finish");
    expect(state.messageQueue.s1[0].kind).toBe("queued");
    // The live run is untouched — this is the whole difference from interrupt.
    expect(cancelWentOut()).toBe(false);
  });

  it("the same holds for a desktop-owned stream", async () => {
    state.sendWhileRunning = "queue";
    state.oxloop = null;
    state.streams = { s1: { sessionId: "s1", status: "streaming" } };
    const { clicks } = await import("./sessions.js");
    await clicks["busy-send"]({ sessionId: "s1", message: "send this when you finish" });

    expect(state.messageQueue.s1).toHaveLength(1);
    expect(cancelWentOut()).toBe(false);
  });

  it("a per-send override wins over the stored default, both ways", async () => {
    // The hold gesture carries its own behavior, so the stored pick
    // is a default rather than a lock.
    state.sendWhileRunning = "interrupt";
    const { clicks } = await import("./sessions.js");
    await clicks["busy-send"]({ sessionId: "s1", mode: "queue" });
    expect(cancelWentOut()).toBe(false);
    expect(state.messageQueue.s1).toHaveLength(1);

    // …and back: queue is stored, the gesture asks for interrupt.
    invokeMock.mockClear();
    state.messageQueue = {};
    state.sendWhileRunning = "queue";
    await clicks["busy-send"]({ sessionId: "s1", mode: "interrupt" });
    expect(cancelWentOut()).toBe(true);
    expect(state.messageQueue.s1).toHaveLength(1);
  });
});

describe("copy-tool-error", () => {
  // The copy button lives in a failed row's <summary>: the fold must not
  // fire, the error text lands on the clipboard, and the toast says so.
  it("copies the error, skips the summary fold, and toasts", async () => {
    const { clicks } = await import("./sessions.js");
    const writeText = vi.fn().mockResolvedValue(undefined);
    const original = navigator.clipboard;
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    try {
      const event = { preventDefault: vi.fn() };
      clicks["copy-tool-error"]({ event, target: { dataset: { error: "sandbox denied write" } } });
      expect(event.preventDefault).toHaveBeenCalled();
      expect(writeText).toHaveBeenCalledWith("sandbox denied write");
      await vi.waitFor(() => expect(state.toasts.some((t) => t.message === "Error copied to clipboard.")).toBe(true));
    } finally {
      Object.defineProperty(navigator, "clipboard", { value: original, configurable: true });
    }
  });

  it("does nothing without error text", async () => {
    const { clicks } = await import("./sessions.js");
    const writeText = vi.fn();
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    try {
      clicks["copy-tool-error"]({ event: { preventDefault: vi.fn() }, target: { dataset: {} } });
      expect(writeText).not.toHaveBeenCalled();
    } finally {
      Object.defineProperty(navigator, "clipboard", { value: undefined, configurable: true });
    }
  });
});

describe("load-spool-output", () => {
  // The truncation notice's button: the spool text lands in state keyed by
  // the call id and the cell re-renders with the full output. A refused read
  // lands failed with the reason (the button becomes Retry).
  it("loads the spool text and lands loaded", async () => {
    const { clicks } = await import("./sessions.js");
    state.selectedSessionId = "s1";
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "gateway_request") {
        return Promise.resolve({
          status: 200,
          body: JSON.stringify({ path: ".oxagent/spool/s1/t.txt", content: "FULL OUTPUT", truncated: false, binary: false }),
        });
      }
      return Promise.resolve(null);
    });
    clicks["load-spool-output"]({ target: { dataset: { callId: "call_1", path: ".oxagent/spool/s1/t.txt" } } });
    expect(state.spoolOutputs.call_1?.status).toBe("loading");
    await vi.waitFor(() => expect(state.spoolOutputs.call_1?.status).toBe("loaded"));
    expect(state.spoolOutputs.call_1.text).toBe("FULL OUTPUT");
  });

  it("lands failed with the reason when the route refuses", async () => {
    const { clicks } = await import("./sessions.js");
    state.selectedSessionId = "s1";
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "gateway_request") {
        return Promise.resolve({
          status: 404,
          body: JSON.stringify({ error: "Path not found in workspace: .oxagent/spool/s1/gone.txt" }),
        });
      }
      return Promise.resolve(null);
    });
    clicks["load-spool-output"]({ target: { dataset: { callId: "call_2", path: ".oxagent/spool/s1/gone.txt" } } });
    await vi.waitFor(() => expect(state.spoolOutputs.call_2?.status).toBe("failed"));
    expect(state.spoolOutputs.call_2.error).toContain("not found");
  });

  it("does nothing without a call id or path", async () => {
    const { clicks } = await import("./sessions.js");
    state.selectedSessionId = "s1";
    // Earlier tests in this file wrote entries — scope the assertion to this
    // click (the module state is shared across the file).
    const before = state.spoolOutputs;
    clicks["load-spool-output"]({ target: { dataset: {} } });
    expect(state.spoolOutputs).toBe(before);
  });

  // A long session can stack dozens of expanded spool reads, each holding the
  // full tool output as resident text. The map is capped: past the bound the
  // OLDEST entry is evicted (its notice button just re-offers Load — a
  // re-fetch away). Without the cap the map grows for the app's lifetime
  // (F-DP-29).
  it("caps the map and evicts the oldest spool output past the bound", async () => {
    const { clicks } = await import("./sessions.js");
    state.selectedSessionId = "s1";
    state.spoolOutputs = {};
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "gateway_request") {
        return Promise.resolve({
          status: 200,
          body: JSON.stringify({ path: ".oxagent/spool/s1/t.txt", content: "FULL OUTPUT", truncated: false, binary: false }),
        });
      }
      return Promise.resolve(null);
    });
    for (let i = 1; i <= 9; i++) {
      clicks["load-spool-output"]({ target: { dataset: { callId: `call_${i}`, path: ".oxagent/spool/s1/t.txt" } } });
    }
    await vi.waitFor(() => expect(state.spoolOutputs.call_9?.status).toBe("loaded"));
    expect(Object.keys(state.spoolOutputs).length).toBeLessThanOrEqual(8);
    expect(state.spoolOutputs.call_1).toBeUndefined();
    expect(state.spoolOutputs.call_9.text).toBe("FULL OUTPUT");
  });
});

describe("narrow-viewport drawer — destination threads step it aside", () => {
  // Below ≤880px the sidebar is a transient overlay drawer; selecting or
  // creating the thread it navigated to must close it, or the drawer covers
  // the transcript the operator just asked for. The docked desktop column is
  // untouched — its open/close is an explicit preference.
  function setWindowWidth(width) {
    Object.defineProperty(window, "innerWidth", { value: width, configurable: true });
  }

  afterEach(() => {
    setWindowWidth(1024); // happy-dom default — leave other suites the wide shell
  });

  it("select-session closes the drawer at phone width", async () => {
    const { clicks } = await import("./sessions.js");
    setWindowWidth(390);
    state.sidebarOpen = true;
    state.selectedSessionId = null;
    clicks["select-session"]({ target: { dataset: { session: "s-1" } } });
    expect(state.sidebarOpen).toBe(false);
    expect(localStorage.getItem("oxagent.sidebarOpen")).toBe("false");
  });

  it("select-session leaves the docked desktop sidebar open", async () => {
    const { clicks } = await import("./sessions.js");
    setWindowWidth(1200);
    state.sidebarOpen = true;
    state.selectedSessionId = null;
    clicks["select-session"]({ target: { dataset: { session: "s-1" } } });
    expect(state.sidebarOpen).toBe(true);
  });
});
