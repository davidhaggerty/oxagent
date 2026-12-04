import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";

const { state, debounce, renderSignature, hasRenderableChanges, markRendered, maybeRender } = await import("../state.js");

describe("debounce", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("collapses rapid calls into one trailing invocation", () => {
    const fn = vi.fn();
    const wrapped = debounce(fn, 100);
    wrapped();
    wrapped();
    wrapped();
    expect(fn).not.toHaveBeenCalled();
    vi.advanceTimersByTime(100);
    expect(fn).toHaveBeenCalledTimes(1);
  });

  it("passes the last arguments through", () => {
    const fn = vi.fn();
    const wrapped = debounce(fn, 50);
    wrapped("a");
    wrapped("b");
    wrapped("c");
    vi.advanceTimersByTime(50);
    expect(fn).toHaveBeenCalledWith("c");
  });

  it("flush() fires the pending invocation immediately", () => {
    const fn = vi.fn();
    const wrapped = debounce(fn, 1000);
    wrapped("x");
    expect(fn).not.toHaveBeenCalled();
    wrapped.flush();
    expect(fn).toHaveBeenCalledTimes(1);
    expect(fn).toHaveBeenCalledWith("x");
    // And a subsequent timer tick does not fire it again.
    vi.advanceTimersByTime(1000);
    expect(fn).toHaveBeenCalledTimes(1);
  });

  it("cancel() drops the pending invocation", () => {
    const fn = vi.fn();
    const wrapped = debounce(fn, 100);
    wrapped();
    wrapped.cancel();
    vi.advanceTimersByTime(100);
    expect(fn).not.toHaveBeenCalled();
  });

  it("flush() is a no-op when nothing is pending", () => {
    const fn = vi.fn();
    const wrapped = debounce(fn, 100);
    expect(() => wrapped.flush()).not.toThrow();
    expect(fn).not.toHaveBeenCalled();
  });
});

describe("renderSignature", () => {
  it("is stable for unchanged state", () => {
    const a = renderSignature(state);
    const b = renderSignature(state);
    expect(a).toBe(b);
  });

  it("changes when history grows", () => {
    const before = renderSignature(state);
    const prev = state.history;
    state.history = [...(prev || []), { role: "assistant", content: "hi", timestamp: "2026-06-20T01:00:00Z" }];
    const after = renderSignature(state);
    expect(after).not.toBe(before);
    state.history = prev;
  });

  it("changes when the selected session changes", () => {
    const before = renderSignature(state);
    const prev = state.selectedSessionId;
    state.selectedSessionId = "session-different";
    const after = renderSignature(state);
    expect(after).not.toBe(before);
    state.selectedSessionId = prev;
  });

  it("changes when viewMode changes", () => {
    const before = renderSignature(state);
    const prev = state.viewMode;
    state.viewMode = "benchmark-detail";
    const after = renderSignature(state);
    expect(after).not.toBe(before);
    state.viewMode = prev;
  });

  it("changes when a session's active flag flips (the rail's running badge)", () => {
    // Regression: `active` is the polled half of the rail badge. A tick that
    // learned a run started (or finished) while updated_at/title held still was
    // skipped as a no-op, so the badge sat stale in BOTH directions.
    const prev = state.sessions;
    const base = { session_id: "sig-1", title: "T", updated_at: "2026-08-01T00:00:00Z" };
    state.sessions = [{ ...base, active: false }];
    const before = renderSignature(state);
    state.sessions = [{ ...base, active: true }];
    expect(renderSignature(state)).not.toBe(before);
    state.sessions = prev;
  });

  it("changes when historyLoading flips (transcript skeleton)", () => {
    // Regression: historyLoading drives the transcript skeleton but was missing
    // from the signature, so a background refresh ending on an empty history
    // never repainted and left the skeleton on screen.
    const before = renderSignature(state);
    const prev = state.historyLoading;
    state.historyLoading = true;
    const after = renderSignature(state);
    expect(after).not.toBe(before);
    state.historyLoading = prev;
  });

  it("changes when skillsError flips (Skills-tab error state)", () => {
    // Regression: a background refresh flipping the skill catalog to failed
    // left state.skills unchanged (length + hash identical), so the error state
    // never painted. skillsError is now part of the skills slice.
    const before = renderSignature(state);
    const prev = state.skillsError;
    state.skillsError = "gateway down";
    const after = renderSignature(state);
    expect(after).not.toBe(before);
    state.skillsError = prev;
  });
});

describe("hasRenderableChanges / markRendered / maybeRender", () => {
  beforeEach(() => {
    // Reset the cached signature by marking the current state rendered.
    markRendered();
  });

  it("reports no changes immediately after markRendered", () => {
    expect(hasRenderableChanges()).toBe(false);
  });

  it("reports changes after a render-relevant slice mutates", () => {
    const prev = state.history;
    state.history = [...(prev || []), { role: "user", content: "x", timestamp: "2026-06-20T02:00:00Z" }];
    expect(hasRenderableChanges()).toBe(true);
    state.history = prev;
  });

  it("maybeRender renders when changed and updates the cache", () => {
    const render = vi.fn();
    const prev = state.history;
    state.history = [...(prev || []), { role: "user", content: "x", timestamp: "2026-06-20T03:00:00Z" }];
    expect(maybeRender(render)).toBe(true);
    expect(render).toHaveBeenCalledTimes(1);
    // Second call is a no-op: the cache now reflects the rendered state.
    expect(maybeRender(render)).toBe(false);
    expect(render).toHaveBeenCalledTimes(1);
    state.history = prev;
  });

  it("maybeRender skips when nothing changed", () => {
    const render = vi.fn();
    expect(maybeRender(render)).toBe(false);
    expect(render).not.toHaveBeenCalled();
  });
});
