// Project-memory operator surface — the desktop sibling of
// `oxagent sessions memory` / `memory-clear` (gateway routes
// `GET/PUT/DELETE /api/v1/sessions/:id/memory`).
//
// Project memory is a model-curated Markdown file at
// `<workspace>/.oxagent/project-memory.md` that the agent reads on every context
// build — the curated counterpart of recall_sessions (raw transcript search).
// This modal lets the operator read, edit (rewrite wholesale), and clear it
// without leaving the chat: the same affordances the CLI exposes.

import { esc } from "../state/format.js";
import { showModal, modalHead } from "./_internal.js";

/// The editor's working draft, held module-local (like `projectModalState`)
/// so an in-progress edit survives a modal re-render (e.g. after a save) without
/// a round-trip and without putting raw editor text on global `state`. Reset on
/// open + on close (see registerOnModalClose in the action wiring).
let memoryDraft = "";
let memoryLoaded = false;
/// The caps the last fetch reported. The file stores up to `saveCap` chars but
/// only `injectionCap` of them reach a run, so the editor shows both: the
/// save cap is what the server enforces, the injection cap is where content
/// quietly stops being read. Defaults cover a fetch that predates the fields.
let memorySaveCap = 8192;
let memoryInjectionCap = 2600;

/// Fallback caps for a fetch that carries none (an older gateway, or a stub in
/// a test): the shape is right, the numbers are the current defaults.
const DEFAULT_CAPS = { saveCap: 8192, injectionCap: 2600 };

/// Adopt the caps the gateway reported on the memory payload.
export function setProjectMemoryCaps(caps) {
  if (!caps) return;
  if (Number.isFinite(caps.saveCap) && caps.saveCap > 0) memorySaveCap = caps.saveCap;
  if (Number.isFinite(caps.injectionCap) && caps.injectionCap > 0) {
    memoryInjectionCap = caps.injectionCap;
  }
}

/// Reset the editor state. Called on open (before the fetch, so the draft is
/// empty) and on modal close (so a stale draft can't bleed into a later open).
export function resetMemoryDraft() {
  memoryDraft = "";
  memoryLoaded = false;
  memorySaveCap = DEFAULT_CAPS.saveCap;
  memoryInjectionCap = DEFAULT_CAPS.injectionCap;
}

/// The current draft text (for tests + the textarea's live value).
export function memoryDraftValue() {
  return memoryDraft;
}

/// The counter line: chars stored, and which budget they have passed. The
/// injection warning fires long before the save cap, because that is where
/// the loss is invisible — everything past it is stored, saved, and never read.
function memoryCounterLine(length) {
  const overSave = length > memorySaveCap;
  const overInjection = length > memoryInjectionCap;
  if (overSave) return `${length.toLocaleString()} chars — over the ${memorySaveCap.toLocaleString()} save cap; the save will be refused`;
  if (overInjection) {
    return `${length.toLocaleString()} chars — only the first ${memoryInjectionCap.toLocaleString()} reach the model; the rest is stored but not read`;
  }
  return `${length.toLocaleString()} chars`;
}

/// Live-update the counter, its over-cap flag, and the Clear button as the
/// operator types. The textarea owns its own value; this mirrors it into the
/// draft (so a re-render or save reads what's on screen) and patches the
/// sibling UI surgically — re-rendering the modal mid-keystroke would disturb
/// focus and caret. Wired from the delegated input listener in actions.js.
export function syncMemoryEditorLive(textarea) {
  memoryDraft = textarea.value;
  const counter = document.querySelector(".memory-cap");
  if (counter) {
    counter.textContent = memoryCounterLine(memoryDraft.length);
  }
  const empty = !memoryDraft.trim();
  const clear = document.querySelector('[data-action="clear-project-memory"]');
  if (clear) clear.disabled = empty;
  const reason = document.querySelector(".memory-foot-reason");
  if (reason) reason.style.display = empty ? "" : "none";
}

/// Render the project-memory editor modal from an already-fetched memory
/// payload: the `content` string plus the caps and retention the gateway
/// reports alongside it. The textarea is bound to the module-local draft so
/// edits persist across re-renders; the form's submit (Save) is wired in
/// actions/sessions.js (`submits["memory"]`). Clear is a separate confirmed
/// action (`data-action="clear-project-memory"`).
export function projectMemoryModal(content, caps) {
  setProjectMemoryCaps(caps);
  // Adopt the fetched content as the draft on the first render after a load;
  // a later re-render (e.g. after a save refreshed the list) keeps the draft.
  if (!memoryLoaded) {
    memoryDraft = typeof content === "string" ? content : "";
    memoryLoaded = true;
  }
  const empty = !memoryDraft.trim();
  const charCount = memoryDraft.length;
  const subtitle = "The model reads this on every turn. Curate decisions, constraints, and conventions — stale entries get pruned by replacement.";
  const capNote = `Saved up to ${memorySaveCap.toLocaleString()} characters; only the first ${memoryInjectionCap.toLocaleString()} reach the model, so keep the rules that must survive at the top.`;
  showModal(`
    ${modalHead({ title: "Project Memory", subtitle })}
    <form class="form-stack" data-form="memory">
      <label class="memory-editor-label">
        <span class="memory-cap">${memoryCounterLine(charCount)}</span>
        <textarea name="content" class="memory-editor" rows="14" autofocus placeholder="Decisions, constraints, conventions the agent should remember across sessions…">${esc(memoryDraft)}</textarea>
      </label>
      <div class="memory-foot">
        <button type="button" class="ghost danger" data-action="clear-project-memory" ${empty ? "disabled" : ""} title="${empty ? "No memory to clear" : "Remove the project-memory file"}">Clear…</button>
        ${empty ? `<span class="memory-foot-reason" title="No memory to clear">No memory to clear</span>` : ""}
        <span class="memory-note">${capNote}</span>
        <button class="primary" type="submit">Save</button>
      </div>
    </form>`);
}
