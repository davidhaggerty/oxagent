import { describe, it, expect, beforeEach } from "vitest";
import { state, terminalPanel } from "../test/_harness.js";
import { renderTerminal } from "./terminal.js";

describe("terminal panel rendering", () => {
  beforeEach(() => {
    state.terminalOpen = true;
    terminalPanel.replaceChildren();
  });

  it("preserves xterm-owned viewport children across app renders", () => {
    renderTerminal();
    const viewport = document.querySelector("#terminalViewport");
    const xtermNode = document.createElement("div");
    xtermNode.className = "xterm-screen";
    viewport.appendChild(xtermNode);

    renderTerminal();

    expect(document.querySelector("#terminalViewport .xterm-screen")).toBe(xtermNode);
  });

  it("drops the collapsed viewport out of the tab order with inert", () => {
    state.terminalOpen = false;
    renderTerminal();
    const viewport = document.querySelector("#terminalViewport");
    // A collapsed (0px) terminal must not keep xterm's live textarea in the
    // Tab sequence — aria-hidden alone doesn't remove it from the tab order.
    expect(viewport.hasAttribute("inert")).toBe(true);
    expect(viewport.getAttribute("aria-hidden")).toBe("true");
  });

  it("leaves the open viewport interactive (no inert)", () => {
    state.terminalOpen = true;
    renderTerminal();
    const viewport = document.querySelector("#terminalViewport");
    expect(viewport.hasAttribute("inert")).toBe(false);
  });

  it("syncs the panel's aria-hidden to the open state (aria-hidden-focus)", () => {
    // index.html carries a static aria-hidden="true" on <section id=terminalPanel>;
    // the patch is childrenOnly so renderTerminal must sync the section's own
    // attribute. An open terminal holds the focusable xterm input — leaving
    // aria-hidden on is an axe violation (aria-hidden-focus) and hides the
    // terminal from screen readers.
    state.terminalOpen = true;
    renderTerminal();
    expect(terminalPanel.getAttribute("aria-hidden")).toBe("false");

    state.terminalOpen = false;
    renderTerminal();
    expect(terminalPanel.getAttribute("aria-hidden")).toBe("true");
  });
});
