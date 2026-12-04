// The composer's text mirror — the half of the slash-ink vocabulary that draws
// while the operator is still typing: each command and skill in the draft takes
// its palette mark, in its palette ink, behind the textarea's transparent text.
//
// A `<textarea>` paints its own text and cannot style part of it, so the draft
// is painted twice: the textarea (real value, real caret, real IME, transparent
// ink) and this mirror behind it, which draws the marks. Alignment is exact
// because the mirror renders the SAME characters the textarea does — a mark
// occupies precisely the measured advance of the prefix it stands in for, so no
// text downstream shifts by a pixel.
//
// What counts as a command or a skill is NOT decided here: `scanSlashRuns`
// (`slash-ink.js`) is the one recognizer, shared with the transcript's user
// bubbles, so a word that drew a mark here keeps its identity after the send.

import { esc } from "../state.js";
import { icon } from "../lib/icons.js";
import { SLASH_ICONS, enabledSkillNames } from "./slash-commands.js";
import { scanSlashRuns } from "./slash-ink.js";
import { patch } from "./_internal.js";

/// The mark itself, in a box sized to the text it stands in for. The width is
/// measured and written inline because it differs per prefix: the glyph must
/// occupy EXACTLY the advance of the characters it replaces, or every character
/// after it shifts off the textarea's own text. `min-width` is the invariant
/// that stops the mangle: a mark is never drawn in a box narrower than itself.
function glyphSpan(glyphName, prefixWidth) {
  const style = prefixWidth ? ` style="width:${prefixWidth}"` : "";
  return `<span class="composer-hl-glyph"${style}>${icon(glyphName)}</span>`;
}

/// The mirror's markup for one scanned run — the popup's own presentation, sized
/// to the text it replaces:
///
/// - A resolved skill (`/skill <name>`) draws the wand in place of the whole
///   `/skill` prefix, and the NAME follows untouched — the name is the
///   payload, so it stays readable.
/// - A catalog command draws its own mark in place of the WHOLE command word
///   (`/goal` → its flag). The word was only a label, and a mark standing in
///   for the entire word has room to sit in without overflowing onto the next
///   character — the mangling that made "skill" read as "kill". It also makes
///   the mark the label, so two commands sharing one mark would be
///   indistinguishable.
/// - The direct `/<name>` skill form keeps its slash and its ink: the name IS
///   the content there, with no prefix to trade for a mark.
function composerRunHtml(run, widthOf) {
  if (run.kind === "command") {
    return `<span class="composer-hl composer-hl--command">`
      + glyphSpan(SLASH_ICONS[run.word] || "square-slash", widthOf(run.word))
      + `</span>`;
  }
  if (run.word === "/skill") {
    return `<span class="composer-hl composer-hl--skill">`
      + glyphSpan(SLASH_ICONS["/skill"], widthOf("/skill"))
      + `${esc(run.gap + run.name)}</span>`;
  }
  return `<span class="composer-hl composer-hl--skill">${esc(run.word)}</span>`;
}

/// The mirror's markup for a draft: the escaped text with every command and
/// skill token drawn in its own ink, and a resolved skill drawn as a glyph
/// standing in for the `/skill` prefix. `widthOf(prefix)` returns that prefix's
/// measured advance in the draft's font (a CSS length), or a falsy value when
/// no measurement is available — the glyph then falls back to its `min-width`.
export function composerHighlightHtml(
  draft,
  skillNames = enabledSkillNames(),
  widthOf = () => "",
) {
  const text = String(draft ?? "");
  if (!text) return "";
  let html = "";
  let plainFrom = 0;
  for (const run of scanSlashRuns(text, skillNames)) {
    html += esc(text.slice(plainFrom, run.start));
    html += composerRunHtml(run, widthOf);
    plainFrom = run.end;
  }
  html += esc(text.slice(plainFrom));
  // The draft's own newlines ride through verbatim: `pre-wrap` preserves a
  // trailing segment break (only `normal` collapses it), so the mirror paints
  // the same empty last line the textarea does and the two stay in register.
  return html;
}

/// The measured advance of a prefix in the draft's own font, in px. A glyph has
/// to occupy EXACTLY the width of the characters it stands in for, or everything
/// after it shifts off the textarea's own text. Cached per (font, prefix) — the
/// font changes with density and the touch breakpoint, the prefixes are few.
/// The probe measures inside `host` — the mirror's own box — when available:
/// the mirror is the surface the advance is rendered in, so measuring there
/// inherits every text-shaping property of the live rendering (variant,
/// feature settings, anything the composer subtree sets that the document
/// root does not), and the written width matches the painted advance by
/// construction instead of by coincidence.
const prefixWidths = new Map();

function measurePrefixWidth(textarea, prefix, host = null) {
  const computed = getComputedStyle(textarea);
  const font = [
    computed.fontStyle,
    computed.fontWeight,
    computed.fontSize,
    computed.fontFamily,
    computed.letterSpacing,
  ].join(" ");
  const key = `${font}\x00${prefix}`;
  const cached = prefixWidths.get(key);
  if (cached) return cached;
  const probe = document.createElement("span");
  probe.style.cssText = "position:absolute;visibility:hidden;white-space:pre;top:0;left:0;";
  probe.style.fontStyle = computed.fontStyle;
  probe.style.fontWeight = computed.fontWeight;
  probe.style.fontSize = computed.fontSize;
  probe.style.fontFamily = computed.fontFamily;
  probe.style.letterSpacing = computed.letterSpacing;
  probe.textContent = prefix;
  (host ?? document.body).appendChild(probe);
  const width = probe.getBoundingClientRect().width;
  probe.remove();
  if (width <= 0) return "";
  prefixWidths.set(key, `${width}px`);
  return `${width}px`;
}

/// Repaint the mirror behind `textarea` (default: the composer draft) from the
/// draft's own value. Called from the three places the draft changes — the input
/// handler, the re-render that restores the composer's height, and the
/// textarea's own scroll — so the mirror can never lag the text behind it.
export function syncComposerHighlight(textarea) {
  const field = textarea?.closest?.(".composer-field");
  const mirror = field?.querySelector(".composer-highlight");
  if (!field || !mirror) return;
  // A draft with no command or skill run has nothing for the mirror to draw:
  // the field drops to native-ink mode — the textarea paints its own text and
  // the mirror leaves the layout (see the `is-native-ink` rules in styles.css).
  // The double-paint exists to color slash runs; with none present it only
  // adds a second text layout the native caret must stay in register with,
  // and any engine-level divergence between a textarea's layout and a div's
  // (page-zoom rounding, kerning paths) accumulates per character — the caret
  // reads as trailing the typed text. One box owning both glyphs and caret
  // makes that drift structurally impossible for plain typing.
  field.classList.toggle("is-native-ink", scanSlashRuns(textarea.value).length === 0);
  // `force` is load-bearing: the mirror is a NESTED root inside the chat pane's
  // own root, so a chat re-render diffs the mirror away (its template ships
  // empty) without the mirror's own bookkeeping hearing about it. Without the
  // force, the next sync sees its last HTML unchanged and skips — leaving an
  // empty mirror behind a transparent-ink textarea, i.e. an invisible draft.
  patch(mirror, composerHighlightHtml(
    textarea.value,
    undefined,
    (prefix) => measurePrefixWidth(textarea, prefix, mirror),
  ), { force: true });
  mirror.scrollTop = textarea.scrollTop;
  mirror.scrollLeft = textarea.scrollLeft;
}