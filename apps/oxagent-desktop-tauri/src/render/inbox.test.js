// Tests for the session-inbox modal (render/inbox.js) — the desktop sibling
// of the work-state `inbox` read + the DELETE /inbox/:item_id dismiss (cycle
// 135). The #574 Scheduled Tasks modal can deliver here (`delivery: "inbox"`),
// so the inbox must be visible. These tests pin the render + the honest-state
// contracts (pending items carry Dismiss, processed items are muted history,
// messages show in full).

import { describe, it, expect, beforeEach } from "vitest";
import { modal } from "../test/_harness.js";
import { inboxModal } from "./inbox.js";
import { closeModal } from "./_internal.js";

beforeEach(() => {
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
});

/// A realistic inbox: one pending schedule-delivered item and one processed
/// user item. Mirrors `InboxItem` (shared/src/session_work.rs).
function sampleInbox() {
  return [
    {
      id: "in-2",
      message: "Summarize this week's notable changes.",
      source: "runtime_schedule",
      status: "pending",
      created_at: "2026-08-13T08:30:00Z",
      processed_at: null,
    },
    {
      id: "in-1",
      message: "Please look into the gateway timeout.",
      source: "user",
      status: "processed",
      created_at: "2026-08-12T10:00:00Z",
      processed_at: "2026-08-12T10:05:00Z",
    },
  ];
}

describe("inboxModal", () => {
  it("renders each item with its state, source, time, and full message", () => {
    inboxModal(sampleInbox(), { sessionId: "s1" });
    const content = document.querySelector("#modalContent");
    expect(content.textContent).toContain("2 inbox messages — 1 pending.");
    expect(content.textContent).toContain("pending");
    expect(content.textContent).toContain("processed");
    expect(content.textContent).toContain("from a scheduled task");
    expect(content.textContent).toContain("Summarize this week's notable changes.");
    expect(content.textContent).toContain("Please look into the gateway timeout.");
  });

  it("only offers Dismiss on pending items (processed items are history)", () => {
    inboxModal(sampleInbox(), { sessionId: "s1" });
    const rows = document.querySelectorAll(".inbox-row");
    expect(rows[0].querySelector('[data-action="inbox-dismiss"]')).not.toBeNull();
    expect(rows[1].querySelector('[data-action="inbox-dismiss"]')).toBeNull();
    // The pending item's dismiss button carries session + item ids.
    const dismiss = rows[0].querySelector('[data-action="inbox-dismiss"]');
    expect(dismiss.dataset.session).toBe("s1");
    expect(dismiss.dataset.item).toBe("in-2");
    // A processed item shows when it was processed (full instant on hover).
    expect(rows[1].textContent).toContain("Processed");
  });

  it("offers Retry on a parked item and names why it parked", () => {
    // The queue parks a message whose retry budget is spent instead of
    // dropping it. `failed` is the honest state — the message never ran, so
    // `processed` would be a lie — and Retry is the operator's half of that
    // contract: the row keeps the message readable and re-armable.
    inboxModal(
      [
        {
          id: "in-9",
          message: "focus on completion especially device ui",
          source: "followup",
          status: "failed",
          attempts: 5,
          created_at: "2026-10-13T19:56:09Z",
          processed_at: null,
        },
      ],
      { sessionId: "s1" },
    );
    const content = document.querySelector("#modalContent");
    expect(content.textContent).toContain("1 failed — Retry re-arms.");
    const row = document.querySelector(".inbox-row");
    expect(row.textContent).toContain("failed after 5 attempts");
    const retry = row.querySelector('[data-action="inbox-retry"]');
    expect(retry).not.toBeNull();
    expect(retry.dataset.session).toBe("s1");
    expect(retry.dataset.item).toBe("in-9");
    // A parked message is not history: it can also be dropped.
    expect(row.querySelector('[data-action="inbox-dismiss"]')).not.toBeNull();
  });

  it("keeps Retry off a pending item (only a parked one is re-armed)", () => {
    inboxModal(sampleInbox(), { sessionId: "s1" });
    const rows = document.querySelectorAll(".inbox-row");
    expect(rows[0].querySelector('[data-action="inbox-retry"]')).toBeNull();
    expect(rows[0].querySelector('[data-action="inbox-dismiss"]')).not.toBeNull();
  });

  it("shows an honest empty state when the inbox has no items", () => {
    inboxModal([], { sessionId: "s1" });
    const content = document.querySelector("#modalContent").textContent;
    expect(content).toContain("No inbox messages in this session yet.");
    // L2 sweep: the empty state carries the next action — a
    // cross-link to the Scheduled Tasks modal (the thing that mints inbox
    // items), not just the mechanism explanation in the subtitle.
    const link = document.querySelector('#modalContent [data-action="scheduled-tasks"]');
    expect(link).not.toBeNull();
    expect(link.textContent).toContain("Open Scheduled Tasks");
  });
});

describe("thread menu entry", () => {
  it("lists Inbox next to Scheduled Tasks in the More-tools drill-down", async () => {
    // The operator tail lives behind the thread menu's "More tools…" item;
    // the automation group keeps its ordering there.
    const { moreToolsModal } = await import("./_internal.js");
    moreToolsModal("s1");
    const actions = [...document.querySelector("#modalContent").querySelectorAll(".tool-list-btn")].map((b) => b.dataset.action);
    expect(actions).toContain("inbox");
    expect(actions.indexOf("inbox")).toBeGreaterThan(actions.indexOf("scheduled-tasks"));
  });
});
