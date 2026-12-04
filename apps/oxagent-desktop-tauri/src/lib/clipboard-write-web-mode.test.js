// Browser mode (the paired-phone build the gateway itself serves) has no shell
// to ask: a copy must not pay a native IPC round-trip that can never be
// answered there, even though `__TAURI_INTERNALS__` exists.

import { describe, it, expect, beforeEach, vi } from "vitest";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args) => invokeMock(...args) }));
vi.mock("../web/browser-transport.js", async (importOriginal) => ({
  ...(await importOriginal()),
  isWebMode: () => true,
}));

const { writeClipboardText } = await import("./clipboard-write.js");

beforeEach(() => {
  invokeMock.mockReset();
  window.__TAURI_INTERNALS__ = { invoke: () => {} };
});

describe("writeClipboardText in browser mode", () => {
  it("never asks the shell", async () => {
    const writeText = vi.fn().mockResolvedValue();
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    expect(await writeClipboardText("pairing link")).toBe(true);
    expect(writeText).toHaveBeenCalledWith("pairing link");
    expect(invokeMock).not.toHaveBeenCalled();
    delete window.__TAURI_INTERNALS__;
  });
});
