// Perf plan W4.2/W4.4/W4.6 guards. The transcript block memo must rebuild
// whenever an input the block builders read changes — a stale hit would
// freeze the Edit & resend / Regenerate buttons or the feedback row in an
// old state. The ANSI memo must return identical output for repeated inputs
// and stay bounded. Message rows opt into content-visibility.

import { describe, it, expect, beforeEach } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";
import { renderAnsiToHtml } from "../lib/ansi.js";

beforeEach(() => {
  state.theme = "dark";
  state.selectedSessionId = "s1";
  state.oxloop = null;
  state.streaming = null;
  state.historyLoading = false;
  state.messageFeedback = {};
  state.feedbackNoteSaved = {};
  state.history = [
    { id: 1, role: "user", content: "hello" },
    { id: 2, role: "assistant", content: "hi there" },
  ];
});

function renderTranscript() {
  renderChat();
  return chat.innerHTML;
}

describe("transcript block memo (W4.2)", () => {
  it("serves a byte-identical re-render for unchanged state", () => {
    const first = renderTranscript();
    const second = renderTranscript();
    expect(second).toBe(first);
  });

  it("rebuilds when the run-active gate flips — Edit & resend must reappear", () => {
    state.oxloop = { run_id: "r1" };
    const busy = renderTranscript();
    expect(busy).not.toContain("edit-message");

    state.oxloop = null;
    const idle = renderTranscript();
    expect(idle).toContain("edit-message");
  });

  it("rebuilds when the newest-row position moves — Regenerate must disappear", () => {
    const withRegenerate = renderTranscript();
    expect(withRegenerate).toContain("retry-stream");

    state.history.push({ id: 3, role: "user", content: "again" });
    const after = renderTranscript();
    // The assistant block (same object) is no longer the newest row, so its
    // Regenerate affordance is gone even though the block memo holds it. The
    // feedback row's own `data-message-id="2"` is not a valid probe — it stays
    // on every persisted assistant row; only Regenerate is position-gated.
    expect(after).not.toContain("message-regenerate-btn");
    expect(after).toContain("edit-message");
  });

  it("rebuilds when the feedback rating lands", () => {
    state.messageFeedback = { s1: new Map([[2, { rating: "positive", note: "" }]]) };
    const html = renderTranscript();
    expect(html).toContain('aria-pressed="true"');
  });
});

describe("ANSI memo (W4.6)", () => {
  it("returns identical output for repeated inputs", () => {
    const text = "build \x1b[32mok\x1b[0m\r\nnext";
    const first = renderAnsiToHtml(text);
    const second = renderAnsiToHtml(text);
    expect(first).not.toBeNull();
    expect(second).toBe(first);
  });

  it("stays bounded past the cap without corrupting output", () => {
    const fresh = "tail \x1b[31merr\x1b[0m";
    const once = renderAnsiToHtml(fresh);
    for (let i = 0; i < 300; i += 1) {
      renderAnsiToHtml(`filler-${i} \x1b[34mblue\x1b[0m`);
    }
    expect(renderAnsiToHtml(fresh)).toBe(once);
  });
});

describe("message-row CSS containment (W4.4)", () => {
  it("opts settled transcript rows into content-visibility", () => {
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    expect(css).toMatch(/\.message-list > \.message:not\(\.streaming\)\s*\{[^}]*content-visibility:\s*auto/);
    expect(css).toMatch(/\.message-list > \.message:not\(\.streaming\)\s*\{[^}]*contain-intrinsic-size:/);
  });

  it("leaves the live row out of the skip/render pass", () => {
    // A growing row is repainted on every delta; a row that is its own
    // skip/contain paint region re-rasterizes whole on each transition, and a
    // separately rasterized region loses subpixel antialiasing — the bubble's
    // prose flashes bolder and back ("randomly going bold then unbolding").
    // The exemption only holds if the live bubble actually carries the class
    // the selector excludes.
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    expect(css).not.toMatch(/\.message-list > \.message\s*\{[^}]*content-visibility/);

    state.streaming = {
      sessionId: "s1", status: "streaming", content: "partial", parsedContent: "<p>partial</p>",
      reasoning: "", toolTimeline: [], activeTool: null,
    };
    renderChat();
    const live = chat.querySelector(".message-list > .message.streaming");
    expect(live).not.toBeNull();
    expect(live.classList.contains("streaming")).toBe(true);
  });
});
