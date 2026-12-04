// Web-worker entry for live markdown parsing: runs the same renderMarkdown
// the main thread uses (marked + the curated highlight.js set — the module is
// DOM-free at import scope) so a long growing segment's re-parse never blocks
// input, scroll, or paint mid-stream. The client (live-markdown.js) owns the
// synchronous fallback for environments without a worker.
//
// Every request runs the incremental streaming renderer (markdown-blocks.js):
// `state` is the frozen-prefix bookkeeping traveling with the requesting row —
// the worker stays stateless per message, so a worker restart mid-stream costs
// one full parse, never a broken cache.

import { renderStreamingMarkdown } from "./markdown-blocks.js";

self.onmessage = (event) => {
  const { id, text, state } = event.data ?? {};
  if (id == null) return;
  let html = "";
  let nextState = null;
  try {
    const parsed = renderStreamingMarkdown(String(text || ""), state ?? null);
    html = parsed.html;
    nextState = parsed.state;
  } catch {
    // A parse failure must answer, not strand the request — an empty body
    // keeps the stream painting and the next cadence tick retries (the
    // caller's trailing-edge logic owns the re-request).
    html = "";
    nextState = null;
  }
  self.postMessage({ id, html, state: nextState });
};
