// The run-ended banner's "Open thread" click is a registered seam, not an
// import: state/streaming.js must not reach into actions/, and a lazy import of
// the action module from there cannot split it into a chunk anyway, because
// actions.js already loads it statically at boot. actions.js installs the opener
// by calling setBannerThreadOpener(openSessionThread). These tests hold both
// halves: the banner offers the action for a thread the operator is not looking
// at, and the click reaches whatever opener is registered.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { freshStreamingState, applyStreamActivityPayload, setBannerThreadOpener } from "./streaming.js";

const AWAY = "s-away";

beforeEach(() => {
  invokeMock.mockReset();
  state.toasts = [];
  state.selectedSessionId = "s-viewed";
  state.sessions = [{ session_id: AWAY, title: "Elsewhere" }];
  state.history = [];
  setBannerThreadOpener(null);
});

// A completed run on a thread other than the viewed one — the case the banner
// exists for.
const completedAway = () => {
  const s = freshStreamingState(AWAY);
  state.streaming = s;
  // Skip the post-terminal history reload; the banner runs before it.
  s.finalizing = true;
  applyStreamActivityPayload(s, {
    sequence: 1,
    activity: {
      type: "run_completed",
      status: "completed",
      content: "all done",
      reasoning: null,
      error: null,
    },
  });
};

const bannerAction = () => document.querySelector("#toastContainer [data-toast-action]");

describe("run-ended banner → thread opener", () => {
  it("offers the thread on a run that ended off-screen", () => {
    completedAway();
    expect(bannerAction()?.textContent).toBe("Open thread");
  });

  it("routes the click to the opener the action layer installed", () => {
    const opened = vi.fn();
    setBannerThreadOpener(opened);
    completedAway();
    bannerAction().click();
    expect(opened).toHaveBeenCalledWith(AWAY);
  });

  it("keeps the click harmless before any opener is installed", () => {
    completedAway();
    expect(() => bannerAction().click()).not.toThrow();
  });

  it("ignores a non-function registration instead of throwing on click", () => {
    setBannerThreadOpener("not a function");
    completedAway();
    expect(() => bannerAction().click()).not.toThrow();
  });
});
