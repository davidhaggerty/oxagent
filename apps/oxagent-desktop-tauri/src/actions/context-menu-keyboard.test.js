// Keyboard operability of the right-click context menu (ux-loop,
// lens 5). Three contracts:
//   1. The focus-restore trigger is the card's focusable descendant (the row
//      button), not the non-focusable wrapper div — otherwise the close
//      focus() no-ops and keyboard focus lands on <body>.
//   2. Pointerless keyboard invocation (Shift+F10 / ContextMenu key →
//      clientX/clientY 0,0) anchors to the focused element's rect instead of
//      the viewport corner. Coordinates are the discriminator, NOT detail:
//      a real right-click also reports detail 0 (a contextmenu event never
//      carries a primary-button click count), which anchored every
//      right-click to the stale focused element.
//   3. ArrowDown/ArrowUp navigate the context-menu items with wrap, and
//      Home/End jump to the ends (the WAI-ARIA menu pattern the overflow
//      menus already implement — the context menu must match them).

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderContextMenu } from "../render/_internal.js";
import "../actions.js"; // wires the document contextmenu + keydown listeners

let wrapper = null;

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.contextMenu = null;
  renderContextMenu(); // clear any module-level trigger from prior tests
  wrapper = document.createElement("div");
  wrapper.className = "thread-card";
  wrapper.dataset.context = "thread";
  wrapper.dataset.session = "s1";
  wrapper.innerHTML = `<button type="button" class="thread-card-body">Thread row</button>`;
  document.body.appendChild(wrapper);
});

afterEach(() => {
  wrapper?.remove();
  state.contextMenu = null;
  renderContextMenu();
});

function openMenu(trigger) {
  state.contextMenu = {
    kind: "thread",
    x: 10,
    y: 10,
    items: [
      { action: "rename-session", label: "Rename", dataset: { session: "s1" } },
      { action: "archive-session", label: "Archive", dataset: { session: "s1" } },
      { action: "delete-session", label: "Delete", dataset: { session: "s1" }, danger: true },
    ],
    trigger,
  };
  renderContextMenu();
  return document.querySelector("#threadContextMenu");
}

function press(key, target) {
  target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
}

describe("context-menu focus restore target", () => {
  it("captures the card's focusable descendant as the trigger (not the wrapper div)", () => {
    const rowButton = wrapper.querySelector(".thread-card-body");
    rowButton.dispatchEvent(
      new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 100, clientY: 80, detail: 1 })
    );
    expect(state.contextMenu).not.toBeNull();
    expect(state.contextMenu.trigger).toBe(rowButton);
    // Close: focus returns to the row button.
    rowButton.focus();
    state.contextMenu = null;
    renderContextMenu();
    expect(document.activeElement).toBe(rowButton);
  });

  it("falls back to the card itself when it has no focusable descendant", () => {
    wrapper.innerHTML = "plain text";
    wrapper.dispatchEvent(
      new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 5, clientY: 5, detail: 1 })
    );
    expect(state.contextMenu.trigger).toBe(wrapper);
  });
});

describe("context menu placement — pointer discrimination", () => {
  it("anchors to the focused element for pointerless keyboard invocation (coords 0,0)", () => {
    const rowButton = wrapper.querySelector(".thread-card-body");
    rowButton.focus();
    // The shape a real browser emits for Shift+F10 / the ContextMenu key:
    // zero coordinates. (Chromium reports detail 0 for these too.)
    rowButton.dispatchEvent(
      new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 0, clientY: 0, detail: 0 })
    );
    expect(state.contextMenu).not.toBeNull();
    const rect = rowButton.getBoundingClientRect();
    expect(state.contextMenu.x).toBe(rect.left);
    expect(state.contextMenu.y).toBe(rect.bottom + 4);
  });

  it("anchors at the cursor for a real right-click even though detail is 0", () => {
    // Regression (F-POP-1): a physical right-click carries detail 0 — the
    // click count only advances on the primary button — so `detail` cannot
    // pick the keyboard anchoring branch. With another row focused (the
    // stale-anchor scenario from the misaligned-menu screenshot), the menu
    // must open at the cursor, not at the focused row.
    const staleRow = document.createElement("div");
    staleRow.className = "thread-card";
    staleRow.dataset.context = "thread";
    staleRow.dataset.session = "s2";
    staleRow.innerHTML = `<button type="button" class="thread-card-body">Stale row</button>`;
    wrapper.after(staleRow);
    try {
      const staleButton = staleRow.querySelector(".thread-card-body");
      staleButton.focus();
      const rowButton = wrapper.querySelector(".thread-card-body");
      rowButton.dispatchEvent(
        new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 100, clientY: 80, detail: 0 })
      );
      expect(state.contextMenu).not.toBeNull();
      expect(state.contextMenu.x).toBe(100);
      expect(state.contextMenu.y).toBe(80);
    } finally {
      staleRow.remove();
    }
  });
});

describe("context-menu arrow + Home/End navigation", () => {
  it("moves focus with ArrowDown/ArrowUp, wrapping at the ends", () => {
    const menu = openMenu(wrapper.querySelector(".thread-card-body"));
    const items = [...menu.querySelectorAll('[role="menuitem"]')];
    expect(items.length).toBe(3);
    expect(document.activeElement).toBe(items[0]);

    press("ArrowDown", items[0]);
    expect(document.activeElement).toBe(items[1]);
    press("ArrowDown", items[1]);
    expect(document.activeElement).toBe(items[2]);
    press("ArrowDown", items[2]); // wraps
    expect(document.activeElement).toBe(items[0]);
    press("ArrowUp", items[0]); // wraps back
    expect(document.activeElement).toBe(items[2]);
  });

  it("jumps to first/last with Home/End", () => {
    const menu = openMenu(wrapper.querySelector(".thread-card-body"));
    const items = [...menu.querySelectorAll('[role="menuitem"]')];
    items[1].focus();
    press("Home", items[1]);
    expect(document.activeElement).toBe(items[0]);
    press("End", items[0]);
    expect(document.activeElement).toBe(items[2]);
  });

  it("leaves arrow keys alone when no menu is open", () => {
    const rowButton = wrapper.querySelector(".thread-card-body");
    rowButton.focus();
    press("ArrowDown", rowButton);
    expect(document.activeElement).toBe(rowButton);
  });
});
