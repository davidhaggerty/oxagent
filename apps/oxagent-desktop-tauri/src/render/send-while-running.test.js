// The mid-run Send preference (Settings → Advanced): what a Send does while a
// run is live — interrupt (stop the run, deliver right after, partial output
// kept) or queue (leave the run alone, deliver at its natural end). Both
// deliver through the same session queue; only the stop differs. These tests
// pin the stored pick, the resolver the composer tooltip and the dispatch
// share, the per-send override, and the open modal's segment staying truthful.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state } from "../test/_harness.js";
import {
  applySendWhileRunning,
  midRunSendBehavior,
  alternateMidRunSendBehavior,
} from "../state.js";
import "../actions.js";

beforeEach(() => {
  const modal = document.querySelector("#modal");
  if (modal.open) modal.close();
  document.querySelector("#modalContent").innerHTML = "";
});

afterEach(() => {
  // Leave the rest of the suite on the shipped default.
  applySendWhileRunning("interrupt");
  localStorage.removeItem("oxagent.sendWhileRunning");
});

describe("mid-run Send behavior", () => {
  it("defaults to interrupt — the shipped behavior", () => {
    expect(midRunSendBehavior()).toBe("interrupt");
    expect(alternateMidRunSendBehavior()).toBe("queue");
  });

  it("persists the pick and resolves both behaviors from it", () => {
    applySendWhileRunning("queue");
    expect(state.sendWhileRunning).toBe("queue");
    expect(localStorage.getItem("oxagent.sendWhileRunning")).toBe("queue");
    expect(midRunSendBehavior()).toBe("queue");
    expect(alternateMidRunSendBehavior()).toBe("interrupt");
    // Anything that is not "queue" resolves back to the shipped default.
    applySendWhileRunning("bogus");
    expect(state.sendWhileRunning).toBe("interrupt");
  });

  it("a per-send override wins over the stored pick without moving it", () => {
    applySendWhileRunning("queue");
    expect(midRunSendBehavior("interrupt")).toBe("interrupt");
    expect(midRunSendBehavior("queue")).toBe("queue");
    expect(state.sendWhileRunning).toBe("queue");
  });

  it("the settings modal offers both and persists a Queue click in place", async () => {
    const { settingsModal } = await import("./providers.js");
    state.settingsTab = "advanced";
    settingsModal();
    const seg = document.querySelector(".send-while-running-segment");
    expect(seg).not.toBeNull();
    const queueBtn = seg.querySelector('[data-mode="queue"]');
    const interruptBtn = seg.querySelector('[data-mode="interrupt"]');
    expect(interruptBtn.classList.contains("active")).toBe(true);
    expect(queueBtn.classList.contains("active")).toBe(false);

    queueBtn.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    expect(state.sendWhileRunning).toBe("queue");
    expect(localStorage.getItem("oxagent.sendWhileRunning")).toBe("queue");
    // The open modal's segment re-synced in place (no re-render steals focus).
    expect(queueBtn.classList.contains("active")).toBe(true);
    expect(queueBtn.getAttribute("aria-pressed")).toBe("true");
    expect(interruptBtn.classList.contains("active")).toBe(false);
    expect(interruptBtn.getAttribute("aria-pressed")).toBe("false");
  });
});
