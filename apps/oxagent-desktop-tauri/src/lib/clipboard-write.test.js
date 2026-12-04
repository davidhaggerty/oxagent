// One clipboard write path for every copy action: the shell's native
// pasteboard write where there is a shell, the async web API where there is
// not, and execCommand last for a browser session with no clipboard API.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { invokeMock } from "../test/_harness.js";

const { writeClipboardText } = await import("./clipboard-write.js");

const writeText = vi.fn();
const execCommand = vi.fn();

function stubClipboard(value) {
  Object.defineProperty(navigator, "clipboard", { configurable: true, value });
}

beforeEach(() => {
  invokeMock.mockReset();
  writeText.mockReset();
  execCommand.mockReset();
  stubClipboard({ writeText });
  Object.defineProperty(document, "execCommand", { configurable: true, value: execCommand });
  // The desktop shell's IPC bridge — what `inDesktopShell()` reads.
  window.__TAURI_INTERNALS__ = { invoke: () => {} };
});

afterEach(() => {
  delete window.__TAURI_INTERNALS__;
});

describe("writeClipboardText", () => {
  it("writes through the shell in the desktop app, never through the webview", async () => {
    // The regression: the packaged app's WKWebView refuses
    // navigator.clipboard.writeText, so the shell owns the write and the web
    // API is not even attempted.
    invokeMock.mockResolvedValue(undefined);
    expect(await writeClipboardText("hi")).toBe(true);
    expect(invokeMock).toHaveBeenCalledWith("write_clipboard", { text: "hi" });
    expect(writeText).not.toHaveBeenCalled();
    expect(execCommand).not.toHaveBeenCalled();
  });

  it("falls back to the web API when the shell has no native writer", async () => {
    // A dev IPC shim or an older shell without the command.
    invokeMock.mockRejectedValue("Command write_clipboard not found");
    writeText.mockResolvedValue();
    expect(await writeClipboardText("hi")).toBe(true);
    expect(writeText).toHaveBeenCalledWith("hi");
  });

  it("falls back to the web API when the shell's writer fails", async () => {
    invokeMock.mockRejectedValue("pbcopy exited with exit status: 1");
    writeText.mockResolvedValue();
    expect(await writeClipboardText("hi")).toBe(true);
    expect(writeText).toHaveBeenCalledWith("hi");
  });

  it("uses the web API where there is no shell at all", async () => {
    delete window.__TAURI_INTERNALS__;
    writeText.mockResolvedValue();
    expect(await writeClipboardText("hi")).toBe(true);
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("uses the legacy rung when no shell and no clipboard API exist", async () => {
    // An insecure origin exposes no clipboard API: the throwaway selection
    // plus execCommand is the only path left.
    delete window.__TAURI_INTERNALS__;
    stubClipboard(undefined);
    execCommand.mockReturnValue(true);
    expect(await writeClipboardText("hi")).toBe(true);
    expect(execCommand).toHaveBeenCalledWith("copy");
  });

  it("reports failure when every path refuses", async () => {
    invokeMock.mockRejectedValue("could not start /usr/bin/pbcopy");
    writeText.mockRejectedValue(new Error("denied"));
    execCommand.mockReturnValue(false);
    expect(await writeClipboardText("hi")).toBe(false);
  });

  it("treats empty text as a no-op", async () => {
    expect(await writeClipboardText("")).toBe(false);
    expect(await writeClipboardText(undefined)).toBe(false);
    expect(writeText).not.toHaveBeenCalled();
    expect(invokeMock).not.toHaveBeenCalled();
  });
});
