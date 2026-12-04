// Tests for the Feedback modal (render/feedback.js) — the desktop sibling of
// the `/feedback` slash's read + DELETE surface. The modal lists session-level entries newest-first with verbatim
// text, a hover title carrying the full instant, and a per-row Delete; the
// empty state points at `/feedback` and at the transcript thumbs so the two
// surfaces don't read as duplicates.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal } from "../test/_harness.js";
import { feedbackModal } from "./feedback.js";
import { showModal, closeModal } from "./_internal.js";

beforeEach(() => {
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

function renderedModal(entries, opts = {}) {
  feedbackModal(entries, { sessionId: "s1", ...opts });
  return modal.querySelector("#modalContent");
}

describe("feedbackModal", () => {
  it("lists entries newest-first with verbatim text and delete buttons", () => {
    const content = renderedModal([
      { id: "b", text: "/plan felt slow", created_at: "2026-08-14T09:00:00Z" },
      { id: "a", text: "the planner felt slow", created_at: "2026-08-14T08:00:00Z" },
    ]);
    expect(content.textContent).toContain("2 session entries (via /feedback)");
    const rows = content.querySelectorAll(".feedback-row");
    expect(rows.length).toBe(2);
    expect(rows[0].textContent).toContain("/plan felt slow");
    expect(rows[1].textContent).toContain("the planner felt slow");
    // Command-like text renders verbatim — no parsing.
    expect(rows[0].querySelector(".feedback-text").textContent).toBe("/plan felt slow");
    const deleteBtn = rows[0].querySelector('[data-action="delete-session-feedback"]');
    expect(deleteBtn.dataset.feedbackId).toBe("b");
    expect(deleteBtn.dataset.sessionId).toBe("s1");
  });

  it("renders the empty state pointing at /feedback and the transcript thumbs", () => {
    const content = renderedModal([]);
    expect(content.textContent).toContain("No session feedback yet");
    expect(content.textContent).toContain("/feedback <text>");
    expect(content.textContent).toContain("transcript bubbles");
  });

  it("escapes text so a malicious entry cannot inject markup", () => {
    const content = renderedModal([
      { id: "x", text: "<img src=x onerror=alert(1)>", created_at: "2026-08-14T09:00:00Z" },
    ]);
    expect(content.querySelector(".feedback-row img")).toBeNull();
    expect(content.textContent).toContain("<img src=x onerror=alert(1)>");
  });

  it("survives a null entries payload", () => {
    const content = renderedModal(null);
    expect(content.textContent).toContain("No session feedback yet");
  });

  it("keeps the full instant reachable via the row title", () => {
    const content = renderedModal([
      { id: "a", text: "note", created_at: "2026-08-14T09:00:00.000Z" },
    ]);
    const title = content.querySelector(".feedback-text").getAttribute("title");
    // The hover instant is the readable full-instant family, not raw ISO.
    expect(title).toMatch(/2026/);
    expect(title).toMatch(/Aug 14/);
    expect(title).not.toContain("T09:00:00");
  });
});

describe("message ratings section (card 44)", () => {
  it("renders rated messages with thumb label, snippet, note, and delete", () => {
    feedbackModal([], {
      sessionId: "s1",
      messageRatings: [
        { message_id: 2, rating: "positive", note: "clear and fast", created_at: "2026-08-14T09:00:00Z", updated_at: "2026-08-14T09:00:00Z" },
        { message_id: 4, rating: "negative", note: null, created_at: "2026-08-14T09:01:00Z", updated_at: "2026-08-14T09:01:00Z" },
      ],
      history: [
        { id: 2, role: "assistant", content: "Check the proxy config file for the token expiry.", timestamp: "2026-08-14T09:00:05Z" },
      ],
    });
    const content = modal.querySelector("#modalContent");
    expect(content.textContent).toContain("Message ratings");
    const rows = content.querySelectorAll('[data-context="message-rating"]');
    expect(rows.length).toBe(2);
    // Thumb icons + word labels (the icons are aria-hidden SVG; the words
    // carry the meaning for textContent).
    expect(rows[0].querySelector(".icon")).toBeTruthy();
    expect(rows[0].textContent).toContain("helpful");
    expect(rows[0].textContent).toContain("Check the proxy config file");
    expect(rows[0].textContent).toContain("clear and fast");
    expect(rows[1].textContent).toContain("not helpful");
    // Unknown message id falls back honestly.
    expect(rows[1].textContent).toContain("(message not in loaded history)");
    const del = rows[0].querySelector('[data-action="delete-message-rating"]');
    expect(del.dataset.messageId).toBe("2");
  });

  it("omits the section when there are no ratings", () => {
    feedbackModal([], { sessionId: "s1", messageRatings: [] });
    expect(modal.querySelector("#modalContent .feedback-ratings-head")).toBeNull();
  });
});
