// Operator surface for the session's `/feedback` entries — the desktop
// sibling of the `GET /api/v1/sessions/:id/session-feedback` read and the
// `DELETE /:feedback_id` route. The slash
// command writes these with no model turn, but before this modal the only
// way to SEE them was the CLI (`oxagent sessions feedback`). Per-message
// ratings (thumb up / thumb down) stay on the transcript bubbles — this modal owns the
// session-level notes.

import { esc, chatTimeText, fullInstantText } from "../state.js";
import { showModal, modalHead } from "./_internal.js";
import { icon } from "../lib/icons.js";

/// Render the feedback modal from already-fetched `entries` (the `feedback`
/// array from the session-feedback read, newest first) plus the session id
/// the actions need. Each row carries the verbatim text, the full instant on
/// hover, and a Delete button; the empty state points at `/feedback` and at
/// the transcript thumbs so the two surfaces don't read as duplicates.
/// `messageRatings` (the per-message ratings from the card-21 surface) and
/// `history` render a second "Message ratings" section so both feedback
/// kinds live in one place.
export function feedbackModal(entries, { sessionId = "", messageRatings = [], history = [] } = {}) {
  const list = entries || [];
  const rows = list.map((entry) => feedbackRow(entry, sessionId));
  const ratings = messageRatings || [];
  const ratingRows = ratings.map((rating) => messageRatingRow(rating, history, sessionId));
  const count = list.length;
  const ratingCount = ratings.length;
  const subtitle = [
    count ? `${count} session ${count === 1 ? "entry" : "entries"} (via /feedback)` : "No session feedback yet",
    ratingCount ? `${ratingCount} rated ${ratingCount === 1 ? "message" : "messages"}` : "no rated messages",
  ].join(" · ");
  showModal(`
    ${modalHead({ title: "Feedback", subtitle })}
    <div class="feedback-list">
      ${rows.join("") || `<p class="empty">No session feedback yet — <code>/feedback &lt;text&gt;</code> records a note here without a model turn. Message ratings (helpful / not helpful) live on the transcript bubbles.</p>`}
    </div>
    ${ratingCount ? `
      <div class="feedback-ratings-head">Message ratings</div>
      <div class="feedback-list">${ratingRows.join("")}</div>` : ""}
  `);
}

/// One per-message rating row: the thumb glyph + rating, a snippet of the
/// rated message (from the loaded history — never a server round trip), an
/// optional note, and a Delete that removes the rating.
function messageRatingRow(rating, history, sessionId) {
  const messageId = Number(rating?.message_id);
  const message = (history || []).find((m) => Number(m.id) === messageId);
  const snippet = String(message?.content || "").trim().split(/\s+/).slice(0, 12).join(" ");
  // Static words + our own icon markup — safe to interpolate unescaped (the
  // snippet below stays escaped separately).
  const label = rating?.rating === "positive" ? `${icon("thumb-up")} <span>helpful</span>` : `${icon("thumb-down")} <span>not helpful</span>`;
  const note = rating?.note ? `<small class="feedback-note-text">${esc(String(rating.note))}</small>` : "";
  return `<div class="feedback-row" data-context="message-rating" data-message-id="${Number.isInteger(messageId) ? messageId : ""}">
    <p class="feedback-text" title="${esc(snippet)}">${esc(snippet || "(message not in loaded history)")}</p>
    <small class="feedback-time">${label}${note ? " · " : ""}${note}</small>
    <button type="button" class="link danger" data-action="delete-message-rating" data-session-id="${esc(sessionId)}" data-message-id="${Number.isInteger(messageId) ? messageId : ""}" aria-label="Delete rating for ${esc(snippet || "this message")}">Delete</button>
  </div>`;
}

function feedbackRow(entry, sessionId) {
  const id = String(entry.id || "");
  const text = String(entry.text || "");
  const created = entry.created_at ? chatTimeText(entry.created_at) : "";
  const createdFull = entry.created_at ? esc(fullInstantText(entry.created_at)) : "";
  return `<div class="feedback-row" data-context="session-feedback" data-feedback-id="${esc(id)}">
    <p class="feedback-text" title="${createdFull}">${esc(text)}</p>
    <small class="feedback-time">${esc(created)}</small>
    <button type="button" class="link danger" data-action="delete-session-feedback" data-session-id="${esc(sessionId)}" data-feedback-id="${esc(id)}" aria-label="Delete feedback entry ${esc(text.slice(0, 60))}">Delete</button>
  </div>`;
}
