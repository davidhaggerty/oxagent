// Whole-file syntax highlighting, split into per-line HTML.
//
// The naive approach — highlight each line independently — breaks multi-line
// constructs (block comments, triple-quoted strings, template literals, heredocs):
// a span opened on line N never closes, and line N+1 renders uncolored. The
// correct approach (GitHub and others) is to highlight the whole file once,
// then walk the resulting HTML splitting on `\n` while tracking the stack of
// open `<span class="hljs-…">` tags: at each newline, close the open spans,
// emit the line, then reopen them on the next line. Every line then carries
// the colors of whatever constructs it sits inside.
//
// Used by the inspector file viewer to color code with a line-number gutter.
//
// The whole-file pass is also the only place the highlight can fail at
// runtime: the desktop shell's engine (JavaScriptCore in WKWebView) throws on
// some whole-file subjects that Node and Chromium highlight fine, and the
// failure is content/size-dependent. `highlightCodeStrict` lets that throw
// reach us so we can retry on strictly smaller inputs — whole file, then
// size-bounded chunks, then single lines. Each tier colors less (a chunk
// boundary or lone line loses carried construct color) but none can throw
// into the render path, and a tier drop warns instead of failing silently
// into escaped plaintext. One subject is refused up front instead of retried:
// an over-cap file containing a line longer than a chunk cannot be protected
// by chunking (splitting a line would fabricate a line break and shift the
// gutter), so it renders escaped plaintext as the `plain-by-policy` tier.

import { highlightCodeStrict } from "./markdown.js";

// Bounded LRU on the split result, keyed on `${lang}\u0000${code}`. Re-renders
// are frequent (morphdom re-patches on every state change), and a 512 KiB file
// is expensive to re-highlight, so memoizing keeps the viewer responsive after
// the first paint.
const CACHE_MAX = 32;
const CACHE = new Map();

// Above this size the whole-file attempt is skipped entirely — a subject that
// large costs engine-internal regex work linear in the file, and the chunked
// tier has no loss the whole-file pass would avoid beyond chunk boundaries.
const WHOLE_FILE_MAX_CHARS = 128 * 1024;

// Chunk-tier size bound, exported for the tier contract tests. Bounds the
// ENGINE-facing subject (regex work scales with chars), not the chunk's line
// count — a minified file is one or two lines, so a line-count bound would
// hand highlight.js the same oversized subject the whole-file cap exists to
// avoid.
export const CHUNK_MAX_CHARS = 64 * 1024;

// A tier drop is user-visible (the file reads as uncolored) and was invisible
// before the tiers existed, which made it undebuggable. Warn once per
// language+tier; the set is capped so a pathological session can't grow it.
const warned = new Set();
function warnFallback(tier, lang, error) {
  const key = `${tier}:${lang || ""}`;
  if (warned.has(key)) return;
  if (warned.size >= 64) warned.clear();
  warned.add(key);
  console.warn(`[oxagent] highlight-lines: ${tier} fallback for ${lang || "unknown language"} (${error})`);
}

function escapeLine(line) {
  return line.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

// Highlight `source` in chunks. The bound is CHARS (~CHUNK_MAX_CHARS), not
// lines: the whole-file cap exists because engine-internal regex work scales
// with subject size, and a minified file is one or two lines — a line-count
// bound would hand highlight.js that same oversized subject as one "chunk",
// bypassing the cap by shape. Chunks split on line boundaries where the file
// HAS lines (so a normal file's chunks are exactly the old 256-line ones);
// a line longer than the bound becomes its own oversized chunk rather than
// being split mid-line, which would fabricate a line break in the output.
//
// Each chunk's highlight.js output is self-balanced HTML, so the joined string
// is safe for `splitHighlightedHtml`; a construct spanning a chunk boundary
// loses its carried color after the boundary (still correct HTML, just
// uncolored).
//
// Returns the HTML plus the WORST tier any chunk needed — a single chunk that
// fell through to per-line (or to escaped text) is what the viewer's diagnostic
// probe has to report, and averaging it away is how "the file is uncolored but
// the tier says chunked" becomes unreproducible.

function highlightChunked(source, lang) {
  const lines = source.split("\n");
  const chunks = [];
  let chunk = "";
  for (const line of lines) {
    // Flush before appending when the bound would be exceeded — an empty
    // `chunk` with an over-long line still appends (the line must land
    // somewhere), which is the deliberate oversized-chunk case above.
    if (chunk && chunk.length + line.length + 1 > CHUNK_MAX_CHARS) {
      chunks.push(chunk);
      chunk = "";
    }
    chunk = chunk ? `${chunk}\n${line}` : line;
  }
  if (chunk) chunks.push(chunk);
  let tier = "chunked";
  const html = chunks
    .map((chunk) => {
      try {
        return highlightCodeStrict(chunk, lang);
      } catch (error) {
        warnFallback("per-line", lang, error);
        tier = "per-line";
        return chunk
          .split("\n")
          .map((line) => {
            try {
              return highlightCodeStrict(line, lang);
            } catch {
              tier = "escaped";
              return escapeLine(line);
            }
          })
          .join("\n");
      }
    })
    .join("\n");
  return { html, tier };
}

/// Highlight `code` as `lang` and return an array of per-line HTML strings,
/// one per source line, with highlight.js token spans preserved across line
/// breaks. `lang` is a raw identifier (extension/name/alias); it's resolved
/// internally. An empty/whitespace input returns `[]`.
export function highlightedLines(code, lang) {
  return highlightedLinesWithReport(code, lang).lines;
}

/// [`highlightedLines`] plus the report the viewer's diagnostic probe carries:
/// the tier that actually produced these lines and how many token spans
/// survived into them. `spans` is the count in the RENDERED lines, so a
/// splitter that dropped or unwrapped spans shows up as a low number next to a
/// `whole` tier — the difference between "the highlight failed" and "the
/// highlight succeeded and the render lost it".
export function highlightedLinesWithReport(code, lang) {
  const source = String(code ?? "");
  if (!source) return { lines: [], tier: "whole", spans: 0 };
  const key = `${lang || ""}\u0000${source}`;
  const cached = CACHE.get(key);
  if (cached !== undefined) {
    CACHE.delete(key);
    CACHE.set(key, cached);
    return cached;
  }
  let html;
  let tier;
  const sourceLines = source.split("\n");
  // Reduce, not Math.max(...spread): a cap-sized file of short lines can run
  // half a million entries, past the engine's spread-arity limit.
  const longestLine = sourceLines.reduce((max, line) => (line.length > max ? line.length : max), 0);
  if (source.length > WHOLE_FILE_MAX_CHARS && longestLine > CHUNK_MAX_CHARS) {
    // Chunking cannot protect this file: a line longer than a chunk can't be
    // split (that would fabricate a line break and shift the gutter), so it
    // would reach the engine as one oversized chunk — the subject the
    // whole-file cap refuses. Render escaped plaintext and say so; the
    // distinct tier name keeps the probe honest (`escaped` alone means the
    // ENGINE threw, which is a different operator read than a policy skip).
    warnFallback(
      "plain-by-policy",
      lang,
      new Error(`${source.length} chars with a ${longestLine}-char line exceeds every highlight bound`),
    );
    const report = { lines: sourceLines.map(escapeLine), tier: "plain-by-policy", spans: 0 };
    if (CACHE.size >= CACHE_MAX) {
      const oldest = CACHE.keys().next().value;
      if (oldest !== undefined) CACHE.delete(oldest);
    }
    CACHE.set(key, report);
    return report;
  }
  if (source.length <= WHOLE_FILE_MAX_CHARS) {
    try {
      html = highlightCodeStrict(source, lang);
      tier = "whole";
    } catch (error) {
      warnFallback("chunked", lang, error);
      ({ html, tier } = highlightChunked(source, lang));
    }
  } else {
    warnFallback("chunked", lang, new Error(`${source.length} chars exceeds the whole-file cap`));
    ({ html, tier } = highlightChunked(source, lang));
  }
  let lines;
  try {
    lines = splitHighlightedHtml(html);
  } catch {
    // The splitter is plain string walking and shouldn't throw; if it ever
    // does, escaped plaintext still renders the file.
    lines = sourceLines.map(escapeLine);
    tier = "splitter-fallback";
  }
  const report = { lines, tier, spans: countTokenSpans(lines) };
  if (CACHE.size >= CACHE_MAX) {
    const oldest = CACHE.keys().next().value;
    if (oldest !== undefined) CACHE.delete(oldest);
  }
  CACHE.set(key, report);
  return report;
}

/// How many `hljs-` token spans the rendered lines carry. Counting the CLASS
/// rather than `<span` catches a span emitted without a token class (hljs
/// always emits one for a token), which is exactly the shape a broken splitter
/// or an escaping regression leaves behind.
function countTokenSpans(lines) {
  let spans = 0;
  for (const line of lines) {
    spans += (line.match(/class="hljs-/g) || []).length;
  }
  return spans;
}

/// Split a highlight.js HTML string on `\n`, reopening open spans on each line.
///
/// highlight.js emits nested `<span class="hljs-X">…</span>` tokens. A newline
/// inside a span would otherwise leak the span into the next line's gutter cell.
/// We walk the HTML, buffering characters; on `\n` we close every span that's
/// currently open (innermost first), push the buffer as a finished line, then
/// reopen those same spans (outermost first) at the start of the next buffer.
/// Each emitted line is therefore balanced and carries the colors of whatever
/// multi-line constructs it sits inside.
///
/// A trailing `\n` in the source produces no trailing empty line — the source's
/// last real line is the final array entry (matching how `text.split("\n")`
/// behaves for a non-newline-terminated string). An unclosed span at EOF
/// (shouldn't happen with hljs output, but defensively) is closed on the final
/// line so the rendered HTML is balanced.
export function splitHighlightedHtml(html) {
  const htmlStr = String(html ?? "");
  if (!htmlStr) return [];
  const lines = [];
  const openStack = []; // opening tags, in nesting order (outermost first)
  let buf = "";
  let i = 0;
  while (i < htmlStr.length) {
    const ch = htmlStr[i];
    if (ch === "<") {
      const end = htmlStr.indexOf(">", i);
      if (end === -1) { buf += htmlStr.slice(i); break; }
      const tag = htmlStr.slice(i, end + 1);
      if (tag.startsWith("</")) openStack.pop();
      else openStack.push(tag);
      buf += tag;
      i = end + 1;
      continue;
    }
    if (ch === "\n") {
      // Close open spans innermost-first so the line is balanced.
      for (let j = openStack.length - 1; j >= 0; j -= 1) buf += "</span>";
      lines.push(buf);
      buf = "";
      // Reopen outermost-first so nesting carries into the next line.
      for (let j = 0; j < openStack.length; j += 1) buf += openStack[j];
      i += 1;
      continue;
    }
    buf += ch;
    i += 1;
  }
  // After the loop: `buf` holds whatever followed the last `\n` (plus any
  // reopened spans). If the source ended with `\n`, buf is just the reopened
  // spans with no content after — drop it (the last real line is already in
  // `lines`). Otherwise close any still-open spans and emit the final line.
  if (buf === "" || (openStack.length && buf === openStack.join(""))) return lines;
  if (openStack.length) for (let j = openStack.length - 1; j >= 0; j -= 1) buf += "</span>";
  lines.push(buf);
  return lines;
}
