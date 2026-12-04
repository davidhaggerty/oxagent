// Tests for the Markdown transcript export (render/markdown-export.js): the
// document structure (title + export line, one section per message with the
// content in a fenced block), tool messages as blockquotes, attachments
// noted, and a null/empty history surviving.

import { describe, it, expect, vi } from "vitest";
import { transcriptToMarkdown } from "./markdown-export.js";

const HISTORY = [
  { id: 1, role: "user", content: "How do I fix the 401?", timestamp: "2026-08-14T09:00:00Z" },
  { id: 2, role: "assistant", content: "Check the proxy config.", timestamp: "2026-08-14T09:00:05Z" },
  {
    id: 3,
    role: "tool",
    tool_call_id: "call-1",
    tool_results: [{ tool_name: "read", output: "file contents" }],
    content: "file contents",
    timestamp: "2026-08-14T09:00:06Z",
  },
  {
    id: 4,
    role: "user",
    content: "Thanks!",
    timestamp: "2026-08-14T09:00:10Z",
    attachments: [{ name: "auth.rs", path: "/ws/auth.rs" }],
  },
];

describe("transcriptToMarkdown", () => {
  it("renders the title, export line, and one section per message", () => {
    const md = transcriptToMarkdown(HISTORY, { title: "Auth fixes", exportedAt: new Date("2026-08-14T10:00:00Z") });
    expect(md).toContain("# Auth fixes");
    expect(md).toContain("_Exported 2026-08-14T10:00:00.000Z · 4 messages_");
    expect(md).toContain("### user");
    expect(md).toContain("### assistant");
    // Content rides in fenced blocks so it stays verbatim.
    expect(md).toContain("```\nCheck the proxy config.\n```");
  });

  it("renders tool messages as blockquotes with the tool name", () => {
    const md = transcriptToMarkdown(HISTORY);
    expect(md).toContain("> **read**");
    expect(md).toContain("> file contents");
    expect(md).not.toContain("### tool");
  });

  it("notes attachments on the message", () => {
    const md = transcriptToMarkdown(HISTORY);
    expect(md).toContain("_attachments: auth.rs_");
  });

  it("survives an empty or null history", () => {
    const md = transcriptToMarkdown([], { title: "Empty" });
    expect(md).toContain("# Empty");
    expect(md).toContain("0 messages");
    const md2 = transcriptToMarkdown(null, { title: "Empty" });
    expect(md2).toContain("0 messages");
  });

  it("escapes fenced-block delimiters inside content", () => {
    const md = transcriptToMarkdown([
      { id: 1, role: "assistant", content: "use ```code``` here", timestamp: "2026-08-14T09:00:00Z" },
    ]);
    expect(md).toContain("use \\`\\`\\`code\\`\\`\\` here");
  });
});

describe("message ratings appendix (card 54)", () => {
  it("appends a Feedback section with thumbs, snippets, and notes", () => {
    const md = transcriptToMarkdown(HISTORY, {
      title: "Auth fixes",
      messageRatings: [
        { message_id: 2, rating: "positive", note: "clear and fast" },
        { message_id: 99, rating: "negative", note: null },
      ],
    });
    expect(md).toContain("## Feedback");
    expect(md).toContain("(helpful) Check the proxy config. — clear and fast");
    expect(md).toContain("(not helpful) message 99");
  });

  it("omits the section when there are no ratings", () => {
    const md = transcriptToMarkdown(HISTORY, { title: "Auth fixes", messageRatings: [] });
    expect(md).not.toContain("## Feedback");
  });
});

describe("copy-transcript-markdown action (card 73)", () => {
  it("copies the rendered transcript to the clipboard", async () => {
    const { state, invokeMock } = await import("../test/_harness.js");
    const { clicks } = await import("../actions/sessions.js");
    state.selectedSessionId = "s1";
    state.sessions = [{ session_id: "s1", title: "Auth fixes" }];
    state.history = HISTORY;
    state.messageFeedback = { s1: new Map([[2, { message_id: 2, rating: "positive" }]]) };
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    await clicks["copy-transcript-markdown"]({ target: { dataset: {} } });
    expect(writeText).toHaveBeenCalledTimes(1);
    const copied = writeText.mock.calls[0][0];
    expect(copied).toContain("# Auth fixes");
    expect(copied).toContain("## Feedback");
    expect(copied).toContain("(helpful) Check the proxy config.");
  });
});
