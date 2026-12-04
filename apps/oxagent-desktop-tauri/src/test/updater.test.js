import { describe, it, expect, vi, beforeEach } from "vitest";

// Stub the Tauri plugins — the real modules talk IPC and don't exist in the
// happy-dom test environment. `relaunch` is a no-op; `check` is spied per test.
vi.mock("@tauri-apps/plugin-updater", () => ({ check: vi.fn() }));
vi.mock("@tauri-apps/plugin-process", () => ({ relaunch: vi.fn(async () => {}) }));

const { check } = await import("@tauri-apps/plugin-updater");
const { checkForUpdates, applyUpdate, _setCheckFn } = await import("../updater.js");

describe("checkForUpdates", () => {
  beforeEach(() => {
    check.mockReset();
    _setCheckFn(check);
  });

  it("reports no update when the plugin returns null", async () => {
    check.mockResolvedValue(null);
    const result = await checkForUpdates();
    expect(result.available).toBe(false);
    expect(result.error).toBeUndefined();
  });

  it("reports an available update with version and notes", async () => {
    const fakeUpdate = {
      version: "0.2.99",
      body: "Test release notes.",
      date: "2026-06-25",
      downloadAndInstall: vi.fn(),
    };
    check.mockResolvedValue(fakeUpdate);
    const result = await checkForUpdates();
    expect(result.available).toBe(true);
    expect(result.version).toBe("0.2.99");
    expect(result.body).toBe("Test release notes.");
    expect(result.update).toBe(fakeUpdate);
  });

  it("returns a dev-mode message on a permission error", async () => {
    check.mockRejectedValue(new Error("not allowed to check for updates"));
    const result = await checkForUpdates();
    expect(result.available).toBe(false);
    expect(result.error).toMatch(/signed release builds only/i);
  });

  it("returns a network message on a fetch error", async () => {
    check.mockRejectedValue(new Error("Failed to fetch"));
    const result = await checkForUpdates();
    expect(result.available).toBe(false);
    expect(result.error).toMatch(/update server/i);
  });
});

describe("applyUpdate", () => {
  beforeEach(() => {
    _setCheckFn(check);
  });

  it("downloads, installs, and relaunches", async () => {
    const events = [
      { event: "Started", data: { contentLength: 100 } },
      { event: "Progress", data: { chunkLength: 60 } },
      { event: "Progress", data: { chunkLength: 40 } },
      { event: "Finished" },
    ];
    const update = {
      downloadAndInstall: vi.fn(async (onEvent) => {
        for (const e of events) onEvent(e);
      }),
    };
    const onProgress = vi.fn();
    // applyUpdate calls relaunch at the end; the mock resolves without exiting,
    // so this returns normally.
    await applyUpdate(update, { onProgress });
    expect(update.downloadAndInstall).toHaveBeenCalled();
    expect(onProgress).toHaveBeenCalled();
    // Last progress tick should report full download.
    const last = onProgress.mock.calls.at(-1)[0];
    expect(last.downloaded).toBe(100);
  });
});
