// In-app update flow built on @tauri-apps/plugin-updater. Wraps the plugin so
// the UI handler (actions.js) stays thin: checkForUpdates() returns a plain
// result object, applyUpdate() downloads, verifies against the embedded pubkey,
// installs, and relaunches.
//
import { check } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";

export function updatesEnabled() {
  const bridge = globalThis.window?.__TAURI_INTERNALS__;
  return import.meta.env?.VITE_OXAGENT_UPDATER_ENABLED === "true" && Boolean(bridge && !bridge.webShim);
}

// Allow tests to inject a fake `check` without touching the real IPC. In prod
// the default resolves to the plugin export.
let checkFn = check;
export function _setCheckFn(fn) { checkFn = fn; }

// Resolves to one of:
//   { available: false }                                   — on the latest version
//   { available: true, version, body?, date?, update }     — an update is ready
//   { available: false, error: "<message>" }               — dev mode / network / permission failure
export async function checkForUpdates() {
  try {
    const update = await checkFn();
    if (!update) return { available: false };
    return {
      available: true,
      version: update.version,
      body: update.body,
      date: update.date,
      update,
    };
  } catch (err) {
    return { available: false, error: describeError(err) };
  }
}

// Downloads, verifies, installs, and relaunches the app. The gateway subprocess
// is torn down by the existing RunEvent::Exit handler during relaunch.
export async function applyUpdate(update, { onProgress } = {}) {
  let contentLength = 0;
  let downloaded = 0;
  await update.downloadAndInstall((event) => {
    switch (event.event) {
      case "Started": contentLength = event.data.contentLength ?? 0; break;
      case "Progress": downloaded += event.data.chunkLength ?? 0; break;
      case "Finished": break;
    }
    if (typeof onProgress === "function") {
      onProgress({ contentLength, downloaded });
    }
  });
  await relaunch();
}

// Heuristics for the common dev-mode rejection so the toast is actionable.
function describeError(err) {
  const msg = String(err?.message ?? err);
  if (/not allowed|permission|denied/i.test(msg)) {
    return "Updates are checked in signed release builds only.";
  }
  if (/network|fetch|connect|ECONN|Failed to fetch/i.test(msg)) {
    return "Couldn't reach the update server.";
  }
  return `Update check failed: ${msg}`;
}
