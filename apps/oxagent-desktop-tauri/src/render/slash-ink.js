// Where a slash command or skill inside OPERATOR-AUTHORED text is recognized
// and drawn the way the palette draws it.
//
// Two surfaces read this module and they must never disagree: the composer's
// draft mirror (`composer-highlight.js`) while the operator is still typing,
// and the transcript's user bubbles (`chat.js`) once the turn is sent. One
// recognizer (`scanSlashRuns`) backs both, so a word that drew as a mark in the
// composer keeps its identity in the bubble the send echoes — the discontinuity
// where a typed command turned back into plain prose is what this module
// removes.
//
// Recognition is word-boundary anchored, the palette trigger's own rule: a `/`
// mid-word belongs to a path, a URL, or a date, never to a command.

import { state } from "../state.js";
import { esc } from "../state/format.js";
import { icon } from "../lib/icons.js";
import { skillHueToken } from "../lib/tool-style.js";
import { SLASH_COMMANDS, SLASH_ICONS, enabledSkillNames } from "./slash-commands.js";

const COMMAND_NAMES = new Set(SLASH_COMMANDS.map((command) => command.command));

/// The catalog's one-liner per command, for the chip's hover title — a mark on
/// a month-old row is unreadable without it.
const COMMAND_DESCRIPTIONS = new Map(
  SLASH_COMMANDS.map((command) => [command.command, command.description || ""]),
);

/// The `/token` runs in `text`, in order. Each run is what the palette would
/// offer for that word:
///
/// - `{ kind: "skill", word: "/skill", gap, name }` — a resolved
///   `/skill <name>`; the run covers the prefix AND the name, because the mark
///   stands in for the prefix and the name is the payload that follows it.
/// - `{ kind: "command", word: "/goal" }` — a catalog command word.
/// - `{ kind: "skill", word: "/code-review", name }` — the direct `/<name>`
///   skill form, which keeps the slash it was written with.
///
/// A skill is checked before a command in both shapes: the palette appends
/// skill rows after the catalog, and an operator who typed a skill's name meant
/// that skill.
export function scanSlashRuns(text, skillNames = enabledSkillNames()) {
  const runs = [];
  let index = 0;
  while (index < text.length) {
    const slash = text.indexOf("/", index);
    if (slash === -1) break;
    if (slash > 0 && !/\s/.test(text[slash - 1])) {
      index = slash + 1;
      continue;
    }
    const run = classifyToken(text, slash, skillNames);
    if (!run) {
      index = slash + 1;
      continue;
    }
    runs.push(run);
    index = run.end;
  }
  return runs;
}

function classifyToken(text, start, skillNames) {
  const rest = text.slice(start);
  const word = rest.match(/^\/[^\s]+/)?.[0];
  if (!word) return null;
  const bare = word.slice(1);
  if (bare === "skill") {
    const tail = rest.slice(word.length);
    const gap = tail.match(/^[ \t]+/)?.[0] || "";
    const name = tail.slice(gap.length).match(/^[^\s]+/)?.[0];
    if (name && skillNames.includes(name)) {
      return {
        kind: "skill",
        word,
        gap,
        name,
        start,
        end: start + word.length + gap.length + name.length,
      };
    }
  }
  if (COMMAND_NAMES.has(word)) return { kind: "command", word, start, end: start + word.length };
  if (skillNames.includes(bare)) {
    return { kind: "skill", word, gap: "", name: bare, start, end: start + word.length };
  }
  return null;
}

/// The identity inputs a rendered bubble carries beyond its own text: which
/// skills are enabled, and therefore which names draw as skills at all. Folded
/// into the transcript's per-block memo key so a catalog that loads after the
/// first paint cannot leave a `/code-review` token drawn as plain prose.
/// Memoized on the catalog array's identity — the resolver walks every skill.
let inkKeyCache = { list: null, key: "" };

export function slashInkKey() {
  const list = state.skills || [];
  if (inkKeyCache.list !== list) {
    inkKeyCache = { list, key: enabledSkillNames().join("|") };
  }
  return inkKeyCache.key;
}

/// An operator bubble's body: the escaped message text with every resolved
/// command and skill run drawn as one inline identity chip — its glyph, then
/// its word, in the run's own ink.
///
/// The chip KEEPS the word the composer mirror trades for its mark. The mirror
/// pays the word's measured advance because a textarea's real text sits behind
/// it and every character after the mark has to stay in register; a bubble has
/// no text behind it, and it is the durable record of the turn, so "⚑ /goal" —
/// mark and name — reads without the operator having to remember the glyph map.
export function slashChipsHtml(text, skillNames = enabledSkillNames()) {
  const value = String(text ?? "");
  // Most messages carry no slash at all: skip the scan entirely for them.
  if (!value.includes("/")) return esc(value);
  const runs = scanSlashRuns(value, skillNames);
  if (!runs.length) return esc(value);
  let html = "";
  let plainFrom = 0;
  for (const run of runs) {
    html += esc(value.slice(plainFrom, run.start));
    html += chipHtml(run);
    plainFrom = run.end;
  }
  return html + esc(value.slice(plainFrom));
}

/// One chip: the run's mark, then its label. The label is the word the
/// operator's message carried, minus the `/skill` prefix its wand stands in for
/// — the same trade the composer mirror makes, so a skill reads mark-then-name
/// in both surfaces.
function chipHtml(run) {
  const glyph = SLASH_ICONS[run.word] || (run.kind === "skill" ? SLASH_ICONS["/skill"] : "square-slash");
  if (run.kind === "skill") {
    const label = run.word === "/skill" ? run.name : run.word;
    // A skill wears THAT skill's hue on its mark and its name — the palette
    // row's own resolver, so one skill looks the same wherever it is met.
    const hue = `--skill-hue: var(${skillHueToken(run.name)})`;
    return `<span class="slash-ink slash-ink--skill" style="${hue}" title="${esc(run.name)}">`
      + `<span class="slash-ink__glyph">${icon(glyph)}</span>`
      + `<span class="slash-ink__label">${esc(label)}</span></span>`;
  }
  const title = COMMAND_DESCRIPTIONS.get(run.word) || run.word;
  return `<span class="slash-ink slash-ink--command" title="${esc(title)}">`
    + `<span class="slash-ink__glyph">${icon(glyph)}</span>`
    + `<span class="slash-ink__label">${esc(run.word)}</span></span>`;
}
