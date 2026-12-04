// Minimal ANSI terminal emulation for tool output in the transcript (a
// terminal-block subset). Two passes over the text:
//
//   1. normalizeCr — carriage-return overwrite semantics with erase-line
//      support, so progress bars ("100%\r\x1b[KOK") render as the final
//      state instead of raw escape junk. SGR color sequences survive as
//      zero-width tokens (they don't move the cursor).
//   2. applySgr — turns the retained SGR tokens into CSS-class spans; every
//      other CSI/OSC sequence is stripped.
//
// Returns null when the text has no control sequences at all, so callers keep
// the plain HTML-escape fast path. HTML-escaping happens here, never at the
// call site, so raw escape codes can't smuggle markup through.

const SGR_CLASSES = {
  "0": null, // full reset — closes everything
  "1": "ansi-bold",
  "2": "ansi-dim",
  "3": "ansi-italic",
  "4": "ansi-underline",
  "7": "ansi-invert",
  "30": "ansi-fg-black",
  "31": "ansi-fg-red",
  "32": "ansi-fg-green",
  "33": "ansi-fg-yellow",
  "34": "ansi-fg-blue",
  "35": "ansi-fg-magenta",
  "36": "ansi-fg-cyan",
  "37": "ansi-fg-white",
  "40": "ansi-bg-black",
  "41": "ansi-bg-red",
  "42": "ansi-bg-green",
  "43": "ansi-bg-yellow",
  "44": "ansi-bg-blue",
  "45": "ansi-bg-magenta",
  "46": "ansi-bg-cyan",
  "47": "ansi-bg-white",
  "90": "ansi-fg-bright-black",
  "91": "ansi-fg-bright-red",
  "92": "ansi-fg-bright-green",
  "93": "ansi-fg-bright-yellow",
  "94": "ansi-fg-bright-blue",
  "95": "ansi-fg-bright-magenta",
  "96": "ansi-fg-bright-cyan",
  "97": "ansi-fg-bright-white",
  "100": "ansi-bg-bright-black",
  "101": "ansi-bg-bright-red",
  "102": "ansi-bg-bright-green",
  "103": "ansi-bg-bright-yellow",
  "104": "ansi-bg-bright-blue",
  "105": "ansi-bg-bright-magenta",
  "106": "ansi-bg-bright-cyan",
  "107": "ansi-bg-bright-white",
};

/// Escape HTML once, up front — the cursor/SGR passes only ever re-arrange
/// already-escaped characters, so output can never inject markup.
function escapeHtml(text) {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

/// Parse one escape sequence starting at `text[index]` (which must be ESC).
/// Returns `{ end, kind, params? }` — kind is "erase-line" | "erase-line-all"
/// | "sgr" (with `params`) | "skip" (any other sequence, including OSC up to
/// its terminator) — or null when the sequence is truncated at the end of the
/// input (dropped; the text was likely cut mid-sequence by truncation).
function parseEscape(text, index) {
  if (text[index] !== "\x1b") return null;
  const two = text[index + 1];
  if (two && two !== "[") {
    // OSC (ESC ] ... BEL / ESC \) — consume until the terminator.
    if (two === "]") {
      let end = index + 2;
      while (end < text.length) {
        if (text[end] === "\x07") return { end: end + 1, kind: "skip" };
        if (text[end] === "\x1b" && text[end + 1] === "\\") {
          return { end: end + 2, kind: "skip" };
        }
        end += 1;
      }
      return null; // unterminated OSC — drop the rest
    }
    return { end: index + 2, kind: "skip" };
  }
  if (two !== "[") return null; // lone trailing ESC
  // CSI: ESC [ <params> <final byte 0x40..0x7e>
  let end = index + 2;
  let params = "";
  while (end < text.length) {
    const ch = text[end];
    const code = ch.charCodeAt(0);
    if (code >= 0x40 && code <= 0x7e) {
      if (ch === "m") return { end: end + 1, kind: "sgr", params };
      if (ch === "K") {
        const clean = params.replace(/[?]/g, "");
        return {
          end: end + 1,
          kind: clean === "2" ? "erase-line-all" : "erase-line",
        };
      }
      return { end: end + 1, kind: "skip" };
    }
    params += ch;
    end += 1;
  }
  return null; // truncated CSI
}

/// Items-index of the `visible`-th visible cell (tokens don't count).
function itemPos(items, visible) {
  let count = 0;
  for (let index = 0; index < items.length; index += 1) {
    if (typeof items[index] === "string") {
      if (count === visible) return index;
      count += 1;
    }
  }
  return items.length;
}

/// Process one line (no `\n`): carriage-return overwrite + erase-line
/// semantics. SGR tokens are zero-width items that survive overwrites.
function processLine(line) {
  const items = [];
  let visible = 0;
  let index = 0;
  while (index < line.length) {
    const ch = line[index];
    if (ch === "\r") {
      visible = 0;
      index += 1;
    } else if (ch === "\x1b") {
      const seq = parseEscape(line, index);
      if (!seq) {
        // Truncated sequence — it can only trail at the end of the line
        // (any real sequence has its terminator); drop the ESC and the tail.
        break;
      }
      if (seq.kind === "sgr") {
        const token = line.slice(index, seq.end);
        items.splice(itemPos(items, visible), 0, { token });
        index = seq.end;
        continue;
      }
      index = seq.end;
      if (seq.kind === "erase-line") {
        items.length = itemPos(items, visible);
      } else if (seq.kind === "erase-line-all") {
        items.length = 0;
        visible = 0;
      }
    } else {
      const pos = itemPos(items, visible);
      if (pos >= items.length) items.push(ch);
      else items[pos] = ch;
      visible += 1;
      index += 1;
    }
  }
  return items.map((item) => (typeof item === "string" ? item : item.token)).join("");
}

/// Pass 1: apply carriage-return overwrite + erase-line semantics per line.
/// The output is the visible final state of each line, escape-free except for
/// SGR tokens (kept verbatim, zero-width).
function normalizeCr(text) {
  return text
    .split("\n")
    .map(processLine)
    .join("\n");
}

/// The class set that results from applying one SGR parameter to `current`.
/// Off-codes remove their family; a new color replaces the same family; "0"
/// clears everything.
function sgrNext(current, raw) {
  if (SGR_CLASSES[raw] === null) return []; // full reset
  if (raw === "22") return current.filter((c) => c !== "ansi-bold" && c !== "ansi-dim");
  if (raw === "23") return current.filter((c) => c !== "ansi-italic");
  if (raw === "24") return current.filter((c) => c !== "ansi-underline");
  if (raw === "27") return current.filter((c) => c !== "ansi-invert");
  if (raw === "39") return current.filter((c) => !c.startsWith("ansi-fg"));
  if (raw === "49") return current.filter((c) => !c.startsWith("ansi-bg"));
  const cls = SGR_CLASSES[raw];
  if (!cls) return current; // unknown parameter — ignore, never echo
  if (cls.startsWith("ansi-fg") || cls.startsWith("ansi-bg")) {
    const family = cls.startsWith("ansi-bg") ? "ansi-bg" : "ansi-fg";
    return [...current.filter((c) => !c.startsWith(family)), cls];
  }
  return current.includes(cls) ? current : [...current, cls];
}

/// Pass 2: turn the retained SGR tokens into spans. Each change emits one
/// `<span>` carrying the full current style set; a reset closes it. Tokens
/// are consumed left to right, so styles apply to the final visible text.
function applySgr(text) {
  const html = [];
  let classes = [];
  let index = 0;
  while (index < text.length) {
    if (text[index] !== "\x1b") {
      html.push(text[index]);
      index += 1;
      continue;
    }
    const seq = parseEscape(text, index);
    if (!seq) {
      break; // truncated sequence — drop the tail (defensive; pass 1 already stripped these)
    }
    index = seq.end;
    if (seq.kind !== "sgr") continue;
    let next = [...classes];
    for (const raw of (seq.params || "").split(";")) {
      if (raw) next = sgrNext(next, raw);
    }
    if (next.join(" ") === classes.join(" ")) continue; // no style change
    if (classes.length) html.push("</span>");
    classes = next;
    if (classes.length) html.push(`<span class="${classes.join(" ")}">`);
  }
  if (classes.length) html.push("</span>");
  return html.join("");
}

// Memoized SGR render (perf plan W4.6): a streaming-scoped paint re-renders
// every visible tool cell, and unchanged ANSI outputs re-ran the full
// normalize/escape/applySgr pipeline each time. Keyed on the exact input text
// (bounded, FIFO eviction) — outputs are truncation-capped upstream, so
// entries stay small.
const ANSI_MEMO_MAX = 256;
const ansiMemo = new Map();

/// Render tool output with ANSI support. Returns an HTML string (escaped,
/// span-wrapped) or null when the text carries no control sequences — the
/// caller then renders plain escaped text.
export function renderAnsiToHtml(text) {
  if (!/[\x1b\r]/.test(text)) return null;
  const hit = ansiMemo.get(text);
  if (hit !== undefined) {
    // Refresh for LRU ordering (delete + set moves the key to the tail).
    ansiMemo.delete(text);
    ansiMemo.set(text, hit);
    return hit;
  }
  const html = applySgr(normalizeCr(escapeHtml(text)));
  if (ansiMemo.size >= ANSI_MEMO_MAX) {
    ansiMemo.delete(ansiMemo.keys().next().value);
  }
  ansiMemo.set(text, html);
  return html;
}
