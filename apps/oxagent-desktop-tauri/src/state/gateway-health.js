// Gateway health watch: a lightweight poll of the open liveness route that
// flips the UI into an explicit "Gateway down" state when the gateway stops
// answering — instead of leaving the composer, tabs, and SSE feeds sitting on
// a dead backend (benches_ watch P0: without it the operator's only recovery
// would be force-quitting a frozen window).
//
// The poll goes through the same shell proxy as every other call, so each
// check doubles as a self-heal attempt: `gateway_request` runs the shell's
// ensure_available, which respawns a dead gateway and polls it healthy. The
// banner therefore covers (a) the respawn window and (b) a gateway that stays
// unreachable even after respawn attempts — and its Restart button forces
// another ensure_available pass on demand.

import { invoke } from "@tauri-apps/api/core";
import { state } from "./core.js";
import { requestRender } from "./render-scheduling.js";

// Poll cadence and the consecutive-miss budget before the banner shows. Two
// misses ≈ 10s of unreachability — long enough to ride out a brief blip,
// short enough that the user isn't staring at a dead window.
const POLL_INTERVAL_MS = 5000;
const MISSES_BEFORE_DOWN = 2;

let timer = null;
let misses = 0;
let checking = false;
// The operator's "I know, stop telling me" for THIS outage. It clears when the
// gateway answers again, so the next outage is new information and speaks up —
// the same shape as a dismissed run being keyed on its run id.
let downDismissed = false;

/// Whether the operator has retired the current gateway-down surface.
export function isGatewayDownDismissed() {
  return downDismissed;
}

/// Retire the gateway-down banner for the rest of this outage. It stays down;
/// only the interruption ends.
export function dismissGatewayDown() {
  downDismissed = true;
  requestRender();
}

export function startGatewayHealthPoll() {
  if (timer) return;
  timer = setInterval(() => {
    // A hidden window skips checks: the down banner is invisible there and
    // each check is a shell-proxy round trip. The next visible tick (≤5s
    // after return) re-establishes liveness — and if the gateway died while
    // hidden, the visibility catch-up refresh's requests surface it at once.
    if (document.hidden) return;
    checkGatewayHealth();
  }, POLL_INTERVAL_MS);
}

/// One health check. Reachable (any HTTP answer through the proxy) clears the
/// down state and the miss budget; MISSES_BEFORE_DOWN consecutive transport
/// failures flip it on. Exported for tests — the interval just drives this.
export async function checkGatewayHealth() {
  if (checking) return;
  checking = true;
  try {
    // `/api/v1/health` is open (liveness only), so this never burns a 401
    // self-heal cycle. Any resolved proxy response means the port answered.
    await invoke("gateway_request", {
      baseUrl: state.baseUrl,
      path: "/api/v1/health",
      token: state.token,
      method: "GET",
      body: null,
    });
    misses = 0;
    if (state.gatewayDown) {
      state.gatewayDown = false;
      // Recovery ends the outage, so the next one earns a fresh surface.
      downDismissed = false;
      requestRender();
    }
  } catch {
    misses += 1;
    if (misses >= MISSES_BEFORE_DOWN && !state.gatewayDown) {
      state.gatewayDown = true;
      requestRender();
    }
  } finally {
    checking = false;
  }
}
