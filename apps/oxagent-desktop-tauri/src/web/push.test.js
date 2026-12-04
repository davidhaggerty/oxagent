// The browser push module's pure surface: base64url → Uint8Array (the VAPID
// application server key format the Push API requires) and the permission
// gate (only an already-granted permission subscribes silently; "default"
// waits for the button). The gateway-dependent paths degrade to false in a
// browser without a service-worker API — the app must boot clean regardless.

import { describe, expect, it, vi } from "vitest";
import {
  should_subscribe_automatically,
  syncMuteToServiceWorker,
  url_b64_to_uint8_array,
} from "./push.js";

describe("url_b64_to_uint8_array", () => {
  it("decodes unpadded base64url", () => {
    expect([...url_b64_to_uint8_array("AQID")]).toEqual([1, 2, 3]);
  });

  it("decodes urlsafe alphabet", () => {
    // 0xFB 0xFF = "-_8" in base64url; same bytes in standard base64: "+/8"
    expect([...url_b64_to_uint8_array("-_8")]).toEqual([251, 255]);
  });

  it("round-trips a 65-byte application server key", () => {
    const bytes = new Uint8Array(65);
    for (let index = 0; index < 65; index += 1) bytes[index] = index & 0xff;
    const encoded = btoa(String.fromCharCode(...bytes))
      .replaceAll("+", "-")
      .replaceAll("/", "_")
      .replaceAll("=", "");
    expect([...url_b64_to_uint8_array(encoded)]).toEqual([...bytes]);
  });
});

describe("should_subscribe_automatically", () => {
  it("subscribes silently only for a granted permission", () => {
    expect(should_subscribe_automatically("granted")).toBe(true);
    expect(should_subscribe_automatically("default")).toBe(false);
    expect(should_subscribe_automatically("denied")).toBe(false);
  });
});

// The worker cannot read localStorage, so the client is the only place the
// mute preference exists — these pin that it is actually said out loud, and
// that a browser with no worker degrades quietly instead of throwing on the
// mute toggle.
describe("syncMuteToServiceWorker", () => {
  it("posts the mute flag to the active worker", async () => {
    const posted = [];
    vi.stubGlobal("navigator", {
      serviceWorker: {
        getRegistration: async () => ({ active: { postMessage: (message) => posted.push(message) } }),
      },
    });
    expect(await syncMuteToServiceWorker(true)).toBe(true);
    expect(posted).toEqual([{ type: "oxagent-mute", muted: true }]);

    expect(await syncMuteToServiceWorker(false)).toBe(true);
    expect(posted).toEqual([
      { type: "oxagent-mute", muted: true },
      { type: "oxagent-mute", muted: false },
    ]);
    vi.unstubAllGlobals();
  });

  it("coerces a non-boolean to unmuted — a lost flag never fails closed", async () => {
    const posted = [];
    vi.stubGlobal("navigator", {
      serviceWorker: {
        getRegistration: async () => ({ active: { postMessage: (message) => posted.push(message) } }),
      },
    });
    await syncMuteToServiceWorker(undefined);
    expect(posted).toEqual([{ type: "oxagent-mute", muted: false }]);
    vi.unstubAllGlobals();
  });

  it("reports false without a service worker instead of throwing", async () => {
    vi.stubGlobal("navigator", {});
    expect(await syncMuteToServiceWorker(true)).toBe(false);
    vi.unstubAllGlobals();
  });

  it("reports false when no worker is active yet", async () => {
    vi.stubGlobal("navigator", {
      serviceWorker: { getRegistration: async () => undefined },
    });
    expect(await syncMuteToServiceWorker(true)).toBe(false);
    vi.unstubAllGlobals();
  });
});
