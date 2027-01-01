// Provider configuration: the provider add/edit modal + form, model discovery,
// the settings modal, and provider save. Owns the modelDiscoveryTimer.

import {
  state,
  esc,
  empty,
  providers,
  agents,
  providerHealthy,
  profileLabel,
  formData,
  formatBytes,
  dateTimeText,
  uiScaleLimits,
} from "../state.js";
import { gateway, mutate, refreshAll, loadPromptPresets, previewPrompt } from "../api.js";
import { updatesEnabled } from "../updater.js";
import { invoke } from "@tauri-apps/api/core";
import { CODE_THEMES, codeThemeSwatch } from "../lib/code-themes.js";
import {
  brainToggle,
  closeModal,
  modalHead,
  settingsCard,
  showModal,
  showToast,
  statusLight,
} from "./_internal.js";

// The accent picker's swatch row (Settings → Appearance). Order = the HIG
// multicolor order with the ox first as the default. The dot classes paint
// fixed preview hues (token-provided) so every choice previews regardless of
// the currently active accent.
const ACCENTS = [
  ["orange", "Orange"],
  ["blue", "Blue"],
  ["purple", "Purple"],
  ["pink", "Pink"],
  ["red", "Red"],
  ["green", "Green"],
  ["graphite", "Graphite"],
];
const ACCENT_IDS = ACCENTS.map(([id]) => id);

// The provider preset catalog — one entry per named provider, rendered in this
// order by both forms' <select> with the generic escape hatch last. `apiMode`
// is the wire protocol written on save (the two OpenAI Responses entries
// "responses", everything else "chat_completions"); `keyRequired` marks the
// cloud endpoints whose API
// key field is mandatory. Base URLs are stable vendor endpoints — re-verify
// against vendor docs when touching this table.
const PROVIDER_PRESETS = [
  { id: "lm_studio", label: "LM Studio", baseUrl: "http://localhost:1234/v1", model: "auto", providerType: "local", apiMode: "chat_completions", keyRequired: false, name: "LM Studio" },
  { id: "ollama", label: "Ollama", baseUrl: "http://localhost:11434/v1", model: "", providerType: "local", apiMode: "chat_completions", keyRequired: false, name: "Ollama" },
  { id: "llama_cpp", label: "llama.cpp", baseUrl: "http://localhost:8080/v1", model: "auto", providerType: "local", apiMode: "chat_completions", keyRequired: false, name: "llama.cpp" },
  { id: "openai", label: "OpenAI", baseUrl: "https://api.openai.com/v1", model: "", providerType: "cloud", apiMode: "chat_completions", keyRequired: true, name: "OpenAI" },
  { id: "openai_responses", label: "OpenAI (Responses API)", baseUrl: "https://api.openai.com/v1", model: "", providerType: "cloud", apiMode: "responses", keyRequired: true, name: "OpenAI (Responses)" },
  { id: "deepseek", label: "DeepSeek", baseUrl: "https://api.deepseek.com/v1", model: "", providerType: "cloud", apiMode: "chat_completions", keyRequired: true, name: "DeepSeek" },
  { id: "openrouter", label: "OpenRouter", baseUrl: "https://openrouter.ai/api/v1", model: "", providerType: "cloud", apiMode: "chat_completions", keyRequired: true, name: "OpenRouter" },
  { id: "glm", label: "GLM (Z.ai)", baseUrl: "https://api.z.ai/api/paas/v4", model: "", providerType: "cloud", apiMode: "chat_completions", keyRequired: true, name: "GLM" },
  { id: "glm_coding_plan", label: "GLM Coding Plan (Z.ai)", baseUrl: "https://api.z.ai/api/coding/paas/v4", model: "", providerType: "cloud", apiMode: "chat_completions", keyRequired: true, name: "GLM Coding Plan" },
  { id: "opencode_zen", label: "OpenCode Zen (Go)", baseUrl: "https://opencode.ai/zen/go/v1", model: "", providerType: "cloud", apiMode: "chat_completions", keyRequired: true, name: "OpenCode Zen" },
  { id: "chatgpt_plan", label: "ChatGPT subscription (sign-in)", baseUrl: "https://api.openai.com/v1", model: "", providerType: "cloud", apiMode: "responses", keyRequired: false, authMode: "chatgpt_subscription", name: "ChatGPT (plan)" },
  { id: "openai_compatible", label: "Other OpenAI-compatible endpoint", baseUrl: "", model: "", providerType: "cloud", apiMode: "chat_completions", keyRequired: false, name: "OpenAI-compatible" },
];

const PRESET_BY_ID = Object.fromEntries(PROVIDER_PRESETS.map((entry) => [entry.id, entry]));

/// True when a form's Name field is blank or still holds some preset's default
/// label — i.e. the operator has not typed a name of their own, so preset
/// switches may overwrite it with the newly picked preset's default.
const PRESET_NAMES = new Set(PROVIDER_PRESETS.map((entry) => entry.name));
export function isPresetSeedName(value) {
  const name = String(value ?? "").trim();
  return name === "" || PRESET_NAMES.has(name);
}

export function providerPreset(provider = {}) {
  if (provider.api_mode === "disabled") return "disabled";
  // The plan sign-in outranks every URL inference: a subscription profile or
  // connection rides api.openai.com, which would otherwise read as "openai"
  // and put a metered key story back on an operator's plan spend.
  if (provider.auth_mode === "chatgpt_subscription") return "chatgpt_plan";
  // The subscription case returned above, so a Responses wire here is a keyed
  // profile. Without this read-back, api.openai.com would infer the
  // chat_completions "openai" preset and the next save would silently downgrade
  // the wire the operator picked.
  if (provider.api_mode === "responses") return "openai_responses";
  const baseUrl = String(provider.base_url || "").toLowerCase();
  if (baseUrl.includes("localhost:11434") || baseUrl.includes("127.0.0.1:11434")) return "ollama";
  if (baseUrl.includes("localhost:8080") || baseUrl.includes("127.0.0.1:8080")) return "llama_cpp";
  if (baseUrl.includes("api.openai.com")) return "openai";
  if (baseUrl.includes("api.deepseek.com")) return "deepseek";
  if (baseUrl.includes("openrouter.ai")) return "openrouter";
  // The coding-plan base must be checked before the bare z.ai host — plan
  // keys only carry balance on `/api/coding/paas/v4`.
  if (baseUrl.includes("api.z.ai/api/coding")) return "glm_coding_plan";
  if (baseUrl.includes("api.z.ai")) return "glm";
  // One preset covers both OpenCode Zen paths on the shared host — the Go
  // gateway (/zen/go/v1) and pay-as-you-go Zen (/zen/v1). The provider layer
  // already mints the x-opencode-session header the host requires.
  if (baseUrl.includes("opencode.ai")) return "opencode_zen";
  return provider.provider_kind === "local" || provider.provider_type === "local" ? "lm_studio" : "openai_compatible";
}

export function presetDefaults(preset) {
  const entry = PRESET_BY_ID[preset] || PRESET_BY_ID.openai_compatible;
  return { baseUrl: entry.baseUrl, model: entry.model, providerType: entry.providerType, apiMode: entry.apiMode, keyRequired: entry.keyRequired, compactMode: false, name: entry.name, authMode: entry.authMode || "api_key" };
}

/// The preset <select> options, in catalog order (generic escape hatch last).
export function presetSelectOptions(selected) {
  const disabled = selected === "disabled" ? '<option value="disabled" selected>Disabled — choose a provider</option>' : "";
  return disabled + PROVIDER_PRESETS.map((entry) => `<option value="${entry.id}" ${selected === entry.id ? "selected" : ""}>${esc(entry.label)}</option>`).join("");
}

export function modelOptions(current = "", preset = "openai_compatible") {
  const values = [...(["lm_studio", "llama_cpp"].includes(preset) ? ["auto"] : []), current, ...state.discoveredModels]
    .map((value) => String(value || "").trim())
    .filter(Boolean);
  return [...new Set(values)].sort((a, b) => a === "auto" ? -1 : b === "auto" ? 1 : a.localeCompare(b));
}

// ── Model suggestion dropdown ─────────────────────────────────────────────────
// The model field used to be a native <datalist> input. macOS 26.6 WebKit
// segfaults in WKDataListSuggestionsController when that popup opens (the
// 2026-09-18 app death — one keystroke toward a suggested model took the
// whole app down), so the same catalog renders as a plain DOM dropdown here:
// open on focus, filter as you type, arrows to move, Enter to pick, Escape
// or an outside click to dismiss. The listeners below are registered once at
// module load and survive every modal re-render.

let modelSuggestionIndex = -1;
// Set while a commit dispatches its synthetic `input`, so the listener
// doesn't immediately re-open the dropdown the commit just closed.
let committingModelSuggestion = false;

function modelSuggestionContainer() {
  return document.getElementById("modelSuggestions");
}

function modelSuggestionInput(container) {
  return container?.closest(".model-picker")?.querySelector('[data-input="provider-model"]')
    || document.querySelector('[data-form="provider"] [name="model"]')
    || null;
}

function renderModelSuggestions(open) {
  const container = modelSuggestionContainer();
  const input = modelSuggestionInput(container);
  if (!container || !input) return;
  const close = () => {
    container.hidden = true;
    container.innerHTML = "";
    modelSuggestionIndex = -1;
  };
  if (!open) {
    close();
    return;
  }
  const filter = String(input.value || "").trim().toLowerCase();
  const preset = input.closest("form")?.querySelector('[name="preset"]')?.value || "openai_compatible";
  // The filter is a case-insensitive substring; an EXACT match is the
  // field's current content rather than a suggestion, so a fully-typed
  // model name collapses the dropdown.
  const choices = modelOptions(input.value, preset).filter((model) => {
    const lower = model.toLowerCase();
    return !filter || (lower.includes(filter) && lower !== filter);
  });
  if (!choices.length) {
    close();
    return;
  }
  container.innerHTML = choices.map((model) =>
    `<button type="button" class="model-suggestion" data-model="${esc(model)}">${esc(model)}</button>`)
    .join("");
  modelSuggestionIndex = -1;
  container.hidden = false;
}

/// Open/filter the model suggestion dropdown for the model field's current
/// value. Exported for tests.
export function openModelSuggestions() {
  renderModelSuggestions(true);
}

/// Dismiss the model suggestion dropdown. Exported for tests.
export function closeModelSuggestions() {
  renderModelSuggestions(false);
}

function moveModelSuggestionHighlight(delta) {
  const container = modelSuggestionContainer();
  if (!container || container.hidden) return;
  const items = [...container.querySelectorAll(".model-suggestion")];
  if (!items.length) return;
  modelSuggestionIndex = (modelSuggestionIndex + delta + items.length) % items.length;
  items.forEach((item, index) => item.classList.toggle("is-active", index === modelSuggestionIndex));
  items[modelSuggestionIndex].scrollIntoView({ block: "nearest" });
}

function commitModelSuggestion(model) {
  const container = modelSuggestionContainer();
  const input = modelSuggestionInput(container);
  closeModelSuggestions();
  if (!input || !model) return;
  input.value = model;
  // The synthetic input drives the context-window prefill exactly as a
  // typed value would; the commit flag keeps this listener from re-opening
  // the dropdown the commit just closed (dispatchEvent is synchronous).
  committingModelSuggestion = true;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  committingModelSuggestion = false;
  input.focus();
}

document.addEventListener("focusin", (event) => {
  if (event.target?.dataset?.input === "provider-model") renderModelSuggestions(true);
});

document.addEventListener("input", (event) => {
  if (event.target?.dataset?.input === "provider-model" && !committingModelSuggestion) {
    renderModelSuggestions(true);
  }
});

document.addEventListener("keydown", (event) => {
  if (event.target?.dataset?.input !== "provider-model") return;
  const container = modelSuggestionContainer();
  const open = !!container && !container.hidden;
  if (event.key === "ArrowDown" || event.key === "ArrowUp") {
    event.preventDefault();
    if (!open) {
      renderModelSuggestions(true);
      return;
    }
    moveModelSuggestionHighlight(event.key === "ArrowDown" ? 1 : -1);
  } else if (event.key === "Enter" && open && modelSuggestionIndex >= 0) {
    // Enter picks the highlighted suggestion instead of submitting the form.
    event.preventDefault();
    const items = [...container.querySelectorAll(".model-suggestion")];
    commitModelSuggestion(items[modelSuggestionIndex]?.dataset.model);
  } else if (event.key === "Escape" && open) {
    // Escape dismisses the dropdown, not the whole modal — cancelling the
    // keydown stops the <dialog>'s Escape-to-cancel default action.
    event.preventDefault();
    closeModelSuggestions();
  }
});

document.addEventListener("mousedown", (event) => {
  const suggestion = event.target.closest?.(".model-suggestion");
  if (suggestion) {
    // Prevent the default so focus never leaves the input, then commit; the
    // click that follows lands on the now-hidden node and does nothing.
    event.preventDefault();
    commitModelSuggestion(suggestion.dataset.model);
    return;
  }
  if (!event.target.closest?.(".model-picker")) closeModelSuggestions();
});

function configuredConnections() {
  return state.providerConfig?.connections || [];
}

/// The outbound thinking dialects, labelled by the provider that speaks them
/// rather than by their wire field. Values are the runtime's `ThinkingStyle`
/// wire ids (snake_case — the same strings the upsert payload accepts).
const THINKING_STYLES = [
  ["effort", "OpenAI — reasoning_effort string"],
  ["responses_effort", "OpenAI Responses — reasoning.effort object"],
  ["numeric_effort", "OpenCode Zen — reasoning_effort number (0–100)"],
  ["glm_toggle", "GLM — thinking.type toggle (pre-5.3)"],
  ["glm_effort", "GLM 5.3 — reasoning_effort low/high/max"],
  ["qwen_toggle", "Qwen — enable_thinking toggle"],
  ["deepseek_thinking", "DeepSeek — thinking object"],
  ["deepseek_model", "DeepSeek — chat ↔ reasoner model pair"],
  ["openrouter_effort", "OpenRouter — nested reasoning.effort"],
];

const THINKING_STYLE_LABELS = Object.fromEntries(THINKING_STYLES);

/// The dialects that belong to the same endpoint family as a resolved style —
/// the "Detected for this endpoint" group, so a ChatGPT or GLM profile
/// opens on the rows that apply instead of reading the whole matrix. Empty
/// for an unrecognized endpoint: every dialect then sits in one plain group.
const THINKING_STYLE_FAMILY = {
  effort: ["effort"],
  responses_effort: ["responses_effort"],
  numeric_effort: ["numeric_effort"],
  glm_toggle: ["glm_toggle", "glm_effort"],
  glm_effort: ["glm_effort", "glm_toggle"],
  qwen_toggle: ["qwen_toggle"],
  deepseek_thinking: ["deepseek_thinking", "deepseek_model"],
  deepseek_model: ["deepseek_model", "deepseek_thinking"],
  openrouter_effort: ["openrouter_effort"],
  none: [],
};

/// The Auto row's own label: names what detection resolves to (the GET
/// payload's `thinking_style` is already the resolved value), so the closed
/// select answers "what will this endpoint get?" — an unrecognized endpoint
/// says nothing is sent instead of leaving the operator guessing.
export function thinkingAutoLabel(resolved) {
  if (!resolved) return "Auto (detect from endpoint + model)";
  if (resolved === "none") return "Auto — nothing sent (dialect not recognized)";
  return `Auto — ${THINKING_STYLE_LABELS[resolved] || resolved}`;
}

function thinkingStyleGroup(label, values, selected) {
  const rows = values
    .map((value) => `<option value="${esc(value)}" ${selected === value ? "selected" : ""}>${esc(THINKING_STYLE_LABELS[value] || value)}</option>`)
    .join("");
  return `<optgroup label="${esc(label)}">${rows}</optgroup>`;
}

/// Thinking-style select options: Auto first (carrying the resolved dialect
/// in its label), the explicit Off switch second, then the endpoint's own
/// family and — last — every other dialect. `pin` is the operator's raw pin
/// ("" = Auto), never the resolved style, so a save never freezes a
/// merely-detected dialect. Without a resolved style the wire mode picks the
/// family (a Responses-wire connection opens on its own group).
export function thinkingStyleOptions({ pin = "", resolved = "", apiMode = "" } = {}) {
  const selected = pin || "";
  const familyStyle = resolved || (apiMode === "responses" ? "responses_effort" : "");
  const family = THINKING_STYLE_FAMILY[familyStyle] || [];
  const auto = `<option value="" ${selected === "" ? "selected" : ""}>${esc(thinkingAutoLabel(resolved))}</option>`;
  const off = `<option value="none" ${selected === "none" ? "selected" : ""}>Off — never send thinking keys</option>`;
  const others = THINKING_STYLES.map(([value]) => value).filter((value) => !family.includes(value));
  const groups = [];
  if (family.length) groups.push(thinkingStyleGroup("Detected for this endpoint", family, selected));
  if (others.length) groups.push(thinkingStyleGroup(family.length ? "Other provider dialects" : "Thinking dialects", others, selected));
  return [auto, off, ...groups].join("");
}

/// Thinking-level select options. "" is unset (nothing emitted — the body
/// stays byte-identical); the rest are the runtime's six storage levels.
/// Max is always offered: a dialect whose wire lacks the tier still stores it
/// and folds it at emission (`ReasoningEffort::effort_wire_value`).
export function thinkingLevelOptions(selected) {
  const levels = [
    ["", "Unset (emit nothing)"],
    ["off", "Off"],
    ["minimal", "Minimal"],
    ["low", "Low"],
    ["medium", "Medium"],
    ["high", "High"],
    ["max", "Max"],
  ];
  return levels.map(([value, label]) => `<option value="${esc(value)}" ${selected === value ? "selected" : ""}>${esc(label)}</option>`).join("");
}

function connectionById(id) {
  return configuredConnections().find((connection) => connection.id === id);
}

// One model-profile row: the fleet
// chip summarizes "2/3 healthy" and opens this modal, so each row must say
// which side of that ratio it is on — as a light, not a status word competing
// with the model name for the row.
//
// The row is a single scannable line: [light] model name … [Default] [brain].
// The name is the primary text (one line, ellipsized) so a long model id can't
// wrap the row into a two-line capsule; the tags stay quiet at the right. The
// role rides as a sized brain mark — one click switches it, so what a model
// plays is decided while looking at the fleet, not inside an edit form.
/// The delete confirm's reversible alternative. Delete destroys the profile row;
/// this is the same intent with the latch, rendered in the dialog itself so the
/// safe path is one click instead of a back-out and a hunt for the row.
export function archiveInsteadButton(agentId) {
  return `<p class="confirm-alt">Upstream gone, not your settings? <button class="ghost" type="button" data-action="archive-instead" data-agent="${esc(agentId)}">Archive it instead</button></p>`;
}

export function providerListButton(item) {
  const live = agents().find((a) => a.agent_id === item.agent_id);
  const healthy = providerHealthy(item, live);
  const name = profileLabel(item) || item.agent_id || "";
  const tags = [
    // A ChatGPT-plan profile is covered by the sign-in, not by a metered key —
    // the badge keeps it from reading as pay-as-you-go spend.
    item.auth_mode === "chatgpt_subscription" ? `<span class="provider-model-role is-plan">Plan</span>` : "",
    item.is_default ? `<span class="provider-model-role is-default">Default</span>` : "",
  ].join("");
  const archived = Boolean(item.archived);
  return `<div class="provider-model${archived ? " is-archived" : ""}">
      <button type="button" class="provider-model-main" data-action="edit-provider" data-agent="${esc(item.agent_id)}" aria-label="Edit ${esc(name)}">
        ${statusLight(healthy)}
        <span class="provider-model-name">${esc(name)}</span>
        ${tags}
      </button>
      ${brainToggle(item)}
      <button type="button" class="link provider-model-archive" data-action="archive-provider" data-agent="${esc(item.agent_id)}" data-archived="${archived ? "0" : "1"}" title="${archived ? "Offer this model again — it returns to the picker and automatic selection." : "Stop offering this model. Its runs, logs, and artifacts are kept; unarchive to offer it again."}">${archived ? "Unarchive" : "Archive"}</button>
    </div>`;
}

// Retired models: a model the upstream withdrew (a free tier that ended, a slug
// dropped from the catalog) that the operator archived. The rows stay — they
// are what the recorded runs, logs, and artifacts resolve through — but they sit
// apart from the live list, and nothing else in the app offers them.
function archivedSection() {
  const rows = providers()
    .filter((item) => item.archived)
    .slice()
    .sort((left, right) =>
      (profileLabel(left) || left.agent_id || "").localeCompare(profileLabel(right) || right.agent_id || ""),
    )
    .map(providerListButton)
    .join("");
  if (!rows) return "";
  return `<div class="provider-list-heading">Archived <span class="hint">— not offered anywhere; runs and artifacts kept</span></div><div class="provider-archived-list">${rows}</div>`;
}

function connectionGroup(connection) {
  const owned = providers().filter((provider) => provider.connection === connection.id);
  const profiles = owned.filter((provider) => !provider.archived);
  const plan = connection.auth_mode === "chatgpt_subscription";
  const hint = owned.some((provider) => provider.archived)
    ? `<span class="hint">No live model profiles — see Archived.</span>`
    : `<span class="hint">No model profiles yet.</span>`;
  // The wholesale control: a canceled provider subscription retires the whole
  // group in one write instead of one click per model. Profiles are the
  // offered units (the connection row carries no latch of its own), so the
  // button reads the rows — any live profile offers "Archive all", a fully
  // archived group offers "Restore".
  const archiveControl = owned.length
    ? `<button class="link" type="button" data-action="archive-connection" data-connection="${esc(connection.id)}" data-archived="${profiles.length ? "1" : "0"}" title="${profiles.length ? "Archive every model on this connection — the picker and automatic selection stop offering them; runs and artifacts are kept" : "Offer this connection's models again"}">${profiles.length ? "Archive all" : "Restore"}</button>`
    : "";
  return `<div class="provider-connection-group">
    <div class="provider-connection-heading">
      <button type="button" class="provider-connection-name" data-action="edit-connection" data-connection="${esc(connection.id)}">${esc(connection.display_name || connection.id)} <small>${esc(connection.base_url || "")}</small></button>
      ${plan ? `<span class="pill live" title="Signs in with your ChatGPT plan — no API key.">ChatGPT plan</span>` : ""}
      <button class="link" type="button" data-action="add-model" data-connection="${esc(connection.id)}">Add model</button>
      ${archiveControl}
    </div>
    <div class="provider-connection-profiles">${profiles.map(providerListButton).join("") || hint}</div>
  </div>`;
}

// The last variant the provider modal rendered (its exact invocation args).
// Drill-downs (connection forms, add-model) push a return layer that re-renders
// THIS variant — returning from a drill-down opened on an EDIT view must land
// back on that edit, not on the blank "Add Provider" form.
let lastProviderModalArgs = ["", "", ""];

/// Snapshot the provider modal's current variant and return a re-render
/// closure for it. Push the result as the modal return layer from the
/// provider-surface drill-downs: returning from a drill-down opened on an
/// EDIT view must land back on that edit, not on the blank "Add Provider"
/// form. The snapshot happens at PUSH time — a drill-down that itself renders
/// another providerModal variant (add-model) must not hijack the return.
export function replayProviderModal() {
  const args = lastProviderModalArgs;
  return () => providerModal(...args);
}

export function providerModal(agentId = "", seed = "", connectionId = "") {
  lastProviderModalArgs = [agentId, seed, connectionId];
  let existing = providers().find((item) => item.agent_id === agentId);
  let provider = existing;
  if (!provider) {
    if (seed === "setup") {
      provider = { agent_id: "local", display_name: "LM Studio", provider_kind: "local", is_default: true };
    } else if (seed === "primary") {
      provider = { display_name: "LM Studio", provider_kind: "local", is_default: true };
    } else {
      // "Add Provider" (no agentId, no seed): a genuinely blank form. Previously
      // this fell back to providers()[0] and re-marked it as `existing`, which
      // made "Add Provider" silently re-open the first provider's edit form and
      // overwrite it on save instead of creating a new one.
      provider = {};
    }
    if (connectionId) {
      const connection = connectionById(connectionId);
      provider = {
        ...provider,
        connection: connectionId,
        base_url: connection?.base_url || "",
        display_name: provider.display_name || connection?.display_name || connectionId,
        model: "",
      };
    }
  }
  state.discoveredModels = [];
  const connections = configuredConnections();
  const groupedConnections = connections.map(connectionGroup).join("");
  const inlineProviders = providers().filter((item) => !item.connection && !item.archived).map(providerListButton).join("");
  // When both storage shapes are present, tiny section headings keep the rail
  // Scannable; a single-shape list needs no labels.
  const showListHeadings = Boolean(connections.length && providers().some((item) => !item.connection));
  const listHeadings = (heading) => (showListHeadings ? `<div class="provider-list-heading">${esc(heading)}</div>` : "");
  showModal(`
    ${modalHead({
      title: existing ? "Edit Model Profile" : connectionId ? "Add Model Profile" : seed === "setup" ? "Connect a Model Provider" : "Providers",
      subtitle: connectionId ? "Add another model to this connection. The connection and API key are reused." : seed === "setup" ? "Choose where OxAgent should run benchmarks. No config-file editing required." : "Configure a model endpoint and choose an available model.",
    })}
    <div class="modal-columns">
      <div class="provider-list">${seed === "setup" ? `<div class="setup-note"><strong>First setup</strong><p>Start your provider, choose it here, select a detected model, then save.</p></div>` : ""}${groupedConnections ? `${listHeadings("Connections")}${groupedConnections}` : ""}${inlineProviders ? `${listHeadings("Models")}${inlineProviders}` : (!connections.length ? empty("No connections or models yet.") : "")}${archivedSection()}<button type="button" data-action="new-connection" title="One endpoint and one API key that hosts any number of models.">Add connection</button><button type="button" data-action="new-provider" title="Its own endpoint and API key, for a single model profile.">Add one-off model</button></div>
      ${providerForm(provider, Boolean(existing))}
    </div>`);
  discoverModels(true);
  // Lazily populate the system-prompt selector. The catalog isn't in loadCore (only
  // the provider form needs it), so fetch it here and fill the <select> once it
  // arrives. Renders gracefully with an empty list until then.
  if (!state.promptPresets.length) {
    loadPromptPresets().then(fillSystemPromptSelect).catch(() => {});
  } else {
    fillSystemPromptSelect();
  }
}

export function connectionModal(connectionId = "") {
  const existing = connectionById(connectionId);
  const preset = providerPreset(existing || {});
  const defaults = presetDefaults(preset);
  // The stored auth mode outranks the URL guess: a subscription connection
  // opens on the plan scope even if its pinned root looks like a plain
  // OpenAI-compatible endpoint, so the visible scope always agrees with what
  // a save will send.
  const planConnection = preset === "chatgpt_plan" || existing?.auth_mode === "chatgpt_subscription";
  showModal(`
    ${modalHead({
      title: existing ? "Edit Connection" : "Add Connection",
      subtitle: "One endpoint and one API key can host any number of model profiles.",
    })}
    <form class="form-stack" data-form="connection">
      ${existing ? `<label>Connection ID<input name="connection_id" value="${esc(existing.id)}" readonly></label>` : `<input name="connection_id" type="hidden" value="">`}
      <label>Provider<select name="preset" autofocus data-action="provider-preset" data-form-type="connection">${presetSelectOptions(preset)}</select></label>
      <label>Name<input name="display_name" value="${esc(existing?.display_name || defaults.name)}" required></label>
      <div data-auth-scope="endpoint_key"${planConnection ? " hidden" : ""}>
        <label>Base URL<input name="base_url" data-input="connection-base-url" value="${esc(existing?.base_url || defaults.baseUrl)}" required></label>
        <label>API key<input name="api_key" type="password" autocomplete="new-password" data-input="provider-api-key" placeholder="${existing?.api_key_configured ? "Configured; leave blank to preserve" : defaults.keyRequired ? `Required for ${defaults.name}` : "Optional for local endpoints"}"></label>
        <span class="hint">Stored once in the local secrets file and reused by every model profile under this connection.</span>
      </div>
      <div data-auth-scope="chatgpt_subscription"${planConnection ? "" : " hidden"}><div class="chatgpt-connect-row"><button type="button" class="primary" data-action="connect-chatgpt">Connect ChatGPT…</button><button type="button" data-action="signout-chatgpt" hidden>Sign out</button><span id="chatgptAuthStatusConnection" class="hint" aria-live="polite">Checking sign-in…</span></div><span class="hint">Signs in once in your browser. Every model profile under this connection spends the signed-in ChatGPT plan (Plus/Pro) on the Responses wire — no API key. The credential stays in the local config dir (0600). Sign out removes local tokens but keeps the verified registration for reconnecting.</span></div>
      <label>Timeout (seconds)<input name="timeout_seconds" type="number" min="1" max="3600" step="1" value="${esc(existing?.timeout_seconds ?? 60)}"></label>
      <label>Thinking style<select name="thinking_style">${thinkingStyleOptions({ pin: existing?.thinking_style ?? "", apiMode: existing?.api_mode ?? defaults.apiMode })}</select><span class="hint">The per-endpoint default every profile on this connection inherits (a profile's own pin wins). Auto reads each model's endpoint and name — leave it there unless this endpoint rejects thinking keys or speaks a dialect Auto can't detect.</span></label>
      <label>Thinking level<select name="reasoning_effort">${thinkingLevelOptions(existing?.reasoning_effort ?? "")}</select><span class="hint">On Responses models without Off, Off requests Low. The default level profiles inherit; unset emits nothing.</span></label>
      <span class="hint">Applies to every profile on this connection: the total deadline for non-streaming requests, and the maximum silent gap between streamed chunks while a generation is live (long thinking turns keep streaming past it). Raise it for reasoning-heavy models whose turns run long.</span>
      <div class="connection-models"><button type="button" data-action="discover-connection-models">Detect Models</button><span id="connectionModelsLabel" class="hint discover-status" aria-live="polite">Detect models before adding profiles.</span></div>
      <div class="button-row"><button class="primary" type="submit">${existing ? "Save Connection" : "Create Connection"}</button>${existing ? `<button class="danger" type="button" data-action="delete-connection" data-connection="${esc(existing.id)}">Delete</button>` : ""}</div>
    </form>`);
  if (existing) {
    if (planConnection) scheduleChatGptStatusRefresh();
    return;
  }
  if (planConnection) {
    // Connect first; Detect Models then runs on the sign-in (keyless
    // discovery would only report the missing credential).
    scheduleChatGptStatusRefresh();
    return;
  }
  discoverModels(false, "connection");
}

/// Populate the multi-select in the open provider form from the durable catalog.
export function fillSystemPromptSelect() {
  const select = document.querySelector('[data-form="provider"] [name="system_prompt_ids"]');
  if (!select) return;
  const presets = state.promptPresets || [];
  const selectedIds = new Set((select.dataset.selectedIds || "").split(",").filter(Boolean));
  select.innerHTML = promptOptions(presets, selectedIds);
  select.querySelectorAll("option").forEach((option) => {
    option.selected = selectedIds.has(option.value);
  });
}

function promptOptions(prompts, selectedIds) {
  return prompts.map((prompt) => `<option value="${esc(prompt.id)}" ${selectedIds.has(prompt.id) ? "selected" : ""} title="${esc(prompt.description || "")}">${esc(prompt.name)}</option>`).join("");
}

/// Return the ordered system-prompt IDs selected in a provider form.
export function selectedSystemPromptIds(form) {
  return [...(form?.querySelectorAll('[name="system_prompt_ids"] option:checked') || [])]
    .map((option) => option.value)
    .filter(Boolean);
}

// The system_prompt_ids value to save. Prefers the live selection; falls back
// to the mount-time captured ids (select.dataset.selectedIds) ONLY when the
// catalog hasn't loaded yet and the <select> rendered with no options —
// otherwise a fast save on first open would silently discard the profile's
// configured prompt ids (empty selection + FormData omitting the multiselect
// collude to save []). Once the catalog has options, an intentionally cleared
// selection is respected (live [] wins). Final fallback: FormData's value.
function effectiveSystemPromptIds(form, data) {
  const live = selectedSystemPromptIds(form);
  if (live.length) return live;
  const select = form?.querySelector('[name="system_prompt_ids"]');
  const catalogLoaded = (select?.options?.length ?? 0) > 0;
  if (!catalogLoaded) {
    const captured = (select?.dataset.selectedIds || "").split(",").filter(Boolean);
    if (captured.length) return captured;
  }
  return Array.isArray(data.system_prompt_ids) ? data.system_prompt_ids : [];
}

/// Restore the catalog selection captured when the form opened.
export function resetSystemPromptSelection() {
  const select = document.querySelector('[data-form="provider"] [name="system_prompt_ids"]');
  if (!select) return;
  const selectedIds = new Set((select.dataset.selectedIds || "").split(",").filter(Boolean));
  select.querySelectorAll("option").forEach((option) => {
    option.selected = selectedIds.has(option.value);
  });
}

/// Fetch and render an assembled-prompt preview for the current form contents.
/// Tiny model mode determines which base preamble (short vs full) is shown.
/// Toggles the preview panel open; the same button collapses it.
export async function previewPromptForm() {
  const form = document.querySelector('[data-form="provider"]');
  const panel = form?.querySelector(".prompt-preview");
  const pre = panel?.querySelector(".prompt-preview-combined");
  if (!form || !panel || !pre) return;
  // Toggle closed if already open.
  if (!panel.hidden) { panel.hidden = true; return; }
  panel.hidden = false;
  pre.textContent = "Assembling preview…";
  try {
    const compactMode = form.compact_mode?.checked ?? false;
    const result = await previewPrompt(compactMode, selectedSystemPromptIds(form));
    pre.textContent = result.combined || "(empty)";
    const note = panel.querySelector(".prompt-preview-note");
    if (note) {
      note.textContent = result.overrides_base
        ? "The selected catalog prompts replace the built-in base. The live tool list and session brief are appended at run time."
        : "The built-in OxAgent prompt runs. The live tool list and session brief are appended at run time.";
    }
  } catch (error) {
    pre.textContent = `Preview failed: ${error.message || "unknown error"}`;
  }
}

/// The Settings modal — the app's real settings home, split Basic / Advanced
/// (the simplification audit's ethos: first-glance depth stays simple, the
/// operator tail lives one click deeper). Basic holds what a consumer touches
/// (appearance, chat style, recovery, pairing, updates); Advanced holds the
/// gateway runtime knobs (inlined — the former standalone Gateway Settings
/// modal) plus links to the power surfaces that keep their own modals
/// (Auto, Swarm, archived threads).

/// The Mute card names the OS banner, so the banner channel's health
/// belongs there too: denied notification permission silently kills both
/// walk-back banners (the first-send request swallows its answer), and
/// nothing else in the app can say so. Reads at render time — the OS
/// settings can flip while the app runs, and the next Settings open tells
/// the truth either way.
function bannerBlockedSuffix() {
  if (typeof Notification === "undefined" || Notification.permission !== "denied") return "";
  return " Banners are blocked: notifications are off for this app, so a backgrounded window won't hear about a finish or an ask — allow them in System Settings.";
}

export function settingsModal() {
  const configPath = state.providerConfig?.config_path || "Active gateway config";
  const theme = state.theme || "dark";
  const density = state.density === "classic" ? "classic" : "terminal";
  // Which zoom stepper controls the current factor has already exhausted.
  const zoomEnds = uiScaleLimits();
  const accent = ACCENT_IDS.includes(state.accent) ? state.accent : "orange";
  const recovery = state.recoverySettings;
  const recoveryOptions = (recovery?.profiles || []).map((profile) =>
    `<option value="${esc(profile.id)}" ${profile.id === recovery.active_profile ? "selected" : ""}>${esc(profile.display_name)}${profile.built_in ? " — built-in" : ""}</option>`
  ).join("");
  const tab = state.settingsTab === "advanced" ? "advanced" : "basic";
  const tabs = `<div class="settings-tabs" role="tablist" aria-label="Settings sections">
    <button type="button" role="tab" aria-selected="${tab === "basic"}" class="${tab === "basic" ? "is-active" : ""}" data-action="settings-tab" data-tab="basic">Basic</button>
    <button type="button" role="tab" aria-selected="${tab === "advanced"}" class="${tab === "advanced" ? "is-active" : ""}" data-action="settings-tab" data-tab="advanced">Advanced</button>
  </div>`;
  const canUpdate = updatesEnabled();
  const body = tab === "advanced" ? advancedSettingsBody(configPath) : `
    <div class="settings-list">
      ${settingsCard({
        label: "Persona",
        desc: "A standing voice for every session and every model — one global pin, not a per-model pick.",
        tip: "Bundled voices ship with the app; drop NAME.md into .oxagent/personas/ (project) or ~/.oxagent/personas/ (machine-wide) — personal files, never committed, and benchmark cells never carry one.",
        control: state.agentLoopSettings
          ? `<div class="persona-pin-control"><select data-action="set-persona" aria-label="Persona">${personaOptionsHtml(state.agentLoopSettings?.persona ?? null)}</select><button type="button" data-action="persona-editor">Edit personas…</button></div>`
          : `<span class="hint">Loading…</span>`,
      })}
      ${settingsCard({
        label: "Appearance",
        desc: "Follow the system appearance, or pick dark or light.",
        control: `<div class="segment-control theme-segment" role="group" aria-label="Theme">
          <button type="button" class="${theme === "system" ? "active" : ""}" aria-pressed="${theme === "system"}" data-action="set-theme" data-theme="system">System</button>
          <button type="button" class="${theme === "dark" ? "active" : ""}" aria-pressed="${theme === "dark"}" data-action="set-theme" data-theme="dark">Dark</button>
          <button type="button" class="${theme === "light" ? "active" : ""}" aria-pressed="${theme === "light"}" data-action="set-theme" data-theme="light">Light</button>
        </div>`,
      })}
      ${settingsCard({
        label: "Accent color",
        desc: "Colors primary actions, selection, and focus.",
        tip: "Orange is the OxAgent ox. The color well derives a full matching family, so a custom pick keeps the status colors distinct from it.",
        control: `<div class="accent-swatches" role="group" aria-label="Accent color">${ACCENTS.map(
          ([id, label]) => `<button type="button" class="accent-swatch" aria-pressed="${accent === id}" data-action="set-accent" data-accent="${id}" aria-label="${label} accent"><span class="accent-swatch-dot dot-${id}"></span></button>`,
        ).join("")}<input type="color" class="accent-custom-input" data-action="set-accent-custom" aria-label="Custom accent color" value="${esc(state.accentCustom)}"${state.accent === "custom" ? ' data-active="true"' : ""}></div>`,
      })}
      ${settingsCard({
        label: "Code theme",
        desc: "Colors code everywhere. OxAgent follows your accent.",
        tip: "Built-ins are Monokai under dark and its light twin under light; the others keep their own palette everywhere. Applies to chat fences, file previews, and diffs.",
        control: `<div class="code-theme-picker" role="group" aria-label="Code theme">${CODE_THEMES.map((theme) => {
          const active = state.codeTheme === theme.id;
          const dots = codeThemeSwatch(theme.id)
            .map((c) => `<span class="code-theme-dot" style="background:${c}"></span>`)
            .join("");
          return `<button type="button" class="code-theme-chip" aria-pressed="${active}" data-action="set-code-theme" data-code-theme="${theme.id}" aria-label="${esc(theme.label)} code theme"><span class="code-theme-dots">${dots}</span><span class="code-theme-label">${esc(theme.label)}</span></button>`;
        }).join("")}</div>`,
      })}
      ${settingsCard({
        label: "Chat style",
        desc: "Terminal — flat monospace blocks. Classic — rounded bubbles with avatars.",
        control: `<div class="segment-control density-segment" role="group" aria-label="Chat style">
          <button type="button" class="${density === "terminal" ? "active" : ""}" aria-pressed="${density === "terminal"}" data-action="set-density" data-density="terminal">Terminal</button>
          <button type="button" class="${density === "classic" ? "active" : ""}" aria-pressed="${density === "classic"}" data-action="set-density" data-density="classic">Classic</button>
        </div>`,
      })}
      ${settingsCard({
        label: "Text size",
        desc: "Scales the whole interface. ⌘ + / ⌘ − / ⌘ 0.",
        tip: "Zooms text, spacing, and icons together, the way the browser's own zoom does, so the words are the size they are on every surface. Range 50%–200%.",
        control: `<div class="ui-scale-control" role="group" aria-label="Text size">
          <button type="button" class="ui-scale-step" data-action="set-ui-scale" data-scale="down" ${zoomEnds.down ? "disabled" : ""} aria-label="Smaller interface">A−</button>
          <output class="ui-scale-value" aria-live="polite" aria-label="Interface scale">${Math.round(state.uiScale * 100)}%</output>
          <button type="button" class="ui-scale-step" data-action="set-ui-scale" data-scale="up" ${zoomEnds.up ? "disabled" : ""} aria-label="Larger interface">A+</button>
          <button type="button" class="ui-scale-reset" data-action="set-ui-scale" data-scale="reset" ${zoomEnds.reset ? "disabled" : ""} aria-label="Reset interface size to 100%">Reset</button>
        </div>`,
      })}
      ${settingsCard({
        label: "Animations",
        desc: "Motion accents — the thinking spinner, the live thinking-preview shimmer, and pulsing indicators. Off freezes them (your system's reduced-motion setting always wins too).",
        control: `<div class="segment-control animations-segment" role="group" aria-label="Animations">
          <button type="button" class="${state.animations ? "active" : ""}" aria-pressed="${state.animations}" data-action="set-animations" data-enabled="on">On</button>
          <button type="button" class="${!state.animations ? "active" : ""}" aria-pressed="${!state.animations}" data-action="set-animations" data-enabled="off">Off</button>
        </div>`,
      })}
      ${settingsCard({
        label: "Mute",
        desc: "Mutes chime, OS banner, and phone push — outside this window only; choices kept." + bannerBlockedSuffix(),
        tip: "A spawned app's audio — Simulator, a script — belongs to that process, not to this switch.",
        control: `<div class="segment-control mute-segment" role="group" aria-label="Mute">
          <button type="button" class="${state.muted ? "active" : ""}" aria-pressed="${state.muted}" data-action="set-mute" data-enabled="on">Muted</button>
          <button type="button" class="${!state.muted ? "active" : ""}" aria-pressed="${!state.muted}" data-action="set-mute" data-enabled="off">Sound on</button>
        </div>`,
      })}
      ${settingsCard({
        label: "Completion sound",
        desc: "Chime on finish, tone on failure, blip on retry, two-note ask; switching previews.",
        control: `<div class="segment-control completion-sound-segment" role="group" aria-label="Completion sound">
          <button type="button" class="${state.completionSound === "off" ? "active" : ""}" aria-pressed="${state.completionSound === "off"}" data-action="set-completion-sound" data-mode="off">Off</button>
          <button type="button" class="${state.completionSound === "unfocused" ? "active" : ""}" aria-pressed="${state.completionSound === "unfocused"}" data-action="set-completion-sound" data-mode="unfocused">When unfocused</button>
          <button type="button" class="${state.completionSound === "always" ? "active" : ""}" aria-pressed="${state.completionSound === "always"}" data-action="set-completion-sound" data-mode="always">Always</button>
        </div>`,
      })}
      ${memoryRetentionCard()}
      ${settingsCard({
        label: "Updates",
        desc: canUpdate
          ? "Check for a new OxAgent build, download, and relaunch."
          : "Automatic updates aren’t available in this build.",
        control: `<button type="button" ${canUpdate ? 'data-action="check-for-updates"' : "disabled"}>Check for Updates…</button>`,
      })}
    </div>
    <div class="config-path"><span class="hint">Active config file</span><code>${esc(configPath)}</code></div>`;
  showModal(`
    ${modalHead({ title: "Settings", subtitle: "Appearance, accessibility, sound, updates, and data & retention. Gateway, routing, and power surfaces live under Advanced." })}
    ${tabs}
    ${body}`);
}

/// The Advanced tab body: the gateway runtime form inlined (the former
/// standalone Gateway Settings modal, plus benchmark_default_samples — the
/// samples default was REST-only with no field anywhere) and links to the
/// power modals. Each link's handler lazy-loads its own settings and replaces
/// this modal — the standard drill-down shape.
/// The persona authoring modal (Settings → Persona → "Edit personas…"):
/// create/update/delete USER-scope personas (saved machine-wide to
/// ~/.oxagent/personas/ via POST/DELETE /api/v1/personas). Bundled voices
/// are binary material and workspace personas are repo files, so they are
/// listed read-only; "Copy & edit" loads one into the form — saving under
/// the same name lands in the user scope and shadows the original.
export function personaEditorModal() {
  const known = state.personas?.personas ?? [];
  const userRows = known
    .filter((persona) => persona.source === "user")
    .map(
      (persona) => `<div class="persona-row"><strong>${esc(persona.name)}</strong><span class="button-row"><button type="button" data-action="persona-edit" data-name="${esc(persona.name)}">Edit</button><button type="button" class="danger" data-action="persona-delete" data-name="${esc(persona.name)}">Delete</button></span></div>`,
    )
    .join("");
  const otherRows = known
    .filter((persona) => persona.source !== "user")
    .map(
      (persona) => `<div class="persona-row"><strong>${esc(persona.name)}</strong><span class="hint">${esc(persona.source)} — read-only</span><span class="button-row"><button type="button" data-action="persona-edit" data-name="${esc(persona.name)}">Copy & edit</button></span></div>`,
    )
    .join("");
  showModal(`
    <div class="modal-card">
      ${modalHead({ title: "Edit personas" })}
      <div class="modal-body">
        <form class="form-stack" data-form="persona-editor" novalidate>
          <h3>New or update a persona</h3>
          <p class="auto-help">Saved machine-wide to ~/.oxagent/personas/ — personal files, never committed, and scored benchmark cells never carry one.</p>
          <label>Name<input name="persona_name" required spellcheck="false" autocomplete="off" placeholder="my-voice"></label>
          <label>Content<textarea name="persona_content" rows="10" required placeholder="Standing rules for how the assistant talks to you…"></textarea></label>
          <button class="primary" type="submit">Save persona</button>
        </form>
        <h3>Your personas</h3>
        ${userRows || `<span class="hint">No user personas yet — write one above.</span>`}
        ${otherRows ? `<h3>Bundled & project voices</h3>${otherRows}` : ""}
      </div>
    </div>`);
}

/// The Basic-tab persona pin's options: "No persona" clears the global pin
/// (PATCH null); the fetched list is precedence-deduped server-side
/// (workspace > user > bundled). A selected name missing from the list
/// (file deleted out from under the config) still renders, marked missing,
/// so a save never silently drops the pin.
function personaOptionsHtml(selected) {
  const known = state.personas?.personas ?? [];
  const options = [`<option value="" ${!selected ? "selected" : ""}>No persona</option>`];
  for (const persona of known) {
    options.push(
      `<option value="${esc(persona.name)}" ${selected === persona.name ? "selected" : ""}>${esc(persona.name)} — ${esc(persona.source)}</option>`,
    );
  }
  if (selected && !known.some((persona) => persona.name === selected)) {
    options.push(
      `<option value="${esc(selected)}" selected>${esc(selected)} — missing</option>`,
    );
  }
  return options.join("");
}

/// The Basic-tab "Data & retention" card: the age-based retention knobs
/// ([memory.retention]) with the live database size profile and an on-demand
/// purge. Deliberately up front — retention is the honest answer to database
/// growth, not a power-user hidden surface. Every scope states what its cutoff
/// removes, because the sweeps are the ONLY automatic deletion this app does:
/// transcripts outlive every default and grow until the operator sets a limit.
/// `0` = keep forever.
function memoryRetentionCard() {
  const memory = state.memorySettings;
  const retention = memory?.retention;
  const db = memory?.database;
  const last = memory?.last_sweep;
  const sizeLine = db
    ? `Database ${formatBytes(db.db_bytes)} · WAL ${formatBytes(db.wal_bytes)}` +
      (db.page_count > 0
        ? ` · ${Math.round((db.freelist_pages / db.page_count) * 100)}% reclaimable`
        : "")
    : "";
  const lastLine = last
    ? `Last sweep ${dateTimeText(last.finished_at)} — ${last.total_deleted ?? 0} item(s)${last.vacuumed ? ", vacuumed" : ""}`
    : "No sweep has run yet in this gateway session.";
  // One-time disclosure: this card is the only place OxAgent deletes anything
  // automatically, and `0` turns a scope off. Persisted so the honesty lands
  // once, not on every open.
  const notice =
    localStorage.getItem("oxagent.retentionNoticeSeen") === "true"
      ? ""
      : `<div class="retention-notice">
          <span>OxAgent records everything in one database on this machine and keeps it: this card is the only place OxAgent deletes anything automatically. Each row shows how many days that scope keeps — <strong>0</strong> turns it off. Transcripts are never aged out on their own; they go only with an archived session, and that scope ships off.</span>
          <button type="button" class="link" data-action="dismiss-retention-notice">Got it</button>
        </div>`;
  return settingsCard({
    label: "Data & retention",
    extraClass: "stacked-setting",
    desc: "How long the database keeps diagnostics, benchmark runs, and backups. Transcripts are kept until you set an archived-session limit; 0 = keep forever.",
    tip: "The size line's reclaimable share is what the next vacuum frees.",
    control: retention
      ? `<form class="form-stack memory-retention-form" data-form="memory-retention" novalidate>
          ${notice}
          <p class="auto-help">${esc(sizeLine)}</p>
          <label>Run diagnostics (events, steps, receipts)<input name="run_diagnostics_days" type="number" min="0" value="${esc(retention.run_diagnostics_days)}" required></label>
          <p class="auto-help">Deletes run events, steps, and flight receipts past the cutoff. Run summaries and transcripts stay.</p>
          <label>Finished benchmark runs<input name="benchmark_runs_days" type="number" min="0" value="${esc(retention.benchmark_runs_days)}" required></label>
          <p class="auto-help">Deletes whole runs, scorecards included. Labeled runs always survive; 0 keeps every run.</p>
          <label>Archived sessions — transcript included (0 = forever)<input name="archived_session_days" type="number" min="0" value="${esc(retention.archived_session_days)}" required></label>
          <p class="auto-help">Deletes the session and its transcript. Live runs are skipped.</p>
          <label>Database backup files<input name="backup_files_days" type="number" min="0" value="${esc(retention.backup_files_days)}" required></label>
          <p class="auto-help">Deletes stale copies beside the database. The newest backup is always kept.</p>
          <label>Sweep interval in hours (0 = startup only)<input name="sweep_interval_hours" type="number" min="0" value="${esc(retention.sweep_interval_hours)}" required></label>
          <p class="auto-help">How often the sweep runs while the gateway is up.</p>
          <p class="auto-help">${esc(lastLine)}</p>
          <div class="button-row retention-actions">
            <button class="primary" type="submit">Save retention</button>
            <button type="button" class="danger" data-action="purge-memory">Purge now…</button>
          </div>
        </form>`
      : `<span class="hint">Loading…</span>`,
  });
}

function grugDefaultCard() {
  const enabled = state.swarmConfig?.default_on;
  return settingsCard({
    label: "Grug Swarm by default",
    desc: "Let the model delegate in new and existing chats. A thread’s own On or Off choice takes priority.",
    tip: "Applies on the next run. This does not start workers or change their permissions.",
    control: typeof enabled === "boolean"
      ? `<div class="segment-control" role="group" aria-label="Grug Swarm by default">
          <button type="button" class="${enabled ? "active" : ""}" aria-pressed="${enabled}" data-action="grug-default" data-enabled="on">On</button>
          <button type="button" class="${!enabled ? "active" : ""}" aria-pressed="${!enabled}" data-action="grug-default" data-enabled="off">Off</button>
        </div>`
      : '<span class="hint">Swarm settings unavailable</span>',
  });
}

function consultEnabledCard() {
  const enabled = state.consultSettings?.enabled;
  return settingsCard({
    label: "Consult (Big Brain reach-up)",
    desc: "Let a Small Brain call the consult tool mid-turn to ask the configured Big Brain for guidance. Off by default; Off unregisters the tool for new runs and leaves the Big Brain profile and caps configured.",
    tip: "Applies on the next run after the gateway reloads. The switch stays readable while off so you can turn it back on.",
    control: typeof enabled === "boolean"
      ? `<div class="segment-control consult-enabled-segment" role="group" aria-label="Consult">
          <button type="button" class="${enabled ? "active" : ""}" aria-pressed="${enabled}" data-action="set-consult-enabled" data-enabled="on">On</button>
          <button type="button" class="${!enabled ? "active" : ""}" aria-pressed="${!enabled}" data-action="set-consult-enabled" data-enabled="off">Off</button>
        </div>`
      : '<span class="hint">Consult settings unavailable</span>',
  });
}

function advancedSettingsBody(configPath) {
  const recovery = state.recoverySettings;
  const recoveryOptions = (recovery?.profiles || []).map((profile) =>
    `<option value="${esc(profile.id)}" ${profile.id === recovery.active_profile ? "selected" : ""}>${esc(profile.display_name)}${profile.built_in ? " — built-in" : ""}</option>`
  ).join("");
  const settings = state.gatewaySettings || {};
  const minimum = settings.minimum_refresh_seconds || 5;
  const maxConcurrency = settings.max_benchmark_concurrency || 8;
  const concurrency = settings.benchmark_max_concurrency ?? 1;
  const samples = settings.benchmark_default_samples ?? 1;
  const maxCells = settings.max_benchmark_cell_concurrency || 4;
  const cells = settings.benchmark_cell_concurrency ?? 1;
  // Brief-budget switches arrive snake_case from the gateway; the card reads
  // them camelCase so the render stays in the frontend's convention.
  const brief = state.agentLoopSettings || {};
  const loop = {
    projectMemory: brief.project_memory ?? true,
    repoMap: brief.repo_map ?? true,
    persona: brief.persona ?? null,
    cap: brief.max_instruction_file_chars ?? 0,
    budget: brief.instruction_budget_chars ?? 0,
    commitAttribution: brief.commit_attribution ?? "oxagent",
    compactionStrategy: brief.compaction_strategy ?? "llm",
    archiveRetention: brief.compaction_archive_retention ?? 5,
    reserve: brief.compaction_reserve_tokens ?? 32768,
    threshold: brief.compression_threshold ?? 0.8,
    microRatio: brief.microcompact_ratio ?? 0.9,
    keepRecent: brief.microcompact_keep_recent ?? 5,
    parallelWidth: brief.parallel_tool_call_width ?? 4,
    argRetries: brief.malformed_tool_arg_retries ?? 3,
    overflowAttempts: brief.overflow_recovery_max_attempts ?? 2,
    repeatNudge: brief.inspection_repeat_nudge_after ?? 4,
    delegationNudgeAfter: brief.delegation_nudge_after ?? 8,
    delegationNudge:
      brief.delegation_nudge === true ? "on" : brief.delegation_nudge === false ? "off" : "",
    verificationNudge: brief.verification_nudge === false ? "off" : "on",
    repeatSuccessNudge:
      brief.repeated_thrash_success === true
        ? "on"
        : brief.repeated_thrash_success === false
          ? "off"
          : "",
    repeatFailureNudge:
      brief.repeated_thrash_failure === true
        ? "on"
        : brief.repeated_thrash_failure === false
          ? "off"
          : "",
    rounds: brief.failover_max_rounds ?? 2,
    backoffBase: brief.failover_backoff_base_seconds ?? 5,
    backoffCap: brief.failover_backoff_cap_seconds ?? 60,
  };
  // Literal data-action attributes keep the delegated-actions drift guard's
  // static emission sources intact.
  return `<div class="settings-list">
    ${settingsCard({
      label: "Rich blur",
      desc: "40px glass on floating panels and menus; Standard is the lighter, cheaper grade.",
      tip: "Standard's 20px grade costs the compositor less while streams scroll beneath it.",
      control: `<div class="segment-control" role="group" aria-label="Rich blur">
        <button type="button" class="${!state.blurHeavy ? "active" : ""}" aria-pressed="${!state.blurHeavy}" data-action="set-blur-heavy" data-blur-heavy="0">Standard</button>
        <button type="button" class="${state.blurHeavy ? "active" : ""}" aria-pressed="${state.blurHeavy}" data-action="set-blur-heavy" data-blur-heavy="1">Rich</button>
      </div>`,
    })}
    ${settingsCard({
      label: "Verbose tool rows",
      desc: "Open every tool call's raw arguments and output by default; failures always expand.",
      tip: "Off collapses rows behind their human labels, with the raw tool name always visible as a badge.",
      control: `<div class="segment-control verbose-tool-rows-segment" role="group" aria-label="Verbose tool rows">
        <button type="button" class="${state.verboseToolRows ? "active" : ""}" aria-pressed="${state.verboseToolRows}" data-action="set-verbose-tool-rows" data-enabled="on">On</button>
        <button type="button" class="${!state.verboseToolRows ? "active" : ""}" aria-pressed="${!state.verboseToolRows}" data-action="set-verbose-tool-rows" data-enabled="off">Off</button>
      </div>`,
    })}
    ${settingsCard({
      label: "Group tool rows",
      desc: "Fold consecutive reads/searches and edits under one labeled row; Off keeps every call its own row.",
      tip: "The fold row carries a count, the summed diff stat, and any failures — a fold never hides a failure.",
      control: `<div class="segment-control tool-row-groups-segment" role="group" aria-label="Group tool rows">
        <button type="button" class="${state.toolRowGroups ? "active" : ""}" aria-pressed="${state.toolRowGroups}" data-action="set-tool-row-groups" data-enabled="on">On</button>
        <button type="button" class="${!state.toolRowGroups ? "active" : ""}" aria-pressed="${!state.toolRowGroups}" data-action="set-tool-row-groups" data-enabled="off">Off</button>
      </div>`,
    })}
    ${settingsCard({
      label: "Canvas panel",
      desc: "Agent-pushed surfaces may open a Canvas tab; Off closes it at once. Tabs stay recorded.",
      tip: "The chat header's panel toggle → Open a tab opens it manually too.",
      control: `<div class="segment-control canvas-segment" role="group" aria-label="Canvas panel">
        <button type="button" class="${state.canvasEnabled ? "active" : ""}" aria-pressed="${state.canvasEnabled}" data-action="set-canvas-enabled" data-enabled="on">On</button>
        <button type="button" class="${!state.canvasEnabled ? "active" : ""}" aria-pressed="${!state.canvasEnabled}" data-action="set-canvas-enabled" data-enabled="off">Off</button>
      </div>`,
    })}
    ${settingsCard({
      label: "Progress HUD",
      desc: "The Progress window opens itself when a run starts; Off opens it only from Todos.",
      tip: "The window is unpinned — close or pin it freely.",
      control: `<div class="segment-control progress-hud-segment" role="group" aria-label="Progress HUD auto-open">
        <button type="button" class="${state.progressHud !== "off" ? "active" : ""}" aria-pressed="${state.progressHud !== "off"}" data-action="set-progress-hud" data-mode="auto">Auto</button>
        <button type="button" class="${state.progressHud === "off" ? "active" : ""}" aria-pressed="${state.progressHud === "off"}" data-action="set-progress-hud" data-mode="off">Off</button>
      </div>`,
    })}
    ${grugDefaultCard()}
    ${settingsCard({
      label: "New threads start in Full Access",
      desc: "Every thread you create in this app is armed with the pair the Full Access pill writes — approval policy = unattended, sandbox = full access — so you stop re-enabling it thread by thread.",
      tip: "Existing threads are untouched, CLI and benchmark runs never read it, and the red pill still overrides any single thread.",
      control: `<div class="segment-control full-access-default-segment" role="group" aria-label="New threads start in Full Access">
        <button type="button" class="${state.fullAccessDefault ? "active" : ""}" aria-pressed="${state.fullAccessDefault}" data-action="full-access-default" data-enabled="on">On</button>
        <button type="button" class="${!state.fullAccessDefault ? "active" : ""}" aria-pressed="${!state.fullAccessDefault}" data-action="full-access-default" data-enabled="off">Off</button>
      </div>`,
    })}
    ${settingsCard({
      label: "Send while a run is live",
      desc: "What a mid-run Send does: Interrupt stops the run and delivers your message right after it — the partial output stays; Queue leaves the run alone and delivers your message when it reaches its natural end.",
      tip: "Either way the other stays one gesture away mid-run: hold Send. Steer has its own key.",
      control: `<div class="segment-control send-while-running-segment" role="group" aria-label="Send while a run is live">
        <button type="button" class="${state.sendWhileRunning === "interrupt" ? "active" : ""}" aria-pressed="${state.sendWhileRunning === "interrupt"}" data-action="set-send-while-running" data-mode="interrupt">Interrupt</button>
        <button type="button" class="${state.sendWhileRunning === "queue" ? "active" : ""}" aria-pressed="${state.sendWhileRunning === "queue"}" data-action="set-send-while-running" data-mode="queue">Queue</button>
      </div>`,
    })}
    ${settingsCard({
      label: "Harness recovery profile",
      desc: "Choose which model handles each bounded OxLoop recovery event. Consult routes use the configured Big Brain; nudge routes stay on the current model.",
      control: recovery
        ? `<select data-action="set-recovery-profile" data-commit="change" aria-label="Harness recovery profile">${recoveryOptions}</select>`
        : `<span class="hint">Loading…</span>`,
    })}
    ${consultEnabledCard()}
    <form class="form-stack gateway-runtime-form" data-form="gateway-settings" novalidate>
      <h3>Gateway runtime</h3>
      <label>Background refresh<input name="background_refresh_seconds" type="number" min="${minimum}" value="${esc(settings.background_refresh_seconds ?? 60)}" required></label>
      <label>Provider health<input name="provider_health_refresh_seconds" type="number" min="${minimum}" value="${esc(settings.provider_health_refresh_seconds ?? 60)}" required></label>
      <label>Benchmark concurrency (1-${maxConcurrency})<input name="benchmark_max_concurrency" type="number" min="1" max="${maxConcurrency}" value="${esc(concurrency)}" required></label>
      <label>Benchmark default samples (1-8)<input name="benchmark_default_samples" type="number" min="1" max="8" value="${esc(samples)}" required></label>
      <label>Cells in parallel (1-${maxCells})<input name="benchmark_cell_concurrency" type="number" min="1" max="${maxCells}" value="${esc(cells)}" required></label>
      <p class="auto-help">Refresh intervals in seconds (minimum ${minimum}); samples is the default per cell; concurrency controls parallel tasks.</p>
<details class="hint-details"><summary>Why</summary>Refresh intervals are seconds (minimum ${minimum}); samples is the default executions per task cell when a run sets none. Cells in parallel is how many of a run's task cells execute at once — 1 is strictly sequential, and a run stamps the value it used because parallel cells contend for CPU and provider capacity, which moves wall-clock metrics without moving token counts.</details>
      <button class="primary" type="submit">Save gateway runtime</button>
    </form>
    <form class="form-stack" data-form="agent-settings" novalidate>
      <h3>Projects</h3>
      <p class="note-help">Where a new project folder is created; scratch threads and benchmark cells stay in the workspace below.</p>
      <details class="hint-details"><summary>Why</summary>Real repositories belong in the operator's own tree. The workspace is scratch — the gateway mints ephemeral folders there for plain New Threads and benchmark cells — so using it as the parent put real projects among throwaway directories inside the harness checkout.</details>
      <label>Projects root<input name="projects_root" value="${esc(state.info?.projects_root || state.info?.workspace || "")}" placeholder="/Users/you/Developer"><span class="hint">Absolute path. The New Project modal suggests it as the parent; you can still pick another folder per project.</span></label>
      <p class="note-help">Scratch workspace: <code>${esc(state.info?.workspace || "")}</code></p>
      <button type="button" data-action="pick-projects-root">Choose folder…</button>
      <button class="primary" type="submit">Save projects root</button>
    </form>
    <form class="form-stack brief-budget-form" data-form="agent-loop-settings" novalidate>
      <h3>Brief budget</h3>
      <p class="auto-help">Brief injected into every run; switches take effect next run and the file or map is never deleted. Cost in context pill.</p>
<details class="hint-details"><summary>Why</summary>What every run is told before it starts. Turning a switch off takes effect on the next run — the file or map itself is never deleted. Check the context pill for what each one is currently costing you.</details>
      <label class="check"><input name="project_memory" type="checkbox" ${loop.projectMemory ? "checked" : ""}> Project memory <span class="hint">Inject <code>.oxagent/project-memory.md</code> into the brief.</span><details class="hint-details"><summary>Why</summary>One switch by contract: off also unregisters the <code>project_memory</code> tool, so the model can no longer curate the file it would no longer receive.</details></label>
      <label class="check"><input name="repo_map" type="checkbox" ${loop.repoMap ? "checked" : ""}> Repository map <span class="hint">Inject the ranked symbol index into the volatile tail. Aimed at weak models that would otherwise grep blind; native <code>repo_context</code>/<code>repo_symbols</code> tools stay available either way.</span></label>
      <label>Instruction budget (all tiers)<input name="instruction_budget_chars" type="number" min="0" step="1024" value="${esc(loop.budget ?? 0)}"><span class="hint">Characters across all injected AGENTS.md combined; over budget the broadest tier drops whole; 0 = unbounded.</span><details class="hint-details"><summary>Why</summary>Characters across every injected AGENTS.md combined. Over budget the broadest convention is dropped whole before any file is shortened, so the file nearest your work survives intact, and the brief says what it dropped. 0 = unbounded; the shipped default is a backstop sized above an ordinary repo.</details></label>
      <label>Per-file cap<input name="max_instruction_file_chars" type="number" min="0" step="100" value="${esc(loop.cap ?? 0)}"><span class="hint">Characters per file, head-truncated with its structure intact. 0 injects each file whole.</span></label>
      <label>Commit attribution<select name="commit_attribution"><option value="oxagent" ${loop.commitAttribution === "oxagent" ? "selected" : ""}>OxAgent co-author</option><option value="strip" ${loop.commitAttribution === "strip" ? "selected" : ""}>Strip model trailers</option><option value="off" ${loop.commitAttribution === "off" ? "selected" : ""}>Off — pass through</option></select><span class="hint">A managed hook drops model co-author trailers on session commits; OxAgent mode adds its own. Applies next commit.</span><details class="hint-details"><summary>Why</summary>A managed git hook rewrites commit messages in session workspaces: model co-author trailers (GPT, Gemini, …) are dropped, and "OxAgent co-author" also appends <code>Co-Authored-By: OxAgent</code>. Off restores stock git behavior. Applies from the next commit.</details></label>
      <h3>Context guardrails</h3>
      <p class="auto-help">Compaction and tiers keep long runs inside the model's context window; these set when they fire and how recoveries retry.</p>
<details class="hint-details"><summary>Why</summary>How the loop keeps a long run inside the model's context window — every value here is yours to move. A run that fires hundreds of small tool calls cannot balloon the wire past the window; these set how early the tiers act and how often recovery retries.</details>
      <label>Compaction summary<select name="compaction_strategy"><option value="llm" ${loop.compactionStrategy === "llm" ? "selected" : ""}>LLM recap (default)</option><option value="preview" ${loop.compactionStrategy === "preview" ? "selected" : ""}>Preview digest</option><option value="archive" ${loop.compactionStrategy === "archive" ? "selected" : ""}>File archive + pointer</option></select><span class="hint">What a compaction leaves in context after cutting older history. Benchmarks always use the lossy digest.</span><details class="hint-details"><summary>Why</summary>What a compaction leaves in context after cutting the older history away. The recap spends one model call per compaction; the digest is deterministic and lossy; the archive writes the cut history verbatim into <code>.oxagent/compaction/</code> in the workspace and leaves a pointer plus digest in context, so the model greps the file to recover any detail. Benchmark cells always use the digest — they never write into their fixtures.</details></label>
      <label>Archives kept<input name="compaction_archive_retention" type="number" min="0" value="${esc(loop.archiveRetention)}"><span class="hint">Archives kept per session for the file-archive strategy, newest first; 0 keeps every archive.</span><details class="hint-details"><summary>Why</summary>Context archives kept per session for the file-archive strategy, newest first. 0 keeps every archive ever written; the workspace file is a working memory, SQLite history remains the record.</details></label>
      <label>Compaction level<input type="range" name="compression_threshold" min="0.5" max="0.95" step="0.01" value="${esc(loop.threshold)}" oninput="this.nextElementSibling.value = Math.round(this.value * 100) + '%'" aria-label="Compaction level"><output class="loop-threshold-value">${Math.round(loop.threshold * 100)}%</output><span class="hint">How full the context gets before compaction fires (share of the window); a session can override it from its own header.</span><details class="hint-details"><summary>Why</summary>How full the context may get before compaction fires, as a share of the model's window. Higher buys longer runs between compactions and spends the warning room before the hard limit — past ~95% the summarizer has only the compaction reserve left to work in, so the meter turns amber and red later. A single session can override this from its own header without moving the machine-wide default.</details></label>
      <label>Compaction reserve (tokens)<input name="compaction_reserve_tokens" type="number" min="0" step="1024" value="${esc(loop.reserve)}"><span class="hint">Auto-compaction fires this many tokens <em>before</em> the model's hard window, so the summarizer has room to work. 0 compacts at the wall (the summarizer then often cannot fit — how the stuck-session bug happened).</span></label>
      <label>Micro-compact ratio<input name="microcompact_ratio" type="number" min="0" max="1" step="0.05" value="${esc(loop.microRatio)}"><span class="hint">Fraction of the compaction trigger where old tool results render as stubs; 0 disables it.</span><details class="hint-details"><summary>Why</summary>Fraction of the compaction trigger at which old tool results render as short stubs (full text stays in session history). This is the tier that bounds a spammy run. 0 disables it — not recommended for long sessions.</details></label>
      <label>Keep-recent tool rows<input name="microcompact_keep_recent" type="number" min="0" value="${esc(loop.keepRecent)}"><span class="hint">How many of the newest tool results stay verbatim when the micro tier fires. The model can re-read anything older through its tools.</span></label>
      <label>Parallel read calls<input name="parallel_tool_call_width" type="number" min="1" max="4" step="1" value="${esc(loop.parallelWidth)}"><span class="hint">How many independent read-only calls one response may run at once; 1 runs them one at a time. Anything that changes the workspace always runs alone.</span><details class="hint-details"><summary>Why</summary>A response made entirely of pure reads runs as one wave at this width — the wall clock you stop paying for. One call that changes the workspace, needs approval, or delegates collapses the whole batch back to the ordered walk, so no read can observe a half-finished write and two approvals can never float at once. Benchmark cells pin 1 so their durations stay comparable across runs.</details></label>
      <label>Malformed-argument retries<input name="malformed_tool_arg_retries" type="number" min="0" value="${esc(loop.argRetries)}"><span class="hint">Re-prompts when the model emits a tool call whose arguments never formed valid JSON (a stream cut mid-fragment included) before the error surfaces with Retry/Dismiss.</span></label>
      <label>Overflow recoveries per run<input name="overflow_recovery_max_attempts" type="number" min="0" value="${esc(loop.overflowAttempts)}"><span class="hint">Deterministic compact-and-retry rounds after the provider rejects a request as over-window, before the error surfaces honestly.</span></label>
      <label>Repeat-evidence nudge after<input name="inspection_repeat_nudge_after" type="number" min="1" value="${esc(loop.repeatNudge)}"><span class="hint">Re-presented reads before the loop nudges the model to act.</span><details class="hint-details"><summary>Why</summary>Re-presented reads (the model looking at evidence it has already seen) before the loop nudges it to act — the guard for a grep-spam run that no-progress detection alone cannot see.</details></label>
      <label>Verify before finishing<select name="verification_nudge"><option value="on" ${loop.verificationNudge === "on" ? "selected" : ""}>Hold once when source changed and no suite ran (default)</option><option value="off" ${loop.verificationNudge === "off" ? "selected" : ""}>Off — accept the model's own checks</option></select><span class="hint">A run that edited source with nothing exercising the repo's suites is held once, and the note names the command to run. A session that already ran the suite over unchanged bytes is not held again.</span></label>
      <label>Repeated call<select name="repeated_thrash_success"><option value="" ${loop.repeatSuccessNudge === "" ? "selected" : ""}>Follow posture (default)</option><option value="on" ${loop.repeatSuccessNudge === "on" ? "selected" : ""}>Always on</option><option value="off" ${loop.repeatSuccessNudge === "off" ? "selected" : ""}>Always off</option></select><span class="hint">Fires when the same succeeding call repeats verbatim — a re-read or re-run whose output cannot have changed. Job polls and spool reads are exempt.</span></label>
      <label>Repeated failure<select name="repeated_thrash_failure"><option value="" ${loop.repeatFailureNudge === "" ? "selected" : ""}>Follow posture (default)</option><option value="on" ${loop.repeatFailureNudge === "on" ? "selected" : ""}>Always on</option><option value="off" ${loop.repeatFailureNudge === "off" ? "selected" : ""}>Always off</option></select><span class="hint">Fires when a failing call is retried without recovering: re-read, adjust, or stop and report.</span></label>
      <label>Subagent nudge after<input name="delegation_nudge_after" type="number" min="0" value="${esc(loop.delegationNudgeAfter)}"><span class="hint">Read/search calls a sweep-shaped run may pile up before one system note steers it to <code>grug_agent</code>; 0 disables.</span><details class="hint-details"><summary>Why</summary>With subagents armed, a run that keeps grepping and reading in-context burns your context on results a fresh child context could hold. At this many explore calls with zero delegation, the loop injects ONE note naming the option — never a hold, never a stop, once per run, and never under the trusted posture (scored cells pin trusted, so benchmarks stay honest).</details></label>
      <label>Subagent nudge<select name="delegation_nudge"><option value="" ${loop.delegationNudge === "" ? "selected" : ""}>Follow posture (default)</option><option value="on" ${loop.delegationNudge === "on" ? "selected" : ""}>Always on</option><option value="off" ${loop.delegationNudge === "off" ? "selected" : ""}>Always off</option></select><span class="hint">Pin the subagent nudge on or off regardless of the session's loop posture.</span></label>
      <h3>Dispatch failover</h3>
      <p class="auto-help">When a provider dies mid-turn, the run walks its fallback ladder and retries after backoff; one setting governs chat, subagents, and swarm.</p>
<details class="hint-details"><summary>Why</summary>What a run does when its model's provider dies mid-turn: it walks the fallback ladder, then re-walks it after a backoff, so a provider that recovers is reached instead of the run dying on its first pass. One setting governs chat runs, subagents, swarm launches, and consult reach-ups.</details>
      <label>Ladder re-walks<input name="failover_max_rounds" type="number" min="1" max="4" value="${esc(loop.rounds)}"><span class="hint">1 walks the ladder once; 2 adds one re-walk after the backoff, capped at 4.</span><details class="hint-details"><summary>Why</summary>1 walks the ladder once (the old behavior). 2 adds one re-walk after the backoff. Capped at 4 — each round is a full pass over every fallback, and the run's own time budget always wins.</details></label>
      <label>Backoff base (s)<input name="failover_backoff_base_seconds" type="number" min="0" max="${esc(loop.backoffCap)}" value="${esc(loop.backoffBase)}"><span class="hint">Wait before the first re-walk, doubling each round with jitter so runs don't retry in lockstep.</span><details class="hint-details"><summary>Why</summary>It doubles each round after (5s, 10s, 20s …). A base above the cap is pulled down to it.</details></label>
      <label>Backoff cap (s)<input name="failover_backoff_cap_seconds" type="number" min="1" max="600" value="${esc(loop.backoffCap)}"><span class="hint">Ceiling on a single between-round wait — no setting can park a run for an hour between attempts.</span></label>
      <button class="primary" type="submit">Save loop settings</button>
    </form>
    <form class="form-stack" data-form="security-settings" novalidate>
      <h3>Network</h3>
      <p class="auto-help">Whether a tool call may ask for network access at all — off refuses the ask before any approval.</p>
<details class="hint-details"><summary>Why</summary>A call carrying network: true still needs its approval under the session's approval mode; this dial only decides whether the ask can be granted at all. Off is the shipped default: a confined session cannot reach the network, so refusing the escalation outright keeps that promise visible instead of pricing a grant nobody can give. On makes it an ask — package installs, registry fetches and loopback dev servers stop failing with a shape error.</details>
      <label class="check"><input name="network_enabled" type="checkbox" ${state.securitySettings?.network_policy?.enabled ? "checked" : ""}> Allow network escalations <span class="hint">A full-access child inherits whatever this gateway allows — never more.</span></label>
      <button class="primary" type="submit">Save network policy</button>
    </form>
    <form class="form-stack" data-form="command-approvals">
      <h3>Command approvals</h3>
      <p class="auto-help">Enter one command prefix per line, such as <code>cargo test</code>. Rules apply to new runs on this profile.</p>
      <details class="hint-details"><summary>Why</summary>A prefix also matches extra arguments. Deny wins over allow, including in unattended mode. Allow skips routine approval prompts; it does not widen command policy or network access.</details>
      <label>Allow prefixes<textarea name="approved_command_prefixes" rows="3" data-live-state-key="command-allow">${esc((state.securitySettings?.approved_command_prefixes || []).join("\n"))}</textarea></label>
      <label>Deny prefixes<textarea name="denied_command_prefixes" rows="3" data-live-state-key="command-deny">${esc((state.securitySettings?.denied_command_prefixes || []).join("\n"))}</textarea></label>
      <button class="primary" type="submit" ${state.securitySettings ? "" : "disabled"}>Save command rules</button>
    </form>
    <div class="tool-list-group">
      <h3>Power surfaces</h3>
      <button type="button" class="tool-list-btn" data-action="auto-settings">Auto Routing…</button>
      <button type="button" class="tool-list-btn" data-action="swarm-settings">Swarm Settings…</button>
      <button type="button" class="tool-list-btn" data-action="show-mcp">MCP Servers…</button>
      <button type="button" class="tool-list-btn" data-action="show-archive">Archived Threads…</button>
    </div>
    ${configFileEditor(configPath)}
  </div>`;
}

/// Settings → Advanced → "Config file": the whole file, editable.
///
/// Settings dials cover the knobs that earned a control; this covers the rest
/// (`[security] extra_child_path_dirs`, a provider detail, an agent roster
/// entry). A save is validated by the gateway before it lands and applied to
/// the running generation, so there is no restart step and a typo comes back
/// as the parser's own line and column instead of a config the next boot
/// refuses.
function configFileEditor(configPath) {
  const file = state.configFile || {};
  const contents = typeof file.contents === "string" ? file.contents : "";
  const shownPath = file.path || configPath;
  return `<details class="advanced-settings" ${contents && !file.warning ? "" : "open"}>
    <summary>Config file</summary>
    <form class="form-stack" data-form="config-file" novalidate>
      <p class="auto-help">Every setting in one file, including the ones with no control here. Saving validates and applies it immediately, with no restart.</p><details class="hint-details"><summary>Why</summary>Most settings have a control on this screen; the rest — [security] extra_child_path_dirs, a provider detail, an agent roster entry — exist only in the file. The gateway validates a save before it lands and applies it to the running process, so a change needs no restart, and a save it refuses comes back with the parser's line and column and leaves the previous file in place. Your comments and formatting are kept: this path never reformats the file.</details>
      ${file.warning ? `<p class="auto-help" role="status">${esc(file.warning)}</p>` : ""}
      <textarea class="config-file-editor" name="contents" rows="18" spellcheck="false" autocomplete="off" aria-label="config.toml contents" data-live-state-key="config-file">${esc(contents)}</textarea>
      <div class="config-path"><span class="hint">Active config file — applied live on save</span><code>${esc(shownPath)}</code></div>
      <button class="primary" type="submit">Save config file</button>
    </form>
  </details>`;
}

export function providerForm(provider = {}, existing = false) {
  const preset = providerPreset(connectionById(provider.connection) || provider);
  const defaults = presetDefaults(preset);
  const currentModel = provider.model ?? defaults.model;
  const connectionId = provider.connection || "";
  const connection = connectionById(connectionId);
  const usesConnection = Boolean(connectionId);
  // Auth follows the provider type, with no picker: the ChatGPT preset is
  // always the plan sign-in, every other preset is always a stored API key.
  // `providerPreset` already lets a stored subscription mode win over URL
  // inference, so an existing plan profile re-renders onto the plan scope.
  const planAuth = preset === "chatgpt_plan";
  const connectionOptions = configuredConnections().map((item) => `<option value="${esc(item.id)}" ${item.id === connectionId ? "selected" : ""}>${esc(item.display_name || item.id)} — ${esc(item.base_url || "")}</option>`).join("");
  return `<form class="form-stack" data-form="provider">
    ${existing ? `<label>Provider ID<input name="agent_id" value="${esc(provider.agent_id || "")}" readonly></label>` : `<input name="agent_id" type="hidden" value="${esc(provider.agent_id || "")}">`}
    <label>Provider<select name="preset" autofocus data-action="provider-preset">${presetSelectOptions(preset)}</select></label>
    <label>Connection<select name="connection"><option value="" ${!usesConnection ? "selected" : ""}>One-off model — its own key</option>${connectionOptions}</select><span class="hint">Choose a connection to reuse its endpoint and API key across models.</span></label>
    <label>Name<input name="display_name" value="${esc(provider.name_is_custom ? provider.display_name || "" : "")}" placeholder="${esc(profileLabel(provider) || defaults.name)}"><span class="hint">Leave blank to label this profile from its model — it renames itself when the model changes.</span></label>
    ${usesConnection ? `<input name="base_url" type="hidden" value="${esc(connection?.base_url || provider.base_url || "")}"><div class="connection-summary"><strong>Connection:</strong> ${esc(connection?.display_name || connectionId)}<span>${esc(connection?.base_url || provider.base_url || "")}</span></div>` : `<label>Base URL<input name="base_url" data-input="provider-base-url" value="${esc(provider.base_url || defaults.baseUrl)}" required></label>`}
    <label>Model<div class="model-picker"><input name="model" data-input="provider-model" value="${esc(currentModel)}" placeholder="Select a detected model" required spellcheck="false" autocomplete="off" aria-describedby="modelsLabel"><button type="button" data-action="discover-models">Detect Models</button><div id="modelSuggestions" class="model-suggestions" hidden></div></div><span id="modelsLabel" class="hint" aria-live="polite">Checking the provider endpoint...</span></label>
    ${usesConnection ? (connection?.auth_mode === "chatgpt_subscription"
      ? `<span class="hint">Uses the connection's ChatGPT sign-in — plan spend (Plus/Pro) on the Responses wire, no API key of its own.</span>`
      : `<span class="hint">The API key is stored on the connection and is not copied into this model profile.</span>`)
    : `
    <div data-auth-scope="api_key"${planAuth ? " hidden" : ""}><label>API key<input name="api_key" type="password" autocomplete="new-password" data-input="provider-api-key" data-required-when-key="${defaults.keyRequired && !provider.api_key_configured ? 1 : 0}"${defaults.keyRequired && !provider.api_key_configured && !planAuth ? " required" : ""} placeholder="${provider.api_key_configured ? "Configured; leave blank to preserve" : defaults.keyRequired ? `Required for ${defaults.name}` : "Optional"}"></label><span class="hint">Stored locally in the OxAgent config dir (secrets.json, 0600). No OS keychain prompts.</span></div>
    <div data-auth-scope="chatgpt_subscription"${planAuth ? "" : " hidden"}><div class="chatgpt-connect-row"><button type="button" class="primary" data-action="connect-chatgpt">Connect ChatGPT…</button><button type="button" data-action="signout-chatgpt" hidden>Sign out</button><span id="chatgptAuthStatus" class="hint" aria-live="polite">${planAuth ? "Checking sign-in…" : ""}</span></div><span class="hint">ChatGPT runs on the signed-in plan (Plus/Pro) — no API key, flat rate, Responses wire only. The sign-in opens in your browser; OxAgent never sees your ChatGPT password. Plan coverage needs the <code>chatgpt.tokens.use.direct</code> scope — run Connect again if a sign-in lacks it. Sign out removes local tokens but keeps the verified registration for reconnecting.</span></div>`}

    <label>Run length (turns)<input name="max_iterations" type="number" min="0" max="${MAX_ITERATIONS_CEILING}" step="1" value="${esc(provider.max_iterations ?? MAX_ITERATIONS_DEFAULT)}"><span class="hint">How many turns one run may take. At the limit the run stops and waits for your Continue — raise it for long jobs, lower it to cap a runaway, or set 0 for no turn limit.</span></label>

    <fieldset class="prompt-editor">
      <legend>System prompts</legend>
      <span class="hint">Select one or more durable prompts. They are composed in this order and replace the built-in base for this profile. Leave all unselected to use the built-in base.</span>
      <select name="system_prompt_ids" multiple size="5" data-selected-ids="${esc((provider.system_prompt_ids || []).join(","))}" aria-label="System prompts">${promptOptions(state.promptPresets || [], new Set(provider.system_prompt_ids || []))}</select>
      <div class="prompt-editor-actions">
        <button type="button" class="link" data-action="reset-system-prompt-selection">Reset selection</button>
        <button type="button" data-action="preview-prompt">Preview assembled prompt…</button>
      </div>
      <div class="prompt-preview" hidden><pre class="prompt-preview-combined"></pre><span class="hint prompt-preview-note"></span></div>
    </fieldset>

    <details class="advanced-settings"><summary>Advanced settings</summary>
      <div class="form-grid"><label>Temperature<input name="temperature" type="number" step="0.1" min="0" max="2" value="${esc(provider.temperature ?? TEMPERATURE_DEFAULT)}"></label><label>Timeout<input name="timeout_seconds" type="number" min="1" max="3600" step="1" value="${esc(provider.timeout_seconds ?? 60)}"></label><label>Retries<input name="max_retries" type="number" min="0" max="20" step="1" value="${esc(provider.max_retries ?? 3)}"></label><label>History window<input name="max_history_window" type="number" min="1" max="10000" step="1" value="${esc(provider.max_history_window ?? 40)}"></label><label>Tool output characters<input name="max_tool_output_chars" type="number" min="1" max="1000000" step="1" value="${esc(provider.max_tool_output_chars ?? 4000)}"></label><label>Context window (tokens)<input name="context_window_tokens" type="number" min="1000" max="10000000" step="1" value="${provider.context_window_tokens ? esc(provider.context_window_tokens) : ""}" placeholder="${provider.resolved_context_window_tokens ? `resolved: ${esc(provider.resolved_context_window_tokens)}` : "auto"}"><span class="hint">Leave blank to resolve from the model catalog; the discovered value prefills when the provider reports one.</span></label><label>Retained turn text (bytes)<input name="turn_text_char_cap" type="number" min="0" max="8000000" step="1" value="${esc(provider.turn_text_char_cap ?? "")}" placeholder="inherit"><span class="hint">Limit per field (reasoning and answer). Blank inherits the global limit; 0 uses the 8,000,000-byte host ceiling. The stream output cap below is separate.</span></label><label>Stream output cap<input name="stream_output_char_cap" type="number" min="1000" max="100000000" step="1" value="${provider.stream_output_char_cap ? esc(provider.stream_output_char_cap) : ""}" placeholder="default: 1000000"><span class="hint">Per-call streaming budget in characters (reasoning + answer + tool calls). Leave blank for the built-in 1,000,000-char runaway guard; raise it only for models that legitimately think longer.</span></label><label>Stream stall timeout (s)<input name="stream_stall_seconds" type="number" min="30" max="3600" step="1" value="${provider.stream_stall_seconds ? esc(provider.stream_stall_seconds) : ""}" placeholder="default: 600"><span class="hint">How long a stream may send keep-alives with no model output before it is reaped. Leave blank for the built-in 600 s; tighten it for models that never legitimately pause.</span></label></div>
      <label class="check"><input name="compact_mode" type="checkbox" ${provider.compact_mode ?? defaults.compactMode ? "checked" : ""}> Tiny model mode <span class="hint">— shorter prompts and tool schemas for small local models; unrelated to context compaction</span></label>
      <label>Thinking style<select name="thinking_style">${thinkingStyleOptions({ pin: provider.thinking_style_pin ?? "", resolved: provider.thinking_style ?? "", apiMode: provider.api_mode ?? defaults.apiMode })}</select><span class="hint">How reasoning is carried on the request. Auto reads the endpoint and model name — leave it there unless the endpoint rejects thinking keys or speaks a dialect Auto can't detect.</span></label>
      <label>Thinking level<select name="reasoning_effort">${thinkingLevelOptions(provider.reasoning_effort ?? "")}</select><span class="hint">On Responses models without Off, Off requests Low. The profile-level default; the composer's thinking picker overrides it per session. Unset emits nothing — the request body stays untouched.</span></label>
      <label>Workspace action policy<select name="tool_use_policy"><option value="required_for_workspace_tasks" ${provider.tool_use_policy === "required_for_workspace_tasks" ? "selected" : ""}>Require an initial tool action</option><option value="auto" ${provider.tool_use_policy === "required_for_workspace_tasks" ? "" : "selected"}>Let the model decide</option></select><span class="hint">Let the model decide is the default. Required nudges a coding run that would finish on a planning sentence alone.</span></label>
      <label class="check"><input name="inline_images" type="checkbox" ${provider.inline_images !== false ? "checked" : ""}> Inline images</label>
      <label class="check"><input name="experimental_text_tool_protocol" type="checkbox" ${provider.experimental_text_tool_protocol ? "checked" : ""}> Use experimental text tool protocol for small local models</label>
      <label class="check"><input name="recover_leaked_tool_calls" type="checkbox" ${provider.recover_leaked_tool_calls ? "checked" : ""}> Recover tool calls this host leaks as text (leak-prone hosts only)</label>
    </details>
    <label class="check"><input name="set_default" type="checkbox" ${provider.is_default ? "checked" : ""}> Set default</label>
    <div class="button-row"><button class="primary" type="submit">${existing ? "Save model" : "Add model"}</button>${existing ? `<button class="danger" type="button" data-action="delete-provider" data-agent="${esc(provider.agent_id)}">Delete</button>` : ""}</div>
  </form>`;
}

let modelDiscoveryTimer;

export function scheduleModelDiscovery(formType = "provider") {
  clearTimeout(modelDiscoveryTimer);
  modelDiscoveryTimer = setTimeout(() => discoverModels(true, formType), 450);
}

/// Prefill the (empty) Context window field from the provider-reported value
/// for the currently selected model. Read-only suggestion semantics: an
/// operator-entered value is never overwritten, and nothing is persisted until
/// the form is saved. Field lookup is querySelector-based (named form access
/// is patchy in the test DOM and some embedders).
export function prefillContextWindow(form) {
  if (!form) return;
  const modelInput = form.querySelector('[name="model"]');
  const windowInput = form.querySelector('[name="context_window_tokens"]');
  if (!modelInput || !windowInput) return;
  if (String(windowInput.value ?? "").trim() !== "") return;
  const discovered = state.discoveredContextWindows?.[modelInput.value.trim()];
  if (discovered) windowInput.value = String(discovered);
}

export function applyProviderPreset(preset, formType = "provider") {
  const form = document.querySelector(`[data-form="${formType}"]`);
  if (!form) return;
  const defaults = presetDefaults(preset);
  form.base_url.value = defaults.baseUrl;
  // The connection form swaps its endpoint+key block for the sign-in row on
  // the plan preset, and back again for everything else.
  if (formType === "connection") {
    const plan = preset === "chatgpt_plan";
    const keyScope = form.querySelector('[data-auth-scope="endpoint_key"]');
    const planScope = form.querySelector('[data-auth-scope="chatgpt_subscription"]');
    if (keyScope) keyScope.hidden = plan;
    if (planScope) planScope.hidden = !plan;
    // Seed the display name from the preset unless the operator typed one:
    // blank or still holding any preset's default follows the picker. This
    // branch returns early (the connection form has no model/temperature
    // fields), so the shared seed at the bottom never runs for it — without
    // this, switching to the plan preset saves the endpoint preset's name
    // and the rail shows a generic row that hides the ChatGPT story.
    if (isPresetSeedName(form.display_name.value)) form.display_name.value = defaults.name;
    if (plan) {
      scheduleChatGptStatusRefresh();
      return;
    }
    discoverModels(formType !== "connection", formType);
    return;
  }
  // The preset owns auth (no picker): the ChatGPT preset is always the plan
  // sign-in, everything else always a stored key. Swap the visible scope so
  // the form never shows a key field for a plan preset (a hidden required
  // input would block submit) and refresh the sign-in line landing on plan.
  const subscription = preset === "chatgpt_plan";
  const keyScope = form.querySelector('[data-auth-scope="api_key"]');
  const planScope = form.querySelector('[data-auth-scope="chatgpt_subscription"]');
  if (keyScope) {
    keyScope.hidden = subscription;
    const key = keyScope.querySelector('[name="api_key"]');
    if (key) key.required = !subscription && key.dataset.requiredWhenKey === "1";
  }
  if (planScope) planScope.hidden = !subscription;
  if (subscription) void refreshChatGptAuthStatus(form);
  // The connection form has no model/temperature/compact fields — guard the
  // provider-only fields so one implementation serves both forms.
  if (form.model) form.model.value = defaults.model;
  form.display_name.value = defaults.name;
  if (form.temperature) form.temperature.value = String(TEMPERATURE_DEFAULT);
  if (form.timeout_seconds) form.timeout_seconds.value = "60";
  if (form.compact_mode) form.compact_mode.checked = defaults.compactMode;
  if (form.inline_images) form.inline_images.checked = true;
  discoverModels(formType !== "connection", formType);
}

/// Reset + apply the discovery status tint on the hint label — a colored dot
/// rendered by CSS (`green` key verified, `amber` reachable-but-unverified,
/// `red` failed); `null` clears to the neutral dot.
function setDiscoverTone(label, tone) {
  label.classList.remove("is-ok", "is-partial", "is-bad");
  if (tone) label.classList.add(tone);
}

export async function discoverModels(selectPreferred = false, formType = "provider") {
  const form = document.querySelector(`[data-form="${formType}"]`);
  const isConnection = formType === "connection";
  const label = document.querySelector(isConnection ? "#connectionModelsLabel" : "#modelsLabel");
  // The suggestion dropdown exists only on the provider form; the connection
  // form reports its catalog through the label alone (it has no model field).
  const list = isConnection ? null : document.getElementById("modelSuggestions");
  if (!form || !label || (!isConnection && !list)) {
    // If the form elements aren't in the DOM yet, retry shortly. This can
    // happen when the modal is still being inserted when discovery fires.
    if (form || label || list) setTimeout(() => discoverModels(selectPreferred, formType), 200);
    return;
  }
  const data = formData(form);
  const blocked = disabledTransportMessage(data);
  if (blocked) {
    setDiscoverTone(label, null);
    label.textContent = blocked;
    state.discoveredModels = [];
    state.discoveredContextWindows = {};
    return;
  }
  // Plan-auth profiles discover against the pinned public API root with the
  // stored sign-in — no base URL and no key input is involved, so both
  // guards below stand down; the gateway owns the endpoint and the token.
  // Auth follows the preset with no picker on either form: the ChatGPT
  // preset is the plan, everything else is key auth.
  const planAuth = form.querySelector('[name="preset"]')?.value === "chatgpt_plan";
  // A pristine form (modal just opened, auto-fire) has no base URL yet — a
  // request would 400 and plant a stale Retry button for a discovery that
  // was never meaningful (e2e soak F6). Show a neutral prompt instead.
  if (!planAuth && !String(data.base_url || "").trim()) {
    setDiscoverTone(label, null);
    label.textContent = "Enter a base URL, then click Detect Models.";
    state.discoveredModels = [];
    return;
  }
  // A key-required cloud preset with an empty key field must not probe: the
  // guaranteed 401 read as "the provider rejected your key" on a form the
  // User hadn't pasted into yet. Discovery (re)fires when the
  // key lands — the key input now carries the provider-api-key hook. A
  // connection edit still probes: the gateway resolves the stored key
  //, and a connection-backed profile form has no key field at
  // all, so the guard only ever blocks forms the user can actually fix.
  const presetEntry = presetDefaults(data.preset);
  const keyField = form.querySelector('[name="api_key"]');
  const typedKey = String(data.api_key || "").trim();
  const storedKeyFallback = isConnection && String(data.connection_id || "").trim();
  if (!planAuth && presetEntry.keyRequired && keyField && !typedKey && !storedKeyFallback) {
    setDiscoverTone(label, null);
    label.textContent = `Paste your ${presetEntry.name} API key — model detection runs automatically.`;
    state.discoveredModels = [];
    return;
  }
  setDiscoverTone(label, null);
  label.textContent = "Loading available models…";
  try {
    // The stored connection key never leaves the gateway, so a connection-
    // backed form (add-model, or a connection edit with a blank key field)
    // names its connection and lets the gateway resolve the key server-side
    // . Standalone forms send the typed key as before.
    const connectionId = isConnection
      ? String(data.connection_id || "").trim()
      : String(data.connection || "").trim();
    const result = await gateway("/api/v1/provider-config/models/discover", { method: "POST", body: { base_url: data.base_url, api_key: data.api_key || null, connection_id: connectionId || null, auth_mode: planAuth ? "chatgpt_subscription" : null } });
    // The response entries carry {id, context_length?} — normalize string
    // entries (older gateways) so the id list and the context map stay in
    // lockstep for the picker and the context-window prefill.
    const entries = (result.models || []).map((entry) =>
      typeof entry === "string" ? { id: entry, context_length: null } : entry);
    state.discoveredModels = entries.map((entry) => entry.id);
    state.discoveredContextWindows = Object.fromEntries(
      entries.filter((entry) => entry.context_length).map((entry) => [entry.id, entry.context_length]));
    // Key the catalog by its connection so the composer's model picker can
    // offer each model as a one-click `<connection>::<model>` pin. A discovery
    // against no connection (a standalone form's own base URL) is not pin-able,
    // so it records nothing.
    if (connectionId) {
      state.discoveredByConnection = {
        ...state.discoveredByConnection,
        [connectionId]: entries.map((entry) => entry.id),
      };
    }
    if (!isConnection) {
      // The dropdown re-derives its rows from state when opened; after a
      // discovery it just resets (the auto-pick below may have filled the
      // field, and a closed dropdown stays closed).
      renderModelSuggestions(false);
    }
    // The connection form has no model field — read it only on provider forms
    // (the old && chain short-circuited before these reads; keep that).
    const localCatalog = !isConnection && ["lm_studio", "ollama", "llama_cpp"].includes(data.preset);
    const modelValue = isConnection ? "" : String(form.model?.value || "");
    const modelEmpty = !modelValue.trim() || modelValue === "auto";
    // Local presets keep the aggressive auto-pick — their catalog IS the
    // running model list. Cloud endpoints only auto-fill the unambiguous
    // case (exactly one discovered model, empty field), so a multi-model
    // Catalog never silently chooses for the operator.
    const shouldAutoPick = localCatalog
      ? modelEmpty || !state.discoveredModels.includes(modelValue)
      : modelEmpty && state.discoveredModels.length === 1;
    if (!isConnection && selectPreferred && shouldAutoPick && state.discoveredModels.length) {
      form.model.value = state.discoveredModels[0];
      prefillContextWindow(form);
    }
    const discoveredCount = state.discoveredModels.length;
    // Word the success line by what was actually proven: a public catalog
    // answers 200 with any key, so only an explicit key_verified means the
    // key works (e2e soak F5 — a garbage OpenRouter key gets the same
    // green "Connected" as a real one).
    setDiscoverTone(label, result.key_verified ? "is-ok" : "is-partial");
    if (isConnection) {
      // The connection row sits beside the button and has no model field to
      // explain — a condensed readout, not the provider form's model-list
      // preview.
      const verdict = result.key_verified ? "Connected — key verified." : "Reachable — key not verified.";
      const plural = discoveredCount === 1 ? "" : "s";
      label.textContent = discoveredCount
        ? `${verdict} ${discoveredCount} model${plural} detected.`
        : `${verdict} No models were returned.`;
    } else if (discoveredCount) {
      const prefix = result.key_verified
        ? "Connected — API key verified."
        : "Endpoint reachable (API key not verified).";
      const preview = state.discoveredModels.slice(0, 5).join(", ");
      const suffix = discoveredCount > 5 ? ` and ${discoveredCount - 5} more` : "";
      label.textContent = `${prefix} ${discoveredCount} model(s) available: ${preview}${suffix}. Type in the model field to search the full list.`;
    } else {
      label.textContent = "Endpoint reachable (API key not verified). No models were returned. Load a model in the provider and try again.";
    }
  } catch (error) {
    setDiscoverTone(label, "is-bad");
    state.discoveredModels = [];
    const msg = error.message || "Unknown error";
    // A network-level failure means the *gateway* (or the dev proxy) is
    // unreachable — the discovery request never reached OxAgent. Provider-side
    // failures (unreachable endpoint, rejected key, timeout, wrong URL) arrive
    // from the gateway as classified, user-facing reasons and render verbatim.
    // The network markers are deliberately narrow so a classified message can
    // never be misread as "gateway down".
    const networkFailure = /failed to fetch|connection refused|econnrefused|networkerror|socket hang up/i.test(msg);
    const reason = networkFailure
      ? `Cannot reach the gateway. Make sure OxAgent is running and the gateway is healthy. (${esc(msg)})`
      : esc(msg);
    // Render via innerHTML so an inline Retry button rides alongside the error
    // text — matching the retry pattern used by the analytics/pivot/runs error
    // states. Without it the only retry path is re-clicking "Detect Models".
    // The Retry must re-run the SAME form's discovery: the connection form's
    // error re-firing the provider action was a dead button (the provider form
    // isn't in the DOM, and discoverModels's null-guard silently returns).
    const retryAction = isConnection ? "discover-connection-models" : "discover-models";
    label.innerHTML = `${reason} <button type="button" class="link" data-action="${retryAction}">Retry</button>`;
  }
}

// ── Form guard rails ──────────────────────────────────────────────────────────
// The provider/connection forms send a base URL and count fields with (until
// now) no client-side bounds. Catch the obvious mistakes here so the user gets
// instant, specific feedback instead of a gateway round-trip that 400s (or
// worse, saves nonsense like max_retries: 0 or a URL without a scheme).

// The iteration ceiling is deliberately high. A run that stops at a low cap
// costs the operator a manual "continue" tap, which is the whole friction this
// default exists to remove, and the submit guard below REJECTS (never clamps)
// anything outside its range — so the default and the ceiling are one decision.
// A raised default under a 1000 ceiling would be refused by the very
// guard that reads the field. The default prefills the input and the ceiling
// bounds it, in ONE pair of constants, so they cannot drift apart again; the
// save site carries no fallback because the guard has already rejected blank.
// The field itself sits in the form's main stack, NOT in the Advanced drawer:
// it is the limit an operator changes on purpose, and it is the control they
// need exactly when a run stops on it.
const MAX_ITERATIONS_DEFAULT = 1234;
const MAX_ITERATIONS_CEILING = 10000;

// New-model temperature default. Vendor reasoning models publish eval configs
// at temperature 1.0 and degrade under greedy decoding — the runtime's own
// profile default (`llm_providers` serde default) is already 1.0, so the form
// prefills, the preset reset writes, and the blank-save fallback all carry the
// same 1. An explicit 0 stays the operator's greedy opt-in.
const TEMPERATURE_DEFAULT = 1;

// Workspace action policy default: the model decides whether a tool is
// needed — the runtime's own default (`ToolUsePolicy::Auto`). "Require an
// initial tool action" is an explicit opt-in, so an unset profile prefills
// and saves as auto on both form paths.
const TOOL_USE_POLICY_DEFAULT = "auto";

// Sane upper/lower bounds for the unbounded number fields. Values outside a
// field's range are rejected, not silently coerced — the modal closes the same
// way on the agentId validation below, and the user sees exactly which field.
// Exported because the save site's fallbacks are governed by it: a field whose
// min is ≥ 1 rejects blank, so only a field a blank can legally reach (min 0,
// or no bounds at all) may carry one.
export const PROVIDER_NUMBER_BOUNDS = {
  // Zero is the opt-out: the operator's "no turn limit" (the wall-clock
  // watchdog and the stall guards still bound the run). So min is 0, not 1 —
  // and a blank field is therefore a LEGAL input here, unlike the other
  // required counts, which is why `numberFieldError` no longer rejects it.
  max_iterations: { min: 0, max: MAX_ITERATIONS_CEILING },
  timeout_seconds: { min: 1, max: 3600 },
  max_retries: { min: 0, max: 20 },
  max_history_window: { min: 1, max: 10000 },
  max_tool_output_chars: { min: 1, max: 1000000 },
  // Optional field: an empty input means "resolve from the catalog", so the
  // bounds only apply when the operator typed a value.
  context_window_tokens: { min: 1000, max: 10000000, optional: true },
  // Optional field: an empty input means the built-in runaway guard (200k).
  stream_output_char_cap: { min: 1000, max: 100000000, optional: true },
  turn_text_char_cap: { min: 0, max: 8000000, optional: true },
  // Optional field: an empty input means the built-in stall watch (600 s).
  // Min 30 matches Config::validate — tighter budgets false-positive on
  // heartbeats plus scheduling jitter.
  stream_stall_seconds: { min: 30, max: 3600, optional: true },
};

/// Return an error message when `raw` isn't an absolute http(s) URL, else null.
function baseUrlError(raw) {
  const value = String(raw || "").trim();
  if (!value) return "Base URL is required.";
  let url;
  try {
    url = new URL(value);
  } catch {
    return `“${value}” is not a valid URL.`;
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") {
    return "Base URL must start with http:// or https://.";
  }
  return null;
}

/// Return an error message when `raw` is outside `name`'s bounds, else null.
function numberFieldError(name, raw) {
  const bounds = PROVIDER_NUMBER_BOUNDS[name];
  if (!bounds) return null;
  // Optional fields treat empty as "unset" (catalog/default resolution).
  if (bounds.optional && String(raw ?? "").trim() === "") return null;
  const value = Number(raw);
  const label = name.replace(/_/g, " ");
  if (!Number.isFinite(value) || value < bounds.min || value > bounds.max) {
    return `${label.charAt(0).toUpperCase()}${label.slice(1)} must be between ${bounds.min} and ${bounds.max}.`;
  }
  return null;
}

/// Plan the endpoint-first link for a NEW standalone provider that carries a
/// Typed API key: reuse the
/// shared endpoint already serving this base_url, else plan one keyed by a
/// slug of the display name (suffixed until free). The key is then stored
/// ONCE, on the endpoint, and "Add model" is one click afterwards. Editing
/// providers and keyless local profiles keep their current storage shape.
function endpointConnectionFor(data) {
  const normalize = (url) => String(url || "").trim().replace(/\/+$/, "");
  const base = normalize(data.base_url);
  const connections = state.providerConfig?.connections || [];
  const existing = connections.find((connection) => normalize(connection.base_url) === base);
  if (existing) {
    return { id: existing.id, displayName: existing.display_name || existing.id, create: false };
  }
  const taken = new Set(connections.map((connection) => connection.id));
  const slug = String(data.display_name || "").trim().toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_+|_+$/g, "") || "endpoint";
  let id = slug;
  for (let n = 2; taken.has(id); n += 1) id = `${slug}_${n}`;
  return { id, displayName: String(data.display_name || "").trim() || id, create: true };
}

function disabledTransportMessage(data) {
  if (data.connection && connectionById(data.connection)?.api_mode === "disabled") {
    return "Choose a supported provider on the connection first.";
  }
  return data.preset === "disabled" ? "Select a supported provider before using this endpoint." : "";
}

export async function saveProvider(form, data) {
  const blocked = disabledTransportMessage(data);
  if (blocked) { showToast(blocked, "bad"); return; }
  const displayName = String(data.display_name || "").trim();
  // A blank name is a valid choice now — the profile is labeled from its model
  // — so the id falls back to the model (plus the role, which the form no
  // longer asks for but a save still needs a stable id for).
  const existing = providers().find((provider) => provider.agent_id === data.agent_id.trim());
  const idSeed = displayName || `${String(data.model || "")}_${existing?.role === "small" ? "small" : "big"}`;
  const agentId = data.agent_id.trim() || idSeed.toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_+|_+$/g, "");
  if (!agentId) {
    // Mirror mutate()'s visibility contract: a validation failure must be
    // visible even with the modal open (the banner paints behind the modal).
    // Use a toast so the user sees why nothing saved.
    showToast("Set a model (or a name) for this profile.", "bad");
    return;
  }
  // Reject a malformed endpoint or out-of-range counts before touching the
  // gateway so the save can't quietly persist garbage.
  const urlProblem = baseUrlError(data.base_url);
  if (urlProblem) { showToast(urlProblem, "bad"); return; }
  for (const name of Object.keys(PROVIDER_NUMBER_BOUNDS)) {
    const problem = numberFieldError(name, data[name]);
    if (problem) { showToast(problem, "bad"); return; }
  }
  const submit = form.querySelector('button[type="submit"]');
  const idleLabel = submit?.textContent || "Save model";
  if (submit) {
    submit.disabled = true;
    submit.textContent = "Saving…";
  }
  // Endpoint-first link: only for a NEW standalone profile with a
  // freshly typed key — edits keep their storage shape, connection-backed
  // forms already have their endpoint, keyless local profiles stay inline.
  const typedKey = String(data.api_key || "").trim();
  const endpointLink = !data.connection && typedKey && !providers().some((provider) => provider.agent_id === agentId)
    ? endpointConnectionFor(data)
    : null;
  try {
    await mutate(async () => {
      // Checkbox reads via querySelector: named form access (form.<name>) is
      // patchy in the test DOM and some embedders (see prefillContextWindow).
      const checked = (name) => form.querySelector(`[name="${name}"]`)?.checked ?? false;
      // The preset decides the credential story of this save: the ChatGPT
      // preset is a subscription profile and carries no key at all (the
      // stored sign-in is the credential), and preserve stays true so an
      // edit back to a key preset later finds any configured key intact.
      const subscription = data.preset === "chatgpt_plan";
      if (endpointLink?.create) {
        // The endpoint is created first; its key is the one that persists. A
        // failure here aborts the whole save (mutate surfaces it) — a bare
        // endpoint without a profile is harmless bookkeeping to reuse later.
        await gateway(`/api/v1/provider-config/connections/${encodeURIComponent(endpointLink.id)}`, {
          method: "PUT",
          body: {
            display_name: endpointLink.displayName,
            base_url: data.base_url,
            api_key: typedKey || null,
            preserve_api_key: false,
            provider_type: presetDefaults(data.preset).providerType,
            api_mode: presetDefaults(data.preset).apiMode,
          },
        });
      }
      const linked = endpointLink?.id || "";
      await gateway(`/api/v1/provider-config/providers/${encodeURIComponent(agentId)}`, {
        method: "PUT",
        body: {
          // Blank deliberately means "label this profile from its model" — the
          // runtime derives the name, and it keeps tracking the model.
          display_name: String(data.display_name || "").trim(),
          base_url: data.base_url,
          // Linked profiles keep no inline copy of the key — the connection
          // owns it and supplies it at resolve time. A subscription profile
          // likewise carries no key.
          api_key: (linked || subscription) ? null : (typedKey || null),
          preserve_api_key: (linked || subscription) ? true : !typedKey,
          model: data.model,
          // The role is deliberately absent: the form doesn't ask for it (it is
          // switched from the model row), and an omitted role leaves whatever
          // the profile already is — a new profile lands as a Big Brain.
          // Count fields split by what a blank means, decided by
          // PROVIDER_NUMBER_BOUNDS — never by a fallback written here. Blank in
          // a field whose min is ≥ 1 is REJECTED above, so a `|| default` on
          // one is unreachable code that reads like the effective default;
          // only the two fields a blank can legally reach carry one, and there
          // it is the value the operator actually gets.
          temperature: Number(data.temperature || TEMPERATURE_DEFAULT),
          // Thinking control: "" clears back to Auto/unset (the form always
          // submits both, so the pin tracks the select exactly); a value pins.
          thinking_style: data.thinking_style === "" ? null : data.thinking_style,
          reasoning_effort: data.reasoning_effort === "" ? null : data.reasoning_effort,
          timeout_seconds: Number(data.timeout_seconds),
          // The one guarded field a blank can reach: min 0 accepts it.
          max_retries: Number(data.max_retries || 3),
          provider_type: presetDefaults(data.preset).providerType,
          // The preset select owns the wire mode for inline providers — picking
          // a Responses preset writes api_mode "responses" with no protocol
          // jargon in the UI. Connection-backed profiles (chosen or
          // endpoint-linked) omit the field (absent = no change): the
          // connection owns transport and its api_mode wins at resolve time.
          // A ChatGPT-plan profile keeps its wire mode: the subscription
          // route is responses-only, so a preset whose default is
          // chat_completions must never win on save. The preset — not a
          // pre-existing mode — decides that here, so picking the plan
          // flips the wire in the same save.
          api_mode: (data.connection || linked)
            ? undefined
            : subscription ? "responses" : presetDefaults(data.preset).apiMode,
          // The preset is the source of truth: the ChatGPT preset is always
          // the subscription story, every other inline preset always key
          // auth. A connection-backed form preserves what is already true
          // about the profile (the connection owns the credential).
          auth_mode: (data.connection || linked)
            ? (existing?.auth_mode || undefined)
            : (subscription ? "chatgpt_subscription" : "api_key"),
          experimental_text_tool_protocol: checked("experimental_text_tool_protocol"),
          recover_leaked_tool_calls: checked("recover_leaked_tool_calls"),
          set_default: checked("set_default"),
          compact_mode: checked("compact_mode"),
          tool_use_policy: data.tool_use_policy || TOOL_USE_POLICY_DEFAULT,
          inline_images: checked("inline_images"),
          // A blank count here resolves to the shipped default, NOT to the zero opt-out:
// clearing the field to retype must never silently hand the operator an
// uncapped run. "No turn limit" is the value you TYPE (0), not the value you
// leave behind — which is why this tests for blank FIRST: `Number(x) || default`
// would swallow the explicit 0, since 0 is falsy. Live again because a blank is
// now a legal input (min 0); it was dead while the guard rejected blanks.
max_iterations: String(data.max_iterations ?? "").trim() === "" ? MAX_ITERATIONS_DEFAULT : Number(data.max_iterations),
          max_history_window: Number(data.max_history_window),
          max_tool_output_chars: Number(data.max_tool_output_chars),
          // Null = resolve from the model catalog (or the global default).
          context_window_tokens: String(data.context_window_tokens ?? "").trim() === "" ? null : Number(data.context_window_tokens),
          // Null = the built-in 1,000,000-char runaway guard.
          stream_output_char_cap: String(data.stream_output_char_cap ?? "").trim() === "" ? null : Number(data.stream_output_char_cap),
          turn_text_char_cap: String(data.turn_text_char_cap ?? "").trim() === "" ? null : Number(data.turn_text_char_cap),
          // Null = the built-in 600 s stall watch.
          stream_stall_seconds: String(data.stream_stall_seconds ?? "").trim() === "" ? null : Number(data.stream_stall_seconds),
          system_prompt_ids: effectiveSystemPromptIds(form, data),
          connection: data.connection || linked || "",
        },
      });
      showToast(
        endpointLink
          ? `Saved under the connection “${endpointLink.displayName}”. Add another model to it anytime.`
          : "Provider saved and ready to use.",
        "good",
      );
      // Refresh BEFORE the modal close: a save that came from a nested surface
      // (Add model / Add inline provider / edit) returns to the Providers list
      // via closeModal's modal layer, and that re-render reads the refreshed
      // state — the new/edited profile must already be there. Order matters.
    }, async () => { await refreshAll(); closeModal(); });
  } finally {
    if (submit?.isConnected) {
      submit.disabled = false;
      submit.textContent = idleLabel;
    }
  }
}

/// The connection id: an explicit `connection_id` input wins (the edit form
/// carries it read-only); otherwise the display name is slugified — lowercase,
/// non-alphanumerics to underscores, trimmed of edge underscores. Shared by
/// the missing-field guard and the save path so the URL always targets the
/// same id the guard validated against.
export function connectionIdFrom(data) {
  return String(data.connection_id || "").trim()
    || String(data.display_name || "").trim().toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_+|_+$/g, "");
}

/// What the connection form is missing, as a toast message — or null when
/// both name and base URL are present. The form's `required` attributes own
/// the truly-empty submit (native validation blocks it before the JS runs);
/// this guard is the whitespace-only validator, because whitespace passes
/// `required`. Naming the missing field(s) beats the old blanket message when
/// only one of them is whitespace.
export function connectionMissingFieldMessage(data) {
  const connectionId = connectionIdFrom(data);
  const baseUrl = String(data.base_url || "").trim();
  if (connectionId && baseUrl) return null;
  if (connectionId) return "Set a connection base URL.";
  if (baseUrl) return "Set a connection name.";
  return "Set a connection name and base URL.";
}

export async function saveConnection(form, data) {
  const missing = disabledTransportMessage(data) || connectionMissingFieldMessage(data);
  if (missing) {
    showToast(missing, "bad");
    return;
  }
  const urlProblem = baseUrlError(data.base_url);
  if (urlProblem) { showToast(urlProblem, "bad"); return; }
  let connectionId = connectionIdFrom(data);
  const displayName = String(data.display_name || "").trim();
  // A fresh add mints its id from the name. If that slug collides with an
  // existing connection, the PUT would silently overwrite it — endpoint,
  // auth story, and (via preserve_api_key: false) its stored key. Suffix
  // instead; an edit keeps its readonly id and never enters this branch.
  if (!String(data.connection_id || "").trim()) {
    const taken = new Set((state.providerConfig?.connections || []).map((c) => c.id));
    if (taken.has(connectionId)) {
      let suffix = 2;
      while (taken.has(`${connectionId}_${suffix}`)) suffix += 1;
      connectionId = `${connectionId}_${suffix}`;
      showToast(`A connection with this name already exists — created as ${connectionId}.`, "warn");
    }
  }
  // The form's preset select owns transport classification; a programmatic
  // caller without one falls back to base-URL inference (as before).
  const presetId = data.preset || providerPreset({ base_url: data.base_url });
  // The preset owns the credential story in both directions: the ChatGPT
  // preset is always the plan sign-in, everything else always key auth.
  // Sending the mode explicitly (instead of omitting it) is what lets an
  // edit move a connection off the plan sign-in: an omitted mode keeps
  // whatever the row already had, which once stuck a connection on
  // `chatgpt_subscription` with no UI path back to key auth.
  const planConnection = presetId === "chatgpt_plan";
  const submit = form.querySelector('button[type="submit"]');
  const idleLabel = submit?.textContent || "Save Connection";
  if (submit) {
    submit.disabled = true;
    submit.textContent = "Saving…";
  }
  try {
    await mutate(async () => {
      await gateway(`/api/v1/provider-config/connections/${encodeURIComponent(connectionId)}`, {
        method: "PUT",
        body: {
          display_name: displayName || connectionId,
          // The plan credential is only ever valid at the plan's own root, so
          // the pin comes from the PLAN preset; the gateway re-pins
          // server-side regardless.
          base_url: planConnection ? presetDefaults("chatgpt_plan").baseUrl : String(data.base_url).trim(),
          api_key: planConnection ? null : ((data.api_key || "").trim() || null),
          preserve_api_key: !planConnection && !(data.api_key || "").trim(),
          auth_mode: planConnection ? "chatgpt_subscription" : "api_key",
          // The connection owns transport for every profile on it — including
          // the timeout (a connection-backed profile never reads its own
          // timeout_seconds). Editable here per the e2e audit F1b: the only
          // way to change it was hand-editing config.toml + restart.
          timeout_seconds: Math.max(1, Math.min(3600, Number(data.timeout_seconds) || 60)),
          // Per-endpoint thinking defaults profiles inherit: "" clears back
          // to Auto/unset, a value pins (same select semantics as profiles).
          thinking_style: data.thinking_style === "" ? null : data.thinking_style,
          reasoning_effort: data.reasoning_effort === "" ? null : data.reasoning_effort,
          // The preset select owns transport classification for the whole
          // connection — provider_type (local/cloud) and the wire mode the
          // profiles on it resolve (the plan → the Responses wire its token is
          // accepted by).
          provider_type: presetDefaults(presetId).providerType,
          api_mode: planConnection ? "responses" : presetDefaults(presetId).apiMode,
        },
      });
      showToast("Connection saved. Add model profiles under it.", "good");
      // Refresh before the modal close so a save from inside the Providers
      // modal returns to a freshly re-rendered list (see saveProvider).
    }, async () => { await refreshAll(); closeModal(); });
  } finally {
    if (submit?.isConnected) {
      submit.disabled = false;
      submit.textContent = idleLabel;
    }
  }
}

// --- Sign in with ChatGPT (the Connect flow) -------------------------------
//
// The gateway hosts the loopback callback listener and the exchange; this
// surface opens the browser at the authorize URL and watches the status
// route until the stored credential appears (or the flow reports an error).
// Exactly one poller runs at a time — a second Connect supersedes it.

let chatgptAuthPoll = null;

function chatgptAccountLine(account) {
  if (!account) return "";
  const label = account.email || "ChatGPT account";
  return account.plan_scope
    ? `Connected as ${label}`
    : `Connected as ${label} — plan scope MISSING; run Connect again`;
}

function paintSignOut(form, connected) {
  const btn = form?.querySelector('[data-action="signout-chatgpt"]');
  if (btn) btn.hidden = !connected;
}

export async function connectChatGpt(form) {
  const statusEl = form?.querySelector("#chatgptAuthStatus, #chatgptAuthStatusConnection");
  const say = (text, isError = false) => {
    if (statusEl) {
      statusEl.textContent = text;
      statusEl.classList.toggle("is-error", isError);
    }
  };
  if (chatgptAuthPoll) {
    clearInterval(chatgptAuthPoll);
    chatgptAuthPoll = null;
  }
  try {
    say("Starting sign-in…");
    const start = await gateway("/api/v1/provider-config/chatgpt/auth/start", { method: "POST" });
    await invoke("open_in_browser", { url: start.authorize_url });
    say("Browser opened — finish signing in there.");
    const deadline = Date.now() + (Number(start.wait_seconds) + 5) * 1000;
    chatgptAuthPoll = setInterval(async () => {
      if (!statusEl?.isConnected) {
        clearInterval(chatgptAuthPoll);
        chatgptAuthPoll = null;
        return;
      }
      try {
        const status = await gateway("/api/v1/provider-config/chatgpt/auth/status");
        if (status.account) {
          clearInterval(chatgptAuthPoll);
          chatgptAuthPoll = null;
          const btn = form?.querySelector('[data-action="connect-chatgpt"]');
          if (btn) btn.textContent = status.account.plan_scope ? "Connected ✓ — Reconnect" : "Connect ChatGPT…";
          paintSignOut(form, true);
          say(chatgptAccountLine(status.account), !status.account.plan_scope);
        } else if (status.last_error) {
          clearInterval(chatgptAuthPoll);
          chatgptAuthPoll = null;
          say(`Sign-in failed: ${status.last_error}`, true);
        } else if (Date.now() > deadline) {
          clearInterval(chatgptAuthPoll);
          chatgptAuthPoll = null;
          say("No sign-in completed in time — run Connect again.", true);
        }
      } catch {
        // A transient gateway hiccup (boot race, restart) is not a sign-in
        // failure; the deadline ends the wait if it never recovers.
      }
    }, 2000);
  } catch (error) {
    say(`Couldn't start sign-in: ${error?.message ?? error}`, true);
  }
}

// Paint the current sign-in state into an open form's status line. Fired
// when a form with the subscription auth picker opens.
export async function refreshChatGptAuthStatus(form) {
  const statusEl = form?.querySelector("#chatgptAuthStatus, #chatgptAuthStatusConnection");
  if (!statusEl) return;
  const paintButton = (connected) => {
    const btn = form?.querySelector('[data-action="connect-chatgpt"]');
    if (btn) btn.textContent = connected ? "Connected ✓ — Reconnect" : "Connect ChatGPT…";
  };
  try {
    const status = await gateway("/api/v1/provider-config/chatgpt/auth/status");
    if (status.pending) {
      paintButton(false);
      paintSignOut(form, Boolean(status.account));
      statusEl.textContent = "Waiting for the browser sign-in…";
    } else if (status.account) {
      paintButton(Boolean(status.account.plan_scope));
      paintSignOut(form, true);
      statusEl.textContent = chatgptAccountLine(status.account);
      statusEl.classList.toggle("is-error", !status.account.plan_scope);
    } else if (status.last_error) {
      paintButton(false);
      paintSignOut(form, false);
      statusEl.textContent = `Last attempt failed: ${status.last_error}`;
      statusEl.classList.add("is-error");
    } else {
      paintButton(false);
      paintSignOut(form, false);
      statusEl.textContent = "Not connected.";
    }
  } catch {
    statusEl.textContent = "Sign-in status unavailable.";
  }
}

export async function signOutChatGpt(form) {
  const statusEl = form?.querySelector("#chatgptAuthStatus, #chatgptAuthStatusConnection");
  const say = (text, isError = false) => {
    if (statusEl) {
      statusEl.textContent = text;
      statusEl.classList.toggle("is-error", isError);
    }
  };
  if (chatgptAuthPoll) {
    clearInterval(chatgptAuthPoll);
    chatgptAuthPoll = null;
  }
  const btn = form?.querySelector('[data-action="signout-chatgpt"]');
  if (btn) btn.disabled = true;
  try {
    await gateway("/api/v1/provider-config/chatgpt/auth/logout", { method: "POST" });
    paintSignOut(form, false);
    const connectBtn = form?.querySelector('[data-action="connect-chatgpt"]');
    if (connectBtn) connectBtn.textContent = "Connect ChatGPT…";
    say("Signed out. Connect again to sign in.");
  } catch (error) {
    say(`Couldn't sign out: ${error?.message ?? error}`, true);
  } finally {
    if (btn && btn.isConnected) btn.disabled = false;
  }
}

// After a provider form paints, refresh its sign-in line if the form is on
// the subscription auth mode. rAF so the pane's patch has landed.
export function scheduleChatGptStatusRefresh() {
  requestAnimationFrame(() => {
    for (const form of document.querySelectorAll('form[data-form="provider"], form[data-form="connection"]')) {
      const scope = form.querySelector('[data-auth-scope="chatgpt_subscription"]');
      if (scope && !scope.hidden) void refreshChatGptAuthStatus(form);
    }
  });
}


