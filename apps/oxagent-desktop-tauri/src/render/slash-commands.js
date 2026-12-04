// Slash-command autocomplete for the chat composer.
//
// Without this module the desktop has zero `/` handling: typing a slash just
// enters the character and the backend's `runtime::slash` dispatcher does all
// the work, so the only way to discover the command surface is to already
// know it. This module adds the discovery half — typing a `/` at a word
// boundary (optionally followed by a filter) anywhere in the draft opens a
// listbox of the available commands with their one-line descriptions;
// ArrowUp/Down move, Esc dismisses, and Enter/Tab accept the highlighted row.
// Acceptance replaces the `/token` span alone, so the popup is reachable
// without destroying the draft around it. What acceptance does next depends on
// the row: an
// argument-less command completes to its bare command (Enter then sends it),
// an argument command arms the composer's compose mode (the draft becomes the
// argument — `composingSlashMessage` in state/core.js rebuilds the wire
// message), and Tab always completes inline for typing the argument the
// literal way.
//
// Catalog: this is a client-side mirror of the backend's
// `runtime::slash::help_text()` command list (`crates/runtime/src/slash.rs`).
// The backend is the source of truth for behavior; this mirror is the source of
// truth for the *labels shown while typing*. Keep the two in sync when a slash
// command is added/removed/renamed — the test `catalog_matches_help_command_set`
// pins the command names against the backend's dispatch arms.
//
// The dropdown is an imperative `<body>`-level container patched on each
// keystroke (the context-menu pattern in `_internal.js`), not a `state`-driven
// re-render. That matters because the draft `input` handler deliberately does
// NOT call `render()` (repainting the transcript on every keystroke would lose
// the caret and waste work); an imperative container repaints only itself.

import { icon } from "../lib/icons.js";
import { skillHueToken } from "../lib/tool-style.js";
import { esc } from "../state/format.js";
import { state } from "../state.js";
import { placeFloatingDropdown } from "./_internal.js";

/// The slash commands shown in the autocomplete list. `signature` is what a
/// completion inserts (the bare command, no args); `description` is the
/// one-liner shown beneath it. Mirrors `runtime::slash::help_text()`.
export const SLASH_COMMANDS = [
  {
    command: "/goal",
    signature: "/goal",
    args: "[text|clear]",
    description: "Pin the session goal (shown to the agent every turn). Bare /goal shows the current goal; /goal clear unpins.",
  },
  {
    command: "/plan",
    signature: "/plan",
    args: "[on|off]",
    description: "Toggle plan mode — the agent stays read-only until it presents a plan you approve.",
  },
  {
    command: "/status",
    signature: "/status",
    args: "",
    description: "Show the live context report (tokens vs budget, breakdown, history shape, goal).",
  },
  {
    command: "/stats",
    signature: "/stats",
    args: "",
    description: "Show cumulative session usage (runs, token totals, per-model and per-status breakdowns).",
  },
  {
    command: "/consult",
    signature: "/consult",
    args: "",
    description: "List this session's Big-Brain consults (answer, profile, cost, status).",
  },
  {
    command: "/compact",
    signature: "/compact",
    args: "",
    description: "Compact the session context now (summarize older history, keep the recent window).",
  },
  {
    command: "/undo",
    signature: "/undo",
    args: "",
    description: "Revert the last AI edit to the checkpoint taken before it. Repeat to walk back further.",
  },
  {
    command: "/diff",
    signature: "/diff",
    args: "",
    description: "Show the last AI edit's diff (changes since the last checkpoint) — the review side of /undo.",
  },
  {
    command: "/init",
    signature: "/init",
    args: "",
    description: "Analyze the workspace and write a starter AGENTS.md — only when none exists.",
  },
  {
    command: "/model",
    signature: "/model",
    args: "[name]",
    description: "Switch this session's agent (bare lists the configured agents). /model default clears it.",
  },
  {
    command: "/benchmark-mode",
    signature: "/benchmark-mode",
    args: "[on|off]",
    description: "Toggle benchmark-engineer mode — the session's system prompt switches to the benchmark-engineer preset.",
  },
  {
    command: "/auto-pick-model-for-turn",
    signature: "/auto-pick-model-for-turn",
    args: "[off]",
    description: "Arm Auto routing for the next message — the router picks the model, runs that turn on it, and pins it for the chat.",
  },
  {
    command: "/skill",
    signature: "/skill",
    args: "[name prompt]",
    description: "Bare lists enabled skills. /skill <name> [prompt] loads a skill and runs the agent with it active.",
  },
  {
    command: "/create-skill",
    signature: "/create-skill",
    args: "[name] [what it should do]",
    description: "Write an Agent Skill package under .agents/skills. /create-skill <name> scaffolds a valid package; /create-skill <name> <what it should do> drafts the body in a turn.",
  },
  {
    command: "/feedback",
    signature: "/feedback",
    args: "<text>",
    description: "Record session feedback (a note to the operator — never sent to the model).",
  },
  {
    command: "/clear",
    signature: "/clear",
    args: "",
    description: "Clear the session transcript (goal and settings are kept).",
  },
  {
    command: "/help",
    signature: "/help",
    args: "",
    description: "Show the list of slash commands.",
  },
];

/// The backend command names dispatched in `runtime::slash::dispatch_slash_command`.
/// Kept here (not imported) because the backend is Rust; this is the test oracle
/// for `catalog_matches_help_command_set`. Update both lists together when a
/// command lands.
export const BACKEND_DISPATCH_COMMANDS = [
  "/help", "/goal", "/plan", "/status", "/compact", "/clear",
  "/undo", "/diff", "/init", "/model", "/skill", "/create-skill", "/stats",
  "/consult", "/feedback",
  "/benchmark-mode", "/auto-pick-model-for-turn",
];

/// The glyph each command row carries (names from `lib/icons.js`).
///
/// Deliberately NOT a field on `SLASH_COMMANDS`: that catalog mirrors the
/// backend's `runtime::slash::help_text()` command list, and a glyph name is a
/// desktop-only presentation concern that would drift the mirror. `icon()`
/// fails soft (an unknown name renders ""), so the fallback below is the one
/// every catalog command lands on if its name is ever missing.
///
/// Every command has its own mark. That is not decoration: in the composer a
/// mark REPLACES the command word (`/goal` draws as its glyph), so the mark is
/// the label and two commands sharing one would be indistinguishable — the
/// reason a single per-kind mark cannot work inline. ZCode's three marks are
/// kept verbatim where they exist (wand for skills, the goal flag, the compact
/// lines); the rest are OxAgent's own, chosen to read at 13px.
export const SLASH_ICONS = {
  "/skill": "wand-sparkles",
  "/create-skill": "file-plus",
  "/goal": "goal-flag",
  "/compact": "compact-lines",
  "/plan": "checklist",
  "/status": "gauge",
  "/stats": "chart-bar",
  "/consult": "brain",
  "/undo": "arrow-left",
  "/diff": "file-code",
  "/init": "file-md",
  "/model": "swap",
  "/benchmark-mode": "chart-line",
  "/auto-pick-model-for-turn": "fork",
  "/feedback": "thumb-up",
  "/clear": "eraser",
  "/help": "command",
};

/// The glyph for a row, falling back to the command mark ZCode uses for a
/// command that has no entry above.
function iconForCommand(command) {
  return SLASH_ICONS[command] || "square-slash";
}

/// The composer mode a command opens, or `null` for a command that is sent as
/// typed. The rule is structural, so new commands inherit it without a
/// per-entry flag: a command that declares arguments composes its argument in
/// the composer (Enter on its row arms the mode — see the arming branch in
/// actions.js); an argument-less command (`/status`, `/clear`, …) runs as soon
/// as it is submitted, the way treat zero-arg commands. The
/// mode name is the command without its slash — `composingSlashMessage`
/// rebuilds the wire message from it. Skill rows (`isSkill`) carry a
/// command of `/skill` but must complete inline, so callers check `isSkill`
/// before consulting this.
export function slashComposeMode(command) {
  if (!command) return null;
  const entry = SLASH_COMMANDS.find((candidate) => candidate.command === command);
  if (!entry || !entry.args.trim()) return null;
  return command.slice(1);
}

/// What picking a popup row arms: the compose mode it opens plus the label it
/// carries. A skill row arms `/skill` with the skill's name, so the armed
/// command is drawn by the mirror as `/skill <name>` with the skill's wand and
/// the skill ink. Every other argument command arms its bare mode. `null` means
/// "send as typed": argument-less commands, and the caller's Tab path (always
/// inline).
export function slashArmForRow(row) {
  if (!row) return null;
  if (row.isSkill) return { mode: "skill", label: row.args };
  const mode = slashComposeMode(row.command);
  return mode ? { mode } : null;
}

/// Whether the `/token` the operator is on IS the whole draft. Arming rewrites
/// the draft with the command, so it is only safe when nothing else is in the
/// box: mid-draft the token is part of a sentence, and a rewrite would destroy
/// the prose around it. Mid-draft falls through to the inline completion, which
/// inserts at the caret and leaves the sentence intact — and the mirror draws
/// the command with its glyph either way.
export function slashCommandIsWholeDraft(textarea) {
  if (!openTextarea || !tokenRange) return false;
  const value = String(textarea?.value ?? "");
  return tokenRange.tokenStart === 0 && tokenRange.tokenEnd === value.length;
}

/// Filter the catalog by a query. The query is the text from the start of the
/// draft up to the caret, beginning with `/`. Empty/just-`/` returns the whole
/// list (capped). Matching is case-insensitive prefix on the command name (so
/// `/st` matches `/status` and `/stats`); for needles ≥ 3 chars a description
/// contains match is added so typing `/compact` or `/clear` surfaces the right
/// command even via a synonym. Short needles skip the description fallback so
/// `/st` doesn't pull in every command whose description happens to contain
/// "st" (e.g. "/plan ... stays read-only"). Enabled skills are appended as
/// `/<name>` entries so
/// typing `/code-review` offers to invoke that skill directly. Returns at most
/// `limit` entries.
export function filterSlashCommands(query, { limit = 8 } = {}) {
  const trimmed = (query ?? "").trim().toLowerCase();
  if (!trimmed || trimmed === "/") {
    return [...SLASH_COMMANDS.slice(0, limit), ...skillCommandEntries().slice(0, limit)];
  }
  const needle = trimmed.startsWith("/") ? trimmed.slice(1) : trimmed;
  // Prefer prefix matches (stable order), then description contains.
  const prefixed = [];
  const described = [];
  for (const cmd of SLASH_COMMANDS) {
    const signature = `${cmd.command} ${cmd.args}`.toLowerCase();
    if (cmd.command.toLowerCase().startsWith(trimmed) || signature.includes(trimmed)) {
      prefixed.push(cmd);
    } else if (needle.length >= 3 && cmd.description.toLowerCase().includes(needle)) {
      described.push(cmd);
    }
  }
  const matched = [...prefixed, ...described];
  // Append enabled skills that match the needle. Every skill row shares the
  // `/skill` command, so the match also runs on the row's own name (`args`):
  // `/code-review` finds the skill by name, and `/skill` still lists them all.
  for (const entry of skillCommandEntries()) {
    if (matched.length >= limit) break;
    const skillName = entry.args.toLowerCase();
    if (
      entry.command.toLowerCase().startsWith(trimmed)
      || `/${skillName}`.startsWith(trimmed)
      || skillName.startsWith(needle)
      || (needle.length >= 3 && entry.description.toLowerCase().includes(needle))
    ) {
      matched.push(entry);
    }
  }
  return matched.slice(0, limit);
}

/// The enabled, non-shadowed skills. One resolver for the popup rows and the
/// composer's text mirror: a row that offers a skill and text that draws that
/// skill's glyph can then never disagree about what the catalog has.
function enabledSkills() {
  return (state.skills || []).filter((skill) => skill.enabled && !skill.shadowed_by);
}

/// The names an enabled skill answers to, in catalog order.
export function enabledSkillNames() {
  return enabledSkills().map((skill) => skill.name);
}

/// Build `/skill <name>` autocomplete entries from the enabled, non-shadowed
/// catalog (`state.skills`). Kept separate so the static command list stays the
/// source of truth for built-ins. Each entry completes to `/skill <name> ` so
/// the operator can immediately type a prompt.
function skillCommandEntries() {
  return enabledSkills().map((s) => ({
    command: `/skill`,
    signature: `/skill ${s.name}`,
    args: s.name,
    description: s.short_description || s.description || "",
    isSkill: true,
  }));
}

/// Decide whether the autocomplete should be open for a draft, and which span
/// it owns. The trigger is a `/` at a word boundary (text start or after
/// whitespace) whose token extends to (or past) the caret without whitespace —
/// so `/`, `/st`, `/stats`, `please run /st`, and `/goal @plan` all keep it
/// open, while `/stats ` (space → now typing args), `hello /world` (caret left
/// of the slash), and mid-word slashes in URLs, workspace-relative paths, and
/// dates do not. This is the same trigger the `@` file-mention and `#` prompt-
/// draft listboxes use, so all three read as one composer behavior instead of
/// one that only worked from column 0.
///
/// Returns `{ query, tokenStart, tokenEnd }` — the filter query (the `/…` token
/// up to the caret) plus its bounds in the draft string, because acceptance
/// replaces that span and must leave the rest of the draft untouched. Returns
/// `null` when the popup should stay closed.
export function slashQueryForDraft(value, caretIndex) {
  if (typeof value !== "string" || !value.includes("/")) return null;
  const caret = Math.max(0, Math.min(caretIndex ?? value.length, value.length));
  if (caret === 0) return null;
  const slash = value.lastIndexOf("/", caret - 1);
  if (slash === -1) return null;
  // Whitespace between the `/` and the caret ends the live token.
  if (/\s/.test(value.slice(slash + 1, caret))) return null;
  // The `/` must sit at a word boundary — a slash inside a word is prose (a
  // URL's `//`, a path separator, a date), not a command being typed.
  if (slash > 0 && !/\s/.test(value[slash - 1])) return null;
  // The token may extend past the caret (caret moved mid-token); acceptance
  // replaces the whole token.
  const tail = value.slice(caret).match(/^\S*/)?.[0] ?? "";
  return {
    query: value.slice(slash, caret),
    tokenStart: slash,
    tokenEnd: caret + tail.length,
  };
}

// ── imperative dropdown controller ──────────────────────────────────────
//
// Module-local state (like the context menu): the open dropdown lives in a
// `<body>`-level `#slashAutocomplete` container patched on each keystroke. The
// active index is held here so ArrowUp/Down navigation survives repaints without
// round-tripping through global `state` (which would force a full render and
// lose the textarea caret).

let openTextarea = null;
let activeIndex = 0;
let lastMatches = [];
let lastQuery = null;
// The `/token` span in the draft the current rows complete into. Held with the
// rest of the module-local navigation state because acceptance must replace
// that span alone — the popup opens from any draft state, so the draft is
// usually prose with a command typed inside it.
let tokenRange = null;
// Content key for the rows currently in the container. Lets a repaint that only
// moves the highlight reuse the existing DOM (see `patchContainer`).
let lastRowSignature = null;

/// True when the autocomplete dropdown is open.
export function slashAutocompleteOpen() {
  return openTextarea !== null;
}

/// The current filtered matches (for tests + the keyboard handler).
export function slashAutocompleteMatches() {
  return lastMatches;
}

/// The active (highlighted) index, or -1 when none.
export function slashAutocompleteActiveIndex() {
  return lastMatches.length ? activeIndex : -1;
}

/// The row the highlighted (or first) highlight would accept, or `null` when
/// the dropdown is closed or empty. The row the operator is about to accept
/// decides what Enter does — send, complete inline, or arm its compose mode —
/// so the keyboard handler has to ask before accepting.
export function activeSlashRow() {
  if (!openTextarea || !lastMatches.length) return null;
  return lastMatches[activeIndex] ?? lastMatches[0] ?? null;
}

/// Open (or re-filter) the dropdown for `textarea` against its current draft
/// value. Renders immediately. Called from the draft `input` handler on every
/// keystroke, so this must be cheap and must NOT call the app `render()`.
export function openSlashAutocomplete(textarea) {
  if (!textarea) return;
  const token = slashQueryForDraft(textarea.value, textarea.selectionStart);
  if (!token) {
    closeSlashAutocomplete();
    return;
  }
  openTextarea = textarea;
  tokenRange = token;
  lastMatches = filterSlashCommands(token.query);
  if (!lastMatches.length) {
    closeSlashAutocomplete();
    return;
  }
  // A CHANGED query resets the highlight to the first match: the user is
  // typing toward a specific command, and a stale mid-list index would
  // complete a DIFFERENT command than the one the prefix names (Enter after
  // navigating then typing `/st` completed `/stats` instead of `/status` —
  // with side-effecting commands like `/clear` that misfires for real).
  // The clamp below still guards a narrowed list when the query is unchanged
  // (e.g. a re-render after an outside event).
  if (token.query !== lastQuery) activeIndex = 0;
  lastQuery = token.query;
  if (activeIndex >= lastMatches.length) activeIndex = lastMatches.length - 1;
  if (activeIndex < 0) activeIndex = 0;
  renderSlashAutocomplete();
}

/// Close the dropdown and clear module-local state. Safe to call when closed.
/// Does NOT touch the textarea value.
export function closeSlashAutocomplete() {
  openTextarea = null;
  lastMatches = [];
  activeIndex = 0;
  lastQuery = null;
  tokenRange = null;
  // The container is about to go, so the row key must go with it — otherwise
  // reopening on the same filter would skip refilling a brand-new container and
  // show an empty palette.
  lastRowSignature = null;
  const container = document.querySelector("#slashAutocomplete");
  if (container) container.remove();
}

/// Close the dropdown when its anchor textarea is no longer in the document
/// (a render replaced the composer, or the session switched). Without this
/// the dropdown floats orphaned over the transcript, pointing at nothing
/// (e2e soak F7). Called at the top of each render pass. True when it closed.
export function reconcileSlashAnchor() {
  if (openTextarea && !openTextarea.isConnected) {
    closeSlashAutocomplete();
    return true;
  }
  return false;
}

/// Move the active highlight by `delta` rows (-1 for up, +1 for down), wrapping
/// around at the ends. No-op when the dropdown is closed or empty.
export function moveSlashActive(delta) {
  if (!lastMatches.length) return;
  const n = lastMatches.length;
  activeIndex = (activeIndex + delta) % n;
  if (activeIndex < 0) activeIndex += n;
  renderSlashAutocomplete();
}

/// True when the draft already IS the highlighted entry's completion — typing
/// `/status` out fully lands here. In that state Enter must SEND the bare
/// command (what the operator asked for), not re-accept the completion: the
/// only effect of accepting would be appending a trailing space, so the
/// keystroke looked swallowed and the command never ran until the operator
/// discovered Esc (e2e audit F3).
export function slashDraftIsComplete(textarea) {
  if (!openTextarea || !lastMatches.length || !tokenRange) return false;
  const value = String(textarea?.value ?? "");
  // Mid-draft the token is only part of a message: Enter completes that token
  // and must never send the operator's prose as a command. Only a draft that
  // IS the command reads as complete.
  if (tokenRange.tokenStart !== 0 || tokenRange.tokenEnd !== value.length) return false;
  const cmd = lastMatches[activeIndex] ?? lastMatches[0];
  if (!cmd) return false;
  const target = cmd.isSkill
    ? `${cmd.command} ${cmd.args}`.trim().toLowerCase()
    : cmd.command.toLowerCase();
  return value.trim().toLowerCase() === target;
}

/// Complete the active (or first) command into the draft and close. The
/// completion replaces the `/token` span with the command plus a trailing
/// space so the user can immediately type args (or hit Enter for a bare
/// command); everything the operator typed around the token is left in place,
/// since the popup opens from any draft state. A skill entry completes to
/// `/skill <name> ` (the name carried in `args`). Restores focus + caret to the
/// textarea. Returns the completed command string, or `null` if the dropdown
/// was closed/empty.
export function acceptSlashCompletion() {
  if (!openTextarea || !lastMatches.length || !tokenRange) return null;
  const cmd = lastMatches[activeIndex] ?? lastMatches[0];
  const insert = cmd.isSkill
    ? `${cmd.command} ${cmd.args} `
    : `${cmd.command} `;
  const textarea = openTextarea;
  const range = tokenRange;
  const caret = range.tokenStart + insert.length;
  // Replace the `/token` span only — the popup opens from any draft state, so
  // the draft around it is the operator's prose and must survive the
  // completion untouched.
  textarea.value = textarea.value.slice(0, range.tokenStart)
    + insert
    + textarea.value.slice(range.tokenEnd);
  // Selection BEFORE the synthetic input event: the app's global input
  // listener re-runs this module's trigger check, and a caret left at the end
  // of the old value reads as whitespace-inside-token. With the caret past the
  // completed token the re-filter closes cleanly instead.
  textarea.setSelectionRange(caret, caret);
  textarea.focus();
  closeSlashAutocomplete();
  // Keep the draft state in sync so Send/queue sees the completed value.
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
  return cmd.command;
}

/// Render the dropdown into its `<body>` container, positioned just under the
/// textarea. Pure DOM write keyed off module-local state.
function renderSlashAutocomplete() {
  if (!openTextarea) return;
  let container = document.querySelector("#slashAutocomplete");
  if (!container) {
    container = document.createElement("div");
    container.id = "slashAutocomplete";
    container.className = "slash-autocomplete";
    container.setAttribute("role", "listbox");
    container.setAttribute("aria-label", "Slash commands");
    document.body.appendChild(container);
    lastRowSignature = null;
  }
  // Fill the container first (its rendered height drives placement), then
  // place it. The textarea may have grown (auto-grow), so re-derive the rect
  // each render. The composer sits at the bottom of the window, so
  // placeFloatingDropdown flips the list upward — a downward list would open
  // off-screen.
  const rect = openTextarea.getBoundingClientRect();
  container.style.minWidth = `${Math.min(rect.width, 360)}px`;
  patchContainer(container, lastMatches, activeIndex);
  placeFloatingDropdown(container, {
    left: rect.left,
    anchorTop: rect.top,
    anchorBottom: rect.bottom,
  });
}

function patchContainer(container, matches, active) {
  // Rows are rebuilt only when the filtered *set* changes; a repaint that only
  // moves the highlight reuses the existing nodes and toggles the class. That
  // is not just an allocation saving: every row icon carries a looping CSS
  // animation, and recreating a node restarts that animation from frame 0. A
  // wholesale innerHTML write on each keypress (this function used to do one)
  // made the whole palette visibly stutter — the glyphs snapped back to the top
  // of their cycle on every character, and again on every arrow step.
  //
  // Escaping is done in `slashItemHtml` so command/description text can never
  // inject markup. The key covers args + description, not just the command name:
  // every skill row carries `command: "/skill"` and differs only in those
  // fields, so a name-only key would leave a stale description in place when the
  // matching skill set changed.
  const signature = matches
    .map((cmd) => `${cmd.command}\u0000${cmd.args}\u0000${cmd.description}`)
    .join("\u0001");
  if (signature !== lastRowSignature) {
    container.innerHTML = matches.map((cmd, i) => slashItemHtml(cmd, i, i === active)).join("");
    lastRowSignature = signature;
    return;
  }
  const rows = container.querySelectorAll(".slash-item");
  rows.forEach((row, i) => {
    const isActive = i === active;
    row.classList.toggle("active", isActive);
    row.setAttribute("aria-selected", String(isActive));
  });
}

function slashItemHtml(cmd, index, isActive) {
  const args = cmd.args ? `<span class="slash-args">${esc(cmd.args)}</span>` : "";
  // A skill row wears THAT skill's hue, on its mark and its name — the same
  // resolver (skillHueToken) the transcript row and the Skills card use, so one
  // skill looks the same wherever the operator meets it. The GLYPH stays the
  // kind's: identity here is color, not shape (one mark per kind). The hue
  // rides in as a custom property beside the row's own --slash-row, so the
  // rule that paints it stays one rule instead of ten.
  const skillClass = cmd.isSkill ? " slash-item--skill" : "";
  const skillHue = cmd.isSkill ? `; --skill-hue: var(${skillHueToken(cmd.args)})` : "";
  return `<button type="button" class="slash-item${skillClass}${isActive ? " active" : ""}" data-slash-command="${esc(cmd.command)}" data-slash-index="${index}" role="option" aria-selected="${isActive}" style="--slash-row: ${index}${skillHue}">
    <span class="slash-icon">${icon(iconForCommand(cmd.command))}</span>
    <span class="slash-body">
      <span class="slash-name">${esc(cmd.command)}${args}</span>
      <span class="slash-desc" title="${esc(cmd.description)}">${esc(cmd.description)}</span>
    </span>
  </button>`;
}

/// Handle a click on a slash item (event delegation). For an argument
/// command's row, arms composition instead of inserting text and returns the
/// mode name for the caller to arm (same outcome as Enter on the row). Any
/// other row completes inline as before and returns `null`. Returns `null`
/// too when the click landed elsewhere; the caller wires this into its own
/// click handler.
export function slashAutocompleteClick(target) {
  const item = target?.closest?.("[data-slash-command]");
  if (!item || !openTextarea) return null;
  // Rows carry their catalog index, so the clicked row resolves exactly —
  // every skill row shares `command: "/skill"` and a command-only lookup
  // could accept a different row than the one clicked.
  const index = Number.parseInt(item.dataset.slashIndex, 10);
  const match = Number.isInteger(index) ? lastMatches[index] : undefined;
  if (!match) return null;
  // Arming only when the command is the whole draft — a mid-draft pick
  // completes inline, so the operator's sentence survives.
  const arm = slashCommandIsWholeDraft(openTextarea) ? slashArmForRow(match) : null;
  if (arm) {
    closeSlashAutocomplete();
    return arm;
  }
  activeIndex = index;
  acceptSlashCompletion();
  return null;
}
