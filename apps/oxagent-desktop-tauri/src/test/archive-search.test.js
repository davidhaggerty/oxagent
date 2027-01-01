// Tests for the archived-threads modal search filter (render/modals-skills.js).
// The modal lists every archived thread; with many archived threads, finding
// one required scrolling the whole list. A filter input (shown when there are
// >5 archived threads) narrows the list by title/preview match.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal } from "./_harness.js";
import { archiveModal } from "../render/modals-skills.js";
import { closeModal } from "../render/_internal.js";

beforeEach(() => {
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
  state.archivedSessions = [];
  state.archiveFilter = "";
});

describe("archiveModal — search filter", () => {
  it("renders a search input when there are more than 5 archived threads", () => {
    state.archivedSessions = Array.from({ length: 6 }, (_, i) => ({
      session_id: `s${i}`, title: `Thread ${i}`, preview: "preview", updated_at: "2026-08-01T00:00:00Z",
    }));
    archiveModal();
    const input = document.querySelector('[data-input="archive-search"]');
    expect(input).not.toBeNull();
  });

  it("does not render a search input for 5 or fewer archived threads", () => {
    state.archivedSessions = Array.from({ length: 5 }, (_, i) => ({
      session_id: `s${i}`, title: `Thread ${i}`, preview: "preview", updated_at: "2026-08-01T00:00:00Z",
    }));
    archiveModal();
    const input = document.querySelector('[data-input="archive-search"]');
    expect(input).toBeNull();
  });

  it("filters archived threads by title match", () => {
    state.archivedSessions = [
      { session_id: "s1", title: "Rust benchmarking", preview: "p1", updated_at: "2026-08-01T00:00:00Z" },
      { session_id: "s2", title: "Python scraping", preview: "p2", updated_at: "2026-08-02T00:00:00Z" },
      { session_id: "s3", title: "Rust async", preview: "p3", updated_at: "2026-08-03T00:00:00Z" },
      { session_id: "s4", title: "Go services", preview: "p4", updated_at: "2026-08-04T00:00:00Z" },
      { session_id: "s5", title: "TypeScript", preview: "p5", updated_at: "2026-08-05T00:00:00Z" },
      { session_id: "s6", title: "Rust macros", preview: "p6", updated_at: "2026-08-06T00:00:00Z" },
    ];
    state.archiveFilter = "rust";
    archiveModal();
    const body = document.querySelector("#modalContent");
    // Only the 3 Rust threads render; the non-Rust ones are filtered out.
    expect(body.textContent).toContain("Rust benchmarking");
    expect(body.textContent).toContain("Rust async");
    expect(body.textContent).toContain("Rust macros");
    expect(body.textContent).not.toContain("Python scraping");
    expect(body.textContent).not.toContain("Go services");
    expect(body.textContent).not.toContain("TypeScript");
  });

  it("keeps the operator's caret mid-query across the per-keystroke re-render", async () => {
    // The filter re-renders the modal on every keystroke; the refocus must
    // restore the caret where the operator left it — snapping it to the END
    // of the query would drag every mid-sentence edit back to the tail.
    await import("../actions.js");
    state.archivedSessions = Array.from({ length: 6 }, (_, i) => ({
      session_id: `s${i}`, title: `Thread ${i}`, preview: "preview", updated_at: "2026-08-01T00:00:00Z",
    }));
    archiveModal();
    const input = document.querySelector('[data-input="archive-search"]');
    input.value = "rust benchmark";
    input.setSelectionRange(4, 4);
    input.dispatchEvent(new Event("input", { bubbles: true }));
    const live = document.querySelector('[data-input="archive-search"]');
    expect(live.value).toBe("rust benchmark");
    expect(live.selectionStart).toBe(4);
    expect(live.selectionEnd).toBe(4);
  });

  it("shows a no-match message when the filter yields nothing", () => {
    state.archivedSessions = [
      { session_id: "s1", title: "Rust", preview: "p", updated_at: "2026-08-01T00:00:00Z" },
      { session_id: "s2", title: "Python", preview: "p", updated_at: "2026-08-02T00:00:00Z" },
      { session_id: "s3", title: "Go", preview: "p", updated_at: "2026-08-03T00:00:00Z" },
      { session_id: "s4", title: "TypeScript", preview: "p", updated_at: "2026-08-04T00:00:00Z" },
      { session_id: "s5", title: "Java", preview: "p", updated_at: "2026-08-05T00:00:00Z" },
      { session_id: "s6", title: "C++", preview: "p", updated_at: "2026-08-06T00:00:00Z" },
    ];
    state.archiveFilter = "nonexistent";
    archiveModal();
    const body = document.querySelector("#modalContent");
    expect(body.textContent).toContain("No archived threads match");
  });

  it("resets the filter when the archive modal opens (show-archive)", async () => {
    // Regression: state.archiveFilter survived closes, so reopening Archived
    // Threads showed a stale filtered subset and restored threads vanished
    // from the list. show-archive must clear it on open.
    state.archiveFilter = "stale-filter";
    state.archivedSessions = [{ session_id: "s1", title: "A", preview: "p", updated_at: "2026-08-01T00:00:00Z" }];
    const { clicks } = await import("../actions/sessions.js");
    // show-archive is async (opens a stub, fetches, re-renders). Drive it and
    // verify the filter is cleared before the fetch resolves.
    clicks["show-archive"]();
    expect(state.archiveFilter).toBe("");
  });
});

describe("archiveModal — row recency", () => {
  it("shows the chat-appropriate time for today's archives with a full-instant title", () => {
    const today = new Date();
    today.setHours(9, 5, 0, 0);
    state.archivedSessions = [
      { session_id: "s1", title: "Morning thread", preview: "p", updated_at: today.toISOString() },
    ];
    archiveModal();
    const time = document.querySelector('.thread-card[data-context="archived-thread"] time');
    expect(time).not.toBeNull();
    expect(time.textContent).toMatch(/9:05 AM|09:05/);
    expect(time.getAttribute("title")).toContain(String(today.getFullYear()));
  });
});
