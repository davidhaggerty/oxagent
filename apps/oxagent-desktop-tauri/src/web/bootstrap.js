// Browser-mode bootstrap — the first module main.js imports. When the app is
// running in a plain browser (served by the gateway at `/`), install the
// fetch/SSE transport over the Tauri IPC surface and capture the pairing
// fragment (#token=…) into localStorage before any app module reads it —
// in particular state/core.js, which seeds `state.token` from that key at
// module init. Inside the Tauri webview (and the dev vite harness, whose shim
// is injected head-prepend and therefore runs first) the internals already
// exist and this file is a no-op.

import { capturePairFragment, installBrowserTransport, claimPairFragment } from "./browser-transport.js";
import { initPushOnLoad } from "./push.js";

if (typeof window !== "undefined" && !window.__TAURI_INTERNALS__) {
  installBrowserTransport();
  // A claim code is exchanged for this device's own token before the app can
  // render authenticated state, so the reload is the handoff: the app then
  // boots with the token localStorage already holds.
  void claimPairFragment(window).then((token) => {
    if (token) window.location.replace("/");
  });
  capturePairFragment(window);
  // Silent re-subscription when the operator already granted permission —
  // never a prompt from a page load (the gesture-driven ask lives on the
  // Pair sheet's "Enable Notifications" button).
  if (typeof navigator !== "undefined" && "serviceWorker" in navigator) {
    void initPushOnLoad();
  }
}
