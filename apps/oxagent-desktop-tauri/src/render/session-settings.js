// Per-session agent-generation settings modal. Opened from the chat header
// overflow menu ("Session Settings…"). Exposes the agent-generation toggles
// that can be overridden per-chat-session, cascading session → provider config
// → built-in default. Each row shows the effective value + source (default vs
// overridden) and writes back via PATCH on change.
//
// Pure HTML-string builders over `state.sessionSettings` (loaded on open),
// diffed into the modal via showModal. Mirrors the settingsModal layout.

import { state, esc } from "../state.js";
import { modalHead, settingsCard, detailsOpenAttr } from "./_internal.js";

/// The setting definitions, in display order. Each carries: the api field name
/// (the GET/PATCH body key), a human label + description, the input kind
/// ("toggle" | "number"), the validation bounds (for numbers), and a reader for
/// the override value + default from the fetched response.
export const SETTING_DEFS = [
  {
    field: "approval_policy",
    label: "Approval policy",
    desc: "Which actions pause for human approval. Default falls back to the configured policy. YOLO (unattended) runs writes and authorized commands automatically.",
    kind: "select",
    // null = clear the override (fall back to the configured policy).
    options: [
      { value: null, label: "Default" },
      { value: "prompt", label: "Ask" },
      { value: "workspace", label: "Workspace" },
      { value: "unattended", label: "Full auto (YOLO)" },
    ],
  },
  {
    field: "loop_posture",
    label: "Loop posture",
    desc: "How readily the loop holds a response instead of honoring it. Balanced (default) keeps the cheap holds; Trusted never second-guesses completion; Handholding arms every gate. Default falls back to [agent.loop] posture.",
    kind: "select",
    options: [
      { value: null, label: "Default" },
      { value: "handholding", label: "Handholding" },
      { value: "balanced", label: "Balanced" },
      { value: "trusted", label: "Trusted" },
    ],
  },
  {
    field: "sandbox_mode",
    label: "Sandbox mode",
    desc: "How process execution is isolated. Full access runs directly on the host with git/ssh/gh auth (requires network policy enabled). Default falls back to the configured mode.",
    kind: "select",
    advanced: true,
    options: [
      { value: null, label: "Default" },
      { value: "off", label: "Off" },
      { value: "non-main", label: "Sandbox" },
      { value: "full-access", label: "Full access" },
    ],
  },
  {
    field: "recovery_profile",
    label: "Recovery profile",
    desc: "Override the global harness profile for this chat. Consult routes remain host-selected and bounded.",
    kind: "select",
    advanced: true,
    // No static `options` — sourced dynamically from state.recoverySettings.profiles.
  },
  {
    field: "temperature",
    label: "Temperature",
    desc: "Generation temperature for this session. Lower = focused/deterministic; higher = exploratory. Range [0.0, 2.0].",
    kind: "number",
    min: 0,
    max: 2,
    step: 0.1,
  },
  // ── Advanced (collapsed by default): legitimate escape hatches, niche
  // depth — the simplification audit's "hide, don't remove" family.
  {
    field: "send_reasoning_in_history",
    label: "Send reasoning in history",
    desc: "Re-send the model's prior reasoning/chain-of-thought on each turn. On keeps continuity (better, more tokens); off strips it (cheaper, and the escape hatch for strict providers).",
    kind: "toggle",
    advanced: true,
  },
  {
    field: "compact_mode",
    label: "Tiny model mode",
    desc: "Shorter system prompt + tool schemas, tuned for weak local models. This changes prompt size; it is separate from context compaction.",
    kind: "toggle",
    advanced: true,
  },
  {
    field: "max_history_window",
    label: "Max history window",
    desc: "How many recent messages are kept verbatim before older history is summarized. Changing shifts the window boundary.",
    kind: "number",
    min: 1,
    step: 1,
    advanced: true,
  },
  {
    field: "max_tool_output_chars",
    label: "Max tool output chars",
    desc: "Truncation limit for tool results before they're shown to the model. Lower = less context per tool call.",
    kind: "number",
    min: 128,
    step: 1,
    advanced: true,
  },
];

/// Format a value for display (bools → on/off, numbers → as-is).
function displayValue(field, value) {
  if (value === null || value === undefined) return "—";
  if (typeof value === "boolean") return value ? "on" : "off";
  return String(value);
}

/// One settings row. The control is a toggle (bools) or number input (numbers).
/// The right side shows the effective value + source ("default: true" vs the
/// override). The data-action + data-field drive the change handler.
function settingsRow(def) {
  const settings = state.sessionSettings || {};
  const entry = settings[def.field] ?? {};
  // The fetched entry: { value (override|null), default (configured) }.
  // Tolerate the legacy bare-value shape ({ temperature: 0.8 }) by treating the
  // raw value as the override — collapsing every other case to null would
  // silently lose the bare value.
  const isEntry = entry !== null && typeof entry === "object";
  const override = isEntry && "value" in entry
    ? entry.value
    : isEntry
      ? null
      : entry;
  const deflt = isEntry ? entry.default : undefined;
  const isOverridden = override !== null && override !== undefined;
  // Effective = override if set, else the configured default.
  const effective = isOverridden ? override : deflt;
  const sourceLabel = isOverridden
    ? `<span class="ctx-source is-override">overridden</span>`
    : `<span class="ctx-source is-default">default</span>`;
  const effectiveLabel = effective !== null && effective !== undefined
    ? `effective: ${esc(displayValue(def.field, effective))}`
    : "";
  let control;
  if (def.kind === "toggle") {
    const on = effective === true;
    // role="group" + aria-label name the On/Off pair after the setting, so a
    // screen reader hears "Temperature group" before "On/Off" — the bare
    // buttons would otherwise announce as nameless toggles.
    control = `<div class="segment-control setting-segment" role="group" aria-label="${esc(def.label)}">
      <button type="button" class="${on ? "active" : ""}" aria-pressed="${on}" data-action="set-session-setting" data-field="${def.field}" data-value="true">On</button>
      <button type="button" class="${!on ? "active" : ""}" aria-pressed="${!on}" data-action="set-session-setting" data-field="${def.field}" data-value="false">Off</button>
    </div>`;
  } else if (def.kind === "select") {
    // A def may carry a static `options` list (approval_policy, sandbox_mode);
    // otherwise source dynamically (recovery_profile from state.recoverySettings).
    const optList = def.options
      || (state.recoverySettings?.profiles || []).map((profile) => ({
        value: profile.id,
        label: profile.display_name,
      }));
    // The "Default" sentinel (value === null) clears the override; render it as
    // an explicit empty-value option so the select round-trips it correctly.
    const options = optList.map((opt) => {
      const val = opt.value ?? "";
      const selected = (effective ?? "") === val ? "selected" : "";
      return `<option value="${esc(val)}" ${selected}>${esc(opt.label)}</option>`;
    }).join("");
    control = `<select aria-label="${esc(def.label)}" data-action="set-session-setting" data-field="${def.field}" data-input="select">${options}</select>`;
  } else {
    const min = def.min !== undefined ? `min="${def.min}"` : "";
    const max = def.max !== undefined ? `max="${def.max}"` : "";
    const step = def.step !== undefined ? `step="${def.step}"` : "";
    control = `<input type="number" aria-label="${esc(def.label)}" ${min} ${max} ${step} value="${effective ?? ""}" data-action="set-session-setting" data-field="${def.field}" data-input="number">`;
  }
  // Reset-to-default only meaningful when overridden.
  const resetBtn = isOverridden
    ? `<button type="button" class="link" data-action="set-session-setting" data-field="${def.field}" data-value="reset">Reset</button>`
    : "";
  return settingsCard({
    label: def.label,
    desc: def.desc,
    control: `${control} ${resetBtn}`,
    meta: `<span class="setting-source">${effectiveLabel} ${sourceLabel}</span>`,
    extraClass: "session-setting",
  });
}

/// The quick temperature control in the composer footer: a collapsed pill
/// (`Temp 0.0`) that opens a popover with one range input, a live readout,
/// the source line (default vs overridden, reusing the ctx-source chip
/// semantics from settingsRow), and Reset. Every interaction commits
/// immediately (PATCH on slider release — `change`, not `input` — like the
/// Session Settings rows); no OK/Save buttons. Reads the per-session mirror
/// hydrated on session load (`state.temperatureOverrides`); writes the same
/// `oxagent.temperature` key the modal row writes. Empty string when no
/// session is selected (the planModeToggle contract).
export function temperaturePill(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return "";
  const entry = state.temperatureOverrides?.[id] ?? {};
  const override = entry?.value ?? null;
  const deflt = entry?.default;
  const effective = override ?? deflt ?? 0;
  const isOverridden = override !== null && override !== undefined;
  const sourceLabel = isOverridden
    ? `<span class="ctx-source is-override">overridden</span>`
    : `<span class="ctx-source is-default">default${deflt !== null && deflt !== undefined ? `: ${deflt}` : ""}</span>`;
  const resetBtn = isOverridden
    ? `<button type="button" class="link" data-action="reset-temperature-pill">Reset</button>`
    : "";
  return `<details class="temp-pill" ${detailsOpenAttr("temp-pill")}>
    <summary aria-label="Generation temperature for this session — click to adjust">Temp ${esc(displayTemp(effective))}</summary>
    <div class="temp-pill-popover">
      <div class="temp-pill-row">
        <input type="range" min="0" max="2" step="0.1" value="${esc(displayTemp(effective))}" data-action="set-temperature-pill" aria-label="Temperature">
        <span class="temp-pill-value">${esc(displayTemp(effective))}</span>
      </div>
      <div class="temp-pill-row temp-pill-meta">
        <span class="setting-source">effective: ${esc(displayTemp(effective))} ${sourceLabel}</span>
        ${resetBtn}
      </div>
    </div>
  </details>`;
}

/// Temperature display: one decimal (0 → "0", 0.7 → "0.7") — avoids float
/// sprawl like 0.30000000000000004 from slider steps.
function displayTemp(value) {
  const n = Number(value);
  return Number.isFinite(n) ? String(Math.round(n * 10) / 10) : "0";
}

/// The full modal body. Rendered via showModal() by the action handler after
/// the settings are fetched into state.sessionSettings.
export function sessionSettingsModal() {
  const basic = SETTING_DEFS.filter((def) => !def.advanced).map(settingsRow).join("");
  const advanced = SETTING_DEFS.filter((def) => def.advanced).map(settingsRow).join("");
  return `${modalHead({ title: "Session Settings", subtitle: "Per-chat generation overrides. Changes take effect on the next turn. Clear an override to fall back to the provider default. Full Access = approval Full auto + host sandbox together. The composer's permission pill — Full Access… — manages it in one place." })}
    <div class="settings-list">
      ${basic}
      <details class="advanced-settings session-settings-advanced">
        <summary>Advanced</summary>
        <div class="settings-list">${advanced}</div>
      </details>
      <details class="advanced-settings session-settings-advanced">
        <summary>Run inspector</summary>
        <div class="settings-list">${runInspectorBody(state.selectedSessionId)}</div>
      </details>
    </div>`;
}

/// The efficiency timeline for the open session: live frames plus the
/// attach-replay window, in arrival order. Honest empty state — frames only
/// exist for runs this UI has streamed (durable history is the CLI's
/// `sessions inspect`, which reads the DB directly).
export function runInspectorBody(sessionId) {
  const rows = (!state.runEfficiency || !sessionId)
    ? []
    : (state.runEfficiency.get(sessionId) || []);
  if (!rows.length) {
    return `<p class="card-note">No efficiency frames yet — prefix, compaction, and pressure frames stream while a run runs (and replay on attach).</p>`;
  }
  const lines = rows.map((row) => {
    const iter = row.iteration === null || row.iteration === undefined
      ? "start"
      : `iter ${row.iteration}`;
    const level = row.level ? ` [${row.level}]` : "";
    const short = row.name.replace(/^oxloop\./, "");
    return `<div class="run-inspector-row"><span class="setting-source">${esc(iter)}</span> · ${esc(short)}${esc(level)} — ${esc(row.message)}</div>`;
  }).join("");
  return `<p class="card-note">${rows.length} efficiency frame(s) for this session.</p>${lines}`;
}
