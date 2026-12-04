// Operator surface for the session's scheduled background tasks — the desktop
// sibling of the gateway's `/schedules` routes (GET/POST
// `/api/v1/sessions/:id/schedules` + PATCH/DELETE `/:schedule_id`), which had
// No bundled-client path before this modal.
//
// A schedule is a recurring cron prompt: when due, the runtime either adds a
// checklist item (delivery "task") or delivers to the session inbox (delivery
// "inbox"). The modal lists them with their state (enabled pill, next run,
// last run) and offers create / enable-toggle / delete — every mutation
// delegates to the existing gateway routes, so the single source stays the
// server.

import { esc, chatTimeText, fullInstantText } from "../state.js";
import { showModal, modalHead } from "./_internal.js";

// Delivery vocabulary, honest to what the runtime does (session_work.rs:
// Task pushes a checklist item, Inbox pushes an inbox message).
const DELIVERY_LABEL = {
  task: "checklist item",
  inbox: "inbox message",
};

function deliveryLabel(delivery) {
  return DELIVERY_LABEL[String(delivery || "task")] || esc(String(delivery || "task"));
}

/// Render the schedules modal from already-fetched `schedules` (the array from
/// `getSessionSchedules`, server order) plus the session id the actions need.
/// Each row carries the enabled pill, title, cron, delivery, next run (full
/// instant on hover; absent when disabled — never a faked time), last run, and
/// the enable/delete actions. The create form rides below the list.
export function schedulesModal(schedules, { sessionId = "" } = {}) {
  const list = schedules || [];
  const rows = list.map((schedule) => scheduleRow(schedule, sessionId));
  const count = list.length;
  const subtitle = count
    ? `${count} scheduled ${count === 1 ? "task" : "tasks"} — recurring prompts, newest first.`
    : "No scheduled tasks yet — create one below.";
  showModal(`
    ${modalHead({ title: "Scheduled Tasks", subtitle })}
    <div class="schedules-list">
      ${rows.join("") || `<p class="empty">No scheduled tasks in this session yet.</p>`}
    </div>
    <form class="form-stack schedule-create" data-form="schedule-create">
      <input type="hidden" name="session_id" value="${esc(sessionId)}">
      <fieldset class="auto-fieldset">
        <legend>New scheduled task</legend>
        <label>Title<input name="title" type="text" required placeholder="e.g. Morning standup brief" autofocus></label>
        <label>Prompt<textarea name="prompt" required rows="2" placeholder="What should the task do when it fires?"></textarea></label>
        <label>Schedule (5-field cron)<input name="schedule" type="text" required placeholder="*/15 * * * *" aria-describedby="schedule-help"></label>
        <p class="auto-help" id="schedule-help">Cron: minute hour day month weekday — e.g. <code>30 8 * * mon-fri</code> runs weekdays at 08:30.</p>
        <label>Deliver as<select name="delivery">
          <option value="task">Checklist item — adds a task when due</option>
          <option value="inbox">Inbox message — delivers to the session inbox</option>
        </select></label>
      </fieldset>
      <button class="primary" type="submit">Create Schedule</button>
    </form>
  `);
}

function scheduleRow(schedule, sessionId) {
  const title = schedule.title || "Untitled";
  const cron = schedule.schedule || "—";
  const enabled = schedule.enabled !== false;
  const pill = enabled ? "good" : "";
  const stateLabel = enabled ? "enabled" : "disabled";
  const delivery = deliveryLabel(schedule.delivery);
  const next = schedule.next_run_at ? chatTimeText(schedule.next_run_at) : "";
  const nextFull = schedule.next_run_at ? esc(fullInstantText(schedule.next_run_at)) : "";
  // A disabled schedule has no next run — show "—" rather than a faked time
  // (the #482 family: unknown/absent states never present as values).
  const nextLabel = enabled
    ? `<span class="schedule-next"${nextFull ? ` title="${nextFull}"` : ""}>Next: ${esc(next || "—")}</span>`
    : `<span class="schedule-next">Next: —</span>`;
  const last = schedule.last_run_at ? chatTimeText(schedule.last_run_at) : "";
  const lastFull = schedule.last_run_at ? esc(fullInstantText(schedule.last_run_at)) : "";
  const lastLabel = last
    ? `<span class="schedule-last" title="${lastFull}">Last: ${esc(last)}</span>`
    : "";
  return `<article class="schedule-row">
    <div class="schedule-row-head">
      <span class="pill${pill ? ` ${pill}` : ""}">${esc(stateLabel)}</span>
      <strong>${esc(title)}</strong>
    </div>
    <div class="schedule-meta">
      <code class="schedule-cron" title="5-field cron expression">${esc(cron)}</code>
      <span class="schedule-delivery">${esc(delivery)}</span>
      ${nextLabel}
      ${lastLabel}
    </div>
    <div class="schedule-actions">
      <button type="button" class="ghost" data-action="schedule-toggle" data-session="${esc(sessionId)}" data-schedule="${esc(schedule.id)}" data-enabled="${enabled}">${enabled ? "Disable" : "Enable"}</button>
      <button type="button" class="danger" data-action="schedule-delete" data-session="${esc(sessionId)}" data-schedule="${esc(schedule.id)}">Delete</button>
    </div>
  </article>`;
}
