// Tests for focus management in showModal/closeModal and renderContextMenu —
// the WAI-ARIA dialog/menu pattern: focus moves into the overlay on open and
// returns to the trigger on close.
//
// What we verify:
//   - closeModal restores focus to the element that had focus before showModal.
//   - Re-rendering an open modal's body moves focus to the first focusable
//     control (e.g. after async data loads), instead of leaving it on <body>.
//   - renderContextMenu focuses the first menu item on open.
//   - renderContextMenu restores focus to the triggering card on close.
//
// Setup note: the test harness owns the #modal/#modalContent nodes (captured by
// state.js at import), so we never reset document.body.innerHTML wholesale —
// that would detach the nodes showModal/closeModal write to. We append our
// trigger elements to body and clean them up per-test instead.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state, modal } from "../test/_harness.js";
import { showModal, closeModal, renderContextMenu } from "./_internal.js";

beforeEach(() => {
  if (modal.open) modal.close();
  state.contextMenu = null;
  // Re-run the close path with no menu set so any module-level trigger from a
  // prior test is cleared before the next one asserts.
  renderContextMenu();
  // Append a fresh opener button + context-card; removed after each test so
  // they don't accumulate or leak across files.
  document.body.insertAdjacentHTML(
    "beforeend",
    `<button id="open-btn">Open</button><div id="ctx-card" data-context="thread">card</div>`
  );
});

afterEach(() => {
  document.querySelector("#open-btn")?.remove();
  document.querySelector("#ctx-card")?.remove();
  if (modal.open) modal.close();
});

describe("modal focus management", () => {
  it("restores focus to the opener when the modal closes", () => {
    const opener = document.querySelector("#open-btn");
    opener.focus();
    expect(document.activeElement).toBe(opener);

    showModal(`<input id="field" />`);
    expect(document.activeElement.id).toBe("field");

    closeModal();
    expect(document.activeElement).toBe(opener);
  });

  it("moves focus to the first focusable control on a fresh open", () => {
    showModal(`<input id="first-input" /><input id="second-input" />`);
    expect(document.activeElement.id).toBe("first-input");
  });

  it("re-seats focus on re-render when a modal control was focused", () => {
    showModal(`<button id="b1">One</button><button id="b2">Two</button>`);
    // The user just clicked a control inside the open modal…
    document.querySelector("#b2").focus();
    expect(document.activeElement.id).toBe("b2");
    // …then the modal re-renders (async content swap after a data load). The
    // swap destroys the focused node; a non-text control gets re-seated to the
    // new content's first focusable so the dialog focus contract survives.
    showModal(`<button id="b1">One</button><button id="b2">Two</button><button id="close">×</button>`);
    expect(document.activeElement.id).toBe("b1");
  });

  it("does not yank focus when a text control was focused before a re-render", () => {
    showModal(`<input id="field" />`);
    document.querySelector("#field").focus();
    // A swap mid-typing must not re-seat focus to the header's close button —
    // the caret concern that motivated the original no-reseat behavior.
    showModal(`<input id="field" /><button id="close">×</button>`);
    expect(document.activeElement).not.toBe(document.querySelector("#close"));
  });

  it("focuses the first button when only buttons are present", () => {
    showModal(`<button id="b1">One</button><button id="b2">Two</button>`);
    expect(document.activeElement.id).toBe("b1");
  });
});

describe("context menu focus management", () => {
  it("focuses the first menu item on open and restores focus on close", () => {
    const card = document.querySelector("#ctx-card");
    card.focus();
    expect(document.activeElement).toBe(card);

    state.contextMenu = {
      kind: "thread",
      x: 10,
      y: 10,
      items: [
        { action: "rename-session", label: "Rename" },
        { action: "delete-session", label: "Delete", danger: true },
      ],
      trigger: card,
    };
    renderContextMenu();

    const menu = document.querySelector("#threadContextMenu");
    expect(menu).not.toBeNull();
    const firstItem = menu.querySelector("button");
    expect(document.activeElement).toBe(firstItem);

    // Close: focus returns to the card.
    state.contextMenu = null;
    renderContextMenu();
    expect(document.activeElement).toBe(card);
  });

  it("clears the menu element from the DOM on close", () => {
    state.contextMenu = {
      kind: "thread",
      x: 10,
      y: 10,
      items: [{ action: "rename-session", label: "Rename" }],
      trigger: document.querySelector("#ctx-card"),
    };
    renderContextMenu();
    expect(document.querySelector("#threadContextMenu")).not.toBeNull();

    state.contextMenu = null;
    renderContextMenu();
    expect(document.querySelector("#threadContextMenu")).toBeNull();
  });
});
