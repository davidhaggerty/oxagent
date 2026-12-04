// Terminal panel chrome — the header bar + resize handle ONLY.
//
// The xterm.js viewport itself is managed by src/terminal.js (module-local,
// outside the reactive render cycle) and mounts into #terminalViewport, a
// stable element this chrome renders once and never re-diffs the children of.
// Morphdom patches the chrome (title, buttons) but leaves the viewport alone
// because we render it as an empty container each tick.

import { state, terminalPanel } from "../state.js";
import { patch } from "./_internal.js";
import { icon } from "../lib/icons.js";

/// Render the terminal panel chrome. Called from the top-level render() in
/// main.js. When the panel is closed, the chrome renders as empty (the CSS
/// collapses the row to 0 height), but the #terminalViewport element stays
/// mounted so a re-open doesn't lose scroll/history.
export function renderTerminal() {
  if (!terminalPanel) return;
  // The <section> carries a static aria-hidden="true" in index.html for the
  // closed state; sync it here because the panel patch is childrenOnly and
  // never touches the section's own attribute. An OPEN terminal contains the
  // focusable xterm input — aria-hidden + focusable content is an axe
  // violation (aria-hidden-focus) and hides the terminal from screen readers.
  terminalPanel.setAttribute("aria-hidden", state.terminalOpen ? "false" : "true");
  // Resize handle spans the top edge; the body holds the xterm viewport.
  const chrome = state.terminalOpen
    ? `<div class="terminal-chrome">
        <span class="terminal-chrome-title">${icon("terminal")} Terminal</span>
        <div class="terminal-chrome-actions">
          <button type="button" data-action="clear-terminal" title="Clear scrollback" aria-label="Clear scrollback">${icon("eraser")}</button>
          <button type="button" data-action="close-terminal" title="Close panel" aria-label="Close panel">${icon("close")}</button>
        </div>
      </div>
      <div class="terminal-resize-handle" data-action="terminal-resize" aria-hidden="true" tabindex="-1"></div>`
    : "";
  // The viewport div is stable — patch only replaces the chrome around it.
  // We render the whole panel as a string; morphdom diffs chrome but the
  // #terminalViewport's *children* (managed by xterm) are not in this string,
  // so morphdom leaves them. The empty container matches across renders.
  // When the panel is collapsed (0px height) the viewport stays mounted so a
  // re-open doesn't lose scroll/history — but it must drop out of the tab
  // order and pointer events. aria-hidden alone doesn't remove xterm's live
  // textarea from the Tab sequence; inert does.
  const viewportAttrs = state.terminalOpen ? "" : 'inert aria-hidden="true"';
  patch(
    terminalPanel,
    `${chrome}<div id="terminalViewport" class="terminal-body" ${viewportAttrs}></div>`,
    {
      // xterm owns this element's descendants. Letting morphdom reconcile the
      // empty template child list would remove xterm's canvas and input node
      // on the next unrelated app render.
      onBeforeElChildrenUpdated: (element) => element.id !== "terminalViewport",
    },
  );
}
