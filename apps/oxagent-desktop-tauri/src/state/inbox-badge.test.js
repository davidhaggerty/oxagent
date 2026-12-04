// Tests for the inbox pending badge (state/inbox-badge.js + the menu label):
// the tick computes pending counts and updates state, and the overflow
// Inbox… item shows the count.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { refreshInboxBadge } from "./inbox-badge.js";
import { moreToolsModal } from "../render/_internal.js";

beforeEach(() => {
  invokeMock.mockReset();
  state.selectedSessionId = "s1";
  state.inboxPending = {};
  state.sessions = [{ session_id: "s1", title: "T", project_root: null }];
});

describe("refreshInboxBadge", () => {
  it("counts only pending items and stores the count per session", async () => {
    invokeMock.mockResolvedValue(JSON.stringify({
      work: {
        inbox: [
          { id: "i-1", status: "pending", message: "a" },
          { id: "i-2", status: "processed", message: "b" },
          { id: "i-3", status: "pending", message: "c" },
        ],
      },
    }));
    await refreshInboxBadge();
    expect(state.inboxPending.s1).toBe(2);
  });

  it("keeps the last count on a fetch failure", async () => {
    state.inboxPending.s1 = 1;
    invokeMock.mockRejectedValue(new Error("down"));
    await refreshInboxBadge();
    expect(state.inboxPending.s1).toBe(1);
  });
});

describe("inbox menu label", () => {
  it("renders the pending count when known", () => {
    state.inboxPending.s1 = 3;
    // Inbox lives in the More-tools drill-down's automation group — read the
    // rendered modal button the way the user sees it.
    moreToolsModal("s1");
    const inbox = document.querySelector("#modalContent").querySelector('.tool-list-btn[data-action="inbox"]');
    expect(inbox.textContent).toBe("Inbox… (3)");
  });

  it("stays plain without pending items", () => {
    state.inboxPending.s1 = 0;
    moreToolsModal("s1");
    const inbox = document.querySelector("#modalContent").querySelector('.tool-list-btn[data-action="inbox"]');
    expect(inbox.textContent).toBe("Inbox…");
  });
});
