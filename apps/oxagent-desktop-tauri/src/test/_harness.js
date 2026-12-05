// Shared harness for ux-style tests: the Tauri invoke mock, the shell DOM
// skeleton that state.js's top-level element bindings need, and re-exports of
// the state/chat/modal singletons + the small `parse` helper and SAMPLE_RUN
// fixture. Tests that mount into the live DOM (renderSidebar/renderChat/…) need
// the full harness; pure-render tests need just `state` + `parse`.
//
// `invokeMock` is exported so tests can assert on gateway_request calls; reset
// it per-beforeEach via `invokeMock.mockReset()`.

import { vi } from "vitest";

export const invokeMock = vi.fn();
export const pluginListenerMock = vi.fn(async () => ({ unregister: async () => {} }));
export const listenMock = vi.fn(async () => () => {});
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args) => invokeMock(...args),
  addPluginListener: (...args) => pluginListenerMock(...args),
  // Minimal Channel stub for tests: captures onmessage so tests can emit
  // synthetic events. The real Tauri Channel serializes to __CHANNEL__:<id>
  // and routes events from the Rust side; the stub just exposes the handler.
  Channel: class {
    constructor() {}
    set onmessage(fn) { this._onmessage = fn; }
    get onmessage() { return this._onmessage; }
    toJSON() { return "__CHANNEL__:0"; }
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args) => listenMock(...args),
}));

// Shell skeleton so state.js's top-level element bindings (activityRail,
// sidebar, chat, inspector, footer, modal) resolve before the module-level
// imports run.
document.body.innerHTML = `
  <main id="app">
    <nav id="activityRail"></nav>
    <aside id="threadSidebar"></aside>
    <section id="chatWorkspace"></section>
    <aside id="inspectorPane"></aside>
    <section id="terminalPanel"></section>
    <footer id="appFooter"></footer>
  </main>
  <dialog id="modal"><div id="modalContent"></div></dialog>`;

export const { state, chat, modal, terminalPanel } = await import("../state.js");

// The desktop shell under test is the macOS build — the primary target — so the
// platform gates that read the webview's user agent (the dictation mic, the
// canvas screenshot) see macOS by default. A test that pins a different
// platform overrides this property and restores it in `finally`.
Object.defineProperty(Navigator.prototype, "userAgent", {
  value: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)",
  configurable: true,
});

// Parse an HTML fragment string into a DocumentFragment for querying.
export function parse(html) {
  const tpl = document.createElement("template");
  tpl.innerHTML = html.trim();
  return tpl.content;
}

export const SAMPLE_RUN = {
  run_id: "run-123",
  benchmark_id: "oxmark-14",
  status: "complete",
  score: 0.71,
  passed: 10,
  failed: 4,
  target_agents: ["gpt-4o"],
  updated_at: "2026-06-20T01:00:00Z",
};
