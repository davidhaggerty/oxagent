// Global prompt drafts — the composer's recall surface for saved prompt
// snippets (gateway `/api/v1/prompt-drafts*`, SQLite `prompt_drafts`).
//
// Two affordances share one module:
//
//  1. A `#`-triggered inline autocomplete in the composer (the `@`-file-mention
//     pattern): typing `#review` at a word boundary opens a listbox of drafts,
//     filtered per keystroke; Enter/Tab replaces the token with the draft's
//     BODY. The drafts are cached on `state.promptDrafts` and fetched on first
//     open (the modal's saves invalidate the cache).
//
//  2. A "Drafts…" modal (the checkpoints/project-memory pattern): browse every
//     draft with a client-side filter, Use one (inserts its body into the
//     composer), edit or delete rows, and save the current composer draft as a
//     new draft (the editor's body prefills from `currentDraft()`).
//
// The list is global for now; tags are stored and surfaced (chips, filter
// matches) as the hook for the planned group-by-project menu.
//
// The inline dropdown mirrors file-mentions.js: an imperative `<body>`-level
// container patched per keystroke (never a `state` re-render — that would
// replace the focused textarea and yank the caret), module-local navigation
// state, and acceptance via a synthetic `input` event so draft state stays in
// sync. The three composer dropdowns (slash, `@`, `#`) are mutually exclusive;
// the wiring in actions.js closes the others when one opens.

import { esc, truncateText, dateTimeText, currentDraft, state } from "../state.js";
import { loadPromptDrafts } from "../api.js";
import { showModal, modalHead, placeFloatingDropdown } from "./_internal.js";

// ── pure trigger + filter ─────────────────────────────────────────────────

/// Decide whether the prompt-draft autocomplete should be open for a draft.
/// The trigger is a `#` at a word boundary (text start or after whitespace)
/// whose token extends to (or past) the caret without whitespace — so `#rev`,
/// `try #review`, and `use #rev now` all keep it open, but a `#` glued into a
/// word (hex colors, `C#`) and a caret moved past the token do not. Returns
/// `{ query, tokenStart, tokenEnd }` (token bounds in the draft string) when
/// open, else `null`.
export function draftQueryForDraft(value, caretIndex) {
  if (typeof value !== "string" || !value.includes("#")) return null;
  const caret = Math.max(0, Math.min(caretIndex ?? value.length, value.length));
  if (caret === 0) return null;
  const at = value.lastIndexOf("#", caret - 1);
  if (at === -1) return null;
  // Whitespace between the `#` and the caret ends the live token.
  if (/\s/.test(value.slice(at + 1, caret))) return null;
  // The `#` must sit at a word boundary — anything but whitespace before it
  // is prose inside a word (a hex color, `C#`) and never triggers.
  if (at > 0 && !/\s/.test(value[at - 1])) return null;
  // The token may extend past the caret (caret moved mid-token); acceptance
  // replaces the whole token.
  const tail = value.slice(caret).match(/^\S*/)?.[0] ?? "";
  return { query: value.slice(at + 1, caret), tokenStart: at, tokenEnd: caret + tail.length };
}

/// Rank and filter drafts for a query. Empty query returns the first
/// `limit` drafts in stored order (the gateway list is newest-first).
/// Otherwise four tiers: title prefix > title contains > body contains > tag
/// contains. Case-insensitive. Stable — ties keep the newest-first order.
export function filterPromptDrafts(drafts, query, { limit = 8 } = {}) {
  const list = Array.isArray(drafts) ? drafts : [];
  const q = (query ?? "").trim().toLowerCase();
  if (!q) return list.slice(0, limit);
  const tiered = [[], [], [], []];
  for (const draft of list) {
    const title = String(draft?.title ?? "").toLowerCase();
    const body = String(draft?.body ?? "").toLowerCase();
    const tags = (Array.isArray(draft?.tags) ? draft.tags : [])
      .map((tag) => String(tag).toLowerCase());
    if (title.startsWith(q)) tiered[0].push(draft);
    else if (title.includes(q)) tiered[1].push(draft);
    else if (body.includes(q)) tiered[2].push(draft);
    else if (tags.some((tag) => tag.includes(q))) tiered[3].push(draft);
  }
  return [...tiered[0], ...tiered[1], ...tiered[2], ...tiered[3]].slice(0, limit);
}

/// Bucket drafts by tag for the modal's grouped view (the planned
/// project-grouping menu's foundation). Sections sort by tag name; untagged
/// drafts land in a trailing "No tags" section (`tag: null`). A multi-tag
/// draft appears in each of its tag sections; within a section the
/// newest-first stored order is preserved. Pure — used by render + tests.
export function groupPromptDrafts(drafts) {
  const list = Array.isArray(drafts) ? drafts : [];
  const byTag = new Map();
  const untagged = [];
  for (const draft of list) {
    const tags = (Array.isArray(draft?.tags) ? draft.tags : [])
      .map((tag) => String(tag))
      .filter((tag) => tag.trim());
    if (tags.length === 0) {
      untagged.push(draft);
      continue;
    }
    for (const tag of tags) {
      if (!byTag.has(tag)) byTag.set(tag, []);
      byTag.get(tag).push(draft);
    }
  }
  const sections = [...byTag.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([tag, group]) => ({ tag, drafts: group }));
  if (untagged.length) sections.push({ tag: null, drafts: untagged });
  return sections;
}

// ── inline dropdown controller ────────────────────────────────────────────

let openTextarea = null;
let activeIndex = 0;
let lastMatches = [];
let tokenRange = null;
let loading = false;

/// True when the draft dropdown is open.
export function draftAutocompleteOpen() {
  return openTextarea !== null;
}

/// The current filtered matches (for tests + the keyboard handler).
export function draftAutocompleteMatches() {
  return lastMatches;
}

/// Drop the cached draft list so the next picker open refetches. Called by
/// the modal's create/update/delete paths.
export function invalidatePromptDraftCache() {
  state.promptDrafts = null;
}

/// Open (or re-filter) the dropdown for `textarea` against its current draft
/// value + caret. Fetches the global draft list on first use and shows a
/// loading row until it lands. Called from the draft `input` handler on every
/// keystroke — cheap, and never calls the app `render()`.
export function openDraftAutocomplete(textarea) {
  if (!textarea) return;
  const token = draftQueryForDraft(textarea.value, textarea.selectionStart);
  if (!token) {
    closeDraftAutocomplete();
    return;
  }
  openTextarea = textarea;
  tokenRange = token;
  const drafts = Array.isArray(state.promptDrafts) ? state.promptDrafts : null;
  if (!drafts && !loading) {
    loading = true;
    renderDraftAutocomplete();
    loadPromptDrafts()
      .catch(() => null)
      .then((result) => {
        // Cache even on failure ([]) so a dead gateway doesn't refetch on
        // every keystroke; the modal's next successful save invalidates.
        state.promptDrafts = Array.isArray(result?.drafts) ? result.drafts : [];
      })
      .finally(() => {
        loading = false;
        // Re-filter only if the dropdown survived the fetch.
        if (openTextarea) openDraftAutocomplete(openTextarea);
      });
    return;
  }
  if (!drafts) {
    renderDraftAutocomplete();
    return;
  }
  lastMatches = filterPromptDrafts(drafts, token.query);
  if (!lastMatches.length) {
    closeDraftAutocomplete();
    return;
  }
  if (activeIndex >= lastMatches.length) activeIndex = lastMatches.length - 1;
  if (activeIndex < 0) activeIndex = 0;
  renderDraftAutocomplete();
}

/// Close the dropdown and clear module-local state. Safe to call when closed.
/// Does NOT touch the textarea value.
export function closeDraftAutocomplete() {
  openTextarea = null;
  lastMatches = [];
  activeIndex = 0;
  tokenRange = null;
  const container = document.querySelector("#promptDraftAutocomplete");
  if (container) container.remove();
}

/// Close the dropdown when its anchor textarea is no longer in the document
/// (a render replaced the composer, or the session switched). Called at the
/// top of each render pass. True when it closed.
export function reconcileDraftAnchor() {
  if (openTextarea && !openTextarea.isConnected) {
    closeDraftAutocomplete();
    return true;
  }
  return false;
}

/// Move the active highlight by `delta` rows, wrapping at the ends. No-op
/// when the dropdown is closed or empty.
export function moveDraftActive(delta) {
  if (!lastMatches.length) return;
  const n = lastMatches.length;
  activeIndex = (activeIndex + delta) % n;
  if (activeIndex < 0) activeIndex += n;
  renderDraftAutocomplete();
}

/// Accept the highlighted (or first) draft: replace the `#token` with the
/// draft's BODY (plus a trailing space/newline so any `#` inside the inserted
/// text can't immediately re-trigger this picker), re-sync draft state via a
/// synthetic `input` event, and close. Returns the accepted draft, or `null`
/// when the dropdown was closed/empty/loading.
export function acceptDraftCompletion() {
  if (!openTextarea || !lastMatches.length || !tokenRange) return null;
  const draft = lastMatches[activeIndex] ?? lastMatches[0];
  const textarea = openTextarea;
  const body = String(draft.body ?? "");
  const insert = `${body}${/\n/.test(body) ? "\n" : " "}`;
  const caret = tokenRange.tokenStart + insert.length;
  const value = textarea.value;
  const next = value.slice(0, tokenRange.tokenStart) + insert + value.slice(tokenRange.tokenEnd);
  // Selection BEFORE the synthetic input event (the file-mention lesson): the
  // app's global input listener re-runs this module's trigger check, and a
  // caret still inside the old token would close the dropdown and null this
  // module's state mid-acceptance.
  textarea.value = next;
  textarea.setSelectionRange(caret, caret);
  textarea.focus();
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
  closeDraftAutocomplete();
  return draft;
}

/// Handle a click on a draft item (event delegation). Returns the accepted
/// draft if the click landed on an item, else `null`.
export function draftAutocompleteClick(target) {
  const item = target?.closest?.("[data-draft-id]");
  if (!item || !openTextarea) return null;
  const id = item.dataset.draftId;
  const match = lastMatches.find((m) => m.id === id);
  if (!match) return null;
  activeIndex = lastMatches.indexOf(match);
  return acceptDraftCompletion();
}

/// Render the dropdown into its `<body>` container, anchored at the textarea
/// (caret-accurate placement matters less here — inserted bodies are long —
/// so the anchor is the textarea rect). Pure DOM write keyed off
/// module-local state; `placeFloatingDropdown` flips the list upward when
/// the viewport has no room below (the composer sits at the window bottom).
function renderDraftAutocomplete() {
  if (!openTextarea) return;
  let container = document.querySelector("#promptDraftAutocomplete");
  if (!container) {
    container = document.createElement("div");
    container.id = "promptDraftAutocomplete";
    container.className = "prompt-draft-autocomplete";
    container.setAttribute("role", "listbox");
    container.setAttribute("aria-label", "Prompt drafts");
    document.body.appendChild(container);
  }
  const textarea = openTextarea;
  const rect = textarea.getBoundingClientRect();
  container.style.minWidth = `${Math.min(rect.width || 380, 380)}px`;
  if (loading || !Array.isArray(state.promptDrafts)) {
    container.innerHTML = `<div class="file-mention-meta">Loading prompt drafts…</div>`;
  } else {
    const count = state.promptDrafts.length;
    const meta = count
      ? `${lastMatches.length} of ${count} drafts`
      : "No drafts saved yet — open Drafts… in the composer to save one";
    container.innerHTML =
      lastMatches.map((draft, i) => draftItemHtml(draft, i === activeIndex)).join("")
      + `<div class="file-mention-meta">${esc(meta)}</div>`;
  }
  placeFloatingDropdown(container, { left: rect.left, anchorTop: rect.top, anchorBottom: rect.bottom });
}

function draftItemHtml(draft, isActive) {
  const tags = (Array.isArray(draft.tags) ? draft.tags : [])
    .map((tag) => `<span class="prompt-draft-tag">${esc(tag)}</span>`)
    .join("");
  return `<button type="button" class="slash-item prompt-draft-item${isActive ? " active" : ""}" data-draft-id="${esc(draft.id)}" role="option" aria-selected="${isActive}">
    <span class="prompt-draft-name" title="${esc(draft.title)}">${esc(draft.title)}</span>
    <span class="prompt-draft-snippet" title="${esc(String(draft.body ?? ""))}">${esc(truncateText(String(draft.body ?? ""), 64))}</span>
    ${tags}
  </button>`;
}

// ── composer insertion (the modal's "Use") ────────────────────────────────

/// Insert a draft body into the composer textarea: replaces an empty draft,
/// appends after the current text (blank-line separated) otherwise. Sets the
/// caret past the insert BEFORE the synthetic `input` event (the dropdown
/// lesson) so draft state, gates, and auto-grow all re-sync. The trailing
/// newline also keeps any `#` inside the inserted body from re-triggering
/// this picker. Returns false when the composer textarea isn't present.
export function insertPromptDraftBody(body) {
  const textarea = document.querySelector('textarea[data-input="draft"]');
  if (!textarea) return false;
  const text = String(body ?? "");
  if (!text) return false;
  const current = textarea.value;
  const next = current.trim() === ""
    ? `${text}\n`
    : `${current.replace(/\s+$/, "")}\n\n${text}\n`;
  textarea.value = next;
  const caret = next.length;
  textarea.setSelectionRange(caret, caret);
  textarea.focus();
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
  return true;
}

// ── the Drafts modal ──────────────────────────────────────────────────────

// Module-local render state (the checkpoints pattern) so the action layer can
// re-render without re-fetching: the fetched list, the editor's field values
// (`{ id, title, tags, body }` — `id === null` means "new draft"), and the
// client-side filter string. Reset on every modal close.
let lastModalDrafts = [];
let lastModalEditor = { id: null, title: "", tags: "", body: "" };
let lastModalFilter = "";
let lastModalGrouped = false;

/// The most recent modal render's inputs — for action-layer re-renders.
export function lastPromptDraftsState() {
  return { drafts: lastModalDrafts, editor: lastModalEditor, filter: lastModalFilter };
}

/// Clear the modal working state (registered on modal close so a stale
/// editor or filter can't bleed into a later reopen).
export function resetPromptDraftModalState() {
  lastModalDrafts = [];
  lastModalEditor = { id: null, title: "", tags: "", body: "" };
  lastModalFilter = "";
  lastModalGrouped = false;
}

/// A fresh editor prefilled with the current composer draft (the modal's
/// primary save flow: "save what I'm typing as a reusable prompt").
export function freshDraftEditor() {
  return { id: null, title: "", tags: "", body: currentDraft() || "" };
}

/// Swap the editor contents (Edit row / New draft) and re-render the modal.
export function setPromptDraftEditor(editor) {
  lastModalEditor = {
    id: editor?.id ?? null,
    title: String(editor?.title ?? ""),
    tags: String(editor?.tags ?? ""),
    body: String(editor?.body ?? ""),
  };
  promptDraftsModal({ drafts: lastModalDrafts, editor: lastModalEditor, filter: lastModalFilter });
}

/// Update the client-side filter and re-render ONLY the list portion (an
/// innerHTML swap inside the open modal — re-rendering the whole modal would
/// replace the focused filter input).
export function setPromptDraftFilter(value) {
  lastModalFilter = String(value ?? "");
  renderPromptDraftList();
}

/// Toggle flat ⇄ grouped-by-tag rendering. Like the filter this patches only
/// the list portion + the toggle's own label, so the focused filter input
/// survives. The grouped view is the foundation of the planned
/// group-by-project menu (tags are the grouping key).
export function togglePromptDraftGrouping() {
  lastModalGrouped = !lastModalGrouped;
  renderPromptDraftList();
  const toggle = document.querySelector('[data-action="toggle-prompt-draft-grouping"]');
  if (toggle) toggle.textContent = lastModalGrouped ? "Flat list" : "Group by tag";
}

/// Render the Drafts modal from already-fetched `drafts` (the `drafts` array
/// from `loadPromptDrafts`, newest first). The editor form carries
/// `data-form="prompt-draft"`; rows act via `data-action` + `data-id`.
export function promptDraftsModal({ drafts, editor, filter } = {}) {
  lastModalDrafts = Array.isArray(drafts) ? drafts : [];
  if (editor) {
    lastModalEditor = {
      id: editor.id ?? null,
      title: String(editor.title ?? ""),
      tags: String(editor.tags ?? ""),
      body: String(editor.body ?? ""),
    };
  }
  lastModalFilter = filter !== undefined ? String(filter ?? "") : lastModalFilter;
  const editing = lastModalEditor.id !== null;
  const count = lastModalDrafts.length;
  const subtitle = count
    ? `${count} draft${count === 1 ? "" : "s"} — global, available in every thread. Type # in the composer to recall one inline.`
    : "No drafts yet — save one below. Drafts are global and recallable from any thread with #.";
  showModal(`
    ${modalHead({ title: "Prompt Drafts", subtitle })}
    <form class="form-stack prompt-draft-form" data-form="prompt-draft">
      ${editing ? `<input type="hidden" name="id" value="${esc(lastModalEditor.id)}">` : ""}
      <div class="prompt-draft-form-grid">
        <label>Title
          <input name="title" maxlength="200" required placeholder="What is this prompt for?" value="${esc(lastModalEditor.title)}" autofocus>
        </label>
        <label>Tags <span class="prompt-draft-field-hint">comma-separated</span>
          <input name="tags" placeholder="review, refactor" value="${esc(lastModalEditor.tags)}">
        </label>
      </div>
      <label>Prompt body
        <textarea name="body" rows="6" required maxlength="100000" placeholder="Inserted into the composer when recalled">${esc(lastModalEditor.body)}</textarea>
      </label>
      <div class="prompt-draft-form-actions">
        ${editing ? `<button type="button" class="ghost" data-action="prompt-draft-new">New draft…</button>` : ""}
        <button class="primary" type="submit">${editing ? "Save changes" : "Save draft"}</button>
      </div>
    </form>
    <div class="prompt-draft-list-head">
      <input type="search" data-input="prompt-draft-filter" placeholder="Filter drafts…" value="${esc(lastModalFilter)}" aria-label="Filter prompt drafts">
      <button type="button" class="ghost" data-action="toggle-prompt-draft-grouping">${lastModalGrouped ? "Flat list" : "Group by tag"}</button>
      <span class="prompt-draft-count" id="promptDraftCount"></span>
    </div>
    <div id="promptDraftList" class="prompt-draft-list"></div>
  `);
  renderPromptDraftList();
}

/// Re-render just the list rows + count inside an open Drafts modal (in-place
/// innerHTML swap — the filter input keeps its focus). No-op when the modal
/// isn't open.
export function renderPromptDraftList() {
  const list = document.querySelector("#promptDraftList");
  if (!list) return;
  const shown = filterPromptDrafts(lastModalDrafts, lastModalFilter, { limit: 200 });
  const emptyMessage = `<p class="empty">${lastModalFilter ? "No drafts match the filter." : "No drafts saved yet."}</p>`;
  if (lastModalGrouped) {
    const sections = groupPromptDrafts(shown)
      .map((section) => promptDraftGroupHtml(section))
      .join("");
    list.innerHTML = sections || emptyMessage;
  } else {
    const rows = shown.map((draft) => promptDraftRow(draft)).join("");
    list.innerHTML = rows || emptyMessage;
  }
  const countEl = document.querySelector("#promptDraftCount");
  if (countEl) {
    countEl.textContent = lastModalFilter
      ? `${shown.length} / ${lastModalDrafts.length}`
      : `${lastModalDrafts.length}`;
  }
}

function promptDraftGroupHtml(section) {
  const label = section.tag === null ? "No tags" : `#${section.tag}`;
  return `<div class="prompt-draft-group">
    <div class="prompt-draft-group-head">${esc(label)} <span class="prompt-draft-count">${section.drafts.length}</span></div>
    ${section.drafts.map((draft) => promptDraftRow(draft)).join("")}
  </div>`;
}

function promptDraftRow(draft) {
  const tags = (Array.isArray(draft.tags) ? draft.tags : [])
    .map((tag) => `<span class="prompt-draft-tag">${esc(tag)}</span>`)
    .join("");
  return `<article class="prompt-draft-row" data-id="${esc(draft.id)}">
    <div class="prompt-draft-row-main">
      <div class="prompt-draft-row-title">${esc(draft.title)}${tags}</div>
      <pre class="prompt-draft-row-body">${esc(truncateText(String(draft.body ?? ""), 200))}</pre>
      <div class="prompt-draft-row-meta">${esc(dateTimeText(draft.updated_at))}</div>
    </div>
    <div class="prompt-draft-row-actions">
      <button type="button" class="ghost" data-action="use-prompt-draft" data-id="${esc(draft.id)}">Use</button>
      <button type="button" class="ghost" data-action="edit-prompt-draft" data-id="${esc(draft.id)}">Edit</button>
      <button type="button" class="ghost danger" data-action="delete-prompt-draft" data-id="${esc(draft.id)}">Delete</button>
    </div>
  </article>`;
}
