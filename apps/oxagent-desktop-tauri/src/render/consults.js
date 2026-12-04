// Operator consult surface — the desktop sibling of
// `oxagent sessions consults` and the `/consult` slash read (gateway route
// `GET /api/v1/sessions/:id/consults`).
//
// Every Big-Brain reach-up this (Small Brain's) session has made, newest
// first: status, the Big-Brain profile that answered, model, cost, and the
// final answer — the reason an operator opens this list. Mirrors the CLI
// printer's vocabulary (render.rs::print_session_consults) so the two
// surfaces read identically: `N [status] Big Brain {agent} — {tokens} tokens`
// plus the answer, and the live per-turn budget footer when the turn is
// capped and active.

import { esc, formatTokens, chatTimeText, fullInstantText } from "../state.js";
import { showModal, modalHead } from "./_internal.js";

// Status pill coloring, honest to what the status means (the #482 family):
// completed → good; failed → bad; running/queued (the live supervisor
// overlay) → live; max_iterations/timeout are terminal-but-not-error, so they
// stay muted rather than pretending to be healthy.
function statusPillClass(status) {
  const text = String(status || "").toLowerCase();
  if (["completed", "succeeded", "ok"].includes(text)) return " good";
  if (["failed", "error", "cancelled", "canceled"].includes(text)) return " bad";
  if (["running", "queued", "active"].includes(text)) return " live";
  return "";
}

/// Render the consults modal from already-fetched `consults` (the `consults`
/// array from `getSessionConsults`, newest first) plus the optional live
/// per-turn budget. Each row carries the status pill, Big-Brain profile,
/// model, when it ran (full instant on hover), cost, and the answer — shown in
/// full (scroll-capped), never a silent drop (the #483 family).
export function consultsModal(consults, { turnBudget = null } = {}) {
  const list = consults || [];
  const rows = list.map((consult) => consultRow(consult));
  const count = list.length;
  const subtitle = count
    ? `${count} consult${count === 1 ? "" : "s"} — Big-Brain reach-ups, newest first.`
    : "No reach-ups yet — the Small Brain asks the Big Brain when it hits a sub-question it can't confidently solve.";
  const budgetNote = turnBudget && typeof turnBudget.used === "number"
    ? `<p class="consults-foot">[consult budget: ${esc(String(turnBudget.used))}/${esc(String(turnBudget.max))} used this turn, ${esc(String(turnBudget.remaining))} remaining]</p>`
    : "";
  showModal(`
    ${modalHead({
      title: "Consults",
      subtitle,
    })}
    <div class="consults-list">
      ${rows.join("") || `<p class="empty">No consults in this session yet.</p>`}
    </div>
    ${budgetNote}
  `);
}

function consultRow(consult) {
  const status = consult.status || "?";
  const agent = consult.selected_agent || "?";
  const model = consult.model ? esc(consult.model) : "";
  const tokens = typeof consult.total_tokens === "number" ? `${esc(formatTokens(consult.total_tokens))} tokens` : "";
  const when = chatTimeText(consult.started_at);
  // Hover carries the full readable instant — raw ISO reads like an internal id
  // .
  const fullWhen = consult.started_at ? esc(fullInstantText(consult.started_at)) : "";
  const answer = consult.final_response && String(consult.final_response).trim()
    ? `<p class="consult-answer">${esc(String(consult.final_response))}</p>`
    : "";
  // A failed consult explains itself — the error rides inline, never silent
  // (the #532 family: disclosure beats a bare red pill).
  const error = consult.error
    ? `<p class="consult-error">${esc(String(consult.error))}</p>`
    : "";
  return `<article class="consult-row">
    <div class="consult-row-head">
      <span class="pill${statusPillClass(status)}">${esc(status)}</span>
      <strong>Big Brain ${esc(agent)}</strong>
      ${model ? `<span class="consult-model">${model}</span>` : ""}
      ${when ? `<time class="consult-when"${fullWhen ? ` title="${fullWhen}"` : ""}>${esc(when)}</time>` : ""}
    </div>
    <div class="consult-meta">${tokens}</div>
    ${answer}
    ${error}
  </article>`;
}
