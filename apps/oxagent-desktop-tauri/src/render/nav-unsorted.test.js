// The Unsorted group's inline create affordance:
// the bucket where most new threads land must offer the same "+" as real
// project groups — a plain New Thread — instead of a bare header.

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

beforeEach(() => {
  state.sessions = [];
});

describe("Unsorted group inline create affordance", () => {
  it("gives the Unsorted bucket a + that creates a plain thread", () => {
    setup([
      { session_id: "u1", title: "Unsorted Thread", project_root: "", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 1 },
      { session_id: "p1", title: "Project Thread", project_root: "/work/proj", updated_at: "2026-08-01T00:00:00Z", preview: "p", message_count: 1 },
    ]);
    // The Unsorted group head has a create-session "+".
    const unsortedGroup = [...document.querySelectorAll('.provider-group[role="group"]')]
      .find((g) => g.getAttribute("aria-label") === "Unsorted");
    expect(unsortedGroup).not.toBeNull();
    const plus = unsortedGroup.querySelector('[data-action="create-session"]');
    expect(plus).not.toBeNull();
    expect(plus.getAttribute("aria-label")).toBe("New Thread");
    // Real project groups keep their own affordances (create-session-here + pin).
    const projGroup = [...document.querySelectorAll('.provider-group[role="group"]')]
      .find((g) => g.getAttribute("aria-label") === "proj");
    expect(projGroup.querySelector('[data-action="create-session-here"]')).not.toBeNull();
    expect(projGroup.querySelector('[data-action="toggle-pinned-project"]')).not.toBeNull();
    // The Unsorted bucket does NOT get a pin (no path to pin).
    expect(unsortedGroup.querySelector('[data-action="toggle-pinned-project"]')).toBeNull();
  });
});
