// Fast-path contract tests for the streaming render pipeline: the chat pane's
// patch skips the transcript section's children (renderTranscript owns them —
// an unchanged transcript is skipped by patch()'s identical-HTML fast path),
// a pure delta paint patches only the last bubble row (settled rows keep node
// identity), a tail change or structural flag widens back to the full bubble
// patch, a collapsed live think row mounts no body until the operator
// expands it, and the last-row payload stays the row's inner markup (a
// summary-less outer <details> gets the browser's default "Details" caption).

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat, renderTranscript, reasoningPreviewText } from "./chat.js";
import { renderStreamingMarkdown } from "../lib/markdown-blocks.js";
import * as internal from "./_internal.js";
import { markLiveTraceOpen } from "../state/live-trace-open.js";

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.selectedSessionId = "s1";
  state.history = [];
  state.streaming = null;
  state.centerTab = "chat";
  state.viewMode = "chat";
});

const envelope = (sequence, activity) => ({
  sequence,
  session_id: "s1",
  run_id: "r1",
  activity,
});

/// A live stream with one settled reasoning phase, one sealed text segment,
/// one completed tool row, and a growing final text segment — enough row
/// variety that a fast-path regression can't hide behind a single row.
async function seededStream() {
  const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
  const s = freshStreamingState("s1");
  state.streaming = s;
  let seq = 0;
  const feed = (activity) => applyStreamActivityPayload(s, envelope(++seq, activity));
  feed({ type: "reasoning_delta", delta: "thinking", accumulated: "thinking" });
  feed({ type: "content_delta", delta: "Plan: ", accumulated: "Plan: " });
  feed({ type: "tool_started", tool_call_id: "c1", tool_name: "read", summary: "Reading README" });
  feed({ type: "tool_completed", tool_call_id: "c1", tool_name: "read", summary: "Reading README", success: true, duration_ms: 10 });
  feed({ type: "content_delta", delta: "done", accumulated: "Plan: done" });
  return { s, feed };
}

async function frozenAnswer() {
  const { s } = await seededStream();
  s.status = "streaming";
  const row = s.events.at(-1);
  row.text = "Stable prefix.\n\nSecond.\n\nThird.\n\nFourth.";
  row.streamState = renderStreamingMarkdown(row.text).state;
  renderChat();
  renderTranscript();
  renderTranscript();
  return { row, node: chat.querySelector('[data-rrow="3"]') };
}

describe("streaming render fast paths", () => {
  it("keeps settled blocks out of delta patches even when the freeze advances", async () => {
    const { row, node } = await frozenAnswer();
    const first = node.firstElementChild;
    const patch = vi.spyOn(internal, "patch");
    try {
      row.text += " **new**\n\nFifth.";
      renderTranscript();
      const dirty = node.innerHTML;
      expect(node.querySelector("strong").textContent).toBe("new");
      row.streamState = renderStreamingMarkdown(row.text, row.streamState).state;
      renderTranscript();
      expect(node.innerHTML).toBe(dirty);
      row.text += " More.";
      renderTranscript();
      expect(node.querySelectorAll("p")).toHaveLength(5);
      expect(node.lastElementChild.classList.contains("stream-caret")).toBe(true);
      expect(node.textContent).toContain("Fifth. More.");
      expect(node.firstElementChild).toBe(first);
      expect(patch.mock.calls.some(([, html]) => html.includes("Stable prefix."))).toBe(false);
    } finally {
      patch.mockRestore();
    }
  });

  it("replaces stale blocks after a snapshot and a full section paint", async () => {
    const { row, node } = await frozenAnswer();
    const original = row.text;
    row.text = "Replacement.\n\nTwo.\n\nThree.\n\nFour.";
    renderTranscript();
    expect(node.textContent).not.toContain("Stable prefix.");
    row.streamState = renderStreamingMarkdown(row.text, row.streamState).state;
    renderTranscript();
    expect(node.textContent).toContain("Replacement.");
    row.text = original;
    row.streamState = renderStreamingMarkdown(original).state;
    renderTranscript({ full: true });
    expect(node.textContent).toContain("Stable prefix.");
    renderTranscript();
    row.text += " Again.";
    renderTranscript();
    expect(node.textContent).not.toContain("Replacement.");
    expect(node.textContent).toContain("Fourth. Again.");
  });

  it("keeps formatted prefixes and evolving code fences identical to a full paint", async () => {
    const { row, node } = await frozenAnswer();
    row.text = "**First.**\n\nSecond.\n\nThird.\n\n```js\nconst n = 1;";
    row.streamState = renderStreamingMarkdown(row.text).state;
    renderTranscript();
    const first = node.querySelector("strong");
    row.text += "\nconst m = 2;\n```\n\n*Last.*";
    renderTranscript();
    const delta = node.innerHTML;
    expect(first.textContent).toBe("First.");
    expect(node.querySelector("strong")).toBe(first);
    expect(node.querySelectorAll(".code-block")).toHaveLength(1);
    expect(node.querySelector("em").textContent).toBe("Last.");
    renderTranscript({ full: true });
    expect(node.innerHTML).toBe(delta);
  });

  it("a delta paint touches only the last row — settled rows keep node identity", async () => {
    const { s, feed } = await seededStream();
    renderChat();
    // The full render's section paint leaves the fast-path memo stale; one
    // delta paint takes the full bubble patch and refreshes it.
    renderTranscript();
    const rows = () => chat.querySelectorAll("[data-rrow]");
    expect(rows().length).toBe(4);
    const settled = rows()[0];
    const before = rows()[3].textContent;

    feed({ type: "content_delta", delta: ".", accumulated: "Plan: done." });
    s.status = "streaming";
    renderTranscript();
    expect(rows().length).toBe(4);
    // Identity, not just markup: the settled reasoning row's NODE survived
    // the paint — no throwaway re-parse, no whole-bubble walk.
    expect(rows()[0]).toBe(settled);
    expect(rows()[3].textContent).not.toBe(before);
    expect(rows()[3].textContent).toContain("Plan: done.");
  });

  it("a delta paint on a live think row keeps the summary the row's direct child", async () => {
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const s = freshStreamingState("s1");
    state.streaming = s;
    let seq = 0;
    const feed = (activity) => applyStreamActivityPayload(s, envelope(++seq, activity));
    feed({ type: "reasoning_delta", delta: "figuring out", accumulated: "figuring out" });
    s.status = "reasoning";
    renderChat();
    renderTranscript();
    const rows = () => chat.querySelectorAll("[data-rrow]");
    expect(rows().length).toBe(1);
    const row = rows()[0];

    feed({ type: "reasoning_delta", delta: " the shadow quad", accumulated: "figuring out the shadow quad" });
    renderTranscript();

    // The fast path patched the row element in place. Its payload is
    // children-only (patch() diffs the root's children), so the summary must
    // be the row's DIRECT child: a payload carrying the row's own <details>
    // wrapper gets adopted as a child of the live row, leaving the outer
    // <details> summary-less — the browser then paints its default
    // "▶ Details" caption over the live label/preview until the next
    // structural paint rebuilds the row.
    expect(rows()[0]).toBe(row);
    expect(row.children[0].tagName).toBe("SUMMARY");
    expect(row.querySelectorAll("details")).toHaveLength(0);
    expect(row.querySelector("summary .rt-label").textContent).toContain("thinking…");
    expect(row.querySelector("summary .reasoning-preview").textContent).toContain("figuring out the shadow quad");
  });

  it("a tail change (usage landed) widens to the full bubble patch", async () => {
    const { s } = await seededStream();
    renderChat();
    renderTranscript();
    expect(chat.querySelector(".streaming-usage")).toBeNull();
    s.usage = { prompt: 10, completion: 5, total: 15, cached: 0, writes: 0, reasoning: 0, retries: 0 };
    renderTranscript();
    const usage = chat.querySelector(".streaming-usage");
    expect(usage).not.toBeNull();
    expect(usage.textContent).toContain("15");
  });

  it("omits a collapsed live trace's body DOM and mounts it on expand", async () => {
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const s = freshStreamingState("s1");
    state.streaming = s;
    applyStreamActivityPayload(s, envelope(1, { type: "reasoning_delta", delta: "thinking hard", accumulated: "thinking hard" }));
    s.status = "reasoning";
    renderChat();
    const trace = chat.querySelector("details.reasoning-trace");
    expect(trace).not.toBeNull();
    // Collapsed: the summary preview renders from the raw tail, the body DOM
    // stays empty — the parsed markdown of a long thought stream is the
    // expensive part and is invisible while collapsed.
    expect(trace.querySelector("summary .reasoning-preview").textContent).toContain("thinking hard");
    expect(trace.querySelector(".reasoning-body").innerHTML).toBe("");
    // Expand (actions.js records the trace key and flags the bubble) — the
    // next paint mounts the parsed body.
    markLiveTraceOpen(trace.dataset.detailsKey);
    s.rowsStructureDirty = true;
    renderChat();
    expect(trace.querySelector(".reasoning-body").textContent).toContain("thinking hard");
  });

  it("a full render that doesn't change the transcript skips the walk (node identity)", async () => {
    state.history = [
      { role: "user", content: "hello there", timestamp: "2026-09-01T00:00:00Z" },
      { role: "assistant", content: "general reply", model: "m", timestamp: "2026-09-01T00:00:01Z" },
    ];
    renderChat();
    const block = chat.querySelector('[data-tkey^="msg-"]');
    expect(block).not.toBeNull();
    // A header-only change (thread rename) re-renders the chat pane; the
    // transcript section's children are excluded from that patch, and the
    // section's own identical-HTML fast path skips — the settled block's
    // node identity survives what used to be a full transcript walk.
    state.sessions = [{ session_id: "s1", title: "Renamed" }];
    renderChat();
    expect(chat.querySelector('[data-tkey^="msg-"]')).toBe(block);
  });

  it("caps the live preview to the tail of a long trace", () => {
    expect(reasoningPreviewText("short thought")).toBe("short thought");
    const long = "x".repeat(500) + " final words";
    const preview = reasoningPreviewText(long);
    expect(preview.startsWith("…")).toBe(true);
    expect(preview.endsWith("final words")).toBe(true);
    expect(preview.length).toBeLessThanOrEqual(141);
  });
});
