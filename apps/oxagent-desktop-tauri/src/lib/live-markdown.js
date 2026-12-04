// Client for the live-markdown worker. Owns ONE worker for the app's
// lifetime, matches responses to requests by id, and degrades to the
// synchronous renderStreamingMarkdown (markdown-blocks.js — the same module
// the worker runs) whenever a worker can't be constructed (the test DOM, an
// old webview) or dies mid-stream.
//
// Timing contract: `onResult` fires SYNCHRONOUSLY on the inline fallback and
// asynchronously once the worker responds — callers must tolerate both. The
// result carries `mainThreadMs`, nonzero only for the inline path, so the
// streaming reducer's parse backoff stretches only for parses that actually
// blocked the main thread (worker latency never touches it).
//
// Every parse runs the incremental streaming renderer: per-cycle work tracks
// the tail past the frozen prefix, not the whole growing row.

import { renderStreamingMarkdown } from "./markdown-blocks.js";

let worker = null;
let workerFailed = false;
let nextId = 1;
const pending = new Map(); // id -> onResult

function ensureWorker() {
  if (worker || workerFailed) return worker;
  if (typeof Worker !== "function") {
    workerFailed = true;
    return null;
  }
  try {
    worker = new Worker(new URL("./markdown-live-worker.js", import.meta.url), { type: "module" });
    worker.onmessage = (event) => {
      const { id, html, state } = event.data ?? {};
      const onResult = pending.get(id);
      if (!onResult) return;
      pending.delete(id);
      onResult({ html: html ?? "", offloaded: true, mainThreadMs: 0, state: state ?? null });
    };
    worker.onerror = () => failoverToSync();
  } catch {
    worker = null;
    workerFailed = true;
  }
  return worker;
}

// A dead worker must not strand requesters: every pending callback is
// answered inline (the parse is re-run on the main thread — one last cost)
// and the module pins itself to the fallback so later requests skip the
// worker entirely. Callers re-request on their own cadence, so a moment of
// stale content is the only symptom.
function failoverToSync() {
  const stranded = [...pending.entries()];
  pending.clear();
  worker?.terminate();
  worker = null;
  workerFailed = true;
  for (const [, onResult] of stranded) {
    // The captured text lives with the caller; re-parse what we can — the
    // id-to-text mapping is worker-private, so answer with a no-op result
    // and let the caller's supersede/trailing logic re-request cleanly.
    onResult({ html: "", offloaded: false, mainThreadMs: 0, aborted: true });
  }
}

/// Parse live-streaming markdown. `onResult({ html, offloaded, mainThreadMs,
/// aborted, state })` — see the timing contract at the top of the file.
/// `aborted` marks a failover answer whose `html` is NOT a parse of the
/// request.
///
/// Every parse runs the incremental renderer (markdown-blocks.js): `opts.state`
/// carries the row's frozen-prefix bookkeeping from its last accepted parse,
/// and the parse covers only the tail past the frozen prefix — per-cycle work
/// tracks the tail instead of the whole row. A null state parses whole and
/// creates one as soon as the text grows freezable blocks; the response's
/// `state` feeds the next request.
export function parseLiveMarkdown(text, onResult, { state } = {}) {
  const source = String(text || "");
  if (!source) {
    onResult({ html: "", offloaded: false, mainThreadMs: 0, state: null });
    return;
  }
  const w = ensureWorker();
  if (!w) {
    const t0 = Date.now();
    const parsed = renderStreamingMarkdown(source, state ?? null);
    onResult({
      html: parsed.html,
      offloaded: false,
      mainThreadMs: Date.now() - t0,
      state: parsed.state,
    });
    return;
  }
  const id = nextId++;
  pending.set(id, onResult);
  w.postMessage({ id, text: source, state: state ?? null });
}

/// Test isolation: drop the worker (and any failover latch) so the next
/// parseLiveMarkdown call re-evaluates the environment.
export function resetLiveMarkdownForTest() {
  worker?.terminate();
  worker = null;
  workerFailed = false;
  pending.clear();
}
