// Tests for the live-markdown client: the synchronous inline fallback (no
// Worker in the test DOM — also the old-webview path), the offloaded worker
// path (a stubbed Worker), and the failover contract when the worker dies
// with a request in flight.

import { describe, it, expect, afterEach } from "vitest";
import { parseLiveMarkdown, resetLiveMarkdownForTest } from "./live-markdown.js";
import { renderMarkdown } from "./markdown.js";

afterEach(() => {
  delete global.Worker;
  resetLiveMarkdownForTest();
});

describe("live markdown client", () => {
  it("falls back to the inline parse (synchronous) when no Worker exists", () => {
    expect(typeof Worker).not.toBe("function");
    let result = null;
    parseLiveMarkdown("**bold** and `code`", (r) => { result = r; });
    // Synchronous by contract — the reducer's fallback mode keeps the
    // pre-worker observable behavior (a delta's parse lands before the
    // test's next statement).
    expect(result).not.toBeNull();
    expect(result.offloaded).toBe(false);
    expect(result.aborted).toBeUndefined();
    expect(result.html).toBe(renderMarkdown("**bold** and `code`", { cache: false }));
    expect(result.html).toContain("<strong>bold</strong>");
  });

  it("parses empty input to empty html without touching the worker", () => {
    let result = null;
    parseLiveMarkdown("", (r) => { result = r; });
    expect(result).toEqual({ html: "", offloaded: false, mainThreadMs: 0, state: null });
  });

  it("offloads to the worker when one is constructible", async () => {
    class StubWorker {
      constructor(url, opts) {
        this.url = url;
        this.opts = opts;
      }
      postMessage(msg) {
        queueMicrotask(() => this.onmessage({ data: { id: msg.id, html: `<p>W:${msg.text}</p>` } }));
      }
      terminate() {}
    }
    global.Worker = StubWorker;
    const result = await new Promise((resolve) => {
      parseLiveMarkdown("payload", resolve);
    });
    expect(result.offloaded).toBe(true);
    expect(result.mainThreadMs).toBe(0);
    expect(result.html).toBe("<p>W:payload</p>");
  });

  it("fails over to aborted answers when the worker errors mid-request", async () => {
    class DeadWorker {
      constructor() {}
      postMessage() {
        // The request never gets answered; the error event strands it.
        queueMicrotask(() => this.onerror(new Error("boom")));
      }
      terminate() {}
    }
    global.Worker = DeadWorker;
    const result = await new Promise((resolve) => {
      parseLiveMarkdown("payload", resolve);
    });
    expect(result.aborted).toBe(true);
    expect(result.offloaded).toBe(false);
    // The module is pinned to the fallback: the next call answers inline.
    let inline = null;
    parseLiveMarkdown("**ok**", (r) => { inline = r; });
    expect(inline.offloaded).toBe(false);
    expect(inline.aborted).toBeUndefined();
    expect(inline.html).toContain("<strong>ok</strong>");
  });
});
