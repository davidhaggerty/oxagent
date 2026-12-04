// `@` file-mention autocomplete for the chat composer.
//
// Typing `@` (at a word boundary, anywhere in the draft) opens a listbox of
// workspace files from the gateway's flat file index (GET /project/files),
// fuzzy-filtered client-side per keystroke. Accepting an entry completes the
// token to `@<workspace-relative-path>` in the prose AND stages the file as a
// message attachment, so the runner injects a bounded excerpt of its content
// into the model's prompt ("Attached files" block) — the model sees both the
// reference in the sentence and the file itself.
//
// Markdown rows carry a "goal" hint: `/goal` + an @-mentioned .md pins the
// document as the locked session objective (the backend's `/goal` document
// bridge folds text attachments into the objective).
//
// The dropdown mirrors slash-commands.js: an imperative `<body>`-level
// container patched per keystroke (never a `state` re-render — that would
// replace the focused textarea and yank the caret), module-local navigation
// state, and acceptance via a synthetic `input` event so draft state stays in
// sync. The two dropdowns are mutually exclusive; the wiring in actions.js
// closes one when the other opens.

import { esc } from "../state/format.js";
import { state } from "../state.js";
import { fileIconNameForPath, icon, iconCategoryForPath, isMarkdownPath } from "../lib/icons.js";
import { loadProjectFileIndex } from "../api.js";
import { refreshAttachmentTiles } from "./chat.js";
import { placeFloatingDropdown } from "./_internal.js";

/// Decide whether the mention autocomplete should be open for a draft.
/// The trigger is an `@` at a word boundary (text start or after whitespace)
/// whose token extends to (or past) the caret without whitespace — so
// `@doc`, `fix @pars`, and `/goal @plan` all keep it open, but mid-word `@`
// (emails, `user@host`) and a caret moved past the token do not. Returns
/// `{ query, tokenStart, tokenEnd }` (token bounds in the draft string) when
/// open, else `null`.
export function mentionQueryForDraft(value, caretIndex) {
  if (typeof value !== "string" || !value.includes("@")) return null;
  const caret = Math.max(0, Math.min(caretIndex ?? value.length, value.length));
  if (caret === 0) return null;
  const at = value.lastIndexOf("@", caret - 1);
  if (at === -1) return null;
  // Whitespace between the `@` and the caret ends the live token.
  if (/\s/.test(value.slice(at + 1, caret))) return null;
  // The `@` must sit at a word boundary — anything but whitespace before it
  // is prose inside a word (an email, a decorated handle) and never triggers.
  if (at > 0 && !/\s/.test(value[at - 1])) return null;
  // The token may extend past the caret (caret moved mid-token); acceptance
  // replaces the whole token.
  const tail = value.slice(caret).match(/^\S*/)?.[0] ?? "";
  return { query: value.slice(at + 1, caret), tokenStart: at, tokenEnd: caret + tail.length };
}

/// Rank and filter the file index for a query. Empty query returns the
/// shallow-first index order (the server already sorted depth-then-path).
/// Otherwise three tiers: basename prefix > basename contains > full path
/// contains (so `src/ma` still finds `src/main.rs`); ties prefer the shorter
/// path — the picker's most-likely-intended file floats up. Case-insensitive.
export function filterFileMentions(entries, query, { limit = 10 } = {}) {
  const list = Array.isArray(entries) ? entries : [];
  const q = (query ?? "").trim().toLowerCase();
  if (!q) return list.slice(0, limit);
  const tiered = [[], [], []];
  for (const entry of list) {
    const name = String(entry.name ?? "").toLowerCase();
    const path = String(entry.path ?? "").toLowerCase();
    if (name.startsWith(q)) tiered[0].push(entry);
    else if (name.includes(q)) tiered[1].push(entry);
    else if (path.includes(q)) tiered[2].push(entry);
  }
  const byPathLength = (a, b) =>
    String(a.path ?? "").length - String(b.path ?? "").length
    || String(a.path ?? "").localeCompare(String(b.path ?? ""));
  return [...tiered[0].sort(byPathLength), ...tiered[1].sort(byPathLength), ...tiered[2].sort(byPathLength)]
    .slice(0, limit);
}

// ── imperative dropdown controller ────────────────────────────────────────

let openTextarea = null;
let activeIndex = 0;
let lastMatches = [];
let tokenRange = null;
let loading = false;

/// True when the mention dropdown is open.
export function fileMentionAutocompleteOpen() {
  return openTextarea !== null;
}

/// The current filtered matches (for tests + the keyboard handler).
export function fileMentionAutocompleteMatches() {
  return lastMatches;
}

/// The active (highlighted) index, or -1 when none.
export function fileMentionAutocompleteActiveIndex() {
  return lastMatches.length ? activeIndex : -1;
}

/// Open (or re-filter) the dropdown for `textarea` against its current draft
/// value + caret. Kicks off the session's file-index fetch on first use and
/// shows a loading row until it lands. Called from the draft `input` handler
/// on every keystroke — cheap, and never calls the app `render()`.
export function openFileMentionAutocomplete(textarea) {
  if (!textarea) return;
  const token = mentionQueryForDraft(textarea.value, textarea.selectionStart);
  if (!token) {
    closeFileMentionAutocomplete();
    return;
  }
  openTextarea = textarea;
  tokenRange = token;
  const index = fileIndexForSession();
  if (!index && !loading) {
    loading = true;
    renderFileMentionAutocomplete();
    loadProjectFileIndex()
      .catch(() => null)
      .finally(() => {
        loading = false;
        // Re-filter only if the dropdown survived the fetch.
        if (openTextarea) openFileMentionAutocomplete(openTextarea);
      });
    return;
  }
  if (!index) {
    renderFileMentionAutocomplete();
    return;
  }
  lastMatches = filterFileMentions(index.entries, token.query);
  if (!lastMatches.length) {
    closeFileMentionAutocomplete();
    return;
  }
  if (activeIndex >= lastMatches.length) activeIndex = lastMatches.length - 1;
  if (activeIndex < 0) activeIndex = 0;
  renderFileMentionAutocomplete();
}

function fileIndexForSession() {
  const index = state.projectFileIndex;
  return index && index.sessionId === state.selectedSessionId ? index : null;
}

/// Close the dropdown and clear module-local state. Safe to call when closed.
/// Does NOT touch the textarea value or the staged attachments.
export function closeFileMentionAutocomplete() {
  openTextarea = null;
  lastMatches = [];
  activeIndex = 0;
  tokenRange = null;
  const container = document.querySelector("#fileMentionAutocomplete");
  if (container) container.remove();
}

/// Close the dropdown when its anchor textarea is no longer in the document
/// (a render replaced the composer, or the session switched). Called at the
/// top of each render pass. True when it closed.
export function reconcileFileMentionAnchor() {
  if (openTextarea && !openTextarea.isConnected) {
    closeFileMentionAutocomplete();
    return true;
  }
  return false;
}

/// Move the active highlight by `delta` rows, wrapping at the ends. No-op
/// when the dropdown is closed or empty.
export function moveFileMentionActive(delta) {
  if (!lastMatches.length) return;
  const n = lastMatches.length;
  activeIndex = (activeIndex + delta) % n;
  if (activeIndex < 0) activeIndex += n;
  renderFileMentionAutocomplete();
}

/// Accept the highlighted (or first) file: complete the draft token to
/// `@<path> ` (trailing space so typing continues past the mention), stage
/// the file as an attachment (deduped; the tiles refresh in place), re-sync
/// draft state via a synthetic `input` event, and close. Returns the
/// accepted entry, or `null` when the dropdown was closed/empty/loading.
export function acceptFileMention() {
  if (!openTextarea || !lastMatches.length || !tokenRange) return null;
  const entry = lastMatches[activeIndex] ?? lastMatches[0];
  const textarea = openTextarea;
  const insert = `@${entry.path} `;
  const caret = tokenRange.tokenStart + insert.length;
  const value = textarea.value;
  const next = value.slice(0, tokenRange.tokenStart) + insert + value.slice(tokenRange.tokenEnd);
  // Selection BEFORE the synthetic input event: the app's global input
  // listener re-runs this module's own trigger check, and a caret left at the
  // end of the old value reads as whitespace-inside-token → it closes the
  // dropdown and nulls this module's state mid-acceptance. That threw on the
  // setSelectionRange below and skipped the attachment staging entirely — the
  // wired app lost every accepted mention (token in the draft, no tile, empty
  // attachments on send) while pure-function tests passed because they don't
  // register the listener. With the caret past the completed token the
  // re-filter closes cleanly instead.
  textarea.value = next;
  textarea.setSelectionRange(caret, caret);
  textarea.focus();
  // Stage the file (workspace-relative path; the gateway references
  // in-workspace text files in place). Native-dialog attachments are absolute
  // paths, so the string compare below is the dedup for both shapes.
  if (!state.attachments.includes(entry.path)) {
    state.attachments.push(entry.path);
  }
  refreshAttachmentTiles();
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
  closeFileMentionAutocomplete();
  return entry;
}

/// Render the dropdown into its `<body>` container, anchored at the caret
/// (mirror-div measurement, textarea-rect fallback). Content is patched first
/// so the rendered height drives placement, and `placeFloatingDropdown` flips
/// the list upward when the viewport has no room below the anchor — the
/// common case, since the composer sits at the bottom of the window. Pure DOM
/// write keyed off module-local state.
function renderFileMentionAutocomplete() {
  if (!openTextarea) return;
  let container = document.querySelector("#fileMentionAutocomplete");
  if (!container) {
    container = document.createElement("div");
    container.id = "fileMentionAutocomplete";
    container.className = "file-mention-autocomplete";
    container.setAttribute("role", "listbox");
    container.setAttribute("aria-label", "Workspace files");
    document.body.appendChild(container);
  }
  const textarea = openTextarea;
  const rect = textarea.getBoundingClientRect();
  const caret = caretCoordinates(textarea, textarea.selectionStart);
  let anchorTop = rect.top;
  let anchorBottom = rect.bottom;
  if (caret) {
    const lineHeight = parseFloat(getComputedStyle(textarea).lineHeight) || 18;
    anchorTop = rect.top + caret.top - textarea.scrollTop;
    anchorBottom = anchorTop + lineHeight;
  }
  container.style.minWidth = `${Math.min(rect.width || 380, 380)}px`;
  if (loading || !fileIndexForSession()) {
    container.innerHTML = `<div class="file-mention-meta">Loading workspace files…</div>`;
  } else {
    const index = fileIndexForSession();
    const meta = `${lastMatches.length ? `${lastMatches.length} of ${index.entries.length}` : index.entries.length} files${index.truncated ? " (index capped at the shallowest 4,000)" : ""}`;
    container.innerHTML =
      lastMatches.map((entry, i) => fileMentionItemHtml(entry, i === activeIndex)).join("")
      + `<div class="file-mention-meta">${esc(meta)}</div>`;
  }
  const left = caret
    ? Math.max(8, Math.min(rect.left + caret.left, window.innerWidth - 388))
    : rect.left;
  placeFloatingDropdown(container, { left, anchorTop, anchorBottom });
}

function fileMentionItemHtml(entry, isActive) {
  const path = String(entry.path ?? "");
  const name = String(entry.name ?? path);
  const dir = path.includes("/") ? path.slice(0, path.lastIndexOf("/") + 1) : "";
  const glyph = icon(fileIconNameForPath(path));
  // Category tint class — the same family the explorer tree and the Files
  // meta row carry, so a file reads as the same color in every surface.
  const tint = ` icon-cat--${iconCategoryForPath(path)}`;
  const status = entry.status ? `<span class="file-mention-status" data-status="${esc(entry.status)}" title="${esc(entry.status)}"></span>` : "";
  const hint = isMarkdownPath(path) ? `<span class="file-mention-hint" title="/goal + this file pins it as the session objective">/goal</span>` : "";
  // Rows are single-line (name + dir both ellipsize), so the row carries the
  // full path on its hover title — the truncated parts stay recoverable.
  return `<button type="button" class="slash-item file-mention-item${isActive ? " active" : ""}" data-mention-path="${esc(path)}" role="option" aria-selected="${isActive}" title="${esc(path)}">
    <span class="file-mention-icon${tint}">${glyph}</span>
    <span class="file-mention-name">${esc(name)}</span>
    <span class="file-mention-dir">${esc(dir)}</span>
    ${status}${hint}
  </button>`;
}

/// Measure the caret's (left, top) offset inside `textarea` with a mirror
/// div: an off-screen block with the textarea's computed text styles holding
/// the text up to `index` plus a zero-size marker span — the marker's
/// offsetLeft/offsetTop is where the caret renders. Returns `null` when the
/// measurement is unavailable (tests, exotic engines) so the caller falls
/// back to anchoring at the textarea rect.
function caretCoordinates(textarea, index) {
  const style = window.getComputedStyle?.(textarea);
  if (!style) return null;
  const mirror = document.createElement("div");
  const properties = [
    "boxSizing", "width", "paddingTop", "paddingRight", "paddingBottom", "paddingLeft",
    "fontFamily", "fontSize", "fontWeight", "letterSpacing", "lineHeight", "textIndent",
    "whiteSpace", "wordSpacing", "wordWrap", "overflowWrap",
  ];
  for (const property of properties) {
    try { mirror.style[property] = style[property]; } catch { /* read-only alias */ }
  }
  mirror.style.position = "absolute";
  mirror.style.visibility = "hidden";
  mirror.style.top = "0";
  mirror.style.left = "-9999px";
  mirror.textContent = "\u200b";
  document.body.appendChild(mirror);
  try {
    // The marker approach: pre spans text[0,index) (newlines preserved via
    // white-space: pre-wrap), then a zero-width inline whose offset is the
    // caret position. Text after the caret is irrelevant to the marker's
    // own position.
    const pre = document.createElement("span");
    pre.textContent = textarea.value.slice(0, index);
    const marker = document.createElement("span");
    marker.textContent = "\u200b";
    mirror.textContent = "";
    mirror.appendChild(pre);
    mirror.appendChild(marker);
    return { left: marker.offsetLeft, top: marker.offsetTop };
  } finally {
    mirror.remove();
  }
}

/// Handle a click on a mention item (event delegation). Returns the accepted
/// entry if the click landed on an item, else `null`.
export function fileMentionClick(target) {
  const item = target?.closest?.("[data-mention-path]");
  if (!item || !openTextarea) return null;
  const path = item.dataset.mentionPath;
  const match = lastMatches.find((m) => m.path === path);
  if (!match) return null;
  activeIndex = lastMatches.indexOf(match);
  return acceptFileMention();
}
