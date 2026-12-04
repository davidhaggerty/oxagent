// Tests for the tail-window merge (state/history-window.js): a background
// revalidation fetches the newest HISTORY_WINDOW rows, but the open path may
// have backfilled OLDER pages into `state.history` — replacing the array with
// the fresh page threw that prefix away, so the transcript collapsed to the
// window for a frame and the backfill re-walked every page, over and over,
// one cycle per refresh tick. The merge keeps what the page doesn't cover.

import { describe, it, expect } from "vitest";
import { mergeTailWindow } from "./history-window.js";

const row = (id, content = `m${id}`) => ({ id, role: "user", content, timestamp: "2026-10-01T00:00:00Z" });

describe("mergeTailWindow", () => {
  it("keeps the backfilled prefix when the fresh page is the tail window", () => {
    const current = [row(1), row(2), row(3), row(4)];
    const page = { history: [row(3, "rewritten"), row(4)], history_offset: 2 };
    const merged = mergeTailWindow(current, page);
    expect(merged.replaced).toBe(false);
    expect(merged.history.map((r) => r.id)).toEqual([1, 2, 3, 4]);
    // Rows the page carries are its versions to win (a revalidation refreshes
    // the tail; the prefix is only what the page cannot see).
    expect(merged.history[2].content).toBe("rewritten");
  });

  it("appends rows that arrived beyond the current tail", () => {
    const current = [row(1), row(2)];
    const page = { history: [row(2), row(3), row(4)], history_offset: 0 };
    const merged = mergeTailWindow(current, page);
    expect(merged.replaced).toBe(false);
    expect(merged.history.map((r) => r.id)).toEqual([1, 2, 3, 4]);
  });

  it("replaces wholesale when the page's oldest row is not loaded", () => {
    // A trim, or a different thread's page landing mid-switch: the loaded
    // prefix cannot be spliced in front of a page it does not continue.
    const current = [row(10), row(11)];
    const page = { history: [row(30), row(31)], history_offset: 29 };
    const merged = mergeTailWindow(current, page);
    expect(merged.replaced).toBe(true);
    expect(merged.history.map((r) => r.id)).toEqual([30, 31]);
  });

  it("replaces wholesale on an empty current window or an unusable page", () => {
    expect(mergeTailWindow([], { history: [row(1)] }).replaced).toBe(true);
    expect(mergeTailWindow([row(1)], {}).replaced).toBe(true);
    expect(mergeTailWindow([row(1)], { history: [{ id: null }] }).replaced).toBe(true);
  });

  it("an empty page replaces with empty (the thread was cleared)", () => {
    const merged = mergeTailWindow([row(1), row(2)], { history: [], history_offset: 0 });
    expect(merged.replaced).toBe(true);
    expect(merged.history).toEqual([]);
  });
});
