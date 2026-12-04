// The web harness's Attach… button: outside the Tauri shell there is no
// native picker — the click opens a real file input, the selection uploads
// through the gateway, and the staged path joins the draft like a paste.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { attachFiles } from "./messaging.js";

function fakeFile(name, type, bytes = [1, 2, 3]) {
  return { name, type, arrayBuffer: async () => new Uint8Array(bytes).buffer };
}

/// Route the picker to a stub input — a plain object shaped like the one
/// `attachFilesWeb` builds (happy-dom's `input.files` is not redefinable).
/// The click resolves with the given files.
function stubFilePicker(files) {
  const realCreate = document.createElement.bind(document);
  vi.spyOn(document, "createElement").mockImplementation((tag) => {
    if (tag !== "input") return realCreate(tag);
    const listeners = {};
    return {
      type: "file",
      multiple: true,
      files,
      addEventListener: (name, handler) => {
        listeners[name] = handler;
      },
      click: () => {
        listeners.change?.({ target: { files } });
      },
    };
  });
}

describe("attachFiles outside the native picker", () => {
  beforeEach(() => {
    // Three tests install the picker stub; without a restore each spy wraps the
    // previous one, so `realCreate` becomes the earlier spy and every non-input
    // createElement recurses until the stack dies.
    vi.restoreAllMocks();
    state.toasts = [];
    state.error = null;
    state.selectedSessionId = "s1";
    state.attachments = [];
    invokeMock.mockReset();
  });

  it("guides when no thread is open — there is nothing to attach into", async () => {
    delete window.__TAURI_INTERNALS__;
    state.selectedSessionId = null;
    await attachFiles();
    expect(state.toasts.some((t) => /thread/.test(t.message))).toBe(true);
    // Guidance, not a failure: no global error banner.
    expect(state.error).toBeNull();
  });

  it("uploads a picked file through the gateway and stages the returned path", async () => {
    window.__TAURI_INTERNALS__ = { invoke: async () => [], webShim: true };
    stubFilePicker([fakeFile("shot.png", "image/png")]);
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ path: "/ws/.oxagent/uploads/abc-shot.png", name: "shot.png" }),
    });
    await attachFiles();
    const uploads = invokeMock.mock.calls.filter(
      ([, args]) => args.path === "/api/v1/sessions/s1/uploads",
    );
    expect(uploads).toHaveLength(1);
    const [, args] = uploads[0];
    expect(args.method).toBe("POST");
    expect(JSON.parse(args.body).filename).toBe("shot.png");
    expect(state.attachments).toEqual(["/ws/.oxagent/uploads/abc-shot.png"]);
    expect(state.toasts.at(-1).type).toBe("good");
    // Guidance, not a failure.
    expect(state.error).toBeNull();
  });

  it("leaves nothing staged when the upload fails", async () => {
    window.__TAURI_INTERNALS__ = { invoke: async () => [], webShim: true };
    stubFilePicker([fakeFile("shot.png", "image/png")]);
    invokeMock.mockResolvedValue({ status: 500, body: "" });
    await attachFiles();
    expect(state.attachments).toEqual([]);
    expect(state.toasts.at(-1).type).toBe("bad");
  });

  it("stays silent when the picker comes back empty", async () => {
    window.__TAURI_INTERNALS__ = { invoke: async () => [], webShim: true };
    stubFilePicker([]);
    await attachFiles();
    expect(invokeMock).not.toHaveBeenCalled();
    expect(state.attachments).toEqual([]);
    expect(state.toasts).toEqual([]);
  });
});
