// Fork lineage chip on the thread rail: the
// persisted `forked_from`/`forked_from_title` (now surfaced on SessionInfo)
// must render where threads live — a forked row cites its source, a plain
// row stays clean, and an untitled source falls back to the source id's uuid
// head. Without the chip a fork is indistinguishable from an original once
// renamed (the "(fork)" title suffix erases; the lineage keys persist).

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderSidebar } from "./nav.js";

function setup(sessions) {
  state.sessions = sessions;
  state.search = "";
  state.selectedSessionId = null;
  state.pinnedProjects = new Set();
  state.collapsedProviderGroups = new Set();
  state.sidebarThreadCapsOpen = new Set();
  state.messageHits = [];
  state.messageSearchQuery = "";
  state.messageSearching = false;
  state.loading = false;
  state.centerTab = "chat";
  renderSidebar();
}

function card(sessionId) {
  return document.querySelector(`.thread-card[data-session="${sessionId}"]`);
}

beforeEach(() => {
  state.sessions = [];
});

describe("thread rail fork lineage chip", () => {
  it("cites the source thread on a forked row (title snapshot + id on hover)", () => {
    setup([
      { session_id: "fork-1", title: "Debug run (fork)", project_root: "/work/proj", updated_at: "2026-08-25T00:00:00Z", preview: "p", message_count: 2, forked_from: "session-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", forked_from_title: "Debug run" },
      { session_id: "plain-1", title: "Original", project_root: "/work/proj", updated_at: "2026-08-25T00:00:00Z", preview: "p", message_count: 1 },
    ]);
    const chip = card("fork-1").querySelector(".thread-card-fork");
    expect(chip).not.toBeNull();
    // The label is the title snapshot — it survives renames of either thread.
    expect(chip.textContent).toContain("Debug run");
    // The hover carries the full source id so the operator can find it.
    expect(chip.getAttribute("title")).toBe(
      "Forked from Debug run — session-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
    );
    // The chip is a navigable control — same select-session contract
    // as the row, but data-session points at the SOURCE thread so a click
    // jumps to the origin instead of re-selecting the fork. role=button +
    // tabindex keep it keyboard-activatable (it cannot be a real <button> —
    // nested interactive content inside the row's own button is invalid HTML).
    expect(chip.getAttribute("role")).toBe("button");
    expect(chip.tabIndex).toBe(0);
    expect(chip.dataset.action).toBe("select-session");
    expect(chip.dataset.session).toBe("session-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
    expect(chip.getAttribute("aria-label")).toBe(
      "Jump to source thread: Debug run"
    );
    // A plain row renders no chip.
    expect(card("plain-1").querySelector(".thread-card-fork")).toBeNull();
  });

  it("indexes the source title + id in the threads-search filter", () => {
    // The fork's own title does NOT contain the source title — only the
    // provenance (forked_from_title) can match the query, so this pins the
    // filter indexing the source, not just the fork's own words.
    setup([
      { session_id: "fork-4", title: "Split analysis (fork)", project_root: "", updated_at: "2026-08-25T00:00:00Z", preview: "p", message_count: 1, forked_from: "session-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", forked_from_title: "Debug run" },
      { session_id: "plain-2", title: "Notes", project_root: "", updated_at: "2026-08-25T00:00:00Z", preview: "p", message_count: 1 },
    ]);
    state.search = "Debug run";
    renderSidebar();
    expect(document.querySelector('.thread-card[data-session="fork-4"]')).not.toBeNull();
    state.search = "session-aaaaaaaa";
    renderSidebar();
    const byId = document.querySelector('.thread-card[data-session="fork-4"]');
    expect(byId).not.toBeNull();
  });

  it("falls back to the source id's uuid head when the source was untitled", () => {
    setup([
      { session_id: "fork-2", title: "Untitled (fork)", project_root: "", updated_at: "2026-08-25T00:00:00Z", preview: "p", message_count: 1, forked_from: "session-12345678-aaaa-bbbb-cccc-dddddddddddd" },
    ]);
    const chip = card("fork-2").querySelector(".thread-card-fork");
    expect(chip).not.toBeNull();
    expect(chip.textContent).toContain("12345678");
    // No title snapshot: the hover is just the id.
    expect(chip.getAttribute("title")).toBe(
      "Forked from session-12345678-aaaa-bbbb-cccc-dddddddddddd"
    );
  });

  it("keeps the timestamp on the right edge of a forked row's title line", () => {
    setup([
      { session_id: "fork-3", title: "T (fork)", project_root: "", updated_at: "2026-08-25T00:00:00Z", preview: "p", message_count: 1, forked_from: "session-aaaaaaaa", forked_from_title: "T" },
    ]);
    const title = card("fork-3").querySelector(".thread-card-title");
    // DOM order: strong, fork chip, time — the chip sits between title and
    // timestamp, never displacing either.
    const tags = [...title.children].map((el) => el.tagName.toLowerCase());
    expect(tags).toEqual(["strong", "span", "time"]);
  });
});
