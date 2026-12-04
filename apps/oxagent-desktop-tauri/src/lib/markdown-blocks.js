// Incremental streaming markdown: the desktop parity port of the frozen-prefix
// + tail-only re-parse renderers (dsh's StreamingRenderer, ZCode's Streamdown).
//
// Why: the live bubble's parse cadence was bounded by whole-row re-parses —
// the worker re-parsed the ENTIRE growing row every throttle window, a delta
// landing mid-parse superseded the response, and the bubble showed the last
// completed parse until an unsuperseded cycle landed. Visible text advanced
// at parse-completion cadence, which stretches as the row grows — the
// "block block block" streaming feel. Freezing settled blocks makes per-cycle
// work track the TAIL size, so parse cadence stays flat for the whole answer.
//
// Contract: `renderStreamingMarkdown(text, state)` is pure and DOM-free (the
// worker and the inline fallback share it). `state` is a structured-clone-able
// `{ offset, frozenHtml, prefixHash }` that TRAVELS WITH THE ROW — the worker
// stays stateless per message. Deltas append, so a frozen prefix is byte-stable
// forever; a replaced (non-append) text fails the prefixHash check and the
// state resets to a full parse for that cycle.
//
// Known deviations while streaming (self-heal at the row's seal, which always
// runs the authoritative whole-text parse — same policy dsh documents):
// - a reference-style link or footnote whose definition lands in a LATER block
//   renders literally until settle;
// - an ATX heading or fence opening directly against a paragraph line (no
//   blank between) stays inside that paragraph's block until settle — the
//   splitter only cuts at provable boundaries, erring toward NOT splitting.
//
// Splitter conservatism rule: when a line's block membership is uncertain,
// keep it in the current block. Coarser boundaries cost a little parse work;
// wrong boundaries cost visible glitches (a loose list that freezes mid-list
// paints as two lists).

import { renderMarkdown } from "./markdown.js";

// Blocks before the freeze boundary must be immune to how the tail grows.
// Two trailing blocks stay unfrozen because a paragraph's meaning can reach
// one block back (setext underline, lazy continuation) — the splitter binds
// those, and the margin keeps a boundary from sitting against the edit point.
const TAIL_BLOCK_MARGIN = 2;

// Past this tail size, promote the tail's head into the frozen prefix so a
// runaway block (one giant fence, a list that never ends) cannot grow the
// per-cycle parse back toward whole-row cost. The seal path re-parses the
// whole text authoritatively.
const STREAMING_TAIL_CAP = 32_768;

/// FNV-1a over a string — cheap prefix identity for state validation (the
/// same primitive argDumpStateKey uses; no crypto, no allocation beyond the
/// accumulator).
function fnv1a(text) {
  let h = 2166136261;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

const FENCE_RE = /^ {0,3}(`{3,}|~{3,})/;
const SETEXT_UNDERLINE_RE = /^ {0,3}(=+|-+)\s*$/;
const ATX_HEADING_RE = /^ {0,3}#{1,6}\s/;
const THEMATIC_BREAK_RE = /^ {0,3}(?:(?:\*[ \t]*){3,}|(?:-[ \t]*){3,}|(?:_[ \t]*){3,})$/;
const LIST_ITEM_RE = /^ {0,3}(?:[-*+]|\d{1,9}[.)])(?:\s|$)/;
const BLOCKQUOTE_RE = /^ {0,3}>/;
const TABLE_DELIMITER_RE = /^ {0,3}\|?[\s:|-]*-[\s:|-]*\|?\s*$/;
const INDENTED_RE = /^ {1,3}\S/;

function isBlank(line) {
  return line.trim() === "";
}

/// After a blank line inside a list: does the list continue? It does when the
/// next non-blank line is another item or an indented continuation (a loose
/// list); any other line (or end of text) ended the list at the blank.
function listSurvivesBlank(lines, from) {
  for (let j = from; j < lines.length; j++) {
    const line = lines[j];
    if (isBlank(line)) continue;
    return LIST_ITEM_RE.test(line) || INDENTED_RE.test(line);
  }
  return false;
}

function tableRowFollows(line, nextLine) {
  return line.includes("|") && nextLine !== undefined && nextLine.includes("|")
    && TABLE_DELIMITER_RE.test(nextLine);
}

/// Split `text` into top-level markdown blocks, returning the source offset
/// where each block starts. Offsets are strictly increasing and always begin
/// at 0. State machine over lines: fence → blank (list lookahead) → list →
/// quote → table → paragraph, cutting only at provable boundaries.
export function findBlockStarts(text) {
  const lines = text.split("\n");
  const starts = [0];
  const lineStarts = [];
  let pos = 0;
  for (const line of lines) {
    lineStarts.push(pos);
    pos += line.length + 1;
  }

  let fence = null; // { marker, length } while a fenced block is open
  let inList = false;
  let inQuote = false;
  let inTable = false;
  let prevBlank = true; // text start behaves like after-blank
  let prevText = false; // last non-blank line was paragraph text (setext binds)

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const ls = lineStarts[i];
    const nextLine = lines[i + 1];

    if (fence !== null) {
      const close = FENCE_RE.exec(line);
      if (close && close[1][0] === fence.marker && close[1].length >= fence.length
        && line.trim() === close[1]) {
        fence = null;
      }
      prevBlank = false;
      prevText = false;
      continue;
    }

    if (isBlank(line)) {
      if (inList && !listSurvivesBlank(lines, i + 1)) inList = false;
      if (!inList) {
        inQuote = false;
        inTable = false;
      }
      prevBlank = !inList; // a blank inside a list belongs to the list block
      prevText = false;
      continue;
    }

    const fenceOpen = FENCE_RE.exec(line);
    if (fenceOpen) {
      if (prevBlank && ls !== starts[starts.length - 1]) starts.push(ls);
      // Whether it opened a fresh block or joined the current one, the fence
      // now owns everything until its closing line.
      fence = { marker: fenceOpen[1][0], length: fenceOpen[1].length };
      inList = false;
      inQuote = false;
      inTable = false;
      prevBlank = false;
      prevText = false;
      continue;
    }

    if (inList) {
      // Item, indented continuation, or lazy continuation — all stay inside
      // the one list block (matches a single mdast list node).
      prevBlank = false;
      prevText = false;
      continue;
    }

    if (inQuote) {
      // `>` lines and lazy continuations stay in the quote block.
      prevBlank = false;
      prevText = false;
      continue;
    }

    if (inTable && line.includes("|")) {
      prevBlank = false;
      prevText = false;
      continue;
    }
    if (inTable) inTable = false; // a non-pipe line ends the table

    const freshBlock = prevBlank;
    if (freshBlock) {
      // Fresh block: list items, quotes, and tables open their group here;
      // everything else is a paragraph/heading/break block of its own. The
      // first line of the text is always a fresh block — it initializes the
      // group state without pushing a second zero offset.
      if (ls !== starts[starts.length - 1]) starts.push(ls);
      if (LIST_ITEM_RE.test(line)) inList = true;
      else if (BLOCKQUOTE_RE.test(line)) inQuote = true;
      else if (tableRowFollows(line, nextLine)) inTable = true;
      prevBlank = false;
      prevText = !LIST_ITEM_RE.test(line) && !BLOCKQUOTE_RE.test(line) && !inTable
        && !ATX_HEADING_RE.test(line) && !THEMATIC_BREAK_RE.test(line) && !FENCE_RE.test(line);
      continue;
    }

    // Mid-paragraph: only a setext underline matters, and it BINDS — it must
    // never become a boundary or flip the paragraph's text-ness off before
    // its own line is consumed.
    if (SETEXT_UNDERLINE_RE.test(line) && prevText) prevText = false;
  }

  return starts;
}

/// The freeze boundary: the start of the block TAIL_BLOCK_MARGIN blocks from
/// the end, or 0 when there is nothing safely freezable.
function freezeOffset(starts) {
  if (starts.length <= TAIL_BLOCK_MARGIN) return 0;
  const boundary = starts[starts.length - TAIL_BLOCK_MARGIN];
  return boundary > 0 ? boundary : 0;
}

/// Whether a carried streaming state is still trustworthy for THIS text:
/// deltas append, so the frozen prefix must be a byte-exact prefix whose hash
/// matches. A replaced (non-incremental `accumulated`) snapshot fails the
/// hash. Exported for the render tail (render/chat.js), which composes
/// `frozenHtml + renderMarkdown(text.slice(offset))` per paint and must never
/// compose against a state that describes other text.
export function isStreamStateValid(text, state) {
  return Boolean(state && Number.isInteger(state.offset) && state.offset > 0
    && state.offset < text.length
    && typeof state.frozenHtml === "string"
    && fnv1a(text.slice(0, state.offset)) === state.prefixHash);
}

/// Render one streaming cycle. Returns the row's full HTML plus the state for
/// the next cycle. Never throws into the caller: any parse failure degrades
/// to escaped text for the tail (renderMarkdown's own contract) and a reset
/// state.
export function renderStreamingMarkdown(text, state) {
  const source = String(text || "");
  if (!source.trim()) return { html: "", state: null };

  const frozen = isStreamStateValid(source, state) ? state : null;

  const boundary = freezeOffset(findBlockStarts(source));

  // Assemble the frozen prefix. The boundary only ever moves FORWARD through
  // appended text, so "extend" renders only the newly frozen span and
  // concatenates it — never a whole-prefix re-render.
  let frozenHtml = "";
  let offset = 0;
  if (frozen !== null && frozen.offset <= boundary) {
    frozenHtml = frozen.offset < boundary
      ? frozen.frozenHtml + renderMarkdown(source.slice(frozen.offset, boundary), { cache: false })
      : frozen.frozenHtml;
    offset = boundary;
  } else if (frozen !== null) {
    // Boundary under the frozen offset cannot happen for appends; keep the
    // carried freeze rather than regressing.
    frozenHtml = frozen.frozenHtml;
    offset = frozen.offset;
  } else if (boundary > 0) {
    frozenHtml = renderMarkdown(source.slice(0, boundary), { cache: false });
    offset = boundary;
  }

  // Runaway-tail guard: promote the tail's head at a paragraph boundary so
  // per-cycle parse work stays bounded even inside one giant block.
  if (source.length - offset > STREAMING_TAIL_CAP) {
    const promote = source.lastIndexOf("\n\n", offset + STREAMING_TAIL_CAP);
    if (promote > offset) {
      frozenHtml += renderMarkdown(source.slice(offset, promote), { cache: false });
      offset = promote;
    }
  }

  const tailHtml = renderMarkdown(source.slice(offset), { cache: false });
  const nextState = offset > 0
    ? { offset, frozenHtml, prefixHash: fnv1a(source.slice(0, offset)) }
    : null;
  return { html: frozenHtml + tailHtml, state: nextState };
}
