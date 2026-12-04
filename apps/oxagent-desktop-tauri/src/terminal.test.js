// Tests for the embedded terminal module. The xterm Terminal + FitAddon and
// the Tauri `invoke`/`Channel` are mocked so these run under happy-dom
// without a real PTY or Tauri runtime.
//
// What we verify:
//   - openTerminal spawns the PTY (calls invoke("spawn_terminal"))
//   - concurrent openTerminal calls share one open (one PTY, one xterm)
//   - channel Output events are written to the term (term.write called)
//   - keystrokes (term.onData) are forwarded to invoke("write_terminal")
//   - writes are FIFO — one in flight, in keystroke order
//   - the pty opens on xterm's fitted grid, and every later fit is forwarded
//   - closeTerminal kills the PTY (invoke("kill_terminal")) and disposes xterm
//   - fitTerminal is a safe no-op when no session is live

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";

// ── Mocks ──────────────────────────────────────────────────────────────────

const mockChannel = { onmessage: null };
const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args) => invokeMock(...args),
  Channel: class {
    constructor() {
      Object.assign(this, mockChannel);
    }
  },
}));

// xterm mock: capture write calls + expose an onData/onResize disposable API
// mirroring the real Terminal's surface.
const writeMock = vi.fn();
const writelnMock = vi.fn();
const resetMock = vi.fn();
const onDataCallbacks = [];
const onResizeCallbacks = [];
const fitMock = vi.fn();
const disposeMock = vi.fn();
// The live Terminal instances, so a test can move xterm's grid the way a real
// fit does.
const mockTerms = [];

// happy-dom ships no ResizeObserver. The module observes its host so a panel
// animation, the drag handle, or a growing composer refits xterm (and the pty
// behind it); this stub records the observation and exposes the callback.
const resizeObservers = [];
class ResizeObserverStub {
  constructor(callback) {
    this.callback = callback;
    this.target = null;
    this.disconnected = false;
    resizeObservers.push(this);
  }
  observe(target) { this.target = target; }
  disconnect() { this.disconnected = true; }
}

vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    constructor() {
      // A plausible docked-panel grid. Deliberately not the pty's 80x24
      // default: the spawn must carry these numbers.
      this.cols = 100;
      this.rows = 30;
      mockTerms.push(this);
    }
    open() {}
    write(...args) { writeMock(...args); }
    writeln(...args) { writelnMock(...args); }
    reset(...args) { resetMock(...args); }
    focus() {}
    dispose(...args) { disposeMock(...args); }
    onData(cb) {
      onDataCallbacks.push(cb);
      return { dispose: () => {} };
    }
    onResize(cb) {
      onResizeCallbacks.push(cb);
      return { dispose: () => {} };
    }
    loadAddon() {}
    // Copy/paste/scroll shortcut support (attachCustomKeyEventHandler).
    attachCustomKeyEventHandler(cb) { this._keyHandler = cb; }
    hasSelection() { return false; }
    scrollLines() {}
    scrollToTop() {}
    scrollToBottom() {}
  },
}));
vi.mock("@xterm/addon-fit", () => ({
  FitAddon: class {
    fit(...args) { fitMock(...args); }
  },
}));

// ── Tests ──────────────────────────────────────────────────────────────────

describe("embedded terminal", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    writeMock.mockReset();
    writelnMock.mockReset();
    resetMock.mockReset();
    fitMock.mockReset();
    disposeMock.mockReset();
    onDataCallbacks.length = 0;
    onResizeCallbacks.length = 0;
    mockTerms.length = 0;
    resizeObservers.length = 0;
    // Install the observer stub for the mount path; restore per test.
    vi.stubGlobal("ResizeObserver", ResizeObserverStub);
    // Re-import fresh each time so the module-local `session` resets.
    vi.resetModules();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("openTerminal spawns a PTY and wires Output events to term.write", async () => {
    invokeMock.mockResolvedValue("term-1");
    const { openTerminal } = await import("./terminal.js");

    const host = document.createElement("div");
    const id = await openTerminal(host, "/some/cwd");

    expect(id).toBe("term-1");
    expect(invokeMock).toHaveBeenCalledWith(
      "spawn_terminal",
      expect.objectContaining({ cwd: "/some/cwd", shell: null })
    );
    // The Channel's onmessage handler is set; simulate an Output event.
    const channel = invokeMock.mock.calls[0][1].onEvent;
    channel.onmessage({ type: "output", id: "term-1", bytes: [104, 105] }); // "hi"
    expect(writeMock).toHaveBeenCalledWith(new Uint8Array([104, 105]));
  });

  it("forwards keystrokes (onData) to write_terminal", async () => {
    invokeMock.mockResolvedValue("term-2");
    const { openTerminal } = await import("./terminal.js");
    const host = document.createElement("div");
    await openTerminal(host, null);

    // Simulate the user typing "ls\n".
    onDataCallbacks[0]("ls\n");
    expect(invokeMock).toHaveBeenCalledWith(
      "write_terminal",
      expect.objectContaining({ id: "term-2", bytes: expect.any(Array) })
    );
    // The bytes are the UTF-8 encoding of "ls\n".
    const call = invokeMock.mock.calls.find((c) => c[0] === "write_terminal");
    expect(call[1].bytes).toEqual(Array.from(new TextEncoder().encode("ls\n")));
  });

  it("writes are FIFO: one in flight, drained in keystroke order", async () => {
    invokeMock.mockResolvedValue("term-6");
    const { openTerminal } = await import("./terminal.js");
    const host = document.createElement("div");
    await openTerminal(host, null);

    // Hold each write's resolution so the queue is observable — concurrent
    // writes would show three in flight immediately, and a reordering race
    // would show the payloads out of typed order.
    const pending = [];
    invokeMock.mockImplementation((cmd, args) => {
      if (cmd === "write_terminal") {
        return new Promise((resolve) => pending.push({ bytes: args.bytes, resolve }));
      }
      return Promise.resolve();
    });

    onDataCallbacks[0]("a");
    onDataCallbacks[0]("b");
    onDataCallbacks[0]("c");

    const writes = () => invokeMock.mock.calls.filter((c) => c[0] === "write_terminal");
    // Exactly one write in flight: "b" waits for "a", "c" for "b".
    expect(writes()).toHaveLength(1);

    pending[0].resolve();
    await new Promise((r) => setTimeout(r, 0));
    expect(writes()).toHaveLength(2);

    pending[1].resolve();
    await new Promise((r) => setTimeout(r, 0));
    expect(writes()).toHaveLength(3);

    pending[2].resolve();
    await new Promise((r) => setTimeout(r, 0));
    // The shell saw the keystrokes in the order the operator typed them.
    const sent = writes().map((c) => String.fromCharCode(...c[1].bytes));
    expect(sent).toEqual(["a", "b", "c"]);
  });

  it("concurrent openTerminal calls share one open (no stacked xterm + PTY)", async () => {
    // The spawn awaits (dynamic import + spawn_terminal) are an unguarded
    // window: the calls must share one open, or each mounts its own xterm and
    // PTY in the same host.
    let spawns = 0;
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "spawn_terminal") {
        spawns += 1;
        return new Promise((r) => setTimeout(() => r("term-7"), 5));
      }
      return Promise.resolve();
    });
    const { openTerminal } = await import("./terminal.js");
    const host = document.createElement("div");
    const [first, second] = await Promise.all([
      openTerminal(host, null),
      openTerminal(host, null),
    ]);
    expect(first).toBe("term-7");
    expect(second).toBe("term-7");
    expect(spawns).toBe(1);
  });

  it("closeTerminal racing an in-flight open tears the session down (no zombie PTY)", async () => {
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "spawn_terminal") return new Promise((r) => setTimeout(() => r("term-8"), 5));
      return Promise.resolve();
    });
    const { openTerminal, closeTerminal, terminalIsActive } = await import("./terminal.js");
    const host = document.createElement("div");
    const opening = openTerminal(host, null);
    // Close mid-open: it must wait out the spawn and kill what spawned, not
    // return early and leave the PTY running behind a shut panel.
    await closeTerminal();
    await opening;
    expect(invokeMock).toHaveBeenCalledWith("kill_terminal", { id: "term-8" });
    expect(terminalIsActive()).toBe(false);
  });

  it("exited event renders a marker and marks the session exited", async () => {
    invokeMock.mockResolvedValue("term-3");
    const { openTerminal, terminalIsActive } = await import("./terminal.js");
    const host = document.createElement("div");
    await openTerminal(host, null);

    const channel = invokeMock.mock.calls[0][1].onEvent;
    channel.onmessage({ type: "exited", id: "term-3", code: 0 });
    expect(writelnMock).toHaveBeenCalled();
    // The string passed to writeln should mention the exit.
    const arg = writelnMock.mock.calls[0][0];
    expect(arg).toMatch(/exit/);
    expect(terminalIsActive()).toBe(false);
  });

  it("does not forward keystrokes after the shell exits (no red error spam)", async () => {
    // Regression: after `exit`, every keystroke invoked write_terminal against
    // a dead PTY and printed a red "write failed" banner, filling the panel
    // with alarming error text for normal post-exit typing.
    invokeMock.mockResolvedValue("term-3b");
    const { openTerminal } = await import("./terminal.js");
    const host = document.createElement("div");
    await openTerminal(host, null);

    const channel = invokeMock.mock.calls[0][1].onEvent;
    // Type before exit — forwarded normally.
    onDataCallbacks[0]("ls\n");
    const writesBefore = invokeMock.mock.calls.filter((c) => c[0] === "write_terminal").length;
    expect(writesBefore).toBeGreaterThan(0);

    // Shell exits.
    channel.onmessage({ type: "exited", id: "term-3b", code: 0 });

    // Type after exit — must NOT invoke write_terminal (silent ignore).
    onDataCallbacks[0]("some text after exit\n");
    onDataCallbacks[0]("more text\n");
    const writesAfter = invokeMock.mock.calls.filter((c) => c[0] === "write_terminal").length;
    expect(writesAfter).toBe(writesBefore);
  });

  it("closeTerminal kills the PTY and disposes xterm", async () => {
    invokeMock.mockResolvedValue("term-4");
    const { openTerminal, closeTerminal } = await import("./terminal.js");
    const host = document.createElement("div");
    await openTerminal(host, null);
    await closeTerminal();

    expect(invokeMock).toHaveBeenCalledWith("kill_terminal", { id: "term-4" });
    expect(disposeMock).toHaveBeenCalled();
  });

  it("fitTerminal is a safe no-op when no session is live", async () => {
    const { fitTerminal } = await import("./terminal.js");
    expect(() => fitTerminal()).not.toThrow();
    expect(fitMock).not.toHaveBeenCalled();
  });

  it("clearTerminalReset resets the buffer WITHOUT killing the PTY", async () => {
    invokeMock.mockResolvedValue("term-5");
    const { openTerminal, clearTerminalReset } = await import("./terminal.js");
    const host = document.createElement("div");
    await openTerminal(host, null);

    clearTerminalReset();

    // term.reset() clears the buffer + scrollback in place.
    expect(resetMock).toHaveBeenCalled();
    // The PTY is untouched — no kill, no respawn. A running foreground job
    // and the shell's cwd/env survive a scrollback clear.
    const killed = invokeMock.mock.calls.some((c) => c[0] === "kill_terminal");
    expect(killed).toBe(false);
  });

  it("clearTerminalReset is a safe no-op when no session is mounted", async () => {
    const { clearTerminalReset } = await import("./terminal.js");
    expect(() => clearTerminalReset()).not.toThrow();
    expect(resetMock).not.toHaveBeenCalled();
    expect(invokeMock.mock.calls.some((c) => c[0] === "kill_terminal")).toBe(false);
  });

  it("spawns the pty on xterm's fitted grid, never the 80x24 default", async () => {
    // The bug: the pty opened at 80x24 while the viewport rendered ~130
    // columns, and nothing ever told the shell otherwise — fit() runs before
    // onResize exists, so that size change was never forwarded. The shell's
    // line editor then wrapped its prompt and echoed line against a width the
    // screen did not have, painting the command line over the prompt.
    invokeMock.mockResolvedValue("term-grid");
    const { openTerminal } = await import("./terminal.js");
    await openTerminal(document.createElement("div"), null);

    const term = mockTerms.at(-1);
    const call = invokeMock.mock.calls.find((c) => c[0] === "spawn_terminal");
    expect(call[1].cols).toBe(term.cols);
    expect(call[1].rows).toBe(term.rows);
    expect(call[1].cols).not.toBe(80);
  });

  it("forwards a viewport resize to the pty and skips an unchanged grid", async () => {
    invokeMock.mockResolvedValue("term-grid-2");
    const { openTerminal } = await import("./terminal.js");
    await openTerminal(document.createElement("div"), null);
    const term = mockTerms.at(-1);
    const resizes = () => invokeMock.mock.calls.filter((c) => c[0] === "resize_terminal");
    // Opening reconciled the pty to the grid it was spawned on: no resize.
    expect(resizes()).toHaveLength(0);

    // xterm refits (window grew) and notifies.
    term.cols = 132;
    term.rows = 41;
    onResizeCallbacks.at(-1)({ cols: 132, rows: 41 });
    expect(resizes().at(-1)[1]).toEqual({ id: "term-grid-2", cols: 132, rows: 41 });

    // The same grid again is a no-op — a no-change fit must not spray
    // SIGWINCH at the shell (each one redraws the whole prompt line).
    onResizeCallbacks.at(-1)({ cols: 132, rows: 41 });
    expect(resizes()).toHaveLength(1);
  });

  it("observes the terminal host so panel animation and drags refit xterm", async () => {
    invokeMock.mockResolvedValue("term-grid-3");
    const { openTerminal, closeTerminal } = await import("./terminal.js");
    const host = document.createElement("div");
    await openTerminal(host, null);

    const observer = resizeObservers.at(-1);
    expect(observer?.target).toBe(host);

    fitMock.mockClear();
    observer.callback([{ target: host, contentRect: { width: 900, height: 320 } }]);
    await new Promise((r) => setTimeout(r, 100)); // 60ms debounce
    expect(fitMock).toHaveBeenCalled();

    // Tearing the session down stops the observation; a leaked observer would
    // keep fitting a disposed terminal.
    await closeTerminal();
    expect(observer.disconnected).toBe(true);
  });
});
