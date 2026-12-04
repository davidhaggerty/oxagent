// Tests for the keyboard-shortcuts cheatsheet modal (render/modals-skills.js).
// The bindings are bound in actions.js's global keydown listener; this modal is
// the only in-UI place they're listed. These tests pin the contract: every
// binding the listener handles appears in the cheatsheet.

import { describe, it, expect, beforeEach } from "vitest";
import { modal, state } from "../test/_harness.js";
import { shortcutsModal } from "./modals-skills.js";
import { closeModal } from "./_internal.js";

beforeEach(() => {
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
});

describe("shortcutsModal — the keyboard cheatsheet", () => {
  it("opens and lists the global bindings", () => {
    shortcutsModal();
    expect(modal.open).toBe(true);
    const body = document.querySelector("#modalContent");
    // Each documented binding renders as a <kbd>.
    const keys = [...body.querySelectorAll("kbd")].map((k) => k.textContent);
    // The Cmd/Ctrl+K, +N, +B global bindings are listed.
    expect(keys.some((k) => /K/.test(k) && /(⌘|Ctrl)/.test(k))).toBe(true);
    expect(keys.some((k) => /N/.test(k) && /(⌘|Ctrl)/.test(k))).toBe(true);
    expect(keys.some((k) => /B/.test(k) && /(⌘|Ctrl)/.test(k))).toBe(true);
    // The bare-digit tab switching (1 2 3 4, rail order — Command included).
    expect(keys.some((k) => /1/.test(k) && /2/.test(k) && /3/.test(k) && /4/.test(k))).toBe(true);
    // The description names all four tabs.
    const digitDesc = [...document.querySelectorAll("#modalContent dt kbd")]
      .find((k) => /1/.test(k.textContent) && /4/.test(k.textContent))
      ?.closest("dt").nextElementSibling?.textContent;
    expect(digitDesc).toContain("Command");
    // Escape appears (close overlay / interrupt run).
    expect(keys.some((k) => /^Esc/.test(k))).toBe(true);
  });

  it("documents the mid-draft command & skills trigger in the Composer group", () => {
    // `/` twice in one sheet would read as a contradiction, so the two rows
    // must be disambiguated by WHERE you are: not typing opens this sheet,
    // typing opens the command list. The Composer row is what makes the
    // trigger discoverable at all for an operator who never thinks to try it.
    shortcutsModal();
    const group = [...document.querySelectorAll(".shortcuts-group")]
      .find((g) => g.querySelector("h3")?.textContent === "Composer");
    expect(group).toBeTruthy();
    const rows = [...group.querySelectorAll("dt")]
      .map((dt) => [dt.querySelector("kbd")?.textContent, dt.nextElementSibling?.textContent || ""]);
    const trigger = rows.find(([key]) => key === "/");
    expect(trigger, "the Composer group must document the / trigger").toBeTruthy();
    expect(trigger[1]).toMatch(/command/i);
    expect(trigger[1]).toMatch(/skill/i);
    // It is a mid-draft trigger, not another cheatsheet binding.
    expect(trigger[1]).not.toMatch(/cheatsheet/i);
  });

  it("lists the composer bindings (Enter send, Shift+Enter newline)", () => {
    shortcutsModal();
    const keys = [...document.querySelectorAll("#modalContent kbd")].map((k) => k.textContent);
    expect(keys.some((k) => /^Enter$/.test(k))).toBe(true);
    expect(keys.some((k) => /Shift/i.test(k) && /Enter/i.test(k))).toBe(true);
  });

  it("groups bindings under headed sections", () => {
    shortcutsModal();
    const headings = [...document.querySelectorAll("#modalContent .shortcuts-group h3")].map((h) => h.textContent);
    expect(headings).toEqual(expect.arrayContaining(["Global", "Composer", "Navigation"]));
  });

  it("carries the dialog accessible name via modalHead (#modalTitle)", () => {
    shortcutsModal();
    const title = document.querySelector("#modalContent #modalTitle");
    expect(title).not.toBeNull();
    expect(title.textContent).toBe("Keyboard Shortcuts");
  });

  it("documents Esc exactly once, with the filter-then-overlay-then-interrupt peel", () => {
    // The key was listed twice with conflicting wording (Global vs Composer).
    // One row: clear a focused filter, close the topmost overlay;
    // with none open, interrupt the run.
    shortcutsModal();
    const escKeys = [...document.querySelectorAll("#modalContent dt kbd")].filter((k) => k.textContent.startsWith("Esc"));
    expect(escKeys).toHaveLength(1);
    const desc = escKeys[0].closest("dt").nextElementSibling;
    expect(desc.textContent).toContain("filter");
    expect(desc.textContent).toContain("topmost overlay");
    expect(desc.textContent).toContain("interrupt");
  });

  it("documents the interface-zoom keys", () => {
    // ⌘+/⌘−/⌘0 drive the native webview zoom. Their descriptions sit beside
    // the other global rows so an operator who never opens Settings can still
    // discover that the interface rescales at all.
    shortcutsModal();
    const keys = [...document.querySelectorAll("#modalContent dt kbd")].map((k) => k.textContent);
    expect(keys.some((k) => k.includes("+") && /(⌘|Ctrl)/.test(k))).toBe(true);
    expect(keys.some((k) => /(⌘|Ctrl) 0$/.test(k))).toBe(true);
  });

  it("drops the zoom rows in the browser build, where the host owns those keys", () => {
    // The web build has no native zoom binding to offer, so the rows would
    // name keys that do nothing in this app.
    const desktop = state.webMode;
    try {
      state.webMode = true;
      shortcutsModal();
      const group = [...document.querySelectorAll(".shortcuts-group")]
        .find((g) => g.querySelector("h3")?.textContent === "Global");
      const keys = [...group.querySelectorAll("dt kbd")].map((k) => k.textContent);
      expect(keys.some((k) => k.includes("+") || /0$/.test(k))).toBe(false);
    } finally {
      state.webMode = desktop;
    }
  });

  it("documents the keyboard context-menu key (Shift+F10)", () => {
    shortcutsModal();
    const f10 = [...document.querySelectorAll("#modalContent dt kbd")].find((k) => k.textContent.includes("F10"));
    expect(f10).not.toBeNull();
    expect(f10.closest("dt").nextElementSibling.textContent).toContain("context menu");
  });

  it("documents ⌥V voice dictation in the Composer group", () => {
    shortcutsModal();
    const group = [...document.querySelectorAll(".shortcuts-group")]
      .find((g) => g.querySelector("h3")?.textContent === "Composer");
    const row = [...group.querySelectorAll("dt")]
      .map((dt) => [dt.querySelector("kbd")?.textContent, dt.nextElementSibling?.textContent || ""])
      .find(([key]) => /V/.test(key));
    expect(row, "the Composer group must document the ⌥V dictation toggle").toBeTruthy();
    expect(row[1]).toMatch(/dictation/i);
  });

  it("drops the voice-dictation row in the browser build, where there is no capture shell", () => {
    const desktop = state.webMode;
    try {
      state.webMode = true;
      shortcutsModal();
      const keys = [...document.querySelectorAll("#modalContent dt kbd")].map((k) => k.textContent);
      expect(keys.some((key) => /⌥|Alt/.test(key) && /V/.test(key))).toBe(false);
    } finally {
      state.webMode = desktop;
    }
  });
});
