// Tests for paste-to-attach: clipboard files paste into the composer, spool
// through the Tauri `save_clipboard_attachment` bridge, and join the draft's
// attachment list through the same dedup path as the picker and drag & drop.
// Plain-text pastes pass through untouched.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "./test/_harness.js";
import {
  attachablePasteFile,
  fileToBase64,
  handleComposerPaste,
} from "./clipboard-attachments.js";
import "./main.js"; // registers the document-level paste listener

function fakeFile(name, type, bytes = [1, 2, 3]) {
  return {
    name,
    type,
    arrayBuffer: async () => new Uint8Array(bytes).buffer,
  };
}

function pasteEvent(files) {
  return {
    clipboardData: { files },
    preventDefault: vi.fn(),
  };
}

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T", project_root: "/ws" }];
  state.selectedSessionId = "s1";
  state.attachments = [];
  state.toasts = [];
  invokeMock.mockReset();
  window.__TAURI_INTERNALS__ = { bridge: true };
});

afterEach(() => {
  delete window.__TAURI_INTERNALS__;
});

describe("attachablePasteFile", () => {
  it("accepts gateway-supported image and text extensions", () => {
    expect(attachablePasteFile(fakeFile("shot.png", "image/png"))).toBe(true);
    expect(attachablePasteFile(fakeFile("notes.md", "text/markdown"))).toBe(true);
    expect(attachablePasteFile(fakeFile("main.rs", "text/plain"))).toBe(true);
  });

  it("accepts audio extensions, mirroring the gateway's audio set", () => {
    // The same list as the gateway's SUPPORTED_AUDIO_EXTENSIONS: a file the
    // composer refuses here would be refused again at send, so the two must
    // not drift apart.
    for (const name of ["a.mp3", "b.WAV", "c.m4a", "d.aac", "e.flac", "f.ogg", "g.opus", "h.weba"]) {
      expect(attachablePasteFile(fakeFile(name, ""))).toBe(true);
    }
  });

  it("still rejects an audio file whose name merely contains an audio word", () => {
    expect(attachablePasteFile(fakeFile("my-audio-notes.txt.bak", ""))).toBe(false);
  });

  it("accepts an image mime even without a usable extension", () => {
    expect(attachablePasteFile(fakeFile("image", "image/png"))).toBe(true);
  });

  it("rejects unsupported kinds and extensionless non-images", () => {
    expect(attachablePasteFile(fakeFile("clip.mov", "video/quicktime"))).toBe(false);
    expect(attachablePasteFile(fakeFile("app.app", ""))).toBe(false);
    expect(attachablePasteFile(fakeFile("noext", ""))).toBe(false);
    expect(attachablePasteFile(null)).toBe(false);
  });
});

describe("fileToBase64", () => {
  it("round-trips bytes", async () => {
    const b64 = await fileToBase64(fakeFile("a.png", "image/png", [72, 101, 108, 108, 111]));
    expect(b64).toBe(btoa("Hello"));
  });
});

describe("handleComposerPaste", () => {
  it("ignores plain-text pastes entirely", async () => {
    const event = pasteEvent([]);
    await handleComposerPaste(event);
    expect(event.preventDefault).not.toHaveBeenCalled();
    // Presence heartbeats (view-state) may ride in from the app boot at any
    // time; the paste path itself must bridge nothing.
    const bridgeCalls = invokeMock.mock.calls.filter(([command]) => command !== "gateway_request");
    expect(bridgeCalls).toHaveLength(0);
    expect(state.attachments).toEqual([]);
  });

  it("spools a pasted image into the session uploads dir and attaches it", async () => {
    invokeMock.mockResolvedValue("/ws/.oxagent/uploads/123-shot.png");
    await handleComposerPaste(pasteEvent([fakeFile("shot.png", "image/png")]));
    // The app boot (main.js above) heartbeats the view-state route once a
    // thread is selected — presence traffic, not this test's subject. Count
    // only the paste bridge.
    const bridgeCalls = invokeMock.mock.calls.filter(([command]) => command !== "gateway_request");
    expect(bridgeCalls).toHaveLength(1);
    const [command, args] = bridgeCalls[0];
    expect(command).toBe("save_clipboard_attachment");
    expect(args.dir).toBe("/ws/.oxagent/uploads");
    expect(args.filename).toBe("shot.png");
    expect(args.bytesBase64).toBe(btoa("\u0001\u0002\u0003"));
    expect(state.attachments).toEqual(["/ws/.oxagent/uploads/123-shot.png"]);
    expect(state.toasts.at(-1).type).toBe("good");
  });

  it("outside the desktop app, the paste uploads through the gateway instead", async () => {
    delete window.__TAURI_INTERNALS__;
    // A dead or refusing gateway degrades to a bad toast — the paste stays
    // consumed, nothing attaches, no crash.
    invokeMock.mockResolvedValue({ status: 503, body: "" });
    const event = pasteEvent([fakeFile("shot.png", "image/png")]);
    await handleComposerPaste(event);
    expect(event.preventDefault).toHaveBeenCalled();
    const uploads = invokeMock.mock.calls.filter(
      ([, args]) => args.path === "/api/v1/sessions/s1/uploads",
    );
    expect(uploads.length).toBeGreaterThanOrEqual(1);
    expect(state.attachments).toEqual([]);
    expect(state.toasts.at(-1).type).toBe("bad");
  });

  it("blocks the spool when the session has no workspace", async () => {
    state.sessions = [{ session_id: "s1", title: "T", project_root: null }];
    const event = pasteEvent([fakeFile("shot.png", "image/png")]);
    await handleComposerPaste(event);
    expect(event.preventDefault).toHaveBeenCalled();
    expect(invokeMock).not.toHaveBeenCalled();
    expect(state.toasts.at(-1).message).toMatch(/no workspace/i);
  });

  it("skips unsupported files without invoking the bridge", async () => {
    await handleComposerPaste(pasteEvent([fakeFile("clip.mov", "video/quicktime")]));
    expect(invokeMock).not.toHaveBeenCalled();
    expect(state.attachments).toEqual([]);
    expect(state.toasts.at(-1).message).toMatch(/unsupported/i);
  });

  it("surfaces a bridge failure as a bad toast and attaches nothing", async () => {
    invokeMock.mockRejectedValue(new Error("disk full"));
    await handleComposerPaste(pasteEvent([fakeFile("shot.png", "image/png")]));
    expect(state.attachments).toEqual([]);
    expect(state.toasts.at(-1).type).toBe("bad");
  });

  it("routes from a real paste event on the composer textarea", async () => {
    invokeMock.mockResolvedValue("/ws/.oxagent/uploads/456-shot.png");
    document.querySelector("#chatWorkspace").innerHTML =
      '<textarea data-input="draft"></textarea>';
    const textarea = document.querySelector('textarea[data-input="draft"]');
    const event = new Event("paste", { bubbles: true, cancelable: true });
    event.clipboardData = { files: [fakeFile("shot.png", "image/png")] };
    const prevented = vi.spyOn(event, "preventDefault");
    textarea.dispatchEvent(event);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(prevented).toHaveBeenCalled();
    expect(invokeMock).toHaveBeenCalled();
    expect(state.attachments).toEqual(["/ws/.oxagent/uploads/456-shot.png"]);
  });
});

describe("handleComposerPaste — the browser path (a paired phone)", () => {
  beforeEach(() => {
    // The browser transport's shim: same paste handler, gateway upload
    // instead of the native spool.
    window.__TAURI_INTERNALS__ = { webShim: true };
    invokeMock.mockReset();
  });

  const uploadCalls = () =>
    invokeMock.mock.calls.filter(([, args]) => args.path === "/api/v1/sessions/s1/uploads");

  it("uploads a pasted image through the gateway and attaches the staged path", async () => {
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ path: "/ws/.oxagent/uploads/abc-shot.png", name: "shot.png" }),
    });
    const event = pasteEvent([fakeFile("shot.png", "image/png")]);
    await handleComposerPaste(event);
    expect(event.preventDefault).toHaveBeenCalled();
    const uploads = uploadCalls();
    expect(uploads).toHaveLength(1);
    const [, args] = uploads[0];
    expect(args.method).toBe("POST");
    const sent = JSON.parse(args.body);
    expect(sent.filename).toBe("shot.png");
    expect(sent.bytes_base64).toBe(btoa("\u0001\u0002\u0003"));
    expect(state.attachments).toEqual(["/ws/.oxagent/uploads/abc-shot.png"]);
    expect(state.toasts.at(-1).type).toBe("good");
  });

  it("says so when there is no thread to attach into", async () => {
    state.selectedSessionId = null;
    const event = pasteEvent([fakeFile("shot.png", "image/png")]);
    await handleComposerPaste(event);
    expect(event.preventDefault).toHaveBeenCalled();
    expect(uploadCalls()).toHaveLength(0);
    expect(state.attachments).toEqual([]);
    expect(state.toasts.at(-1).message).toMatch(/thread/i);
  });

  it("skips unsupported files without an upload", async () => {
    await handleComposerPaste(pasteEvent([fakeFile("clip.mov", "video/quicktime")]));
    expect(uploadCalls()).toHaveLength(0);
    expect(state.attachments).toEqual([]);
    expect(state.toasts.at(-1).message).toMatch(/unsupported/i);
  });

  it("surfaces a failed upload as a bad toast and attaches nothing", async () => {
    invokeMock.mockResolvedValue({
      status: 400,
      body: JSON.stringify({ error: "Supported attachments: PNG, ..." }),
    });
    await handleComposerPaste(pasteEvent([fakeFile("shot.png", "image/png")]));
    expect(uploadCalls()).toHaveLength(1);
    expect(state.attachments).toEqual([]);
    expect(state.toasts.at(-1).type).toBe("bad");
  });
});
