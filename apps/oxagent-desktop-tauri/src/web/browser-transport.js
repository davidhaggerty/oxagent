// Browser-mode transport — the production counterpart of the dev-only vite
// shim (vite.config.js). When the app is served by the gateway itself (QR →
// `http://<host>:<port>/#token=…`), there is no Tauri IPC; this module
// installs a `window.__TAURI_INTERNALS__` whose `invoke` answers the app's
// command surface: gateway calls become same-origin fetches, the five SSE
// streams become fetch-read streams with the same frame→event mappings the
// Rust shell uses (events.rs), and native-only commands degrade explicitly.
//
// Parsers and the fragment capture are pure exports (unit-tested); the
// install is a one-shot side effect driven by src/web/bootstrap.js, which
// runs before every app module.

/// True once this module installed the transport — the "browser mode" marker
/// product code reads instead of poking at Tauri internals.
let installed = false;

export function isWebMode() {
  return installed;
}

/// The presence label this client reports to the gateway's view-state route
/// (render/watching.js heartbeats, api.js loadCommandCenter reads).
/// Transport-derived: the paired-phone browser build is "the phone", the
/// Tauri shell is "the desktop". Lives here so both the render and api
/// layers share one source without a dependency cycle.
export function viewerLabel() {
  return installed ? "phone" : "desktop";
}

/// Test-only: clear the installed marker so a test file can exercise the
/// install path against a fresh slate (the flag is module state).
export function _resetInstallForTests() {
  installed = false;
}

/// Parse one SSE frame's `event:`/`data:` fields. Returns null for frames
/// without both (keep-alives, comment lines).
export function parseSseFields(frame) {
  let eventType = null;
  const dataLines = [];
  for (const line of frame.split("\n")) {
    if (line.startsWith("event:")) eventType = line.slice(6).trim();
    else if (line.startsWith("data:")) dataLines.push(line.slice(5).trim());
  }
  if (!eventType || !dataLines.length) return null;
  let json;
  try {
    json = JSON.parse(dataLines.join("\n"));
  } catch {
    return null;
  }
  return { eventType, json };
}

function errorEvent(json) {
  return {
    type: "error",
    message: json?.message ?? "Unknown error",
    category: json?.category ?? "unknown",
  };
}

/// Chat sends + live-run re-attach (`stream_agent_activity`,
/// `stream_oxloop_events`) → ActivityStreamEvent. The oxloop re-attach stream
/// maps `oxloop.event` verbatim and synthesizes the reducer's `run_completed`
/// envelope from the bus terminal — same mapping as the shell's
/// parse_oxloop_attach_sse_frame.
export function parseActivityFrame(frame) {
  const parsed = parseSseFields(frame);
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
  if (eventType === "error") return errorEvent(json);
  if (eventType === "oxloop.attach_ready") return { type: "activity", payload: { attach_ready: true } };
  if (eventType === "oxloop.event") return { type: "activity", payload: json };
  // Replay-window overflow: forward as the raw oxloop frame the reducer's
  // nudge-ledger fold accepts (mirrors the shell's
  // parse_oxloop_attach_sse_frame); the live tail continues after it.
  if (eventType === "resync.required") {
    return {
      type: "activity",
      payload: {
        session_id: json?.session_id ?? null,
        event: {
          name: "oxloop.resync.required",
          iteration: null,
          message: json?.reason ?? "replay window exceeded",
          payload: { since_seq: json?.since_seq ?? null },
        },
      },
    };
  }
  if (eventType === "run.completed") {
    return {
      type: "activity",
      payload: {
        session_id: json.session_id ?? null,
        activity: {
          type: "run_completed",
          status: json.status ?? null,
          error: json.error ?? null,
          // Mirrors the shell's parse_oxloop_attach_sse_frame: a terminal the
          // gateway synthesized from the run row for a client catching up.
          replayed: json.replayed === true,
        },
      },
    };
  }
  // The send stream names each frame after its activity (`content_delta`,
  // `tool_started`, `approval_requested`, `usage_captured`, …) rather than
  // wrapping it, so anything the named envelopes above do not claim carries a
  // live activity body — the same shape the Rust shell deserializes into an
  // ActivityStreamEvent. Live text, tool rows, and the approval floater all
  // depend on these frames.
  if (json && typeof json === "object" && json.activity) {
    return { type: "activity", payload: json };
  }
  return null;
}

/// Plain activity frames only (the POST send stream never carries the oxloop
/// re-attach events, but sharing one parser keeps the two commands from
/// drifting — unknown event names drop, same as the shell).
export function parseSwarmFrame(frame) {
  const parsed = parseSseFields(frame);
  if (!parsed) return null;
  const { eventType, json } = parsed;
  if (eventType === "swarm.progress") return { type: "progress", payload: json };
  // Live Big-Brain activity rides "oxloop.event" (parse_swarm_sse_frame).
  if (eventType === "oxloop.event") return { type: "activity", payload: json };
  if (eventType === "swarm.wave_note") return { type: "progress", payload: json };
  if (eventType === "swarm.completed") return { type: "completed", payload: json };
  if (eventType === "error") return errorEvent(json);
  return null;
}

export function parseRouterFrame(frame) {
  const parsed = parseSseFields(frame);
  if (!parsed) return null;
  const { eventType, json } = parsed;
  if (eventType === "router.progress") return { type: "decision", payload: json };
  if (eventType === "oxloop.event") return { type: "delta", payload: json };
  if (eventType === "router.completed") return { type: "completed", payload: json };
  if (eventType === "error") return errorEvent(json);
  return null;
}

export function parseGoalFrame(frame) {
  const parsed = parseSseFields(frame);
  if (!parsed) return null;
  const { eventType, json } = parsed;
  if (eventType === "goal.progress") return { type: "progress", payload: json };
  if (eventType === "goal.status_changed") return { type: "status_changed", payload: json };
  if (eventType === "goal.completed") return { type: "completed", payload: json };
  if (eventType === "error") return errorEvent(json);
  return null;
}

/// Read an SSE response body and deliver parsed events. Shared by all five
/// stream commands so transport behavior cannot drift between them.
async function readSse(res, onEvent, parseFrame) {
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buf = "";
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    buf += decoder.decode(value, { stream: true });
    let idx;
    while ((idx = buf.indexOf("\n\n")) !== -1) {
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

async function streamFetch({ onEvent, path, token, body, parseFrame }) {
  const res = await fetch(path, {
    method: body ? "POST" : "GET",
    headers: {
      ...(body ? { "Content-Type": "application/json" } : {}),
      Accept: "text/event-stream",
      ...(token ? { Authorization: "Bearer " + token } : {}),
    },
    body: body ?? undefined,
  });
  if (!res.ok) {
    const text = await res.text().catch(() => "");
    onEvent.onmessage({
      type: "error",
      message: "Gateway returned " + res.status + ": " + text,
      category: "network",
    });
    return;
  }
  await readSse(res, onEvent, parseFrame);
}

function desktopOnly(command) {
  throw new Error(command + " is available in the desktop app only");
}

/// Capture `#token=…` from the pairing link: store it as the session's
/// gateway token and strip the fragment from the address bar/history before
/// anything renders. The fragment never leaves the browser (it is not sent
/// with any request), and this removal keeps it out of history entries and
/// copy-pasted URLs. Returns the captured token or null.
export function capturePairFragment(win = window) {
  const hash = win.location.hash || "";
  if (!hash.startsWith("#")) return null;
  const token = new URLSearchParams(hash.slice(1)).get("token");
  if (!token) return null;
  win.localStorage.setItem("oxagent.gatewayToken", token);
  win.history.replaceState(null, "", win.location.pathname + win.location.search);
  return token;
}

/// Exchange a one-time claim code from the URL fragment (`#pair=…`) for this
/// device's own token, store it, and strip the fragment.
///
/// This is the shape the Pair sheet's QR carries: the code is single-use, dies
/// with its two-minute TTL, and is worth nothing after the one exchange, so a
/// photographed code is not the operator's master credential. The claim route
/// is the one unauthenticated `/api/v1` call — the phone has no credential yet
/// — and it is throttled per peer. Returns the minted token, or null when the
/// URL carries no code.
export async function claimPairFragment(win = window, fetchImpl = fetch) {
  const hash = win.location.hash || "";
  if (!hash.startsWith("#")) return null;
  const code = new URLSearchParams(hash.slice(1)).get("pair");
  if (!code) return null;
  // A stale/expired/rate-limited claim must leave a readable reason behind:
  // the page reloads into an unauthenticated app, and the operator's only
  // other signal is a phone showing an empty shell.
  const fail = (message) => {
    win.sessionStorage?.setItem("oxagent.pairError", message);
    win.history.replaceState(null, "", win.location.pathname + win.location.search);
    return null;
  };
  let response;
  try {
    response = await fetchImpl("/api/v1/pairing/claim", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ code, name: "Browser" }),
    });
  } catch (error) {
    return fail(String(error?.message ?? error));
  }
  if (!response.ok) {
    const body = await response.text().catch(() => "");
    let message = `Pairing failed (HTTP ${response.status}).`;
    try {
      const parsed = JSON.parse(body);
      if (parsed?.error) message = String(parsed.error);
    } catch {
      // A non-JSON body says nothing more than the status did.
    }
    return fail(message);
  }
  const claimed = await response.json().catch(() => null);
  const token = claimed?.token;
  if (typeof token !== "string" || !token) {
    return fail("Pairing succeeded but returned no token.");
  }
  win.sessionStorage?.removeItem("oxagent.pairError");
  win.localStorage.setItem("oxagent.gatewayToken", token);
  win.history.replaceState(null, "", win.location.pathname + win.location.search);
  return token;
}

/// Install the browser transport over `window.__TAURI_INTERNALS__` (only when
/// absent — in the Tauri webview and the dev vite harness the real/shim IPC
/// already exists and wins).
export function installBrowserTransport() {
  if (installed || typeof window === "undefined" || window.__TAURI_INTERNALS__) return false;
  installed = true;

  window.__TAURI_INTERNALS__ = {
    webShim: true,
    transformCallback: () => 0,
    unregisterCallback: () => {},
    convertFileSrc: (p) => p,
    invoke: async (cmd, args = {}) => {
      switch (cmd) {
        // The token's only source in browser mode is localStorage (the
        // pairing fragment wrote it; drills may pre-seed it). No shell
        // exists to re-read the file — a rotated token means re-scanning
        // the QR, by design.
        case "gateway_auth_token":
          return localStorage.getItem("oxagent.gatewayToken") || "";
        case "gateway_request": {
          const { path, token, method, body } = args || {};
          const res = await fetch(path, {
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
        case "stream_agent_activity":
        case "stream_oxloop_events":
          return streamFetch({ ...args, parseFrame: parseActivityFrame });
        case "swarm_subscribe":
          return streamFetch({ ...args, parseFrame: parseSwarmFrame });
        case "router_subscribe":
          return streamFetch({ ...args, parseFrame: parseRouterFrame });
        case "goal_subscribe":
          return streamFetch({ ...args, parseFrame: parseGoalFrame });
        // Production semantics (not the dev harness's): a browser client is
        // not a dev build — the rebuild/restart menu stays hidden.
        case "is_dev_build":
          return false;
        case "dev_gateway_freshness":
          return null;
        // No native pickers in a browser tab — mirror the dev shim's
        // contracts (pre-seeded localStorage or the cancelled shape).
        case "choose_attachments":
          return [];
        case "pick_project_folder": {
          const chosen = localStorage.getItem("oxagent.pickProjectFolder");
          return chosen ? String(chosen) : null;
        }
        // Opening a URL works natively in a browser (canvas "Open in
        // Browser"); same http/https-only rule as the shell command.
        case "open_in_browser": {
          const url = String(args?.url || "").trim();
          if (!url.startsWith("http://") && !url.startsWith("https://")) {
            throw new Error("Only http/https URLs can be opened");
          }
          window.open(url, "_blank", "noopener,noreferrer");
          return;
        }
        // Native-only surfaces: file system, terminal, and desktop-shell
        // lifecycle. The UI hides their entries in web mode; the throws are
        // the backstop if a path is reached anyway.
        case "save_clipboard_attachment":
        case "capture_app_viewport":
        case "reveal_in_finder":
        case "spawn_terminal":
        case "write_terminal":
        case "resize_terminal":
        case "kill_terminal":
        case "rebuild_gateway":
        case "restart_gateway":
        case "remote_pairing_info":
        case "enable_remote_access":
        case "rotate_gateway_token":
          return desktopOnly(cmd);
        default:
          throw new Error("unshimmed command: " + cmd);
      }
    },
  };

  // The page is served BY the gateway, so origin == gateway. Seed the
  // display/base URL once; an explicit operator-set value wins afterwards.
  if (!localStorage.getItem("oxagent.gatewayUrl")) {
    localStorage.setItem("oxagent.gatewayUrl", window.location.origin);
  }
  return true;
}
