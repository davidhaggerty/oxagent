// Tests for the scheduled-tasks modal (render/schedules.js) — the desktop
// sibling of the gateway's /schedules routes (list/create/enable/delete),
// Which had no bundled-client surface before. These tests pin the
// render + the honest-state contracts (disabled schedules never fake a next
// run; delivery vocabulary names what the runtime does).

import { describe, it, expect, beforeEach } from "vitest";
import { modal } from "../test/_harness.js";
import { schedulesModal } from "./schedules.js";
import { closeModal } from "./_internal.js";

beforeEach(() => {
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
});

/// A realistic schedule list: one enabled task (checklist delivery) and one
/// disabled inbox delivery. Mirrors `ScheduledTask` (shared/src/session_work.rs).
function sampleSchedules() {
  return [
    {
      id: "sch-2",
      title: "Morning standup brief",
      prompt: "Summarize yesterday's work and list today's priorities.",
      schedule: "30 8 * * mon-fri",
      delivery: "task",
      enabled: true,
      next_run_at: "2026-08-14T08:30:00Z",
      last_run_at: "2026-08-13T08:30:00Z",
      created_at: "2026-08-12T10:00:00Z",
      updated_at: "2026-08-13T08:30:00Z",
    },
    {
      id: "sch-1",
      title: "Weekly digest",
      prompt: "Collect this week's notable changes.",
      schedule: "0 9 * * mon",
      delivery: "inbox",
      enabled: false,
      next_run_at: null,
      last_run_at: null,
      created_at: "2026-08-11T09:00:00Z",
      updated_at: "2026-08-11T09:00:00Z",
    },
  ];
}

describe("schedulesModal", () => {
  it("renders each schedule with its state, cron, delivery, and actions", () => {
    schedulesModal(sampleSchedules(), { sessionId: "s1" });
    const content = document.querySelector("#modalContent").textContent;
    expect(content).toContain("2 scheduled tasks");
    expect(content).toContain("Morning standup brief");
    expect(content).toContain("30 8 * * mon-fri");
    expect(content).toContain("checklist item");
    expect(content).toContain("enabled");
    expect(content).toContain("Disable");
    expect(content).toContain("Weekly digest");
    expect(content).toContain("inbox message");
    expect(content).toContain("disabled");
    expect(content).toContain("Enable");
    // The delete buttons carry the session + schedule ids for the action.
    const deleteBtn = document.querySelector('[data-action="schedule-delete"][data-schedule="sch-1"]');
    expect(deleteBtn).not.toBeNull();
    expect(deleteBtn.dataset.session).toBe("s1");
  });

  it("never fakes a next run for a disabled schedule", () => {
    schedulesModal(sampleSchedules(), { sessionId: "s1" });
    const rows = document.querySelectorAll(".schedule-row");
    // Enabled row: next run disclosed (full instant on hover).
    const next = rows[0].querySelector(".schedule-next");
    expect(next.textContent).toContain("Next:");
    const title = next.getAttribute("title");
    expect(title).toMatch(/2026/);
    expect(title).toMatch(/Aug 14/);
    expect(title).not.toBe("2026-08-14T08:30:00Z"); // readable instant, not raw ISO
    // Disabled row: "Next: —" — absent is shown as absent, never a value.
    expect(rows[1].querySelector(".schedule-next").textContent).toContain("Next: —");
    // A schedule that has never run shows no "Last:" line at all.
    expect(rows[1].querySelector(".schedule-last")).toBeNull();
  });

  it("shows the empty state with the create form when there are no schedules", () => {
    schedulesModal([], { sessionId: "s1" });
    const content = document.querySelector("#modalContent");
    expect(content.textContent).toContain("No scheduled tasks in this session yet.");
    expect(content.querySelector('form[data-form="schedule-create"]')).not.toBeNull();
    expect(content.querySelector('input[name="session_id"]').value).toBe("s1");
  });

  it("explains the cron format and delivery semantics in the create form", () => {
    schedulesModal([], { sessionId: "s1" });
    const content = document.querySelector("#modalContent");
    expect(content.textContent).toContain("5-field cron");
    expect(content.textContent).toContain("minute hour day month weekday");
    expect(content.textContent).toContain("Checklist item — adds a task when due");
    expect(content.textContent).toContain("Inbox message — delivers to the session inbox");
  });
});

describe("thread menu entry", () => {
  it("lists Scheduled Tasks next to Consults in the More-tools drill-down", async () => {
    // The operator tail lives behind the thread menu's "More tools…" item;
    // the automation group keeps its ordering there.
    const { moreToolsModal } = await import("./_internal.js");
    moreToolsModal("s1");
    const actions = [...document.querySelector("#modalContent").querySelectorAll(".tool-list-btn")].map((b) => b.dataset.action);
    expect(actions).toContain("scheduled-tasks");
    expect(actions.indexOf("scheduled-tasks")).toBeGreaterThan(actions.indexOf("consults"));
  });
});
