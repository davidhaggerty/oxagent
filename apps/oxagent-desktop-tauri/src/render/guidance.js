// Operator surface for the session's guidance entries (card 84): the
// work-state guidance the brief renders for the model, listed for the
// operator — name + guidance text per entry, with the entry's id for
// reference.

import { esc } from "../state.js";
import { showModal, modalHead } from "./_internal.js";

/// Render the guidance modal from the fetched read:
/// `{ session_id, guidance: [{id, name, guidance, tags?}] }`.
export function guidanceModal(entries, { sessionId = "" } = {}) {
  const list = entries || [];
  const rows = list.map((entry) => guidanceRow(entry));
  const count = list.length;
  showModal(`
    ${modalHead({
      title: "Guidance",
      subtitle: count
        ? `${count} guidance ${count === 1 ? "entry" : "entries"} — the work-state guidance the model's brief renders.`
        : "No guidance for this session yet.",
    })}
    <div class="guidance-list">
      ${rows.join("") || `<p class="empty">No guidance entries — the model's brief renders an empty guidance section.</p>`}
    </div>
    <form class="form-stack guidance-add" data-form="guidance-add">
      <input type="hidden" name="session_id" value="${esc(sessionId)}">
      <fieldset class="auto-fieldset">
        <legend>Add guidance</legend>
        <label>Name<input name="name" type="text" autofocus required placeholder="e.g. Style"></label>
        <label>Guidance<textarea name="guidance" required rows="2" placeholder="The model's brief renders this on future turns."></textarea></label>
        <label>Tags (comma-separated)<input name="tags" type="text" placeholder="style, terse"></label>
      </fieldset>
      <button class="primary" type="submit">Add Guidance</button>
    </form>
  `);
}

function guidanceRow(entry) {
  const name = String(entry.name || "?");
  const text = String(entry.guidance || entry.text || "");
  const tags = (entry.tags || []).length
    ? `<small class="guidance-tags">${entry.tags.map((tag) => esc(String(tag))).join(" · ")}</small>`
    : "";
  return `<div class="guidance-row">
    <strong>${esc(name)}</strong>
    <p class="guidance-text">${esc(text)}</p>
    ${tags}
  </div>`;
}
