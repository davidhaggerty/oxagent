import { defineConfig } from "vite";
import { readFileSync } from "node:fs";
import path from "node:path";

// Browser dev harness: the frontend normally reaches the gateway through the
// Tauri shell's Rust-side `gateway_request` proxy command. Running `npm run
// web:dev` in a plain browser therefore fails with "Cannot read properties of
// undefined (reading 'invoke')" — no Tauri IPC exists on a web page.
//
// This plugin shims the two IPC surfaces the app uses (command + SSE Channel)
// onto same-origin fetches through the vite proxy below, so the whole frontend
// — chat streaming, swarm, router, command center — runs in any browser
// against a local gateway. Dev-only: `apply: "serve"` keeps it out of
// production builds (`vite build` output is byte-identical to a build without
// this file).
//
// The proxy targets the same gateway the Tauri shell manages by default
// (127.0.0.1:18789); point OXAGENT_GATEWAY_URL at another local gateway when
// needed. The shim's fetch is same-origin through the proxy, so the gateway
// never needs CORS headers for this mode.
const tauriIpcShim = `
  function shimParseSseFields(frame) {
    let eventType = null;
    const dataLines = [];
    for (const line of frame.split("\\n")) {
      if (line.startsWith("event:")) eventType = line.slice(6).trim();
      else if (line.startsWith("data:")) dataLines.push(line.slice(5).trim());
    }
    if (!eventType || !dataLines.length) return null;
    let json;
    try { json = JSON.parse(dataLines.join("\\n")); } catch { return null; }
    return { eventType, json };
  }

  // Chat stream frames: activity payloads + the terminal summary/error.
  function shimParseSseFrame(frame) {
    const parsed = shimParseSseFields(frame);
    if (!parsed) return null;
    const { eventType, json } = parsed;
    if (eventType === "summary") {
      return {
        type: "summary",
        agent: json.agent ?? null,
        tokens_used: json.tokens_used ?? null,
        files_changed: json.files_changed ?? null,
        commits: json.commits ?? null,
        history_messages: json.history_messages ?? null,
        budget_unverified_suites: json.budget_unverified_suites ?? null,
      };
    }
    // The oxloop attach stream's terminal, synthesized the same way the
    // Tauri shell's parse_oxloop_attach_sse_frame does it.
    if (eventType === "run.completed") {
      return {
        type: "activity",
        payload: {
          session_id: json.session_id ?? null,
          activity: { type: "run_completed", status: json.status ?? null, error: json.error ?? null },
        },
      };
    }
    if (eventType === "error") {
      return { type: "error", message: json.message ?? "Unknown error", category: json.category ?? "unknown" };
    }
    return { type: "activity", payload: json };
  }

  // Swarm frames — mirrors the Tauri shell's parse_swarm_sse_frame
  // (SwarmEvent: progress | activity | completed | error).
  function shimParseSwarmFrame(frame) {
    const parsed = shimParseSseFields(frame);
    if (!parsed) return null;
    const { eventType, json } = parsed;
    if (eventType === "swarm.progress") return { type: "progress", payload: json };
    // The live Big Brain activity envelopes ride "oxloop.event" (same as the
    // Tauri shell's parse_swarm_sse_frame). Note: this shim lives inside a
    // template literal — no backticks allowed in comments here.
    if (eventType === "oxloop.event") return { type: "activity", payload: json };
    if (eventType === "swarm.completed") return { type: "completed", payload: json };
    if (eventType === "error") {
      return { type: "error", message: json.message ?? "Unknown error", category: json.category ?? "unknown" };
    }
    return null;
  }

  // Router frames — mirrors the Tauri shell's parse_router_sse_frame
  // (RouterEvent: decision | delta | completed | error).
  function shimParseRouterFrame(frame) {
    const parsed = shimParseSseFields(frame);
    if (!parsed) return null;
    const { eventType, json } = parsed;
    if (eventType === "router.progress") return { type: "decision", payload: json };
    if (eventType === "oxloop.event") return { type: "delta", payload: json };
    if (eventType === "router.completed") return { type: "completed", payload: json };
    if (eventType === "error") {
      return { type: "error", message: json.message ?? "Unknown error", category: json.category ?? "unknown" };
    }
    return null;
  }

  async function shimReadSse(res, onEvent, parseFrame) {
    const reader = res.body.getReader();
    const decoder = new TextDecoder();
    let buf = "";
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      buf += decoder.decode(value, { stream: true });
      let idx;
      while ((idx = buf.indexOf("\\n\\n")) !== -1) {
        const frame = buf.slice(0, idx + 2);
        buf = buf.slice(idx + 2);
        const parsed = parseFrame(frame);
        if (parsed) onEvent.onmessage(parsed);
      }
    }
    if (buf.trim()) {
      const parsed = parseFrame(buf.trim());
      if (parsed) onEvent.onmessage(parsed);
    }
  }

  window.__TAURI_INTERNALS__ = {
    invoke: async (cmd, args) => {
      // Token bootstrap in browser-dev mode: the shell command doesn't exist
      // here, so the localStorage override (what drills and audits pre-seed)
      // is the only source. Empty string → requests fail with a visible
      // auth error rather than a baked-in default.
      if (cmd === "gateway_auth_token") {
        // Token rotation self-heal (#687 parity for the harness): the dev
        // server re-reads the gateway's published token file per request, so
        // a page left open across a gateway restart recovers like the shell
        // does. Falls back to the pre-seeded localStorage override.
        try {
          const res = await fetch("/_oxagent_gateway_token");
          if (res.ok) {
            const { token } = await res.json();
            if (token) return token;
          } else if (res.status === 404) {
            // The endpoint exists but the harness env is missing — say so in
            // the browser console too (e2e soak F3: the 401s that follow gave
            // no hint the fix was a vite env var).
            console.error(
              "[oxagent-harness] No gateway token: set OXAGENT_GATEWAY_TOKEN_FILE and restart vite, or pre-seed localStorage oxagent.gatewayToken.",
            );
          }
        } catch { /* endpoint absent — keep the legacy source */ }
        return localStorage.getItem("oxagent.gatewayToken") || "";
      }
      if (cmd === "gateway_request") {
        const { baseUrl, path, token, method, body } = args || {};
        const res = await fetch(location.origin + "/__tauri_gateway" + path, {
          method: method || "GET",
          headers: {
            "Content-Type": "application/json",
            ...(token ? { Authorization: "Bearer " + token } : {}),
          },
          body: body ?? undefined,
        });
        const text = await res.text();
        return { status: res.status, body: text };
      }
      if (cmd === "stream_agent_activity") {
        const { onEvent, path, token, body } = args || {};
        const res = await fetch(location.origin + "/__tauri_gateway" + path, {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            Accept: "text/event-stream",
            ...(token ? { Authorization: "Bearer " + token } : {}),
          },
          body,
        });
        if (!res.ok) {
          const text = await res.text().catch(() => "");
          onEvent.onmessage({ type: "error", message: "Gateway returned " + res.status + ": " + text, category: "network" });
          return;
        }
        await shimReadSse(res, onEvent, shimParseSseFrame);
        return;
      }
      if (cmd === "stream_oxloop_events") {
        const { onEvent, path, token } = args || {};
        const res = await fetch(location.origin + "/__tauri_gateway" + path, {
          headers: {
            Accept: "text/event-stream",
            ...(token ? { Authorization: "Bearer " + token } : {}),
          },
        });
        if (!res.ok) {
          const text = await res.text().catch(() => "");
          onEvent.onmessage({ type: "error", message: "Gateway returned " + res.status + ": " + text, category: "network" });
          return;
        }
        await shimReadSse(res, onEvent, shimParseSseFrame);
        return;
      }
      if (cmd === "swarm_subscribe") {
        const { onEvent, path, token } = args || {};
        const res = await fetch(location.origin + "/__tauri_gateway" + path, {
          headers: {
            Accept: "text/event-stream",
            ...(token ? { Authorization: "Bearer " + token } : {}),
          },
        });
        if (!res.ok) {
          const text = await res.text().catch(() => "");
          onEvent.onmessage({ type: "error", message: "Gateway returned " + res.status + ": " + text, category: "network" });
          return;
        }
        await shimReadSse(res, onEvent, shimParseSwarmFrame);
        return;
      }
      if (cmd === "router_subscribe") {
        const { onEvent, path, token } = args || {};
        const res = await fetch(location.origin + "/__tauri_gateway" + path, {
          headers: {
            Accept: "text/event-stream",
            ...(token ? { Authorization: "Bearer " + token } : {}),
          },
        });
        if (!res.ok) {
          const text = await res.text().catch(() => "");
          onEvent.onmessage({ type: "error", message: "Gateway returned " + res.status + ": " + text, category: "network" });
          return;
        }
        await shimReadSse(res, onEvent, shimParseRouterFrame);
        return;
      }
      if (cmd === "is_dev_build") return true;
      if (cmd === "choose_attachments") return [];
      // Folder picker: no native OS dialog exists in a browser tab. The
      // harness contract mirrors the gatewayToken override — automation (and
      // a human driving the harness) pre-seeds
      // localStorage["oxagent.pickProjectFolder"] with the folder to "pick";
      // unset → null, the user-cancelled shape, so the modal treats the
      // picker as cancelled and keeps its state.
      if (cmd === "pick_project_folder") {
        const chosen = localStorage.getItem("oxagent.pickProjectFolder");
        return chosen ? String(chosen) : null;
      }
      throw new Error("unshimmed command: " + cmd);
    },
    // Product code checks this to detect browser-dev mode (no native
    // picker, harness-sourced token) without guessing at Tauri internals.
    webShim: true,
    transformCallback: () => 0,
    unregisterCallback: () => {},
    convertFileSrc: (p) => p,
  };
`;

const gatewayUrl = process.env.OXAGENT_GATEWAY_URL || "http://127.0.0.1:18789";

// Token file follows the isolated dev profile: when OXAGENT_CONFIG_DIR names
// a state dir, its published gateway-token file is the right default, so
// `npm run web:dev` against a `dev:isolated` gateway needs nothing beyond
// OXAGENT_GATEWAY_URL (which the dev:isolated script sets for its own tauri
// process — set it again when pointing a standalone vite at that gateway).
const gatewayTokenFile = process.env.OXAGENT_GATEWAY_TOKEN_FILE
  || (process.env.OXAGENT_CONFIG_DIR
    ? path.join(process.env.OXAGENT_CONFIG_DIR, "gateway-token")
    : undefined);

// One-shot guard so the missing-token warning prints once per vite process,
// not once per auth bootstrap.
let harnessAuthWarned = false;

export default defineConfig({
  build: {
    // The two heavy vendors are lazy chunks already (Chart.js behind
    // render/chart.js's mountChart, xterm behind terminal.js's openTerminal).
    // What remains in index.*.js is the app's own source, which shares one
    // state/render graph and is all needed at boot — further splitting would
    // put parallel chunks behind the same first paint. The 500 kB default
    // warning is tuned for network delivery; this bundle loads from local
    // disk inside the Tauri webview, so the limit tracks the real bundle.
    //
    // Measured 2026-12 (vite 6.4.5): index 2866 kB / 502 kB gzip. Probed with
    // a node_modules manualChunks split, the whole vendor side is 512 kB
    // (highlight.js 156, marked 42, tauri 22, rest 293) — so vendor shuffling
    // cannot bring the boot chunk near a network-sized ceiling, and the
    // remaining weight is the app's own templates. Re-measure with `npm run
    // web:build` before raising this; a real shrink needs a closed surface
    // (benchmarks lab, settings) loading behind its own import.
    chunkSizeWarningLimit: 3000,
  },
  server: {
    // Poll the tree instead of trusting fsevents: this checkout lives on an
    // external drive where watch events can silently stop (proven live: a git
    // pull that rewrote main.js/voice.js produced no reload and no watched
    // event, so the dev window kept running stale code with no signal — the
    // only recovery was a manual reload). Polling src/ is cheap; node_modules
    // is excluded by default.
    watch: { usePolling: true, interval: 300 },
    proxy: {
      "/__tauri_gateway": {
        target: gatewayUrl,
        changeOrigin: true,
        rewrite: (p) => p.replace(/^\/__tauri_gateway/, ""),
      },
    },
  },
  plugins: [
    {
      name: "web-dev-tauri-shim",
      apply: "serve",
      configureServer(server) {
        // Fresh-per-request gateway token for the shim's self-heal. Set
        // OXAGENT_GATEWAY_TOKEN_FILE to the gateway's published gateway-token
        // file (written 0600 next to its config); unset → explicit 404 so a
        // misconfigured harness says so instead of silently failing auth.
        server.middlewares.use("/_oxagent_gateway_token", (_req, res) => {
          const file = gatewayTokenFile;
          if (!file) {
            // Fail loud, in the terminal the harness runs in (e2e soak F3):
            // a 404 here silently degraded to an empty token, and every
            // gateway call then 401'd with a generic "Invalid API key" —
            // the operator had no path from that error to the fix.
            if (!harnessAuthWarned) {
              harnessAuthWarned = true;
              console.error(
                "\n[oxagent-harness] No gateway token source — the app has no auth token and every gateway request will 401.\n" +
                "[oxagent-harness] Fix: set OXAGENT_GATEWAY_TOKEN_FILE (or OXAGENT_CONFIG_DIR, whose gateway-token file becomes the default) and restart vite.\n",
              );
            }
            res.statusCode = 404;
            res.end(JSON.stringify({ error: "OXAGENT_GATEWAY_TOKEN_FILE not set" }));
            return;
          }
          try {
            res.end(JSON.stringify({ token: readFileSync(file, "utf8").trim() }));
          } catch (error) {
            res.statusCode = 500;
            res.end(JSON.stringify({ error: String(error) }));
          }
        });
      },
      transformIndexHtml(html) {
        return {
          html,
          tags: [
            {
              tag: "script",
              attrs: { type: "module" },
              children: tauriIpcShim,
              injectTo: "head-prepend",
            },
          ],
        };
      },
    },
  ],
});
