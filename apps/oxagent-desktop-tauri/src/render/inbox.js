// Operator surface for the session inbox — the desktop sibling of the work
// state's `inbox` list (read via GET /api/v1/sessions/:id/work) and the
// per-row Dismiss (DELETE /api/v1/sessions/:id/inbox/:item_id, added for
//). The gateway surface existed (POST /inbox + the work read) but
// no bundled client showed the items — the #574 Scheduled Tasks modal can
// deliver here (`delivery: "inbox"`), so the inbox was a write-only black
// hole. This modal lists every item with its state and dismisses pending ones.

import { esc, chatTimeText, fullInstantText } from "../state.js";
import { showModal, modalHead } from "./_internal.js";

// The runtime tags schedule-delivered items with this source (session_work.rs).
const SCHEDULE_SOURCE = "runtime_schedule";

function sourceLabel(source) {
  if (!source) return "";
  if (source === SCHEDULE_SOURCE) return "from a scheduled task";
  return esc(String(source));
}

/// Render the inbox modal from already-fetched `inbox` (the `inbox` array from
/// the work-state read, server order) plus the session id the actions need.
/// Pending items carry a Dismiss button; failed ones (a queued message whose
/// retry budget is spent) carry Retry + Dismiss — the queue parks a message
/// rather than dropping it, and Retry is how it comes back. Processed items
/// render muted with their processed time, no action: their work is done, so an
/// action on one would be a lie.
export function inboxModal(inbox, { sessionId = "" } = {}) {
  const list = inbox || [];
  const rows = list.map((item) => inboxRow(item, sessionId));
  const count = list.length;
  const pendingCount = list.filter((item) => item.status === "pending").length;
  const failedCount = list.filter((item) => item.status === "failed").length;
  const notes = [
    pendingCount ? `${pendingCount} pending.` : "",
    failedCount ? `${failedCount} failed — Retry re-arms.` : "",
  ].filter(Boolean);
  const subtitle = count
    ? `${count} inbox ${count === 1 ? "message" : "messages"}${notes.length ? ` — ${notes.join(" ")}` : ""}`
    : "No inbox messages yet — scheduled tasks with “inbox” delivery land here.";
  showModal(`
    ${modalHead({ title: "Inbox", subtitle })}
    <div class="inbox-list">
      ${
        rows.join("") ||
        `<p class="empty">No inbox messages in this session yet.</p>
      <p class="empty"><button type="button" class="link" data-action="scheduled-tasks">Open Scheduled Tasks…</button> to create one with inbox delivery.</p>`
      }
    </div>
  `);
}

function inboxRow(item, sessionId) {
  const message = String(item.message || "");
  const status = String(item.status || "pending");
  const pending = status === "pending";
  const failed = status === "failed";
  const attempts = Number(item.attempts || 0);
  const pill = pending ? "live" : failed ? "bad" : "";
  const stateLabel = failed
    ? `failed after ${attempts} attempt${attempts === 1 ? "" : "s"}`
    : pending
      ? "pending"
      : "processed";
  const source = sourceLabel(item.source);
  const created = item.created_at ? chatTimeText(item.created_at) : "";
  const createdFull = item.created_at ? esc(fullInstantText(item.created_at)) : "";
  const processed = item.processed_at ? chatTimeText(item.processed_at) : "";
  const processedFull = item.processed_at ? esc(fullInstantText(item.processed_at)) : "";
  // The message shows in full (scroll-capped list) — never a silent drop
  // (the #483 family). A processed item's work is done, so it gets no action;
  // a pending one can be dropped, and a failed one can be dropped or re-armed.
  const actions = [
    failed
      ? `<button type="button" class="ghost" data-action="inbox-retry" data-session="${esc(sessionId)}" data-item="${esc(item.id)}">Retry</button>`
      : "",
    pending || failed
      ? `<button type="button" class="ghost" data-action="inbox-dismiss" data-session="${esc(sessionId)}" data-item="${esc(item.id)}">Dismiss</button>`
      : "",
  ]
    .filter(Boolean)
    .join("");
  return `<article class="inbox-row">
    <div class="inbox-row-head">
      <span class="pill${pill ? ` ${pill}` : ""}">${esc(stateLabel)}</span>
      ${source ? `<span class="inbox-source">${source}</span>` : ""}
      ${created ? `<time class="inbox-when"${createdFull ? ` title="${createdFull}"` : ""}>${esc(created)}</time>` : ""}
    </div>
    <p class="inbox-message">${esc(message)}</p>
    ${processed ? `<p class="inbox-processed"${processedFull ? ` title="${processedFull}"` : ""}>Processed ${esc(processed)}</p>` : ""}
    <div class="inbox-actions">${actions}</div>
  </article>`;
}
