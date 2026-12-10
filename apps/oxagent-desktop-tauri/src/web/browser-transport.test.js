// Browser-mode transport — the SSE frame→event parsers (each mirrors the
// Rust shell's parser in src-tauri/src/events.rs, so a browser client sees
// exactly what the desktop webview sees), the pairing-fragment capture, and
// the installed invoke surface's contracts.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  _resetInstallForTests,
  capturePairFragment,
  claimPairFragment,
  installBrowserTransport,
  isWebMode,
  parseActivityFrame,
  parseGoalFrame,
  parseRouterFrame,
  parseSseFields,
  parseSwarmFrame,
} from "./browser-transport.js";

const frame = (event, data) => `event: ${event}\ndata: ${data}\n\n`;

describe("parseSseFields", () => {
  it("extracts event type and joined data lines", () => {
    expect(parseSseFields('event: x\ndata: {"a":\ndata: 1}')).toEqual({
      eventType: "x",
      json: { a: 1 },
    });
  });

  it("drops frames without both fields or with invalid JSON", () => {
    expect(parseSseFields("event: x\n\n")).toBeNull();
    expect(parseSseFields('data: {"a":1}\n\n')).toBeNull();
    expect(parseSseFields('event: x\ndata: not json\n\n')).toBeNull();
  });
});

describe("parseActivityFrame (chat sends + oxloop re-attach)", () => {
  it("maps summary and error terminals", () => {
    expect(parseActivityFrame(frame("summary", '{"agent":"glm","tokens_used":42}'))).toEqual({
      type: "summary",
      agent: "glm",
      tokens_used: 42,
      files_changed: null,
      commits: null,
      history_messages: null,
      budget_unverified_suites: null,
    });
    // Terminal truth forwards verbatim (C3): the banner and bubble read
    // these off the summary frame.
    const terminal = parseActivityFrame(
      frame(
        "summary",
        '{"agent":"glm","tokens_used":42,"files_changed":["src/main.js"],' +
          '"commits":["abc123 fix"],"history_messages":12,' +
          '"budget_unverified_suites":["tests/app.test.js"]}',
      ),
    );
    expect(terminal).toMatchObject({
      files_changed: ["src/main.js"],
      commits: ["abc123 fix"],
      history_messages: 12,
      budget_unverified_suites: ["tests/app.test.js"],
    });
    expect(parseActivityFrame(frame("error", '{"message":"boom","category":"network"}'))).toEqual({
      type: "error",
      message: "boom",
      category: "network",
    });
  });

  it("forwards oxloop.event envelopes verbatim and synthesizes run_completed", () => {
    const payload = { session_id: "s1", activity: { type: "message_delta", text: "hi" } };
    expect(parseActivityFrame(frame("oxloop.event", JSON.stringify(payload)))).toEqual({
      type: "activity",
      payload,
    });
    expect(
      parseActivityFrame(frame("run.completed", '{"session_id":"s1","status":"completed"}')),
    ).toEqual({
      type: "activity",
      payload: {
        session_id: "s1",
        activity: { type: "run_completed", status: "completed", error: null, replayed: false },
      },
    });
    // The re-attach stream's catch-up close for a run that finished while the
    // client was away — the gateway marks it, the transport must carry it so
    // the reducer can keep the chime/toast for witnessed endings only.
    expect(
      parseActivityFrame(frame("run.completed", '{"session_id":"s1","status":"completed","replayed":true}')),
    ).toEqual({
      type: "activity",
      payload: {
        session_id: "s1",
        activity: { type: "run_completed", status: "completed", error: null, replayed: true },
      },
    });
  });

  it("forwards a frame named after its activity (the send stream's own shape)", () => {
    // The send stream emits each activity under its own event name — no
    // `oxloop.event` wrapper. A frame that carries an activity body is live
    // activity the reducer needs: the streaming bubble, tool rows, and the
    // approval floater all read it.
    const approval = {
      session_id: "s1",
      activity: {
        type: "approval_requested",
        approval_id: "a1",
        tool_call_id: "c1",
        tool_name: "workspace_patch",
        preview: "docs/scratch/AGENTS.md",
      },
    };
    expect(parseActivityFrame(frame("approval_requested", JSON.stringify(approval)))).toEqual({
      type: "activity",
      payload: approval,
    });
    const delta = { session_id: "s1", activity: { type: "content_delta", delta: "hi" } };
    expect(parseActivityFrame(frame("content_delta", JSON.stringify(delta)))).toEqual({
      type: "activity",
      payload: delta,
    });
    // A frame that carries no activity body is still not an activity.
    expect(parseActivityFrame(frame("keep-alive", '{"tick":1}'))).toBeNull();
  });

  it("drops unknown event names", () => {
    expect(parseActivityFrame(frame("keep-alive", "{}"))).toBeNull();
  });
});

describe("parseSwarmFrame", () => {
  it("maps the four frame kinds the reducer dispatches on", () => {
    expect(parseSwarmFrame(frame("swarm.progress", '{"child":1}'))).toEqual({
      type: "progress",
      payload: { child: 1 },
    });
    expect(parseSwarmFrame(frame("oxloop.event", '{"activity":{}}'))).toEqual({
      type: "activity",
      payload: { activity: {} },
    });
    expect(parseSwarmFrame(frame("swarm.wave_note", '{"wave":2}'))).toEqual({
      type: "progress",
      payload: { wave: 2 },
    });
    expect(parseSwarmFrame(frame("swarm.completed", '{"ok":true}'))).toEqual({
      type: "completed",
      payload: { ok: true },
    });
    expect(parseSwarmFrame(frame("error", '{"message":"x"}'))).toMatchObject({
      type: "error",
      message: "x",
    });
  });
});

describe("parseRouterFrame", () => {
  it("maps decision/delta/completed/error", () => {
    expect(parseRouterFrame(frame("router.progress", '{"strategy":"kw"}'))).toEqual({
      type: "decision",
      payload: { strategy: "kw" },
    });
    expect(parseRouterFrame(frame("oxloop.event", '{"d":1}'))).toEqual({
      type: "delta",
      payload: { d: 1 },
    });
    expect(parseRouterFrame(frame("router.completed", '{"done":true}'))).toEqual({
      type: "completed",
      payload: { done: true },
    });
    expect(parseRouterFrame(frame("error", '{"message":"y"}'))).toMatchObject({
      type: "error",
      message: "y",
    });
  });
});

describe("parseGoalFrame", () => {
  it("maps progress/status_changed/completed/error", () => {
    expect(parseGoalFrame(frame("goal.progress", '{"iteration":3}'))).toEqual({
      type: "progress",
      payload: { iteration: 3 },
    });
    expect(parseGoalFrame(frame("goal.status_changed", '{"status":"paused"}'))).toEqual({
      type: "status_changed",
      payload: { status: "paused" },
    });
    expect(parseGoalFrame(frame("goal.completed", '{"verified":true}'))).toEqual({
      type: "completed",
      payload: { verified: true },
    });
    expect(parseGoalFrame(frame("error", '{"message":"z"}'))).toMatchObject({
      type: "error",
      message: "z",
    });
  });
});

describe("capturePairFragment", () => {
  const storage = () => {
    const map = new Map();
    return {
      getItem: (k) => (map.has(k) ? map.get(k) : null),
      setItem: (k, v) => map.set(k, String(v)),
      removeItem: (k) => map.delete(k),
    };
  };

  it("stores the token and strips the fragment from the URL", () => {
    const ls = storage();
    const replaceState = vi.fn();
    const win = {
      location: { hash: "#token=abc123", pathname: "/", search: "" },
      localStorage: ls,
      history: { replaceState },
    };
    expect(capturePairFragment(win)).toBe("abc123");
    expect(ls.getItem("oxagent.gatewayToken")).toBe("abc123");
    // Stripped to path+search — the token must not linger in the address bar
    // or history entries.
    expect(replaceState).toHaveBeenCalledWith(null, "", "/");
  });

  it("leaves URLs without a token fragment alone", () => {
    const ls = storage();
    const win = {
      location: { hash: "", pathname: "/x", search: "?a=1" },
      localStorage: ls,
      history: { replaceState: vi.fn() },
    };
    expect(capturePairFragment(win)).toBeNull();
    expect(ls.getItem("oxagent.gatewayToken")).toBeNull();
    expect(win.history.replaceState).not.toHaveBeenCalled();
  });
});

describe("claimPairFragment", () => {
  const storage = () => {
    const map = new Map();
    return {
      getItem: (k) => (map.has(k) ? map.get(k) : null),
      setItem: (k, v) => map.set(k, String(v)),
      removeItem: (k) => map.delete(k),
    };
  };

  const winFor = (hash) => ({
    location: { hash, pathname: "/", search: "" },
    localStorage: storage(),
    sessionStorage: storage(),
    history: { replaceState: vi.fn() },
  });

  it("exchanges a one-time code for the device's own token", async () => {
    const win = winFor("#pair=482913");
    const fetchImpl = vi.fn(async () => ({
      ok: true,
      json: async () => ({ token: "oxd_" + "b".repeat(64) }),
    }));
    const token = await claimPairFragment(win, fetchImpl);
    expect(token).toBe("oxd_" + "b".repeat(64));
    expect(win.localStorage.getItem("oxagent.gatewayToken")).toBe(token);
    // The claim route is the one unauthenticated call: no Authorization header
    // can exist yet, and the code is the whole credential.
    const [path, init] = fetchImpl.mock.calls[0];
    expect(path).toBe("/api/v1/pairing/claim");
    expect(init.headers.Authorization).toBeUndefined();
    expect(JSON.parse(init.body)).toEqual({ code: "482913", name: "Browser" });
    // Stripped, like the token fragment: the code must not survive in history.
    expect(win.history.replaceState).toHaveBeenCalledWith(null, "", "/");
  });

  it("keeps the server's refusal readable and stores no token", async () => {
    const win = winFor("#pair=000000");
    const fetchImpl = vi.fn(async () => ({
      ok: false,
      status: 401,
      text: async () => JSON.stringify({ error: "invalid or expired claim code" }),
    }));
    expect(await claimPairFragment(win, fetchImpl)).toBeNull();
    expect(win.localStorage.getItem("oxagent.gatewayToken")).toBeNull();
    // The page reloads into an unauthenticated app; this is the only reason
    // the operator can be shown.
    expect(win.sessionStorage.getItem("oxagent.pairError")).toBe(
      "invalid or expired claim code",
    );
  });

  it("treats a tokenless success as a failure", async () => {
    const win = winFor("#pair=111111");
    const fetchImpl = vi.fn(async () => ({ ok: true, json: async () => ({}) }));
    expect(await claimPairFragment(win, fetchImpl)).toBeNull();
    expect(win.localStorage.getItem("oxagent.gatewayToken")).toBeNull();
    expect(win.sessionStorage.getItem("oxagent.pairError")).toContain("no token");
  });

  it("does nothing when the URL carries no code", async () => {
    const win = winFor("#token=abc");
    const fetchImpl = vi.fn();
    expect(await claimPairFragment(win, fetchImpl)).toBeNull();
    expect(fetchImpl).not.toHaveBeenCalled();
  });
});

describe("installBrowserTransport", () => {
  beforeEach(() => {
    _resetInstallForTests();
    delete window.__TAURI_INTERNALS__;
    localStorage.clear();
  });

  afterEach(() => {
    _resetInstallForTests();
    delete window.__TAURI_INTERNALS__;
    vi.unstubAllGlobals();
    localStorage.clear();
  });

  it("installs once, marks web mode, and refuses when internals exist", () => {
    delete window.__TAURI_INTERNALS__;
    expect(isWebMode()).toBe(false);
    expect(installBrowserTransport()).toBe(true);
    expect(isWebMode()).toBe(true);
    expect(window.__TAURI_INTERNALS__.webShim).toBe(true);
    // Idempotent: a second call is a no-op, not a reinstall.
    delete window.__TAURI_INTERNALS__;
    expect(installBrowserTransport()).toBe(false);
    expect(window.__TAURI_INTERNALS__).toBeUndefined();
  });

  it("answers gateway_request via same-origin fetch with the {status, body} shape", async () => {
    delete window.__TAURI_INTERNALS__;
    installBrowserTransport();
    const fetch = vi.fn(async () => ({
      status: 200,
      text: async () => '{"name":"OxAgent"}',
    }));
    vi.stubGlobal("fetch", fetch);
    const result = await window.__TAURI_INTERNALS__.invoke("gateway_request", {
      path: "/api/v1/info",
      token: "sec",
      method: "GET",
    });
    expect(result).toEqual({ status: 200, body: '{"name":"OxAgent"}' });
    expect(fetch).toHaveBeenCalledWith(
      "/api/v1/info",
      expect.objectContaining({
        method: "GET",
        headers: expect.objectContaining({ Authorization: "Bearer sec" }),
      }),
    );
  });

  it("serves the token from localStorage and production-semantics stubs", async () => {
    delete window.__TAURI_INTERNALS__;
    installBrowserTransport();
    localStorage.setItem("oxagent.gatewayToken", "stored-token");
    expect(await window.__TAURI_INTERNALS__.invoke("gateway_auth_token")).toBe("stored-token");
    expect(await window.__TAURI_INTERNALS__.invoke("is_dev_build")).toBe(false);
    expect(await window.__TAURI_INTERNALS__.invoke("choose_attachments")).toEqual([]);
    expect(await window.__TAURI_INTERNALS__.invoke("pick_project_folder")).toBeNull();
  });

  it("throws explicitly for desktop-only and unknown commands", async () => {
    delete window.__TAURI_INTERNALS__;
    installBrowserTransport();
    await expect(window.__TAURI_INTERNALS__.invoke("spawn_terminal", {})).rejects.toThrow(
      /desktop app only/,
    );
    await expect(window.__TAURI_INTERNALS__.invoke("rotate_gateway_token", {})).rejects.toThrow(
      /desktop app only/,
    );
    await expect(window.__TAURI_INTERNALS__.invoke("never_heard_of_it", {})).rejects.toThrow(
      /unshimmed/,
    );
  });

  it("opens http(s) URLs natively and rejects other schemes", async () => {
    delete window.__TAURI_INTERNALS__;
    installBrowserTransport();
    const open = vi.fn();
    vi.stubGlobal("open", open);
    await window.__TAURI_INTERNALS__.invoke("open_in_browser", { url: "https://example.com" });
    expect(open).toHaveBeenCalledWith("https://example.com", "_blank", "noopener,noreferrer");
    await expect(
      window.__TAURI_INTERNALS__.invoke("open_in_browser", { url: "file:///etc/passwd" }),
    ).rejects.toThrow(/http\/https/);
  });
});
