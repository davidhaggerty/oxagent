// Operator surface for the per-session system-prompt override: the thread
// overflow menu's "System Prompt…" opens this modal with
// the session's current override (GET /api/v1/sessions/:id/system-prompt);
// Save PATCHes it, Clear removes it (null), and the runner picks the change
// up on the next turn — no restart.

import { esc } from "../state.js";
import { showModal, modalHead } from "./_internal.js";

/// Render the system-prompt modal from the already-fetched override state:
/// `{ current: string | null, sessionId, presets }`. The textarea is
/// pre-filled with the current override (empty when unset); choosing a
/// preset (the durable `/api/v1/system-prompts` catalog) fills the textarea — Save still owns the write. The subtitle
/// explains the cascade (override wins over the agent's configured prompt).
export function systemPromptModal({ current = null, sessionId = "", presets = [] } = {}) {
  const value = current ?? "";
  const presetOptions = (Array.isArray(presets) ? presets : [])
    .map((preset) => `<option value="${esc(String(preset.id || preset.name || ""))}">${esc(String(preset.name || preset.id || "?"))}</option>`)
    .join("");
  const presetPicker = presetOptions
    ? `<label>Fill from a preset<select data-action="fill-system-prompt-preset">
        <option value="">— choose a preset (does not save) —</option>
        ${presetOptions}
      </select></label>`
    : "";
  showModal(`
    ${modalHead({
      title: "System Prompt",
      subtitle: "Per-session override — wins over the agent's configured prompt. Empty + Save clears it.",
    })}
    <form class="form-stack" data-form="system-prompt">
      <input type="hidden" name="session_id" value="${esc(sessionId)}">
      ${presetPicker}
      <label>System prompt<textarea name="system_prompt" rows="10" autofocus placeholder="e.g. You are a focused reviewer. Be terse.">${esc(value)}</textarea></label>
      <div class="form-row">
        <button class="primary" type="submit">Save</button>
        <button type="button" class="link" data-action="clear-system-prompt">Clear</button>
      </div>
    </form>
  `);
}
