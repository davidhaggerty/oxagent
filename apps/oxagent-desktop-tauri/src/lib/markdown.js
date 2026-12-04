// Markdown rendering for assistant messages: marked parses GFM markdown, then
// highlight.js colors fenced code blocks. Code and table output get dedicated
// responsive surfaces before the safe HTML is returned to the transcript.
//
// Security: model output is trusted (it's the assistant's reply), but we still
// neutralize raw HTML to prevent injection through crafted output — script/
// style tags and inline event handlers are stripped from the final HTML.
//
// highlight.js loads as the core runtime plus a curated set of common
// languages (below) — not the full ~190-language bundle, which cost boot time
// and made every unknown-language fence pay an O(all-languages)
// `highlightAuto` pass. Fences in a language outside the set render as plain
// text (content preserved, no coloring). The render path stays fully
// synchronous (important for the throttled streaming re-render).
//
// The set is curated by cost, and the cost is measured: the five grammars
// added for the interface/schema languages (graphql, protobuf, objectivec,
// julia, nim) took the built bundle from 2,502.87 to 2,512.76 kB raw
// (+3.25 kB gzip, ~2 kB per grammar) — cheap enough to take when the files
// appear in real work, and worth re-measuring before adding a batch.

import { marked } from "marked";
import hljs from "highlight.js/lib/core";
import javascript from "highlight.js/lib/languages/javascript";
import typescript from "highlight.js/lib/languages/typescript";
import python from "highlight.js/lib/languages/python";
import rust from "highlight.js/lib/languages/rust";
import bash from "highlight.js/lib/languages/bash";
import json from "highlight.js/lib/languages/json";
import yaml from "highlight.js/lib/languages/yaml";
import xml from "highlight.js/lib/languages/xml";
import css from "highlight.js/lib/languages/css";
import sql from "highlight.js/lib/languages/sql";
import go from "highlight.js/lib/languages/go";
import c from "highlight.js/lib/languages/c";
import cpp from "highlight.js/lib/languages/cpp";
import java from "highlight.js/lib/languages/java";
import csharp from "highlight.js/lib/languages/csharp";
import php from "highlight.js/lib/languages/php";
import ruby from "highlight.js/lib/languages/ruby";
import swift from "highlight.js/lib/languages/swift";
import kotlin from "highlight.js/lib/languages/kotlin";
import lua from "highlight.js/lib/languages/lua";
import diff from "highlight.js/lib/languages/diff";
import markdown from "highlight.js/lib/languages/markdown";
import ini from "highlight.js/lib/languages/ini";
import dockerfile from "highlight.js/lib/languages/dockerfile";
import makefile from "highlight.js/lib/languages/makefile";
import powershell from "highlight.js/lib/languages/powershell";
import plaintext from "highlight.js/lib/languages/plaintext";
import latex from "highlight.js/lib/languages/latex";
import r from "highlight.js/lib/languages/r";
import perl from "highlight.js/lib/languages/perl";
import elixir from "highlight.js/lib/languages/elixir";
import erlang from "highlight.js/lib/languages/erlang";
import haskell from "highlight.js/lib/languages/haskell";
import clojure from "highlight.js/lib/languages/clojure";
import scala from "highlight.js/lib/languages/scala";
import dart from "highlight.js/lib/languages/dart";
import graphql from "highlight.js/lib/languages/graphql";
import protobuf from "highlight.js/lib/languages/protobuf";
import objectivec from "highlight.js/lib/languages/objectivec";
import julia from "highlight.js/lib/languages/julia";
import nim from "highlight.js/lib/languages/nim";

import { writeClipboardText } from "./clipboard-write.js";

// The registry key must be the canonical name resolveLanguage() emits —
// never the grammar module's function `.name`: those are functions, and a
// production minifier mangles function names, which registers every language
// under garbage keys (getLanguage("swift") false) while dev and the test
// suite — both unminified — stay green.
for (const [name, language] of [
  ["javascript", javascript],
  ["typescript", typescript],
  ["python", python],
  ["rust", rust],
  ["bash", bash],
  ["json", json],
  ["yaml", yaml],
  ["xml", xml],
  ["css", css],
  ["sql", sql],
  ["go", go],
  ["c", c],
  ["cpp", cpp],
  ["java", java],
  ["csharp", csharp],
  ["php", php],
  ["ruby", ruby],
  ["swift", swift],
  ["kotlin", kotlin],
  ["lua", lua],
  ["diff", diff],
  ["markdown", markdown],
  ["ini", ini],
  ["dockerfile", dockerfile],
  ["makefile", makefile],
  ["powershell", powershell],
  ["plaintext", plaintext],
  ["latex", latex],
  ["r", r],
  ["perl", perl],
  ["elixir", elixir],
  ["erlang", erlang],
  ["haskell", haskell],
  ["clojure", clojure],
  ["scala", scala],
  ["dart", dart],
  ["graphql", graphql],
  ["protobuf", protobuf],
  ["objectivec", objectivec],
  ["julia", julia],
  ["nim", nim],
]) {
  hljs.registerLanguage(name, language);
}

// GFM + line breaks. `breaks: true` turns single newlines into <br>, matching
// how chat clients render (a hard return in the composer should look like a
// line break). No sanitizer plugin (marked dropped its built-in one) — we
// post-process the HTML to strip dangerous constructs instead.
marked.setOptions({
  gfm: true,
  breaks: true,
});

// Language aliases → canonical highlight.js name. Catches `js`, `ts`, `py`,
// `sh`, `yml`, `rs`, etc. before they reach highlight.js. The markup-framework
// names (`vue`/`svelte`/`astro`/`html`) alias to `xml`: the gateway's file
// viewer surfaces them with a language badge, so best-effort tag/attribute
// coloring beats plaintext, and xml is the closest conservative grammar.
const LANG_ALIASES = {
  js: "javascript", ts: "typescript", py: "python", sh: "bash", shell: "bash",
  yml: "yaml", rs: "rust", cs: "csharp", cc: "cpp", cxx: "cpp",
  text: "plaintext", txt: "plaintext", dockerfile: "dockerfile",
  html: "xml", htm: "xml", vue: "xml", svelte: "xml", astro: "xml",
  jsx: "javascript", javascriptreact: "javascript",
  tsx: "typescript", typescriptreact: "typescript",
  // The gateway's explorer answers `toml` and `patch` for those files, and
  // highlight.js ships no toml grammar: the ini family carries the same
  // key/value shape. `patch` is a diff by construction.
  toml: "ini", patch: "diff",
  // Fence labels a model writes for the interface/schema languages (the
  // explorer answers the canonical names directly, so these are the alias half).
  proto: "protobuf", gql: "graphql",
  objc: "objectivec", "objective-c": "objectivec", jl: "julia",
};

function resolveLanguage(raw) {
  if (!raw) return null;
  const lower = raw.trim().toLowerCase();
  return LANG_ALIASES[lower] || lower;
}

/// Render markdown to safe HTML. Returns an HTML string (no DOM).
///
/// Each fenced code block is wrapped in a `.code-block` surface with a header
/// row: the language label (left) and a copy button (right). The copy button
/// carries the raw code in `data-code` (URI-encoded) so the click handler can
/// write it to the clipboard without re-extracting from the DOM.
///
/// Safe for streaming: marked handles partial fences gracefully — an unclosed
/// ``` renders its content as plain text until the closing fence arrives, so
/// mid-stream re-parses never produce broken HTML.
///
/// Results are memoized in a bounded LRU. Two key modes:
///   - `key` (preferred from the transcript): a stable per-message identity
///     (message id + revision). The entry stores the source text and is valid
///     only while the text matches — an edited message invalidates its own
///     entry without evicting anything else. Keys stay small regardless of
///     message size.
///   - no `key`: keyed on the full input text (legacy callers — modals,
///     the inspector, the approval plan body).
/// A re-render of an unchanged transcript (the common case during streaming
/// and background refresh) hits the cache and skips the marked parse + regex
/// passes + highlight work entirely — O(1) per cached message instead of
/// O(parse). The cache caps at `MARKDOWN_CACHE_MAX` entries (oldest evicted)
/// — sized to cover long threads so a streaming repaint doesn't re-parse the
/// head of a 1000-message transcript. The streaming live bubble bypasses the
/// cache (pass `{ cache: false }`) since its content changes every token —
/// caching throwaway partials would evict the cached renderings of
/// already-persisted messages, defeating the cache for the transcript.
export function renderMarkdown(text, { cache = true, key = null } = {}) {
  if (!text || !text.trim()) return "";

  if (cache) {
    const cached = MARKDOWN_CACHE.get(cacheKeyFor(key, text));
    if (cached !== undefined) {
      const hit = key !== null ? cached.text === text : true;
      if (hit) {
        // Move to end so LRU eviction keeps the most-recently-used entries.
        MARKDOWN_CACHE.delete(cacheKeyFor(key, text));
        MARKDOWN_CACHE.set(cacheKeyFor(key, text), cached);
        return cached.html;
      }
    }
  }

  let html;
  try {
    html = marked.parse(text);
  } catch {
    // If marked chokes (shouldn't on normal input), fall back to escaped text
    // so we never show raw markdown or a broken render. Not cached — a retry
    // with the same input would hit the same fall back anyway, and caching an
    // esc() result would skip the code-block wrapping on a later successful parse.
    return esc(text);
  }

  html = decorateMarkdownHtml(html);
  html = sanitizeMarkdownHtml(html);

  // Bounded LRU: evict the oldest entry before inserting when at capacity.
  // Skipped for uncached callers (the streaming bubble) so transient partials
  // don't churn the cache and evict persisted-message renderings.
  if (cache) {
    if (MARKDOWN_CACHE.size >= MARKDOWN_CACHE_MAX) {
      const oldest = MARKDOWN_CACHE.keys().next().value;
      if (oldest !== undefined) MARKDOWN_CACHE.delete(oldest);
    }
    MARKDOWN_CACHE.set(cacheKeyFor(key, text), key !== null ? { text, html } : { html });
  }
  return html;
}

function cacheKeyFor(key, text) {
  return key !== null ? `k:${key}` : `t:${text}`;
}

// Add the application surfaces that plain browser HTML does not provide.
// `marked` emits a real <table> for GFM table syntax; the wrapper supplies a
// bounded horizontal scroll region so wide model output cannot widen the chat.
function decorateMarkdownHtml(html) {
  let decorated = html.replace(
    /<pre><code(?:\s+class="(?:language-|hljs\s+)([^"]*)")?>([\s\S]*?)<\/code><\/pre>/g,
    (_match, language, code) => wrapCodeBlock(language, code),
  );
  decorated = decorated.replace(
    /<table(?:\s[^>]*)?>[\s\S]*?<\/table>/gi,
    (table) => `<div class="markdown-table-scroll" role="region" `
      + `aria-label="Scrollable table" tabindex="0">${table}</div>`,
  );
  decorated = tagWorkspacePaths(decorated);
  return decorated;
}

/// A workspace path written in prose is the thing an operator most wants to
/// click — the transcript names files constantly, and inline code is otherwise
/// inert text. Tag the span so the delegated dispatcher can reveal it
/// (`actions/links.js` resolves and validates the path against the session
/// workspace, so a model-authored absolute path outside it is refused rather
/// than opened). Deliberately narrow: one token, a directory separator, and a
/// filename extension, with no character that reads as shell or markup — a
/// command like `cargo test` or a bare `foo/bar` stays plain text.
const PATH_SPAN = /<pre[\s\S]*?<\/pre>|<code>([^<\n]{3,300})<\/code>/g;
const NOT_A_PATH = /[\s<>"'`$|;&(){}*?=]/;

function looksLikeWorkspacePath(text) {
  if (!text.includes("/")) return false;
  if (NOT_A_PATH.test(text)) return false;
  if (/^(?:https?|mailto|tel|ftp):/i.test(text)) return false;
  if (/(?:^|\/)\.\.(?:\/|$)/.test(text)) return false;
  return /\.[A-Za-z0-9]{1,8}$/.test(text);
}

function tagWorkspacePaths(html) {
  return html.replace(PATH_SPAN, (match, text) => {
    if (!text || !looksLikeWorkspacePath(text)) return match;
    return `<code><button type="button" class="path-link" title="Reveal ${text} in the file manager"`
      + ` data-action="reveal-file-path" data-path="${text}">${text}</button></code>`;
  });
}

function sanitizeMarkdownHtml(html) {
  let sanitized = html.replace(/<script[\s\S]*?<\/script>/gi, "");
  sanitized = sanitized.replace(/<style[\s\S]*?<\/style>/gi, "");
  // The pair strips above only match balanced tags. An UNPAIRED open tag of a
  // raw-text element (`<style>` with no closing tag, from model output that
  // mentions CSS or script in prose) survives sanitization and, once inserted,
  // flips the HTML parser into raw-text mode: every sibling after it — the
  // rest of the transcript, the composer form — silently renders as tag text
  // until a closing tag happens to appear. Escape the leftovers so they show
  // as visible text instead of structuring the document.
  sanitized = sanitized.replace(
    /<\/?(?:style|script|textarea|title|xmp|iframe|noembed|noframes|noscript|plaintext)\b[^>]*>/gi,
    (match) => esc(match),
  );
  // Inline event handlers run without a <script> tag, so an `<img onerror=…>`
  // a model echoed out of a fetched page executes in this app's own origin.
  // Every spelling of the attribute has to go: the value may be double-quoted,
  // single-quoted, or bare, `=` may be spaced, and `/` separates attributes as
  // readily as whitespace does for the HTML parser. Matching only the
  // double-quoted form (the earlier rule) left `onerror='…'` and
  // `onerror=alert(1)` intact. The alternation is backreference-free for the
  // same reason as `neutralizeDangerousUrls`: a `(['"])…\1` capture drops
  // JavaScriptCore onto its non-JIT interpreter, and this runs on every
  // uncached parse.
  sanitized = sanitized.replace(
    /[\s/]on\w+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi,
    "",
  );
  sanitized = neutralizeDangerousUrls(sanitized);
  // External links open outside the app: the webview IS the app shell, so a
  // same-document navigation to a model-emitted URL would tear the whole UI
  // down (or die silently against the navigation policy). Absolute http(s)
  // links get the standard external contract — about.js's GitHub link is the
  // in-app precedent. Sanitized `href="#"` fallbacks and non-web schemes
  // (mailto:, relative fragments) stay untouched.
  sanitized = sanitized.replace(/<a\b([^>]*)>/gi, (match, attrs) => {
    if (!/(?:^|\s)href="(https?:\/\/[^"]*)"/i.test(attrs)) return match;
    if (attrs.includes("target=")) return match;
    return `<a${attrs} target="_blank" rel="noopener noreferrer">`;
  });
  return sanitized;
}

// Neutralize dangerous URL schemes in href/src/xlink:href attributes so a
// crafted `javascript:`/`data:`/`vbscript:` link can't execute in a Tauri
// webview on click. Model output is trusted, but skill bodies are imported
// from arbitrary project directories — the markdown renderer serves both, so
// the sanitizer runs on every render (a no-op on the trusted path).
//
// A dangerous URL is replaced by `href="#"` (the element stays visible and
// focusable; a click resolves to the page, never to script) and the original
// value is dropped entirely — keeping it even in a data-* attribute leaves the
// executable string in the rendered HTML.
const SAFE_URL_SCHEMES = new Set(["http", "https", "mailto", "tel", "ftp"]);
const SCHEME = /^([a-z][a-z0-9+.-]*):/i;
// Raster data:image URIs are rendered as image bytes, never executed — the app
// advertises an "Inline images" provider setting, so model output may carry
// data:image/png;base64,… in <img src>. Text/SVG/other data: URIs stay blocked
// (SVG can embed script when loaded as a document, not as <img> image data —
// but we err on the safe side and only allow the raster types).
const DATA_IMG_RE = /^data:image\/(?:png|jpe?g|gif|webp);/i;
// Backreference-free by construction: a `(['"])[^'"]*\1` capture match forces
// JavaScriptCore onto its non-JIT Yarr interpreter, and on a long unquoted
// stretch between quotes the backtracking is quadratic — the sanitizer runs on
// EVERY uncached parse (each streaming-bubble re-parse), where that cost froze
// the whole UI. The alternation form quotes each terminator literally, so the
// engine JITs it; matched strings are identical for well-formed attributes.
function neutralizeDangerousUrls(html) {
  return html.replace(/\s(?:href|src|xlink:href)=(?:"([^"]*)"|'([^']*)')/gi, (match, dq, sq) => {
    const url = dq !== undefined ? dq : sq;
    const scheme = SCHEME.exec(url.trim())?.[1]?.toLowerCase();
    // No scheme (relative path/fragment), a known-safe scheme, or a raster
    // inline image → keep.
    if (!scheme || SAFE_URL_SCHEMES.has(scheme) || DATA_IMG_RE.test(url.trim())) return match;
    return ` href="#"`;
  });
}

// LRU cache of rendered HTML. Map preserves insertion order, so
// `keys().next()` is the oldest entry. Entries are `{ html }` for text-keyed
// (legacy) callers and `{ text, html }` for keyed (transcript) callers; the
// prefix on the cache key keeps the two modes from colliding. Size capped at
// MARKDOWN_CACHE_MAX — large enough that a long thread's messages all stay
// cached across streaming repaints (the thrash a 256-entry cap caused on
// 500+ message threads re-parsed the head of the transcript per paint).
const MARKDOWN_CACHE_MAX = 1024;
const MARKDOWN_CACHE = new Map();

/// Test-only introspection: the current cache entry count. Lets the cache-bypass
/// tests assert that streaming partials (rendered with `cache: false })` don't
/// churn the cache and evict persisted-message renderings.
export function getCacheSize() {
  return MARKDOWN_CACHE.size;
}

// Raw tool-call argument dumps (`{"args": ["commit", "-m", "…"]}` pretty-printed
// across dozens of lines) wall off the transcript as giant fenced blocks — they
// collapse behind a <details> summary instead. Detection is conservative: the
// block must JSON-parse (or, past the parse cap, sniff as envelope JSON) into an
// object whose keys are all tool-envelope keys AND carry an arguments slot.
// Prose, logs, and ordinary JSON payloads stay untouched.
const ARG_DUMP_KEYS = new Set(["name", "tool", "args", "arguments", "input", "parameters", "command"]);
const ARG_DUMP_SLOTS = ["args", "arguments", "input", "parameters"];
const ARG_DUMP_PARSE_CAP = 64_000;
const ARG_DUMP_MIN_LINES = 3;
const ARG_DUMP_MIN_CHARS = 160;

// Stable per-content key so patch()'s user-toggle tracker restores the open
// state across repaints (same contract as data-details-key in the render layer;
// emitted directly here to keep lib/ free of render/ imports).
function argDumpStateKey(text) {
  let h = 5381;
  for (let i = 0; i < text.length; i++) h = ((h << 5) + h + text.charCodeAt(i)) | 0;
  return `arg-dump:${(h >>> 0).toString(36)}`;
}

function argDumpBlock(rawCode) {
  const trimmed = rawCode.trim();
  if (!trimmed.startsWith("{") || !trimmed.endsWith("}")) return null;
  const lines = trimmed.split("\n").length;
  if (lines < ARG_DUMP_MIN_LINES && trimmed.length < ARG_DUMP_MIN_CHARS) return null;
  if (trimmed.length <= ARG_DUMP_PARSE_CAP) {
    let parsed;
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      return null;
    }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
    const keys = Object.keys(parsed);
    if (!keys.length || !keys.every((k) => ARG_DUMP_KEYS.has(k))) return null;
    if (!ARG_DUMP_SLOTS.some((slot) => slot in parsed)) return null;
  } else {
    // Giant block: JSON.parse on the main thread per repaint would be its own
    // freeze vector — a leading `{"` with an envelope key in the head is close
    // enough to justify the collapse.
    const head = trimmed.slice(0, 200);
    if (!/^\{\s*"/.test(head) || !ARG_DUMP_SLOTS.some((slot) => head.includes(`"${slot}"`))) return null;
  }
  return { lines, key: argDumpStateKey(trimmed) };
}

function wrapCodeBlock(rawLang, encodedCode) {
  const lang = resolveLanguage(rawLang) || "text";
  const rawCode = decodeHtmlEntities(encodedCode);
  const highlighted = highlightCode(rawCode, lang, { maxChars: HLJS_TIER_CAP_CHARS });

  const langLabel = lang === "plaintext" || lang === "text" ? "text" : lang;
  const dataCode = encodeURIComponent(rawCode);

  const block = `<div class="code-block">
    <div class="code-block-header">
      <span class="code-lang">${esc(langLabel)}</span>
      <button class="code-copy-btn" type="button" data-action="copy-code" data-code="${dataCode}" title="Copy code">Copy</button>
    </div>
    <pre><code class="hljs language-${esc(lang)}">${highlighted}</code></pre>
  </div>`;

  const dump = argDumpBlock(rawCode);
  if (!dump) return block;
  const noun = dump.lines === 1 ? "line" : "lines";
  return `<details class="arg-dump" data-details-key="${esc(dump.key)}"><summary>Raw tool-call arguments · ${dump.lines} ${noun}</summary>${block}</details>`;
}

/// Highlight a raw code string to HTML using highlight.js. Shared by the chat
/// code-block surface (via wrapCodeBlock) and the inspector file viewer.
///
/// Returns an HTML string of `<span class="hljs-…">` tokens. Plaintext/text
/// short-circuits to escaped text (no coloring). A language in the registered
/// set (see the import block) uses `hljs.highlight`; anything else ALSO
/// degrades to escaped text — `highlightAuto` ran auto-detect across every
/// registered language per cache miss, and with the full bundle that was an
/// O(~190 languages) scan. Any error degrades to escaped text so a bad input
/// never throws into the render path.
///
/// `opts.maxChars` is the highlight tier cap: a fence past it renders its
/// first `maxChars` characters through highlight.js, then a visible boundary
/// marker, then the rest as escaped plaintext (content preserved, copy button
/// intact — the copy payload is always the full source). ONE ladder serves
/// every caller: live and persisted pass the same cap, so a fence renders
/// identically while streaming and after persistence, and the tier boundary is
/// visible where the color stops. The cap is what keeps multi-hundred-KB
/// tool-output fences out of the render path: several registered grammars
/// (bash notably) carry backreferences, so highlighting such a fence whole
/// forced the regex engine into interpreted backtracking and froze the UI.
///
/// `lang` is expected to already be resolved (canonical highlight.js name);
/// callers feeding a raw extension/name should pass it through
/// `resolveLanguage()` first (exported below).
///
/// `highlightCodeStrict` is the throwing variant: an engine-level failure
/// (JavaScriptCore rejects some whole-file subjects that V8 highlights fine)
/// propagates to the caller so it can retry on smaller inputs. `highlightCode`
/// is the safe shell around it — any error degrades to escaped text so a bad
/// input never throws into the render path.
export function highlightCodeStrict(code, lang, { maxChars = null } = {}) {
  const resolved = resolveLanguage(lang) || "text";
  const source = String(code ?? "");
  if (resolved === "plaintext" || resolved === "text") {
    return esc(source);
  }
  if (maxChars != null && source.length > maxChars) {
    return highlightCappedPrefix(source, resolved, maxChars);
  }
  if (hljs.getLanguage(resolved)) {
    return hljs.highlight(source, { language: resolved, ignoreIllegals: true }).value;
  }
  return esc(source);
}

export function highlightCode(code, lang, opts) {
  const source = String(code ?? "");
  try {
    return highlightCodeStrict(code, lang, opts);
  } catch {
    return esc(source);
  }
}

// Tier-2 fence (over the cap): the prefix goes through highlight.js, a visible
// boundary marker marks the cut, the tail stays escaped plaintext. The prefix
// highlight is memoized on `lang + prefix`: once a fence crosses the cap its
// prefix is byte-stable, so the streaming re-parse per delta pays only the
// tail's escaping — one hljs pass per (lang, prefix), not per paint. A prefix
// parse can still throw (the engine-level failure above); the `highlightCode`
// shell then degrades the whole fence to escaped text, as for any error.
const CAP_PREFIX_CACHE_MAX = 8;
const capPrefixCache = new Map();

function highlightCappedPrefix(source, resolved, maxChars) {
  const prefix = source.slice(0, maxChars);
  const key = `${resolved}\u0000${prefix}`;
  let prefixHtml = capPrefixCache.get(key);
  if (prefixHtml === undefined) {
    prefixHtml = hljs.getLanguage(resolved)
      ? hljs.highlight(prefix, { language: resolved, ignoreIllegals: true }).value
      : esc(prefix);
    if (capPrefixCache.size >= CAP_PREFIX_CACHE_MAX) {
      capPrefixCache.delete(capPrefixCache.keys().next().value);
    }
    capPrefixCache.set(key, prefixHtml);
  }
  const boundary = `<span class="code-cap-mark" role="separator" `
    + `aria-label="Highlighting capped after ${maxChars.toLocaleString("en-US")} characters"></span>`;
  return `${prefixHtml}${boundary}${esc(source.slice(maxChars))}`;
}

// Fence length past which highlighting runs on the prefix only (the tail
// renders as escaped plaintext under a visible boundary marker). Sized far
// above any fence a human reads colored, far below the MB-scale tool outputs
// that made whole-fence highlighting quadratic.
const HLJS_TIER_CAP_CHARS = 20_000;

/// Resolve a raw language identifier (extension, alias, or name) to highlight.js's
/// canonical name. Exported so the file viewer can derive a language from a path
/// extension using the same alias map the chat code-block path uses.
export function resolveLanguageForHighlight(raw) {
  return resolveLanguage(raw);
}

function decodeHtmlEntities(str) {
  // marked HTML-escapes code block content; we decode it back so highlight.js
  // sees the raw characters (it does its own escaping in output). String
  // replaces, not a detached <textarea> per code block — the DOM-node decode
  // allocated an element for every block on every cache miss. `&amp;` decodes
  // LAST so a double-escaped `&amp;lt;` still yields the literal text `&lt;`
  // (the same value the textarea decode produced).
  if (!str.includes("&")) return str;
  return str
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, "&");
}

function esc(str) {
  return String(str ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

/// Write the code from a copy button to the clipboard and flash "Copied"
/// feedback. Returns true if the copy succeeded.
///
/// During an active stream the transcript re-renders at ~12Hz via morphdom,
/// which reverts any direct text-node mutation ("Copied" → "Copy") within one
/// tick (~80ms). To keep the feedback visible for the full 1.5s window even
/// while streaming, we re-apply the "Copied" label + class on every animation
/// frame until the window closes — the rAF loop runs faster (~60Hz) than the
/// render revert, so the user always sees "Copied". The loop self-cancels when
/// the button leaves the DOM or the TTL expires.
export async function copyCodeFromButton(button) {
  const encoded = button?.dataset?.code;
  if (!encoded) return false;
  let code;
  try {
    code = decodeURIComponent(encoded);
  } catch {
    return false;
  }
  if (!(await writeClipboardText(code))) return false;
  flashCopied(button);
  return true;
}

/// Apply and sustain the "Copied" feedback on a button for 1.5s, surviving
/// morphdom re-renders. Exported so tests can drive it without the clipboard.
export function flashCopied(button) {
  if (!button) return;
  const until = Date.now() + 1500;
  const apply = () => {
    if (!button.isConnected || Date.now() > until) return;
    button.textContent = "Copied";
    button.classList.add("copied");
    requestAnimationFrame(apply);
  };
  apply();
  // Fallback clear after the window in case rAF is throttled (background tab).
  setTimeout(() => {
    if (button.isConnected) {
      button.textContent = "Copy";
      button.classList.remove("copied");
    }
  }, 1600);
}
