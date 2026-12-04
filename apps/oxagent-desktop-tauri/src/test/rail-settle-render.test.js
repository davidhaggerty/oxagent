// The rail row must actually CARRY the completion settle, through the real
// renderer — not just report true from the state module. This is the test for
// the failure mode that exists only at the render layer: `renderSidebar`
// short-circuits when its signature is unchanged (the ~3.4k-node re-diff is
// skipped on purpose), and a transient class ON a row moves no session field,
// so an unset signature would swallow both the frame that adds the wash and
// the frame that clears it. The settle therefore rides the signature the way
// the queue chip already does.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { state } from "./_harness.js";
import { sidebar } from "../state.js";
import { renderSidebar } from "../render/nav.js";
import {
  noteRunSettled,
  clearRunSettledForTest,
} from "../state/run-settled.js";
import { setSidebarRenderCallback } from "../state/render-scheduling.js";

function rowFor(id) {
  return sidebar.querySelector(`.thread-card[data-session="${id}"]`);
}

beforeEach(() => {
  vi.useFakeTimers();
  clearRunSettledForTest();
  // main.js registers this once at boot; the settle's expiry repaints through
  // it, so the test drives the same path the app does.
  setSidebarRenderCallback(renderSidebar);
  state.sessions = [
    { session_id: "s1", title: "Alpha", message_count: 1, updated_at: "2026-10-06T20:00:00Z" },
    { session_id: "s2", title: "Beta", message_count: 1, updated_at: "2026-10-06T19:00:00Z" },
  ];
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
  renderSidebar();
});

afterEach(() => {
  clearRunSettledForTest();
  setSidebarRenderCallback(null);
  vi.useRealTimers();
});

describe("the completion settle on the rail", () => {
  it("rests with no settle at all", () => {
    expect(sidebar.querySelectorAll(".thread-card.is-settled")).toHaveLength(0);
  });

  it("adds the class to the row whose run just ended", () => {
    noteRunSettled("s1");
    renderSidebar();
    expect(rowFor("s1").classList.contains("is-settled")).toBe(true);
  });

  it("never marks the other thread — a neighbour's row stays as it was", () => {
    noteRunSettled("s1");
    renderSidebar();
    expect(rowFor("s2").classList.contains("is-settled")).toBe(false);
  });

  it("clears the class when its window expires, and only then", () => {
    noteRunSettled("s1");
    renderSidebar();
    expect(rowFor("s1").classList.contains("is-settled")).toBe(true);

    vi.advanceTimersByTime(800);
    // Still inside the window — the expiry must not fire early.
    expect(rowFor("s1").classList.contains("is-settled")).toBe(true);

    vi.advanceTimersByTime(200);
    expect(rowFor("s1").classList.contains("is-settled")).toBe(false);
  });

  it("leaves the row byte-identical to a row that never settled", () => {
    const resting = rowFor("s1").outerHTML;
    noteRunSettled("s1");
    renderSidebar();
    expect(rowFor("s1").outerHTML).not.toBe(resting);
    vi.advanceTimersByTime(2000);
    expect(rowFor("s1").outerHTML).toBe(resting);
  });
});

// The bubble half of the settle. Source-pinned rather than rendered: the
// streaming bubble is private and needs the whole send-stream state to stand
// up, but the point being guarded is small and easy to lose — that the last
// bubble's class is CONDITIONAL on the settle (not stamped unconditionally),
// so it cannot outlive its window. A render test would be better; a silent
// removal is what this prevents.
describe("the last bubble settles too", () => {
  const chatSource = () => readFileSync(join(import.meta.dirname, "../render/chat.js"), "utf8");

  it("carries the conditional class, not an unconditional one", () => {
    expect(chatSource()).toMatch(
      /class="message assistant streaming\$\{threadJustSettled\([^)]*\) \? " is-settled" : ""\}"/,
    );
  });

  it("reads the settle from the same module the rail row does", () => {
    expect(chatSource()).toMatch(/threadJustSettled,[\s\S]{0,400}\} from "\.\.\/state\.js"/);
  });

  it("shares the rail's wash rather than minting a second one", () => {
    const css = readFileSync(join(import.meta.dirname, "../styles.css"), "utf8");
    expect(css).toMatch(/\.message\.is-settled \{ animation: thread-settle/);
    expect(css).toContain("@keyframes thread-settle");
  });
});