// The rail render scope: a background tick whose ONLY signature delta is other
// threads' rail rows (updated_at/active/title churn from the sessions watch or
// the active-run background pass) paints the two nav panes through the rail-
// scoped callback — not the full nine-pane patch. Any delta on the viewed
// thread's own row, any other slice, or an open Command Center takes the full
// render; without a rail callback registered, maybeRender falls back to the
// caller's full render.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state } from "./_harness.js";
import {
  hasRenderableChanges,
  markRendered,
  maybeRender,
  railScopedChangesPending,
  setRenderCallback,
  setSidebarRenderCallback,
} from "../state/render-scheduling.js";

let fullRenders = null;
let railRenders = null;

const session = (id, over = {}) => ({
  session_id: id,
  title: `Thread ${id}`,
  updated_at: "2026-10-06T00:00:00Z",
  active: false,
  ...over,
});

beforeEach(() => {
  state.sessions = [session("viewed"), session("background")];
  state.selectedSessionId = "viewed";
  if (!state.floatWindows.command) state.floatWindows.command = { open: false };
  state.floatWindows.command.open = false;
  state.centerTab = "chat";
  fullRenders = vi.fn();
  railRenders = vi.fn();
  setRenderCallback(fullRenders);
  setSidebarRenderCallback(railRenders);
  markRendered();
});

afterEach(() => {
  setRenderCallback(null);
  setSidebarRenderCallback(null);
  state.floatWindows.command.open = false;
  state.sessions = [];
  state.selectedSessionId = null;
  // Resync the cache so a mutated slice never leaks into the next test file's
  // module state.
  markRendered();
});

describe("rail render scope", () => {
  it("paints the rail only when a background row's updated_at ticks", () => {
    state.sessions = [session("viewed"), session("background", { updated_at: "2026-10-06T00:00:01Z" })];
    expect(hasRenderableChanges()).toBe(true);
    expect(railScopedChangesPending()).toBe(true);
    expect(maybeRender(() => fullRenders())).toBe(true);
    expect(railRenders).toHaveBeenCalledTimes(1);
    expect(fullRenders).not.toHaveBeenCalled();
    // The cache advanced: the consumed delta doesn't re-fire on the next tick.
    expect(hasRenderableChanges()).toBe(false);
  });

  it("paints the rail only when a background row's active badge flips", () => {
    state.sessions = [session("viewed"), session("background", { active: true })];
    expect(railScopedChangesPending()).toBe(true);
    expect(maybeRender(() => fullRenders())).toBe(true);
    expect(railRenders).toHaveBeenCalledTimes(1);
    expect(fullRenders).not.toHaveBeenCalled();
  });

  it("keeps the full render when the viewed thread's own row ticks", () => {
    state.sessions = [session("viewed", { updated_at: "2026-10-06T00:00:01Z" }), session("background")];
    expect(railScopedChangesPending()).toBe(false);
    expect(maybeRender(() => fullRenders())).toBe(true);
    expect(fullRenders).toHaveBeenCalledTimes(1);
    expect(railRenders).not.toHaveBeenCalled();
  });

  it("keeps the full render when the viewed thread's badge flips", () => {
    // Header meta and the composer read the selected session — a delta on its
    // row is never rail-scope, whatever field moved.
    state.sessions = [session("viewed", { active: true }), session("background")];
    expect(railScopedChangesPending()).toBe(false);
  });

  it("keeps the full render when any non-sessions slice moved", () => {
    state.centerTab = "benchmarks";
    expect(railScopedChangesPending()).toBe(false);
  });

  it("keeps the full render while the Command Center is open", () => {
    // The Command Center float lists other threads' rows and its own poll
    // rides maybeRender, so an open popup pins the full render.
    state.floatWindows.command.open = true;
    state.sessions = [session("viewed"), session("background", { updated_at: "2026-10-06T00:00:01Z" })];
    expect(railScopedChangesPending()).toBe(false);
    expect(maybeRender(() => fullRenders())).toBe(true);
    expect(fullRenders).toHaveBeenCalledTimes(1);
    expect(railRenders).not.toHaveBeenCalled();
  });

  it("falls back to the caller's full render when no rail callback is registered", () => {
    setSidebarRenderCallback(null);
    state.sessions = [session("viewed"), session("background", { updated_at: "2026-10-06T00:00:01Z" })];
    expect(maybeRender(() => fullRenders())).toBe(true);
    expect(fullRenders).toHaveBeenCalledTimes(1);
    expect(railRenders).not.toHaveBeenCalled();
  });

  it("is not rail-eligible when nothing changed", () => {
    expect(hasRenderableChanges()).toBe(false);
    expect(railScopedChangesPending()).toBe(false);
    expect(maybeRender(() => fullRenders())).toBe(false);
    expect(railRenders).not.toHaveBeenCalled();
    expect(fullRenders).not.toHaveBeenCalled();
  });
});
