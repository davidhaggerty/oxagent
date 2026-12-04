// Keyboard-shortcut tests: the global keydown handler in actions.js binds
// Cmd/Ctrl+K (search), Cmd/Ctrl+N (new thread), Cmd/Ctrl+B (sidebar), and
// 1/2/3/4 (tab switch in rail order). These assert the state transitions;
// the Tauri invoke mock is reset so new-thread doesn't carry state between
// cases.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";
import { showToast } from "../render/_internal.js";
import "../actions.js";

function keydown(key, { meta = false, ctrl = false } = {}) {
  // Dispatch on document.body with no modifier on the target so the handler's
  // "is the user typing?" check sees a non-input element.
  const event = new KeyboardEvent("keydown", {
    key,
    bubbles: true,
    metaKey: meta,
    ctrlKey: ctrl,
  });
  // `target` is read-only; the handler reads event.target.tagName, which for an
  // event dispatched on <body> is "BODY" — not an input — so it won't be skipped.
  document.body.dispatchEvent(event);
  return event;
}

// A minimal composer form + draft textarea the ⌘Enter routing reads. The
// actions clear the draft via state; the DOM node only carries the typed text.
function composerDom() {
  document.querySelector('[data-form="send-message"]')?.remove();
  const form = document.createElement("form");
  form.dataset.form = "send-message";
  const ta = document.createElement("textarea");
  ta.dataset.input = "draft";
  form.append(ta);
  document.body.append(form);
  return form;
}

describe("global keyboard shortcuts", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.centerTab = "chat";
    state.sidebarOpen = true;
    state.sessions = [];
    state.selectedSessionId = null;
    state.search = "";
    state.modal = null;
  });

  it("Cmd/Ctrl+B toggles the sidebar rail", () => {
    expect(state.sidebarOpen).toBe(true);
    keydown("b", { meta: true });
    expect(state.sidebarOpen).toBe(false);
    keydown("b", { ctrl: true });
    expect(state.sidebarOpen).toBe(true);
  });

  it("Cmd/Ctrl+R refreshes the Canvas pane when the Canvas tab is showing", () => {
    state.sidePanel.open = true;
    state.sidePanel.tabs = [{ id: "canvas", type: "canvas" }];
    state.sidePanel.activeTabId = "canvas";
    state.canvas.tabs = [{
      id: "t1",
      session_id: "s1",
      kind: "html",
      title: "Doc",
      content_path: "doc.html",
      created_at: "2026-09-02T10:00:00Z",
      updated_at: "2026-09-02T10:00:00Z",
    }];
    state.canvas.activeTabId = "t1";
    state.selectedSessionId = "s1";
    // cancelable matters: preventDefault on a non-cancelable synthetic event
    // is a silent no-op, which would make this assertion read false. The
    // claimed key means the pane refresh handled it — the platform page-reload
    // never fires (the refresh path itself is the canvas actions' + state's
    // own test surface).
    let event = new KeyboardEvent("keydown", { key: "r", bubbles: true, cancelable: true, metaKey: true });
    document.body.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
    event = new KeyboardEvent("keydown", { key: "r", bubbles: true, cancelable: true, ctrlKey: true });
    document.body.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  });

  it("Cmd/Ctrl+R keeps the platform reload when no Canvas pane is showing", () => {
    state.sidePanel.open = false;
    let event = new KeyboardEvent("keydown", { key: "r", bubbles: true, cancelable: true, metaKey: true });
    document.body.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(false);
    // The panel showing a DIFFERENT tab doesn't claim the key either.
    state.sidePanel.open = true;
    state.sidePanel.tabs = [{ id: "review", type: "review" }];
    state.sidePanel.activeTabId = "review";
    event = new KeyboardEvent("keydown", { key: "r", bubbles: true, cancelable: true, ctrlKey: true });
    document.body.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(false);
  });

  it("1/2/3/4 navigates in rail order: 2 toggles the Command Center window", () => {
    expect(state.centerTab).toBe("chat");
    // 2 toggles the floating Command Center window (not a center tab).
    keydown("2");
    expect(state.floatWindows.command.open).toBe(true);
    expect(state.centerTab).toBe("chat");
    keydown("2");
    expect(state.floatWindows.command.open).toBe(false);
    keydown("3");
    expect(state.centerTab).toBe("benchmarks");
    keydown("4");
    expect(state.centerTab).toBe("analytics");
    keydown("1");
    expect(state.centerTab).toBe("chat");
  });

  it("digits do not switch tabs while typing in a text field", () => {
    state.centerTab = "chat";
    const input = document.createElement("input");
    document.body.append(input);
    input.focus();
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "2", bubbles: true }));
    expect(state.centerTab).toBe("chat");
    input.remove();
  });

  it("Cmd/Ctrl+K opens the sidebar and focuses the search input", async () => {
    state.sidebarOpen = false;
    // Render a search input into the sidebar so the focus target exists.
    const sidebar = document.querySelector("#threadSidebar");
    sidebar.innerHTML = '<input data-input="search" />';
    keydown("k", { meta: true });
    expect(state.sidebarOpen).toBe(true);
    // Focus happens inside requestAnimationFrame; let the frame flush.
    await new Promise((r) => requestAnimationFrame(r));
    await new Promise((r) => setTimeout(r, 0));
    expect(document.activeElement?.dataset?.input).toBe("search");
    sidebar.innerHTML = "";
  });

  it("Cmd/Ctrl+K routes to the Chat tab before focusing search", async () => {
    // Regression: the search input is chat-only, so from Benchmarks/Analytics
    // Cmd+K would otherwise be a silent dead key. It switches to chat first.
    state.centerTab = "analytics";
    state.sidebarOpen = true;
    const sidebar = document.querySelector("#threadSidebar");
    sidebar.innerHTML = '<input data-input="search" />';
    keydown("k", { meta: true });
    expect(state.centerTab).toBe("chat");
    await new Promise((r) => requestAnimationFrame(r));
    await new Promise((r) => setTimeout(r, 0));
    expect(document.activeElement?.dataset?.input).toBe("search");
    sidebar.innerHTML = "";
  });

  it("switching away from chat drops the thread-search filter", () => {
    // The search input is chat-only; a stale filter set on chat must not
    // silently re-apply to a new thread list when returning.
    state.search = "benchmark";
    state.centerTab = "chat";
    keydown("4"); // → analytics
    expect(state.centerTab).toBe("analytics");
    expect(state.search).toBe("");
  });

  it("Escape interrupts an active stream (advertised by the composer hint)", async () => {
    state.selectedSessionId = "s1";
    // The streaming reducer sets state.streaming once a run starts; the keyboard
    // handler treats a truthy streaming slice on the selected session as "busy".
    const { state: live } = await import("../state.js");
    live.streaming = { sessionId: "s1", status: "streaming", content: "par" };
    invokeMock.mockResolvedValue("{}");
    keydown("Escape");
    // Flush the async stop call.
    await new Promise((r) => setTimeout(r, 0));
    // The handler should have fired a cancel call against the gateway invoke.
    const calls = invokeMock.mock.calls.map((c) => JSON.stringify(c)).join("\n");
    expect(calls).toMatch(/oxloop\/cancel|cancel/);
    live.streaming = null;
  });

  it("Escape still peels an open menu before interrupting a run", async () => {
    state.selectedSessionId = "s1";
    const { state: live } = await import("../state.js");
    live.streaming = { sessionId: "s1", status: "streaming", content: "x" };
    live.menuOpen = true;
    invokeMock.mockClear();
    keydown("Escape");
    await new Promise((r) => setTimeout(r, 0));
    // The menu closes; no cancel call fires on this press (one layer per press).
    expect(live.menuOpen).toBe(false);
    expect(invokeMock).not.toHaveBeenCalled();
    live.streaming = null;
  });

  it("Escape interrupts a gateway-driven run with no client stream", async () => {
    // A run that survived a reload has no streaming slice — state.oxloop is the
    // active run. Esc must still cancel it via the oxloop endpoint, or the
    // advertised "esc to interrupt" hint is a dead promise for background runs.
    state.selectedSessionId = "s1";
    const { state: live } = await import("../state.js");
    live.oxloop = { run_id: "r1", status: "running" };
    invokeMock.mockResolvedValue("{}");
    keydown("Escape");
    await new Promise((r) => setTimeout(r, 10));
    const calls = invokeMock.mock.calls.map((c) => JSON.stringify(c)).join("\n");
    expect(calls).toMatch(/oxloop\/cancel/);
    live.oxloop = null;
  });

  it("1/2/3 does not switch the tab while a modal is open", () => {
    state.centerTab = "chat";
    const dialog = document.querySelector("#modal");
    dialog.showModal();
    keydown("2");
    expect(state.centerTab).toBe("chat");
    dialog.close();
  });

  it("modifier shortcuts (K/N/B) do not fire while a modal is open", () => {
    // The digit bindings already suppress under a modal; the modifier bindings
    // must too, or e.g. Cmd+N silently creates a thread (and re-renders the
    // active session) while the user is mid-edit in a form.
    state.sidebarOpen = true;
    state.sessions = [];
    const dialog = document.querySelector("#modal");
    dialog.showModal();
    keydown("n", { meta: true });
    expect(state.sessions).toHaveLength(0);
    expect(invokeMock).not.toHaveBeenCalled();
    keydown("b", { meta: true });
    expect(state.sidebarOpen).toBe(true);
    dialog.close();
  });

  it("⌘/Ctrl+Enter mid-run is the Steer keyboard path, not a queue (desktop stream)", async () => {
    // The submit button IS Queue, so before this routing Enter (and a plain
    // ⌘Enter submit) could only ever queue — steering had no keyboard path
    // and the live recovery was stop-and-resend. With a desktop-owned stream
    // the routing mirrors the on-screen Steer button: re-queue as priority.
    const form = composerDom();
    const ta = form.querySelector("textarea");
    ta.value = "pivot to the failing test";
    state.selectedSessionId = "s1";
    const { state: live, queuedMessages } = await import("../state.js");
    live.streaming = { sessionId: "s1", status: "streaming", content: "" };
    const submitSpy = vi.fn();
    form.requestSubmit = submitSpy;

    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, metaKey: true }));
    expect(submitSpy).not.toHaveBeenCalled();
    const queued = queuedMessages("s1");
    expect(queued).toHaveLength(1);
    expect(queued[0].kind).toBe("steer");
    expect(queued[0].message).toBe("pivot to the failing test");
    live.streaming = null;
  });

  it("⌘/Ctrl+Enter with an attached gateway run injects the draft (steer-active-run)", async () => {
    invokeMock.mockResolvedValue({ status: 200, body: "{}" });
    const form = composerDom();
    const ta = form.querySelector("textarea");
    ta.value = "smaller scope, please";
    // steer-active-run reads the draft from state (the composer keeps the
    // two in sync while typing), so the state copy is the one that ships.
    state.drafts.s1 = "smaller scope, please";
    state.selectedSessionId = "s1";
    const { state: live } = await import("../state.js");
    live.oxloop = { run_id: "r1", status: "running" };
    live.streaming = null;
    const submitSpy = vi.fn();
    form.requestSubmit = submitSpy;

    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, ctrlKey: true }));
    await new Promise((r) => setTimeout(r, 0));
    expect(submitSpy).not.toHaveBeenCalled();
    const steer = invokeMock.mock.calls.filter(
      ([cmd, args]) =>
        cmd === "gateway_request" &&
        String(args?.path || "") === "/api/v1/sessions/s1/message",
    );
    expect(steer).toHaveLength(1);
    const body = JSON.parse(steer[0][1].body);
    expect(body.delivery).toBe("inject");
    expect(body.message).toBe("smaller scope, please");
    live.oxloop = null;
  });

  it("⌘/Ctrl+Enter mid-run with an empty draft sends nothing", async () => {
    invokeMock.mockResolvedValue({ status: 200, body: "{}" });
    const form = composerDom();
    const ta = form.querySelector("textarea");
    ta.value = "   ";
    state.selectedSessionId = "s1";
    const { state: live } = await import("../state.js");
    live.oxloop = { run_id: "r1", status: "running" };
    live.streaming = null;
    const submitSpy = vi.fn();
    form.requestSubmit = submitSpy;

    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, metaKey: true }));
    await new Promise((r) => setTimeout(r, 0));
    expect(invokeMock).not.toHaveBeenCalled();
    expect(submitSpy).not.toHaveBeenCalled();
    live.oxloop = null;
  });

  it("⌘/Ctrl+Enter idle stays a plain send", () => {
    state.selectedSessionId = "s1";
    const form = composerDom();
    const ta = form.querySelector("textarea");
    ta.value = "hello";
    const submitSpy = vi.fn();
    form.requestSubmit = submitSpy;

    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, metaKey: true }));
    expect(submitSpy).toHaveBeenCalledTimes(1);
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("Enter does not submit while an IME composition is in progress (CJK input)", () => {
    // Regression: the Enter that confirms an IME candidate (e.g. picking a
    // pinyin syllable) would otherwise submit the message immediately, sending partial
    // text. The isComposing guard must suppress Enter-to-send during composition.
    const form = document.createElement("form");
    form.dataset.form = "send-message";
    const ta = document.createElement("textarea");
    ta.dataset.input = "draft";
    form.append(ta);
    document.body.append(form);
    const submitSpy = vi.fn();
    form.addEventListener("submit", (e) => { e.preventDefault(); submitSpy(); });
    form.requestSubmit = submitSpy;

    // Normal Enter (no composition) → submits.
    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    expect(submitSpy).toHaveBeenCalledTimes(1);

    // Enter during IME composition → does NOT submit.
    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, isComposing: true }));
    expect(submitSpy).toHaveBeenCalledTimes(1);
  });

  it("Enter sends a fully-typed slash command; a partial prefix still completes (F3)", async () => {
    // e2e audit F3: with the autocomplete open and the draft already equal to
    // the highlighted command, Enter must SEND the bare command — "accepting"
    // the completion only appends a trailing space, so the keystroke looks
    // swallowed and the command never runs until the operator discovers Esc.
    const { openSlashAutocomplete, slashAutocompleteOpen, closeSlashAutocomplete } =
      await import("../render/slash-commands.js");
    const form = document.createElement("form");
    form.dataset.form = "send-message";
    const ta = document.createElement("textarea");
    ta.dataset.input = "draft";
    form.append(ta);
    document.body.append(form);
    const submitSpy = vi.fn();
    form.requestSubmit = submitSpy;

    // Fully typed: Enter sends the draft as-is.
    ta.value = "/status";
    openSlashAutocomplete(ta);
    expect(slashAutocompleteOpen()).toBe(true);
    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    expect(submitSpy).toHaveBeenCalledTimes(1);
    expect(ta.value).toBe("/status");
    expect(slashAutocompleteOpen()).toBe(false);

    // Partial prefix: Enter completes (adds the command + trailing space).
    ta.value = "/st";
    openSlashAutocomplete(ta);
    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    expect(submitSpy).toHaveBeenCalledTimes(1); // still exactly one send
    expect(ta.value).toBe("/status ");
    closeSlashAutocomplete();
    try { form.remove(); } catch { /* happy-dom parent-swap quirk on teardown */ }
  });

  it("a draft in progress reaches the command popup, and Enter completes only the token", async () => {
    // PK-1: the input handler's trigger is caret-driven, so it must fire from
    // a real `input` event with the caret inside a `/token` — and Enter must
    // complete that token span without sending the prose around it.
    const { slashAutocompleteOpen, closeSlashAutocomplete } =
      await import("../render/slash-commands.js");
    state.selectedSessionId = "wiring-session";
    const form = composerDom();
    const ta = form.querySelector('textarea[data-input="draft"]');
    const submitSpy = vi.fn();
    form.requestSubmit = submitSpy;

    ta.value = "please run /st";
    ta.setSelectionRange(ta.value.length, ta.value.length);
    ta.dispatchEvent(new Event("input", { bubbles: true }));
    expect(slashAutocompleteOpen()).toBe(true);
    expect(document.querySelector("#slashAutocomplete")).not.toBeNull();

    ta.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    expect(ta.value).toBe("please run /status ");
    expect(submitSpy).not.toHaveBeenCalled();
    expect(slashAutocompleteOpen()).toBe(false);

    closeSlashAutocomplete();
    state.selectedSessionId = null;
    try { form.remove(); } catch { /* happy-dom parent-swap quirk on teardown */ }
  });

  it("Escape clears the thread search when the search input is focused", () => {
    // Convention: Esc clears an active search filter instead of peeling
    // overlays or interrupting a run. Only fires when the search input itself
    // is focused + has an active filter.
    state.search = "benchmark";
    const input = document.createElement("input");
    input.dataset.input = "search";
    document.body.append(input);
    input.focus();
    keydown("Escape");
    expect(state.search).toBe("");
    input.remove();
  });

  it("Escape clears the skills filter when its input is focused", () => {
    state.skillsSearch = "python";
    const input = document.createElement("input");
    input.dataset.input = "skills-search";
    document.body.append(input);
    input.focus();
    keydown("Escape");
    expect(state.skillsSearch).toBe("");
    input.remove();
  });

  it("Escape clears the lab filter when its input is focused", () => {
    state.labSearch = "python";
    const input = document.createElement("input");
    input.dataset.input = "lab-search";
    document.body.append(input);
    input.focus();
    keydown("Escape");
    expect(state.labSearch).toBe("");
    input.remove();
  });

  it("Escape does NOT clear the skills filter when another element is focused", () => {
    state.skillsSearch = "python";
    keydown("Escape");
    expect(state.skillsSearch).toBe("python");
  });

  it("Escape does NOT clear the search when the search input is not focused", () => {
    // Esc from elsewhere (e.g. the transcript) must not wipe an active filter —
    // it should peel overlays or interrupt a run as usual.
    state.search = "benchmark";
    state.menuOpen = true;
    keydown("Escape");
    // The menu peeled, but the search survives.
    expect(state.menuOpen).toBe(false);
    expect(state.search).toBe("benchmark");
  });

  it("? opens the keyboard-shortcuts cheatsheet", () => {
    const dialog = document.querySelector("#modal");
    expect(dialog.open).toBe(false);
    keydown("?");
    expect(dialog.open).toBe(true);
    dialog.close();
  });

  it("/ also opens the cheatsheet (reachable on non-US layouts)", () => {
    // Regression: '?' requires Shift on US/QWERTY and is on a different shift
    // plane or absent on QWERTZ/AZERTY. '/' is reachable on every layout.
    const dialog = document.querySelector("#modal");
    expect(dialog.open).toBe(false);
    keydown("/");
    expect(dialog.open).toBe(true);
    dialog.close();
  });
});


// ── F-DP-34 conversions: the esc-to-interrupt source-text pins above the
// fold in ux.test.js drove nothing — these drive the real cascade per run
// mode, the editable-field guard, the peel order with two overlays open,
// and the toast TTL tiers under fake timers.

describe("esc-to-interrupt cascade, driven", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockResolvedValue("{}");
    state.selectedSessionId = "s1";
    state.streaming = null;
    state.oxloop = null;
    state.swarm = null;
    state.router = null;
  });

  it("interrupts a live swarm run", async () => {
    state.swarm = { sessionId: "s1", swarmRunId: "sw1", status: "running" };
    keydown("Escape");
    await new Promise((r) => setTimeout(r, 0));
    const calls = invokeMock.mock.calls.map((c) => JSON.stringify(c)).join("\n");
    expect(calls).toContain("/swarm/runs/sw1/cancel");
    state.swarm = null;
  });

  it("interrupts a live Auto-router run", async () => {
    state.router = { sessionId: "s1", routerRunId: "rr1", status: "running" };
    keydown("Escape");
    await new Promise((r) => setTimeout(r, 0));
    const calls = invokeMock.mock.calls.map((c) => JSON.stringify(c)).join("\n");
    expect(calls).toContain("/router/runs/rr1/cancel");
    state.router = null;
  });

  it("does not interrupt while the operator is typing in a field", async () => {
    state.streaming = { sessionId: "s1", status: "streaming", content: "x" };
    const input = document.createElement("input");
    document.body.append(input);
    input.focus();
    const event = new KeyboardEvent("keydown", { key: "Escape", bubbles: true });
    Object.defineProperty(event, "target", { value: input });
    // Reset at the event, not at the file: earlier tests in this file leave
    // session-pill hydration in flight (7 session pills + system-prompts), and
    // under full-suite load those GETs resolve inside THIS test's tick — so a
    // whole-file call count measures the file's async, not Escape's effect.
    invokeMock.mockClear();
    document.body.dispatchEvent(event);
    await new Promise((r) => setTimeout(r, 0));
    // The contract under test is "Escape does not interrupt": no cancel/stop
    // path fires. Unrelated in-flight GETs landing in the same tick are not a
    // regression of that contract, so they must not fail it either.
    const calls = invokeMock.mock.calls.map((c) => JSON.stringify(c)).join("\n");
    expect(calls).not.toMatch(/cancel|interrupt|steer|stop/i);
    input.remove();
    state.streaming = null;
  });
});

describe("Escape peel order with two overlays open", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockResolvedValue("{}");
    state.selectedSessionId = "s1";
    state.streaming = null;
    state.oxloop = null;
  });

  it("one Esc closes the card menu only; the gear menu needs its own press", async () => {
    state.streaming = { sessionId: "s1", status: "streaming", content: "x" };
    state.cardMenu = "bench-1";
    state.menuOpen = "gear";
    keydown("Escape");
    // Topmost-first: the card menu peeled, the menu below stayed open, and
    // the run was never interrupted.
    expect(state.cardMenu).toBeNull();
    expect(state.menuOpen).toBe("gear");
    const calls = invokeMock.mock.calls.map((c) => JSON.stringify(c)).join("\n");
    expect(calls).not.toMatch(/oxloop\/cancel|cancel/);
    keydown("Escape");
    expect(state.menuOpen).toBe(false);
    state.streaming = null;
  });
});

describe("toast TTL tiers under fake timers", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockResolvedValue("{}");
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("bad toasts live 5s, actionable 6s, plain 3s", () => {
    showToast("bad", "bad");
    showToast("action", "info", () => {});
    showToast("plain", "info");
    const ageOf = (message) => state.toasts.find((t) => t.message === message);
    vi.advanceTimersByTime(2999);
    expect(ageOf("plain")).toBeTruthy();
    vi.advanceTimersByTime(1);
    expect(ageOf("plain")).toBeUndefined();
    vi.advanceTimersByTime(1999);
    expect(ageOf("bad")).toBeTruthy();
    vi.advanceTimersByTime(1);
    expect(ageOf("bad")).toBeUndefined();
    vi.advanceTimersByTime(999);
    expect(ageOf("action")).toBeTruthy();
    vi.advanceTimersByTime(1);
    expect(ageOf("action")).toBeUndefined();
  });
});
