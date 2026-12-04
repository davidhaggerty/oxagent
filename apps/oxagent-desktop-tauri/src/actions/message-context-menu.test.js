// Message-card context menu: message
// bubbles carry data-context so right-click offers Copy (all messages) and
// Edit & resend (user messages, gated like the inline button). The copy
// handler writes the message text through the same clipboard path as the
// code-block Copy buttons.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "../render/chat.js";
import "../actions.js"; // wires contextmenu listener + delegated dispatch

const history = [
  { role: "user", content: "Why does this crash?", timestamp: "2026-08-01T00:00:00Z" },
  { role: "assistant", content: "Because the borrow checker is unhappy.", reasoning_content: "", timestamp: "2026-08-01T00:00:01Z" },
];

let clipboardSpy;

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T", message_count: 2 }];
  state.selectedSessionId = "s1";
  state.history = history;
  state.streaming = null;
  state.oxloop = null;
  state.attachments = [];
  state.contextMenu = null;
  document.querySelector("#threadContextMenu")?.remove();
  clipboardSpy = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { value: { writeText: clipboardSpy }, configurable: true });
  renderChat();
});

afterEach(() => {
  state.contextMenu = null;
  document.querySelector("#threadContextMenu")?.remove();
});

function rightClick(el) {
  el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 10, detail: 1 }));
}

function menuLabels() {
  const menu = document.querySelector("#threadContextMenu");
  return [...menu.querySelectorAll('[role="menuitem"]')].map((b) => ({ label: b.textContent, action: b.dataset.action }));
}

describe("message context menu", () => {
  it("renders bubbles with the message context attrs", () => {
    const userCard = chat.querySelector('article.message.user[data-context="message"]');
    const asstCard = chat.querySelector('article.message.assistant[data-context="message"]');
    expect(userCard).not.toBeNull();
    expect(userCard.dataset.messageIndex).toBe("0");
    expect(userCard.dataset.messageRole).toBe("user");
    expect(asstCard.dataset.messageIndex).toBe("1");
  });

  it("offers Copy + Edit & resend on a user message", () => {
    rightClick(chat.querySelector('article.message.user[data-context="message"]'));
    const items = menuLabels();
    expect(items.map((i) => i.action)).toEqual(["copy-message", "edit-message"]);
  });

  it("offers Copy only on an assistant message", () => {
    rightClick(chat.querySelector('article.message.assistant[data-context="message"]'));
    const items = menuLabels();
    expect(items.map((i) => i.action)).toEqual(["copy-message"]);
  });

  it("copy writes the message text to the clipboard", () => {
    rightClick(chat.querySelector('article.message.assistant[data-context="message"]'));
    const item = document.querySelector('#threadContextMenu [data-action="copy-message"]');
    expect(item).not.toBeNull();
    item.click();
    expect(clipboardSpy).toHaveBeenCalledWith("Because the borrow checker is unhappy.");
  });

  it("a context wrapper with no items defers to the nearest ancestor that has them (R34)", () => {
    // The assistant message's feedback strip carries data-context="message-
    // feedback" (no items) and overlays the article — a right-click there
    // would open NOTHING, shadowing the message menu one ancestor away.
    const asstCard = chat.querySelector('article.message.assistant[data-context="message"]');
    const strip = document.createElement("div");
    strip.setAttribute("data-context", "message-feedback");
    asstCard.appendChild(strip);
    rightClick(strip);
    const items = menuLabels();
    expect(items.map((i) => i.action)).toEqual(["copy-message"]);
  });

  it("a context wrapper with no items and no item-bearing ancestor opens nothing", () => {
    // The walk-up must not invent menus: a detached feedback-like wrapper
    // outside any message still answers silence.
    const orphan = document.createElement("div");
    orphan.setAttribute("data-context", "message-feedback");
    chat.appendChild(orphan);
    rightClick(orphan);
    expect(document.querySelector("#threadContextMenu")).toBeNull();
  });
});
