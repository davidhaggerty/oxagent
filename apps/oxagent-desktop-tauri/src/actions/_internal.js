// Shared helpers used across action domains: the benchmark-editor dirty-flag
// triad (the unsaved-changes guard), closeModalGuarded (routes modal close
// through that guard), the debounced composer-draft persist, and the in-app
// updater flow. Kept here so domain modules (shell/sessions/…) can import them
// without depending on the central actions.js — which would otherwise form a
// cycle (actions.js imports the domain modules to merge their handler maps).

import { state, esc, debounce, modal } from "../state.js";
import { showToast, closeModal, confirmModal, pushModalLayer, settingsModal } from "../render.js";
import { checkForUpdates, applyUpdate } from "../updater.js";

// Settings → Advanced holds three drill-down surfaces (Auto Routing, Grug
// Roster, Archived Threads) that swap the app's single <dialog>, so they used
// to lose the way back: reopening Settings reset to Basic and visiting two
// surfaces cost ~5 clicks each. When the Settings dialog is open, remember how
// to re-render it — Advanced tab intact, since the `basic` reset lives only in
// the "settings" open action — and return the label the drill-down's return
// control should carry; × then returns to Settings instead of closing the whole
// dialog. Called from a hint row on the chat surface there is no Settings
// dialog to return to, so the surface renders at the top level with no Back
// label and × closes it as before.
export function pushSettingsReturnLayer() {
  if (!modal.open) return "";
  pushModalLayer(() => settingsModal());
  return "Back to Settings";
}

// Any edit inside the benchmark authoring form sets this; the discard guard
// (backdrop/×/Cancel/Escape) reads it so a stray close doesn't silently lose a
// multi-task suite in progress.
let benchmarkEditorDirty = false;

// Domain modules register cleanup callbacks here so their per-modal working
// state (e.g. the New Project modal's `projectModalState`) is dropped on every
// close path without `_internal.js` importing those modules (which would form
// a cycle — they import this one). Called once per close from
// `closeModalGuarded`.
const onModalCloseHooks = new Set();
export function registerOnModalClose(fn) {
  onModalCloseHooks.add(fn);
}
function runOnModalCloseHooks() {
  for (const fn of onModalCloseHooks) {
    try { fn(); } catch { /* a cleanup hook must never block a close */ }
  }
}

export function resetBenchmarkEditorDirty() {
  benchmarkEditorDirty = false;
}

export function markBenchmarkEditorDirty() {
  benchmarkEditorDirty = true;
}

export function benchmarkEditorOpen() {
  return modal.open && !!document.querySelector('[data-form="benchmark"]');
}

// Modal backdrop dismiss guard. The benchmark authoring editor is the one modal
// worth guarding — a stray backdrop click or Escape would otherwise discard a
// suite in progress; other modals (rename, provider, skill) are small
// single-purpose forms and close immediately. Shows a confirm first only when
// the editor is open AND dirty.
//
// Uses the native window.confirm() rather than confirmModal() because the
// in-app confirm overwrites modalContent.innerHTML, which destroys the editor
// form's live DOM (including the user's in-progress input values) before the
// user has decided. If they cancel, the editor is gone and the unsaved edits
// are silently lost — the exact data-loss path the guard exists to prevent.
// The native dialog doesn't touch the DOM, so the form survives a cancel.
export function closeModalGuarded() {
  if (benchmarkEditorOpen() && benchmarkEditorDirty) {
    const discard = typeof window !== "undefined" && typeof window.confirm === "function"
      ? window.confirm("This benchmark has unsaved changes. Discard the whole suite?")
      : true;
    if (!discard) return;
    benchmarkEditorDirty = false;
    runOnModalCloseHooks();
    closeModal();
    return;
  }
  benchmarkEditorDirty = false;
  runOnModalCloseHooks();
  closeModal();
}

// Debounced localStorage persist for the composer draft. Writing localStorage
// (and re-stringifying every session's draft) per keystroke blocks the main
// thread; 250ms is well below the autosave expectation.
export const persistDraftDebounced = debounce(() => {
  localStorage.setItem("oxagent.drafts", JSON.stringify(state.drafts));
}, 250);

// In-app update flow. The last-checked result is stashed on state so the
// confirm step can read it without re-querying.
export async function checkForUpdatesFlow() {
  showToast("Checking for updates…", "live");
  const result = await checkForUpdates();
  if (result.error) {
    showToast(result.error, "bad");
    return;
  }
  if (!result.available) {
    showToast("You're on the latest version.", "good");
    return;
  }
  state.pendingUpdate = result;
  // Release notes are pre-rendered HTML passed via bodyHtml (not message) so
  // they render as formatted content — confirmModal escapes `message`, which
  // would turn the <div>/markup into visible literal text.
  const releaseNotes = result.body ? `<div class="release-notes">${esc(result.body)}</div>` : "";
  confirmModal({
    title: `Update to ${result.version}`,
    message: "A new version of OxAgent is available.",
    bodyHtml: releaseNotes,
    confirmLabel: "Download and Install",
    onConfirm: confirmInstallUpdate,
  });
}

// Download, verify against the embedded pubkey, install, and relaunch. The
// gateway subprocess is cleaned up by the RunEvent::Exit handler on relaunch.
export async function confirmInstallUpdate() {
  const update = state.pendingUpdate?.update;
  if (!update) {
    showToast("No update pending.", "info");
    return;
  }
  showToast("Downloading update…", "live");
  try {
    await applyUpdate(update, {
      onProgress: ({ contentLength, downloaded }) => {
        if (contentLength > 0) {
          const pct = Math.round((downloaded / contentLength) * 100);
          showToast(`Downloading update… ${pct}%`, "live");
        }
      },
    });
    // applyUpdate relaunches the app; this line is unreachable on success.
  } catch (err) {
    showToast(`Update failed: ${esc(String(err?.message ?? err))}`, "error");
  } finally {
    state.pendingUpdate = null;
  }
}

// ——— Overflow-menu keyboard pattern (gear, header, card kebabs) ———
// The WAI-ARIA menu pattern the thread context menu already implements
// (renderContextMenu): focus moves into the menu on open, ArrowUp/Down move
// between items, and keyboard closes return focus to the trigger. The
// overflow menus are plain state toggles (menuOpen/cardMenu), so the focus
// steps live here on the action side, next to the handlers that drive them.
// All four render sites share the `.menu-wrap` → `[data-action="toggle-menu" |
// toggle-card-menu]` trigger shape, so one set of helpers covers them.

/// The trigger button of whichever overflow menu is currently open, as a
/// selector string — the element itself may be replaced by the close render,
/// so callers capture the selector first and re-resolve after the render.
export function overflowMenuTriggerSelector() {
  const menu = document.querySelector(".overflow-menu[data-menu]");
  const wrap = menu?.closest(".menu-wrap");
  const trigger = wrap?.querySelector(
    '[data-action="toggle-menu"], [data-action="toggle-card-menu"]'
  );
  if (!trigger) return null;
  const action = trigger.dataset.action;
  const key = action === "toggle-card-menu" ? trigger.dataset.card : trigger.dataset.menu;
  const attr = action === "toggle-card-menu" ? "data-card" : "data-menu";
  return `[data-action="${action}"][${attr}="${key}"]`;
}

/// Focus the first item of the open overflow menu (ARIA open step). Returns
/// true when focus moved.
export function focusOverflowMenuFirstItem() {
  const first = document.querySelector(".overflow-menu[data-menu] [data-menu-item]");
  if (!first) return false;
  try {
    first.focus();
    return true;
  } catch {
    return false;
  }
}

/// Return focus to a closing menu's trigger (ARIA close step). Attempts
/// synchronously (the trigger often survives the close) and again after the
/// close render settles in case morphdom replaced the node. Skips when the
/// action opened a modal — the dialog manages its own focus.
export function restoreOverflowMenuFocus(selector) {
  const attempt = () => {
    if (document.querySelector("dialog[open]")) return;
    document.querySelector(selector)?.focus();
  };
  attempt();
  requestAnimationFrame(attempt);
}
