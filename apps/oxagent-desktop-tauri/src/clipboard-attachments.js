// Paste-to-attach: files on the clipboard (screenshots, copied images,
// dragged-out text snippets) join the draft's attachment list. Clipboard payloads are blobs with no filesystem path,
// but the attachment model is path-based: the Tauri shell's
// `save_clipboard_attachment` command spools the bytes under the session
// workspace's `.oxagent/uploads/` and returns the absolute path, which then
// flows through the same dedup path as the picker and drag & drop. The
// gateway's attachment ingest copies uploads into the workspace and persists
// a workspace-relative reference at send time, so the spooled file is only a
// handoff, never the durable artifact.
//
// Text-only pastes never enter this path — the handler returns before
// touching the event unless `clipboardData.files` is non-empty.

import { invoke } from "@tauri-apps/api/core";
import { selectedSession, state } from "./state/core.js";
import { gateway } from "./api.js";
import { applyDroppedFiles } from "./render/messaging.js";
import { showToast } from "./render/_internal.js";

// Mirrors the gateway's attachment classification (session_api.rs
// SUPPORTED_IMAGE_EXTENSIONS / SUPPORTED_TEXT_EXTENSIONS) so an unattachable
// paste (a .app bundle, a movie) says so immediately instead of failing at
// send. An image/* mime with no usable extension is accepted too — the
// shell-side spool names extensionless files `.png`.
const IMAGE_EXTENSIONS = new Set([
  "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff",
]);
const AUDIO_EXTENSIONS = new Set([
  "mp3", "wav", "wave", "m4a", "aac", "flac", "ogg", "opus", "weba",
]);
const TEXT_EXTENSIONS = new Set([
  "md", "markdown", "txt", "rst", "csv", "tsv", "json", "yaml", "yml", "toml",
  "ini", "log", "rs", "py", "js", "mjs", "cjs", "ts", "tsx", "jsx", "go",
  "java", "c", "h", "cpp", "hpp", "rb", "sh", "bash", "zsh", "html", "htm",
  "css", "scss", "sql", "lua", "swift", "kt", "php",
]);

export function attachablePasteFile(file) {
  if (!file) return false;
  if ((file.type || "").startsWith("image/")) return true;
  const name = (file.name || "").toLowerCase();
  const dot = name.lastIndexOf(".");
  if (dot === -1) return false;
  const extension = name.slice(dot + 1);
  return (
    IMAGE_EXTENSIONS.has(extension) ||
    AUDIO_EXTENSIONS.has(extension) ||
    TEXT_EXTENSIONS.has(extension)
  );
}

/// Encode a clipboard File as base64 for the Tauri IPC payload. Chunked so a
/// multi-MB screenshot never blows the argument limit of String.fromCharCode.
export async function fileToBase64(file) {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = "";
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(i, i + CHUNK));
  }
  return btoa(binary);
}

/// Handle a `paste` event on the composer textarea. Returns early (event
/// untouched) for plain-text pastes; file pastes are consumed
/// (`preventDefault`) and each attachable file is spooled and attached.
/// The desktop spools through the Tauri shell; the browser (a paired phone)
/// uploads to the gateway's upload route instead.
export async function handleComposerPaste(event) {
  const files = Array.from(event.clipboardData?.files || []);
  if (!files.length) return;

  // A file paste is an attach gesture — keep the raw payload out of the
  // textarea even when the attach itself can't proceed.
  event.preventDefault();

  const tauri = window.__TAURI_INTERNALS__;
  if (!tauri || tauri.webShim) {
    await attachPastedFilesWeb(files);
    return;
  }
  const root = selectedSession()?.project_root;
  if (!root) {
    showToast("This session has no workspace — pasted files can't be spooled.", "info");
    return;
  }

  for (const file of files) {
    if (!attachablePasteFile(file)) {
      showToast(`Unsupported attachment: ${file.name || "clipboard file"}`, "info");
      continue;
    }
    try {
      const bytesBase64 = await fileToBase64(file);
      const path = await invoke("save_clipboard_attachment", {
        dir: `${root}/.oxagent/uploads`,
        filename: file.name || "",
        bytesBase64,
      });
      applyDroppedFiles([path]);
      showToast(`Attached ${file.name || "pasted image"}`, "good");
    } catch (error) {
      showToast(`Could not attach ${file.name || "clipboard file"}: ${error}`, "error");
    }
  }
}

/// The browser attach path: a paired phone has no filesystem, so the bytes go
/// up to the gateway and the staged absolute path comes back — the same
/// shape the desktop shell's spool returns, so the send path is untouched.
async function attachPastedFilesWeb(files) {
  const sessionId = state.selectedSessionId;
  if (!sessionId) {
    showToast("Open a thread before pasting files in.", "info");
    return;
  }
  for (const file of files) {
    if (!attachablePasteFile(file)) {
      showToast(`Unsupported attachment: ${file.name || "clipboard file"}`, "info");
      continue;
    }
    try {
      const path = await uploadWebAttachment(file, sessionId);
      applyDroppedFiles([path]);
      showToast(`Attached ${file.name || "pasted image"}`, "good");
    } catch (error) {
      showToast(`Could not attach ${file.name || "clipboard file"}: ${error}`, "error");
    }
  }
}

/// Upload one browser `File` to the session's upload route and return the
/// staged path (`POST /api/v1/sessions/:id/uploads`). Exported so the attach
/// picker rides the exact same upload.
export async function uploadWebAttachment(file, sessionId) {
  const bytesBase64 = await fileToBase64(file);
  const result = await gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/uploads`, {
    method: "POST",
    // The /api/v1 wire is snake_case (SendMessageRequest's edit_message_index
    // and friends), unlike the Tauri command's camelCase this mirrors.
    body: { filename: file.name || "", bytes_base64: bytesBase64 },
  });
  if (!result?.path) throw new Error("the gateway returned no staged path");
  return result.path;
}
