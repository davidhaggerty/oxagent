// Session-scoped state regressions:
//   - retryLastStream re-sends the message captured for the session being VIEWED,
//     never another thread's last message (was a global state.lastUserMessage).
//   - the Session Settings recovery-profile PATCH mirrors { value, default } back
//     into the modal so a just-saved profile doesn't appear to snap to Default.
//   - pollSessionTitle updates the on-screen header only for the session it
//     polled — a background thread's generated title must not overwrite the
//     visible header after the user switches threads.
//   - the project explorer's session-scoped state is dropped on thread switch /
//     workspace rebind, and the tree reloads when the sidebar is in explorer mode.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";

function gatewayBody(payload) {
  return { status: 200, body: JSON.stringify(payload) };
}

describe("retryLastStream — per-session message capture", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "stream_agent_activity") return new Promise(() => {});
      return Promise.resolve("{}");
    });
    state.streaming = null;
    state.sendingSessionId = null;
    state.lastUserMessageBySession = {};
    state.selectedSessionId = "s1";
    state.sessions = [
      { session_id: "s1", title: "A", agent_id: "flash" },
      { session_id: "s2", title: "B", agent_id: "flash" },
    ];
    state.drafts = {};
    state.attachments = [];
    state.messageQueue = {};
    state.editingMessageIndex = null;
    state.error = null;
    state.fleet = { selected_agent_id: null };
  });

  it("re-sends the SELECTED session's last message, not a background thread's", async () => {
    const { retryLastStream } = await import("../state/streaming.js");
    // The background thread s2 sent a message after s1's run failed; Retry on s1
    // must replay s1's capture, never s2's.
    state.lastUserMessageBySession = { s1: "hello from A", s2: "background B message" };
    state.selectedSessionId = "s1";
    const pending = retryLastStream(); // stream never resolves in this harness
    await vi.waitFor(() => {
      expect(invokeMock.mock.calls.some(([cmd]) => cmd === "stream_agent_activity")).toBe(true);
    });
    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity");
    const body = JSON.parse(call[1].body);
    expect(body.message).toBe("hello from A");
    expect(body.message).not.toBe("background B message");
    pending.catch(() => {});
  });

  // The capture is in-process only: a run that ended in another client, or
  // before the app last restarted, left nothing here. Retry reads the durable
  // transcript in that case — without it the banner's Retry button is a
  // silent no-op on a red run. The fresh session ids matter: a harness send
  // never settles, so its per-thread submit latch outlives the test.
  it("replays the durable transcript when this client captured nothing", async () => {
    state.selectedSessionId = "s2";
    state.lastUserMessageBySession = {};
    invokeMock.mockImplementation(async (command, args) => {
      if (command === "stream_agent_activity") return new Promise(() => {});
      if (command === "gateway_request" && String(args.path).includes("/history")) {
        return gatewayBody({ history: [{ id: 1, role: "user", content: "durable ask" }] });
      }
      return Promise.resolve("{}");
    });
    const { retryLastStream } = await import("../state/streaming.js");
    const pending = retryLastStream();
    await vi.waitFor(() => {
      expect(invokeMock.mock.calls.some(([cmd]) => cmd === "stream_agent_activity")).toBe(true);
    });
    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity");
    expect(JSON.parse(call[1].body).message).toBe("durable ask");
    pending.catch(() => {});
  });

  // When the transcript yields no user message either, the run still starts:
  // the continuation nudge carries the persisted state forward, and the info
  // toast names what was sent so the click never looks dead.
  it("sends a continue nudge when no user message exists at all", async () => {
    state.selectedSessionId = "s3";
    state.lastUserMessageBySession = {};
    state.toasts = [];
    invokeMock.mockImplementation(async (command) => {
      if (command === "stream_agent_activity") return new Promise(() => {});
      if (command === "gateway_request") {
        return gatewayBody({ history: [{ id: 1, role: "assistant", content: "unprompted" }] });
      }
      return Promise.resolve("{}");
    });
    const { retryLastStream } = await import("../state/streaming.js");
    const pending = retryLastStream();
    await vi.waitFor(() => {
      expect(invokeMock.mock.calls.some(([cmd]) => cmd === "stream_agent_activity")).toBe(true);
    });
    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity");
    expect(JSON.parse(call[1].body).message).toMatch(/continue from where you stopped/i);
    expect(state.toasts.at(-1).type).toBe("info");
    expect(state.toasts.at(-1).message).toMatch(/no user message to re-send/i);
    pending.catch(() => {});
  });

  // Retry is a second attempt at the SAME turn, not a fresh send: the failed
  // attempt already persisted its user row, so an ordinary resend appended a
  // duplicate "You" bubble on every click (three identical rows after three
  // retries). The resend targets that durable turn by index instead.
  it("re-runs the persisted last turn in place instead of appending a copy", async () => {
    state.selectedSessionId = "s4";
    state.lastUserMessageBySession = { s4: "audit the session" };
    invokeMock.mockImplementation(async (command, args) => {
      if (command === "stream_agent_activity") return new Promise(() => {});
      if (command === "gateway_request" && String(args.path).includes("/history")) {
        return gatewayBody({
          history: [
            { id: 1, role: "user", content: "first ask" },
            { id: 2, role: "assistant", content: "answered" },
            { id: 3, role: "user", content: "audit the session" },
          ],
        });
      }
      return Promise.resolve("{}");
    });
    const { retryLastStream } = await import("../state/streaming.js");
    const pending = retryLastStream();
    await vi.waitFor(() => {
      expect(invokeMock.mock.calls.some(([cmd]) => cmd === "stream_agent_activity")).toBe(true);
    });
    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity");
    const sent = JSON.parse(call[1].body);
    expect(sent.message).toBe("audit the session");
    expect(sent.edit_message_index).toBe(2);
    pending.catch(() => {});
  });

  // A failed attempt that never persisted (its text is nowhere in the durable
  // transcript) must stay an ordinary append — pointing edit_message_index at
  // the previous turn would delete that turn's answer instead.
  it("sends fresh when the failed attempt never persisted its row", async () => {
    state.selectedSessionId = "s5";
    state.lastUserMessageBySession = { s5: "never landed" };
    invokeMock.mockImplementation(async (command, args) => {
      if (command === "stream_agent_activity") return new Promise(() => {});
      if (command === "gateway_request" && String(args.path).includes("/history")) {
        return gatewayBody({
          history: [
            { id: 1, role: "user", content: "earlier ask" },
            { id: 2, role: "assistant", content: "answered" },
          ],
        });
      }
      return Promise.resolve("{}");
    });
    const { retryLastStream } = await import("../state/streaming.js");
    const pending = retryLastStream();
    await vi.waitFor(() => {
      expect(invokeMock.mock.calls.some(([cmd]) => cmd === "stream_agent_activity")).toBe(true);
    });
    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity");
    const sent = JSON.parse(call[1].body);
    expect(sent.message).toBe("never landed");
    expect(sent.edit_message_index).toBeUndefined();
    pending.catch(() => {});
  });

  // A rejected continue nudge persists with `origin: "continue"`. Re-running it
  // in place must carry that provenance, or the transcript turns the app's
  // nudge into a You-bubble wearing the operator's voice.
  it("keeps a retried continue nudge's provenance", async () => {
    state.selectedSessionId = "s6";
    state.lastUserMessageBySession = {};
    invokeMock.mockImplementation(async (command, args) => {
      if (command === "stream_agent_activity") return new Promise(() => {});
      if (command === "gateway_request" && String(args.path).includes("/history")) {
        return gatewayBody({
          history: [
            {
              id: 1,
              role: "user",
              content: "Continue from where you stopped, and finish the task.",
              origin: "continue",
            },
          ],
        });
      }
      return Promise.resolve("{}");
    });
    const { retryLastStream } = await import("../state/streaming.js");
    const pending = retryLastStream();
    await vi.waitFor(() => {
      expect(invokeMock.mock.calls.some(([cmd]) => cmd === "stream_agent_activity")).toBe(true);
    });
    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity");
    const sent = JSON.parse(call[1].body);
    expect(sent.edit_message_index).toBe(0);
    expect(sent.origin).toBe("continue");
    pending.catch(() => {});
  });
});

describe("retry-stream on the regenerate icon re-runs its prompt in place", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "stream_agent_activity") return new Promise(() => {});
      return Promise.resolve("{}");
    });
    state.streams = {};
    state.sendingSessions = [];
    state.lastUserMessageBySession = {};
    state.sessions = [
      { session_id: "s-regen-edit", title: "Regen edit", agent_id: "flash" },
      { session_id: "s-regen-retry", title: "Regen retry", agent_id: "flash" },
    ];
    state.drafts = {};
    state.attachments = [];
    state.messageQueue = {};
    state.editingMessageIndex = null;
    state.error = null;
    state.fleet = { selected_agent_id: null };
  });

  function sentBody() {
    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity");
    return call ? JSON.parse(call[1].body) : null;
  }

  it("targets the clicked answer's user turn as an edit, not a new send", async () => {
    state.selectedSessionId = "s-regen-edit";
    state.history = [
      { id: 1, role: "user", content: "prompt", timestamp: "2026-12-15T00:00:00Z" },
      { id: 2, role: "assistant", content: "answer", timestamp: "2026-12-15T00:00:01Z" },
    ];
    state.historyOffset = 0;
    state.historyTotal = 2;
    const { clicks } = await import("../actions/sessions.js");
    clicks["retry-stream"]({ target: { dataset: { messageIndex: "1" } } });
    await vi.waitFor(() => expect(sentBody()).not.toBeNull());
    expect(sentBody().message).toBe("prompt");
    expect(sentBody().edit_message_index).toBe(0);
  });

  it("keeps the failed-run Retry path (no message index) an ordinary resend", async () => {
    state.selectedSessionId = "s-regen-retry";
    state.history = [];
    state.historyOffset = 0;
    state.historyTotal = 0;
    state.lastUserMessageBySession = { "s-regen-retry": "captured prompt" };
    const { clicks } = await import("../actions/sessions.js");
    clicks["retry-stream"]({ target: { dataset: {} } });
    await vi.waitFor(() => expect(sentBody()).not.toBeNull());
    expect(sentBody().message).toBe("captured prompt");
    expect(sentBody().edit_message_index).toBeUndefined();
  });
});

describe("Session Settings recovery-profile mirror-back", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    // The recovery-profile PATCH re-invokes its GET: response is { value, default },
    // never a `recovery_profile` key. Before the fix the handler read res[field]
    // (undefined), mirrored value: null, and the modal re-rendered on Default.
    invokeMock.mockImplementation(async (cmd, opts) => {
      if (cmd === "gateway_request") {
        return gatewayBody({ value: "profile-x", default: "default-profile" });
      }
      return "{}";
    });
    state.selectedSessionId = "s1";
    state.sessionSettings = {};
    state.recoverySettings = {
      profiles: [
        { id: "profile-x", display_name: "Profile X" },
        { id: "default-profile", display_name: "Default profile" },
      ],
    };
  });

  it("keeps a just-saved profile selected in the modal instead of reverting", async () => {
    const { clicks } = await import("../actions/shell.js");
    const sel = document.createElement("select");
    sel.dataset.field = "recovery_profile";
    sel.dataset.input = "select";
    for (const [value, label] of [["", "Default"], ["profile-x", "Profile X"], ["default-profile", "Default profile"]]) {
      const opt = document.createElement("option");
      opt.value = value;
      opt.text = label;
      sel.appendChild(opt);
    }
    sel.value = "profile-x";
    await clicks["set-session-setting"]({ target: sel });

    // State mirrors the server truth (the fix) rather than null (the regression).
    expect(state.sessionSettings.recovery_profile.value).toBe("profile-x");
    expect(state.sessionSettings.recovery_profile.default).toBe("default-profile");
    const modalSelect = document.querySelector("#modalContent select[data-field='recovery_profile']");
    expect(modalSelect).not.toBeNull();
    expect(modalSelect.value).toBe("profile-x");
  });
});

describe("pollSessionTitle — session-scoped header poke", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    if (state.modal?.open) state.modal.close();
  });

  it("updates the header when the polled session is still the selected one", async () => {
    vi.useFakeTimers();
    try {
      state.selectedSessionId = "s1";
      state.sessions = [{ session_id: "s1", title: "New Thread", message_count: 2 }];
      document.querySelector("#chatWorkspace").innerHTML = `
        <div class="chat-header">
          <div class="chat-title">New Thread</div>
          <div class="meta">2 messages</div>
        </div>`;
      invokeMock.mockImplementation(async (cmd) => {
        if (cmd === "gateway_request") return gatewayBody({ session: { title: "Generated A", message_count: 2 } });
        return "{}";
      });
      const { pollSessionTitle } = await import("../render/messaging.js");
      const polling = pollSessionTitle("s1");
      await vi.advanceTimersByTimeAsync(1500);
      await polling;
      expect(document.querySelector(".chat-header .chat-title").textContent).toBe("Generated A");
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not overwrite the header when the user switched to another thread", async () => {
    vi.useFakeTimers();
    try {
      // Background thread s1's title arrives late; the user is now viewing s2.
      state.selectedSessionId = "s2";
      state.sessions = [
        { session_id: "s1", title: "New Thread", message_count: 2 },
        { session_id: "s2", title: "Visible B", message_count: 5 },
      ];
      document.querySelector("#chatWorkspace").innerHTML = `
        <div class="chat-header">
          <div class="chat-title">Visible B</div>
          <div class="meta">5 messages</div>
        </div>`;
      invokeMock.mockImplementation(async (cmd) => {
        if (cmd === "gateway_request") return gatewayBody({ session: { title: "Generated A", message_count: 2 } });
        return "{}";
      });
      const { pollSessionTitle } = await import("../render/messaging.js");
      const polling = pollSessionTitle("s1");
      await vi.advanceTimersByTimeAsync(1500);
      await polling;
      // The visible header still shows the selected thread's title + meta.
      expect(document.querySelector(".chat-header .chat-title").textContent).toBe("Visible B");
      expect(document.querySelector(".chat-header .meta").textContent).toContain("5 messages");
      // The background session's title still lands in state for its next render.
      expect(state.sessions.find((s) => s.session_id === "s1").title).toBe("Generated A");
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("project explorer — session-scoped reset + reload", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockImplementation(async (cmd) => {
      if (cmd === "gateway_request") return gatewayBody({ entries: [] });
      return "{}";
    });
    state.projectTree = null;
    state.projectTreeLoading = false;
    state.projectTreeError = null;
    state.projectTreeChildren = {};
    state.selectedFilePath = null;
    state.projectFileCache = {};
    state.projectDiffCache = {};
    state.sidePanel.open = false;
    state.sidePanel.tabs = [];
    state.sidePanel.activeTabId = null;
  });

  it("resetExplorerState drops the tree + file/diff caches for a session switch/rebind", async () => {
    const { resetExplorerState } = await import("../actions/sessions.js");
    // Simulate a populated explorer scoped to the previous project.
    state.projectTree = { entries: [{ kind: "dir", path: "src" }] };
    state.projectTreeChildren = { src: [] };
    state.projectFileCache = { "src/main.py": { content: "OLD PROJECT CONTENT" } };
    state.projectDiffCache = { "src/main.py": {} };
    // The media cache holds data and object URLs keyed by workspace-RELATIVE
    // path — the heaviest resident data in the explorer and, like the
    // children cache, colliding across projects. It must clear with the
    // rest (F-DP-29).
    const revoked = [];
    globalThis.URL.revokeObjectURL = (url) => revoked.push(url);
    state.projectMediaCache = {
      "img/old.png": { mime: "image/png", size: 3, dataUrl: "data:image/png;base64,QUJD" },
      "song/old.wav": { mime: "audio/wav", size: 3, objectUrl: "blob:old" },
    };
    state.selectedFilePath = "src/main.py";
    state.sidePanel.open = true;
    state.sidePanel.tabs = [{ id: "explorer", type: "explorer" }];
    state.sidePanel.activeTabId = "explorer";
    state.projectTreeLoading = true;
    state.projectTreeError = "boom";
    resetExplorerState();
    expect(state.projectTree).toBeNull();
    expect(state.projectTreeLoading).toBe(false);
    expect(state.projectTreeError).toBeNull();
    expect(state.projectTreeChildren).toEqual({});
    expect(state.selectedFilePath).toBeNull();
    expect(state.projectFileCache).toEqual({});
    expect(state.projectDiffCache).toEqual({});
    expect(state.projectMediaCache).toEqual({});
    // The dropped audio entry's object URL is released, not left pinned for
    // the webview's lifetime; the image's data URL has nothing to revoke.
    expect(revoked).toEqual(["blob:old"]);
    expect(state.sidePanel.open).toBe(false);
  });

  it("reloadProjectTreeIfOpen triggers a tree fetch only when the Explorer tab is open", async () => {
    const { reloadProjectTreeIfOpen } = await import("../actions/sessions.js");
    // Explorer not open: no fetch.
    state.sidePanel.open = false;
    state.sidePanel.tabs = [];
    state.projectTreeLoading = false;
    reloadProjectTreeIfOpen();
    expect(state.projectTreeLoading).toBe(false);
    // Explorer tab open: loadProjectTree sets the loading flag synchronously.
    state.sidePanel.open = true;
    state.sidePanel.tabs = [{ id: "explorer", type: "explorer" }];
    state.sidePanel.activeTabId = "explorer";
    state.projectTreeLoading = false;
    reloadProjectTreeIfOpen();
    expect(state.projectTreeLoading).toBe(true);
  });

  it("open-workspace-path brings the tree fetch when it opens the Explorer onto a null tree", async () => {
    const { clicks } = await import("../actions/project.js");
    // A file chip opens the Explorer; if the tree never loaded (the
    // select-session reload ran while the panel was still closed), the pane
    // rendered "No files in this project." over files that exist. The chip
    // path must carry the fetch itself.
    invokeMock.mockImplementation(async (cmd) => {
      if (cmd === "gateway_request") {
        return gatewayBody({ entries: [{ name: "README.md", path: "README.md", kind: "file" }] });
      }
      return "{}";
    });
    const target = document.createElement("button");
    target.dataset.path = "README.md";
    target.dataset.mode = "file";
    clicks["open-workspace-path"]({ target });
    expect(state.sidePanel.open).toBe(true);
    expect(state.projectTreeLoading).toBe(true);
  });

  it("open-workspace-path does not refetch a tree that is already loaded", async () => {
    const { clicks } = await import("../actions/project.js");
    state.sidePanel.open = false;
    state.sidePanel.tabs = [];
    state.sidePanel.activeTabId = null;
    state.projectTree = { entries: [{ name: "README.md", path: "README.md", kind: "file" }] };
    state.projectTreeLoading = false;
    state.projectFileCache = { "README.md": { content: "cached" } };
    const target = document.createElement("button");
    target.dataset.path = "README.md";
    target.dataset.mode = "file";
    clicks["open-workspace-path"]({ target });
    expect(state.projectTreeLoading).toBe(false);
  });
});
