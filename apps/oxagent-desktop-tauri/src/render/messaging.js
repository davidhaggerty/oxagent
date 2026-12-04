// Messaging helpers: attach files via the native dialog, open a run scorecard,
// and poll for the LLM-generated session title. The primary send path is the
// streaming flow in `state/streaming.js`; this module holds the shared helpers
// both paths use.

import { invoke } from "@tauri-apps/api/core";
import { state, requestRender } from "../state.js";
import { getSession } from "../api.js";
import { showToast } from "./_internal.js";
import { attachablePasteFile, uploadWebAttachment } from "../clipboard-attachments.js";

export async function attachFiles() {
  // The browser (a paired phone) has no native dialog to call — it gets a
  // real file input instead, uploaded through the gateway like a paste.
  const tauri = window.__TAURI_INTERNALS__;
  if (!tauri || tauri.webShim) {
    await attachFilesWeb();
    return;
  }
  try {
    const paths = await invoke("choose_attachments");
    applyDroppedFiles(paths);
  } catch (error) {
    state.error = error.message || String(error);
    requestRender();
  }
}

/// The web attach path: one-shot file input (on a phone this opens the photo
/// library / Files picker), each selection uploaded to the session's upload
/// route and staged exactly like a paste. No `accept` filter — the gateway
/// classifies the extension and the unsupported ones say so in-band.
async function attachFilesWeb() {
  const sessionId = state.selectedSessionId;
  if (!sessionId) {
    showToast("Open a thread before attaching files.", "info");
    return;
  }
  const input = document.createElement("input");
  input.type = "file";
  input.multiple = true;
  const picked = await new Promise((resolve) => {
    input.addEventListener("change", () => resolve(Array.from(input.files ?? [])));
    input.addEventListener("cancel", () => resolve([]));
    input.click();
  });
  if (!picked.length) return;
  for (const file of picked) {
    if (!attachablePasteFile(file)) {
      showToast(`Unsupported attachment: ${file.name || "picked file"}`, "info");
      continue;
    }
    try {
      const path = await uploadWebAttachment(file, sessionId);
      applyDroppedFiles([path]);
      showToast(`Attached ${file.name || "picked file"}`, "good");
    } catch (error) {
      showToast(`Could not attach ${file.name || "picked file"}: ${error}`, "error");
    }
  }
}

/// Add dropped/picked file paths to the draft's attachment list, deduped
/// (the picker can return paths already attached, and a drop can repeat one).
/// Pure enough to unit-test: returns the new list.
export function applyDroppedFiles(paths) {
  if (!Array.isArray(paths)) return state.attachments;
  state.attachments = [...new Set([...state.attachments, ...paths])];
  requestRender();
  return state.attachments;
}

/**
 * Poll GET /api/v1/sessions/:id every 1.5s for up to 15s, waiting for the
 * title to change from the placeholder (freshThreadTitle's "New Thread · HH:MM",
 * or the gateway's legacy "New chat") to the
 * LLM-generated title. When it arrives, update the DOM in-place (no full
 * re-render jitter) and patch the session object in state so the next full
 * render has the right value.
 */
export async function pollSessionTitle(sessionId) {
  const id = sessionId;
  const maxAttempts = 10;
  for (let i = 0; i < maxAttempts; i++) {
    await new Promise((r) => setTimeout(r, 1500));
    try {
      const session = await getSession(id);
      if (session.session?.title && session.session.title !== "New chat" && !session.session.title.startsWith("New Thread")) {
        // Update the session in the state list so the next full render has the
        // title. The row AND the array are replaced (not mutated in place): the
        // sidebar's render signature caches the sessions slice by array
        // identity, so an in-place title edit would leave that cache stale
        // until the next list refresh.
        const idx = state.sessions.findIndex((s) => s.session_id === id);
        let found = null;
        if (idx !== -1) {
          found = { ...state.sessions[idx], title: session.session.title };
          const next = [...state.sessions];
          next[idx] = found;
          state.sessions = next;
        }
        // Targeted DOM update to avoid full innerHTML rebuild / jitter. Only poke
        // the header if it still shows THIS session — the poll resolves up to
        // ~15s later and the user may have switched to another thread in the
        // meantime; a blind global query would overwrite the visible header with
        // the background session's title until the next re-render. (The header's
        // message count / updated time ride the title's hover tooltip, which the
        // next full render rebuilds.)
        if (state.selectedSessionId === id) {
          const titleEl = document.querySelector(".chat-header .chat-title");
          if (titleEl) titleEl.textContent = session.session.title;
        }
        break;
      }
    } catch {
      // Ignore transient errors during polling.
    }
  }
}
