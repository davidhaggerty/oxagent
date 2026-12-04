// A run stopped on your decision (F-DEL-20). The rail row's only cue was the
// "running" chip, which a thread parked waiting for an approval wore forever —
// visually identical to a thread making progress, and since #1554 pinned the
// chime's limits, sometimes with no other signal at all.
//
// The render test is the load-bearing one: `renderSidebar` short-circuits on
// an unchanged signature, and a pending approval moves no session field. If
// `approvalSig()` is missing from the signature, the first assertion below
// still passes (direct paint) but the flip to "needs you" silently does not.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state } from "./_harness.js";
import { sidebar } from "../state.js";
import { renderSidebar } from "../render/nav.js";
import { recoverPendingApprovals } from "../state/streaming.js";
import { clearRunSettledForTest } from "../state/run-settled.js";

beforeEach(() => {
  vi.useFakeTimers();
  clearRunSettledForTest();
  state.sessions = [
    { session_id: "s1", title: "Stalled", message_count: 1, updated_at: "2026-10-07T20:00:00Z" },
    { session_id: "s2", title: "Working", message_count: 1, updated_at: "2026-10-07T19:00:00Z" },
  ];
  // threadIsLive: a local send in flight is the simplest way to say "live".
  state.sendingSessions = ["s1", "s2"];
  state.search = "";
  state.selectedSessionId = null;
  state.pinnedProjects = new Set();
  state.collapsedProviderGroups = new Set();
  state.sidebarThreadCapsOpen = new Set();
  state.swarmChildrenOpen = new Set();
  state.messageHits = [];
  state.messageSearchQuery = "";
  state.messageSearching = false;
  state.loading = false;
  state.centerTab = "chat";
  recoverPendingApprovals("s1", []);
  recoverPendingApprovals("s2", []);
  renderSidebar();
});

const chipIn = (id) => sidebar.querySelector(`.thread-card[data-session="${id}"] .thread-awaiting, .thread-card[data-session="${id}"] .thread-running`);

describe("the rail tells a stalled run from a working one", () => {
  it("a live thread with nothing pending reads as running", () => {
    expect(chipIn("s1")?.className).toContain("thread-running");
    expect(sidebar.querySelectorAll(".thread-awaiting")).toHaveLength(0);
  });

  it("the thread parked on your decision reads as needs-you", () => {
    recoverPendingApprovals("s1", [{ id: "a1", tool_name: "process_exec", command: "make test" }]);
    renderSidebar();
    const chip = chipIn("s1");
    expect(chip?.className).toContain("thread-awaiting");
    expect(chip?.textContent).toContain("needs you");
    expect(chip?.getAttribute("aria-label")).toContain("approval");
    // …and the neighbour is untouched: a busy thread never lights its friends.
    expect(chipIn("s2")?.className).toContain("thread-running");
  });

  it("resolving returns it to running — the class is state, not residue", () => {
    recoverPendingApprovals("s1", [{ id: "a1", tool_name: "process_exec", command: "make test" }]);
    renderSidebar();
    expect(chipIn("s1")?.className).toContain("thread-awaiting");
    recoverPendingApprovals("s1", []);
    renderSidebar();
    expect(chipIn("s1")?.className).toContain("thread-running");
    expect(sidebar.querySelectorAll(".thread-awaiting")).toHaveLength(0);
  });

  it("the chip survives the signature short-circuit — the actual hazard", () => {
    // Lesson, third use: transient state on a row with no session
    // field moving. Without `approvalSig()` in sidebarSignature, this paint is
    // skipped entirely and the row keeps reading "running".
    renderSidebar();
    const before = sidebar.querySelector(".thread-card[data-session=\"s1\"]").outerHTML;
    recoverPendingApprovals("s1", [{ id: "a1", tool_name: "process_exec", command: "make test" }]);
    renderSidebar();
    const after = sidebar.querySelector(".thread-card[data-session=\"s1\"]").outerHTML;
    expect(after).not.toBe(before);
    expect(after).toContain("thread-awaiting");
  });

  it("and no settle residue leaks between the two states", () => {
    clearRunSettledForTest();
    recoverPendingApprovals("s1", [{ id: "a1", tool_name: "process_exec", command: "make test" }]);
    renderSidebar();
    expect(sidebar.querySelector('[data-session="s1"]').classList.contains("is-settled")).toBe(false);
  });
});