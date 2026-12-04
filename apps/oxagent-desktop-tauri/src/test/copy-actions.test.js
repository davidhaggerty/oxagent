// The three clipboard copy actions (transcript Markdown, session id, single
// message) route BOTH clipboard outcomes through toasts — a refused write
// never surfaces as a bare rejection, so each handler wires the helper's
// result into a toast. Driven through the real `clicks` registry handlers with
// a stubbed navigator.clipboard (F-DP-34: replaces the source-text pins).

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";
import { clicks } from "../actions/sessions.js";

const writeText = vi.fn();

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ history: [] }) });
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
  // Every rung must fail for the failure toasts: no IPC bridge here, and the
  // execCommand fallback refuses.
  delete window.__TAURI_INTERNALS__;
  Object.defineProperty(document, "execCommand", { configurable: true, value: () => false });
  state.selectedSessionId = "copy-sess";
  state.sessions = [{ session_id: "copy-sess", title: "Copy Target" }];
  state.history = [
    { role: "user", content: "hello", timestamp: "2026-09-24T00:00:00Z" },
    { role: "assistant", content: "world", timestamp: "2026-09-24T00:00:01Z" },
  ];
  state.historyOffset = 0;
  state.messageFeedback = {};
});

const lastToast = () => state.toasts[state.toasts.length - 1];

describe("clipboard copy actions route both outcomes through toasts (F-DP-34)", () => {
  it("copy-transcript-markdown toasts success on write and failure on rejection", async () => {
    writeText.mockResolvedValue();
    await clicks["copy-transcript-markdown"]({ target: { dataset: {} }, sessionId: "copy-sess" });
    expect(writeText).toHaveBeenCalled();
    expect(lastToast().type).toBe("good");

    writeText.mockRejectedValue(new Error("denied"));
    await clicks["copy-transcript-markdown"]({ target: { dataset: {} }, sessionId: "copy-sess" });
    expect(lastToast().type).toBe("bad");
    expect(lastToast().message).toContain("Couldn't copy");
  });

  it("copy-session-id toasts success on write and failure on rejection", async () => {
    writeText.mockResolvedValue();
    await clicks["copy-session-id"]({ target: { dataset: {} }, sessionId: "copy-sess" });
    expect(writeText).toHaveBeenCalledWith("copy-sess");
    expect(lastToast().type).toBe("good");

    writeText.mockRejectedValue(new Error("denied"));
    await clicks["copy-session-id"]({ target: { dataset: {} }, sessionId: "copy-sess" });
    expect(lastToast().type).toBe("bad");
    expect(lastToast().message).toContain("session ID");
  });

  it("copy-message toasts success on write and failure on rejection", async () => {
    writeText.mockResolvedValue();
    await clicks["copy-message"]({ target: { dataset: { messageIndex: "1" } } });
    expect(writeText).toHaveBeenCalledWith("world");
    expect(lastToast().type).toBe("good");

    writeText.mockRejectedValue(new Error("denied"));
    await clicks["copy-message"]({ target: { dataset: { messageIndex: "1" } } });
    expect(lastToast().type).toBe("bad");
    expect(lastToast().message).toContain("Couldn't copy");
  });

  it("a bubble's own copy glyph acknowledges in place instead of toasting", async () => {
    // The transcript bubbles carry their own copy button (assistant at the head
    // of the feedback strip, user at the head of its action strip). A toast on
    // every bubble copy would be noise, so the glyph answers itself: the
    // `copied` state swaps in the check mark for ~1.2s.
    writeText.mockResolvedValue();
    const button = document.createElement("button");
    button.className = "message-copy-btn";
    button.dataset.messageIndex = "1";
    document.body.appendChild(button);
    const before = state.toasts?.length || 0;
    await clicks["copy-message"]({ target: button });
    expect(writeText).toHaveBeenCalledWith("world");
    expect(button.classList.contains("copied")).toBe(true);
    expect(button.getAttribute("aria-label")).toBe("Copied");
    expect(state.toasts?.length || 0).toBe(before, "no toast for an inline acknowledgement");
    button.remove();
  });

  it("still surfaces a refused write from a bubble's copy glyph", async () => {
    writeText.mockRejectedValue(new Error("denied"));
    const button = document.createElement("button");
    button.className = "message-copy-btn";
    button.dataset.messageIndex = "1";
    document.body.appendChild(button);
    await clicks["copy-message"]({ target: button });
    expect(button.classList.contains("copied")).toBe(false);
    expect(lastToast().type).toBe("bad");
    expect(lastToast().message).toContain("Couldn't copy");
    button.remove();
  });

  it("writes through the shell in the desktop app, not the webview", async () => {
    // The regression: the packaged app's WKWebView refuses writeText, so the
    // handler must reach for the shell's native pasteboard write instead of
    // toasting a failure.
    invokeMock.mockResolvedValue(undefined);
    writeText.mockClear();
    window.__TAURI_INTERNALS__ = { invoke: () => {} };
    try {
      await clicks["copy-message"]({ target: { dataset: { messageIndex: "1" } } });
      expect(invokeMock).toHaveBeenCalledWith("write_clipboard", { text: "world" });
      expect(writeText).not.toHaveBeenCalled();
      expect(lastToast().type).toBe("good");
    } finally {
      delete window.__TAURI_INTERNALS__;
    }
  });
});
