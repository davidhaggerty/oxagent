// The Files panel's image viewer and audio player, api side: `loadProjectFile`
// reports `binary: true` with no content for media, so the bytes come from the
// raw route (`.../project/file/raw`, JSON base64). These pin when that second
// fetch fires, what it caches for each family, and that a refusal is cached as
// an error rather than refetched on every render tick.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { invokeMock, state } from "./_harness.js";
import { loadProjectFile, loadProjectMedia, revokeProjectMedia } from "../api.js";
import { isViewableImagePath, isPlayableAudioPath } from "../render/project.js";

/// The gateway's JSON payloads, keyed by the path the request asks for.
function gatewayResponses(payloads) {
  invokeMock.mockImplementation((_command, args) => {
    const match = Object.entries(payloads).find(([path]) => args.path.startsWith(path));
    if (!match) throw new Error(`unexpected gateway path: ${args.path}`);
    return Promise.resolve(JSON.stringify(match[1]));
  });
}

function requestedPaths() {
  return invokeMock.mock.calls.map(([, args]) => args.path);
}

/// happy-dom ships no object-URL registry, and the revoke path is the whole
/// point of the audio cache — so both are stubbed and asserted on.
function stubObjectUrls() {
  const created = [];
  const revoked = [];
  let sequence = 0;
  globalThis.URL.createObjectURL = (blob) => {
    created.push(blob);
    sequence += 1;
    return `blob:mock-${sequence}`;
  };
  globalThis.URL.revokeObjectURL = (url) => revoked.push(url);
  return { created, revoked };
}

const PNG = ".oxagent/artifacts/chart-dark.png";
const WAV = "house beat.wav";

function rawPayloads(path, mime, size, base64) {
  return {
    "/api/v1/sessions/s1/project/file/raw": {
      session_id: "s1",
      path,
      mime,
      size,
      data_base64: base64,
    },
    "/api/v1/sessions/s1/project/file": {
      path,
      language: "",
      size,
      binary: true,
      truncated: false,
      content: "",
    },
  };
}

describe("isViewableImagePath", () => {
  it("matches exactly the raw route's supported set", () => {
    for (const path of ["a.png", "b.JPG", "c.jpeg", "d.gif", "e.webp", "dir/f.PNG"]) {
      expect(isViewableImagePath(path)).toBe(true);
    }
    // Attachments classify favourably for more types, but the raw route
    // refuses them — claiming them here would render a broken frame.
    for (const path of ["scan.bmp", "photo.tif", "vector.svg", "app.dmg", "noext", "", null]) {
      expect(isViewableImagePath(path)).toBe(false);
    }
  });
});

describe("isPlayableAudioPath", () => {
  it("matches exactly the raw route's audio set", () => {
    for (const path of ["a.mp3", "b.WAV", "c.m4a", "d.aac", "e.flac", "f.ogg", "g.opus", "dir/h.weba"]) {
      expect(isPlayableAudioPath(path)).toBe(true);
    }
    for (const path of ["beat.wav.txt", "notes.txt", "art.png", "noext", "", null]) {
      expect(isPlayableAudioPath(path)).toBe(false);
    }
  });

  it("never claims an image, so the two families stay disjoint", () => {
    expect(isPlayableAudioPath("shot.png")).toBe(false);
    expect(isViewableImagePath("beat.wav")).toBe(false);
  });
});

describe("loadProjectFile → raw fetch for media", () => {
  let urls;

  beforeEach(() => {
    invokeMock.mockReset();
    urls = stubObjectUrls();
    state.baseUrl = "http://localhost:18789";
    state.token = "test-token";
    state.selectedSessionId = "s1";
    state.projectFileCache = {};
    state.projectMediaCache = {};
    state.projectFileLoading = false;
    state.projectFileError = null;
  });

  afterEach(() => {
    for (const entry of Object.values(state.projectMediaCache)) revokeProjectMedia(entry);
    state.projectMediaCache = {};
  });

  it("fetches an image's bytes and caches a data URL", async () => {
    gatewayResponses(rawPayloads(PNG, "image/png", 4, "AAECAw=="));

    await loadProjectFile(PNG);
    // Both fetches fired, both on the workspace-relative path (URL-encoded).
    expect(requestedPaths()).toEqual([
      `/api/v1/sessions/s1/project/file?path=${encodeURIComponent(PNG)}`,
      `/api/v1/sessions/s1/project/file/raw?path=${encodeURIComponent(PNG)}`,
    ]);
    // The bytes land after `loadProjectFile` returns (the panel paints the
    // meta row first, then swaps in the frame).
    await vi.waitFor(() => {
      expect(state.projectMediaCache[PNG]).toEqual({
        mime: "image/png",
        size: 4,
        dataUrl: "data:image/png;base64,AAECAw==",
      });
    });
    // An image needs no object URL, so nothing is pinned.
    expect(urls.created).toEqual([]);
  });

  it("fetches audio's bytes and caches an object URL, not a data URL", async () => {
    gatewayResponses(rawPayloads(WAV, "audio/wav", 4, "AAECAw=="));

    await loadProjectFile(WAV);
    expect(requestedPaths()).toEqual([
      `/api/v1/sessions/s1/project/file?path=${encodeURIComponent(WAV)}`,
      `/api/v1/sessions/s1/project/file/raw?path=${encodeURIComponent(WAV)}`,
    ]);
    await vi.waitFor(() => {
      expect(state.projectMediaCache[WAV]).toEqual({
        mime: "audio/wav",
        size: 4,
        objectUrl: "blob:mock-1",
      });
    });
    // The Blob carries the route's MIME, which is what makes the element
    // playable rather than an untyped blob the engine sniffs.
    expect(urls.created).toHaveLength(1);
    expect(urls.created[0].type).toBe("audio/wav");
    expect(state.projectMediaCache[WAV].dataUrl).toBeUndefined();
  });

  it("revokes the previous object URL when a path is re-fetched", async () => {
    gatewayResponses(rawPayloads(WAV, "audio/wav", 4, "AAECAw=="));
    await loadProjectFile(WAV);
    await vi.waitFor(() => expect(state.projectMediaCache[WAV]?.objectUrl).toBe("blob:mock-1"));

    await loadProjectMedia(WAV);
    await vi.waitFor(() => expect(state.projectMediaCache[WAV]?.objectUrl).toBe("blob:mock-2"));
    expect(urls.revoked).toEqual(["blob:mock-1"]);
  });

  it("leaves a non-media binary to the plain placeholder (no raw fetch)", async () => {
    gatewayResponses({
      "/api/v1/sessions/s1/project/file": {
        path: "archive.zip",
        language: "",
        size: 32,
        binary: true,
        truncated: false,
        content: "",
      },
    });

    await loadProjectFile("archive.zip");
    expect(requestedPaths()).toEqual([
      "/api/v1/sessions/s1/project/file?path=archive.zip",
    ]);
    expect(state.projectMediaCache).toEqual({});
  });

  it("leaves a text file to the text view (no raw fetch)", async () => {
    gatewayResponses({
      "/api/v1/sessions/s1/project/file": {
        path: "src/lib.rs",
        language: "rust",
        size: 14,
        binary: false,
        truncated: false,
        content: "fn main() {}\n",
      },
    });

    await loadProjectFile("src/lib.rs");
    expect(requestedPaths()).toEqual([
      "/api/v1/sessions/s1/project/file?path=src%2Flib.rs",
    ]);
    expect(state.projectMediaCache).toEqual({});
  });

  it("caches a refusal instead of retrying it on every render", async () => {
    // The raw route refuses (413); `gateway` surfaces the error message.
    invokeMock.mockImplementation((_command, args) => {
      if (args.path.includes("/raw")) {
        return Promise.resolve(
          JSON.stringify({ error: "'huge.wav' is 9000000 bytes; the cap is 8388608 bytes (8 MiB)." })
        );
      }
      return Promise.resolve(
        JSON.stringify({ path: "huge.wav", language: "", size: 9000000, binary: true, truncated: false, content: "" })
      );
    });

    await loadProjectFile("huge.wav");
    await vi.waitFor(() => {
      expect(state.projectMediaCache["huge.wav"].error).toContain(
        "the cap is 8388608 bytes"
      );
    });

    // A second load of the same file refetches the bytes (the operator
    // explicitly asked again) — the render path never does.
    const before = requestedPaths().length;
    await loadProjectMedia("huge.wav");
    expect(requestedPaths().length).toBe(before + 1);
  });
});