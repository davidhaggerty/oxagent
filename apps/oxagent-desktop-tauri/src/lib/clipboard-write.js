// One clipboard write for every copy action in the app.
//
// In the desktop shell the write goes through the shell's native pasteboard
// command. `navigator.clipboard.writeText` is NOT a dependable write path in
// the packaged app — the app's WKWebView refuses it, so every Copy button
// raised its failure toast while the drill harness (Chromium, with the
// clipboard permission granted) stayed green. The async web API stays as the
// fallback for a shell without the command (a dev IPC shim, an older build)
// and as the primary path in browser mode, where there is no shell to ask.
// `document.execCommand("copy")` is the last resort for a browser session on
// an insecure origin, where `navigator.clipboard` is not exposed at all (the
// paired-phone build served over plain http).
import { invoke } from "@tauri-apps/api/core";
import { isWebMode } from "../web/browser-transport.js";

/// True in the packaged desktop shell: the real IPC bridge is present and the
/// browser transport did not install itself over it (`state.webMode`'s rule).
function inDesktopShell() {
  return !isWebMode() && typeof window !== "undefined" && Boolean(window.__TAURI_INTERNALS__);
}

/// Write `text` to the clipboard, resolving true when a path took it. Every
/// copy action routes through here so one write path serves the whole app.
export async function writeClipboardText(text) {
  const value = String(text ?? "");
  if (!value) return false;
  if (inDesktopShell()) {
    try {
      await invoke("write_clipboard", { text: value });
      return true;
    } catch {
      // No native writer here — the web API is the next path. Swallowing is
      // the point: the caller learns the outcome from the return value.
    }
  }
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(value);
      return true;
    }
  } catch {
    // Denied, unfocused document, or unsupported in this webview.
  }
  return legacyCopy(value);
}

/// The pre-async-clipboard fallback: a throwaway selection plus execCommand.
/// WebKit honors this with a user gesture and no permission grant, which is
/// exactly the insecure-origin browser case the async API cannot serve.
function legacyCopy(value) {
  if (typeof document.execCommand !== "function") return false;
  const field = document.createElement("textarea");
  field.value = value;
  field.setAttribute("readonly", "");
  field.style.position = "fixed";
  field.style.top = "-1000px";
  field.style.opacity = "0";
  document.body.appendChild(field);
  const selection = typeof document.getSelection === "function" ? document.getSelection() : null;
  const saved = selection && selection.rangeCount ? selection.getRangeAt(0) : null;
  let copied = false;
  try {
    field.select();
    copied = document.execCommand("copy");
  } catch {
    copied = false;
  }
  field.remove();
  // Restore whatever the operator had selected — the throwaway field took it.
  if (saved && selection) {
    selection.removeAllRanges();
    selection.addRange(saved);
  }
  return copied;
}
