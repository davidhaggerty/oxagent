// Pair sheet wire, view, and arm lifecycle contracts.

import { beforeEach, describe, expect, it, vi } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { invokeMock } from "../test/_harness.js";
import { state } from "../state.js";
import {
  currentHost,
  armPairing,
  cancelPairing,
  openPairPhoneModal,
  pairBrowserLink,
  pairCodeLink,
  pairHostLink,
  pairPhase,
  pairPhoneBody,
  pairStatusView,
  pairingQrSvg,
} from "./pair-phone.js";

const HOSTS = [
  { ip: "192.168.1.20", kind: "wifi", label: "Wi-Fi", origin: "http://192.168.1.20:18789" },
  {
    ip: "ox.example.com",
    kind: "custom",
    label: "Custom",
    origin: "https://ox.example.com",
  },
];

/// A state snapshot in the shape the module keeps internally.
function snapshot(overrides = {}) {
  return {
    info: { hosts: HOSTS, port: 18789, token: "a".repeat(64), broadcast_enabled: true },
    hostKind: "wifi",
    probe: { reachable: true, ui_served: true, failure: null, detail: "ok" },
    // The QR carries a claim code, never the info's token.
    code: "482913",
    devices: [],
    phoneProfile: false,
    paired: null,
    error: null,
    pending: "",
    ...overrides,
  };
}

describe("pairBrowserLink", () => {
  it("builds an http link with the token in the fragment", () => {
    const link = pairBrowserLink("192.168.1.20", 18789, "a".repeat(64));
    expect(link.startsWith("http://192.168.1.20:18789/#token=")).toBe(true);
    expect(link).toContain(`token=${"a".repeat(64)}`);
  });

  it("encodes tokens that carry fragment-unsafe characters", () => {
    const link = pairBrowserLink("192.168.1.5", 18789, "abc+def/ghi");
    expect(link).toContain("token=abc%2Bdef%2Fghi");
  });

  it("keeps an operator-supplied origin's scheme and port", () => {
    // The saved address is already an origin: re-assembling it from host+port
    // would turn a TLS-fronted domain back into plain http on the LAN port.
    expect(pairHostLink(HOSTS[1], 18789, "t")).toBe("https://ox.example.com/#token=t");
    expect(pairHostLink(HOSTS[0], 18789, "t")).toBe("http://192.168.1.20:18789/#token=t");
  });

  it("adds the certificate fingerprint only when the gateway serves TLS", () => {
    expect(pairCodeLink(HOSTS[0], 18789, "482913")).toBe(
      "http://192.168.1.20:18789/#pair=482913",
    );
    expect(pairCodeLink(HOSTS[0], 18789, "482913", "abc123")).toBe(
      "http://192.168.1.20:18789/#pair=482913&print=abc123",
    );
  });
});

describe("pairingQrSvg", () => {
  it("renders an inline SVG for the pairing link", () => {
    const svg = pairingQrSvg(pairBrowserLink("192.168.1.20", 18789, "t".repeat(64)));
    expect(svg.startsWith("<svg")).toBe(true);
    expect(svg).toContain("path");
  });
});

describe("currentHost", () => {
  it("honours the picked host kind", () => {
    expect(currentHost({ hosts: HOSTS }, "custom").ip).toBe("ox.example.com");
    expect(currentHost({ hosts: HOSTS }, "wifi").ip).toBe("192.168.1.20");
  });

  it("falls back to the first host — the shell orders Wi-Fi first", () => {
    expect(currentHost({ hosts: HOSTS }, null).kind).toBe("wifi");
    expect(currentHost({ hosts: HOSTS }, "gone").kind).toBe("wifi");
    expect(currentHost({ hosts: [] }, "wifi")).toBe(null);
  });
});

describe("pairPhase", () => {
  it("is idle until broadcasting is on", () => {
    const state = snapshot({ info: { ...snapshot().info, broadcast_enabled: false } });
    expect(pairPhase(state)).toBe("idle");
  });

  it("waits once broadcasting is on and the address answers", () => {
    expect(pairPhase(snapshot())).toBe("waiting");
  });

  it("separates an unreachable address from an unserved one", () => {
    expect(
      pairPhase(snapshot({ probe: { reachable: false, ui_served: false, failure: "refused" } })),
    ).toBe("unreachable");
    expect(pairPhase(snapshot({ probe: { reachable: true, ui_served: false } }))).toBe("noserve");
  });

  it("keeps the paired state when a later probe fails", () => {
    // The phone is already in; a probe result must not walk the modal back out
    // of the state it reached.
    const state = snapshot({ paired: { at: Date.now(), ip: "192.168.1.44" }, probe: { reachable: false } });
    expect(pairPhase(state)).toBe("paired");
  });

  it("distinguishes no address, no facts yet, and a shell error", () => {
    expect(
      pairPhase(snapshot({ info: { hosts: [], port: 18789, token: "t", broadcast_enabled: false } })),
    ).toBe("nohost");
    // Before the shell answers, the sheet is reading — an error card there is a
    // lie the operator reads as "pairing is broken".
    expect(pairPhase(snapshot({ info: null }))).toBe("loading");
    expect(pairPhase(snapshot({ info: null, error: "boom" }))).toBe("error");
    // A failure with facts in hand stays a banner: a failed clear must not take
    // the device ledger away with it.
    expect(pairPhase(snapshot({ error: "boom" }))).toBe("waiting");
  });

  it("shows a pending toggle ahead of the facts it is about to change", () => {
    expect(pairPhase(snapshot({ pending: "Stopping broadcast…" }))).toBe("busy");
  });
});

describe("pairStatusView", () => {
  it("uses the shared status tones for each phase", () => {
    expect(pairStatusView("idle", snapshot()).tone).toBe("off");
    expect(pairStatusView("waiting", snapshot()).tone).toBe("wait");
    expect(
      pairStatusView("paired", snapshot({ paired: { at: Date.now(), ip: "10.0.0.4" } })).tone,
    ).toBe("ok");
    expect(pairStatusView("unreachable", snapshot()).tone).toBe("warn");
  });

  it("names the paired device and the failed address", () => {
    const paired = pairStatusView("paired", snapshot({ paired: { at: Date.now(), ip: "10.0.0.4" } }));
    expect(paired.title).toBe("Paired");
    expect(paired.note).toContain("10.0.0.4");
    expect(pairStatusView("unreachable", snapshot()).note).toContain("same network");
  });
});

describe("pairPhoneBody", () => {
  it("is honest about plain HTTP on the Wi-Fi host", () => {
    const body = pairPhoneBody(snapshot());
    expect(body).toContain("Plain HTTP");
    expect(body).not.toContain("tailscale");
  });

  it("describes a custom address as carrying its own encryption", () => {
    const body = pairPhoneBody(snapshot({ hostKind: "custom" }));
    expect(body).toContain("whatever carries it");
    expect(body).not.toContain("Plain HTTP");
  });

  it("explains browser trust without promising certificate pinning", () => {
    const fingerprint = "f".repeat(64);
    const body = pairPhoneBody(
      snapshot({
        info: {
          hosts: HOSTS,
          port: 18789,
          token: "a".repeat(64),
          broadcast_enabled: true,
          tls_fingerprint: fingerprint,
        },
      }),
    );
    expect(body).toContain(`&amp;print=${fingerprint}`);
    expect(body).toContain("Your browser must trust the certificate");
    expect(body).not.toContain("a different certificate is refused");
    expect(body).toContain("HTTPS");
    expect(body).not.toContain("Plain HTTP");
  });

  it("names master-token rotation separately from phone revocation", () => {
    const body = pairPhoneBody(snapshot());
    expect(body).toContain("Rotate Master Token…");
    expect(body).toContain("Does not revoke paired devices");
    const idle = pairPhoneBody(snapshot({ info: { ...snapshot().info, broadcast_enabled: false } }));
    expect(idle).toContain("Rotate Master Token…");
  });

  it("puts the address switch above the code, not below the fold", () => {
    const body = pairPhoneBody(snapshot());
    expect(body.indexOf("pick-pair-host")).toBeLessThan(body.indexOf("pair-qr-img"));
  });

  it("keeps the address type visible when only one host exists", () => {
    // A Wi-Fi-only Mac still shows the switch, and must not claim an address
    // is missing when it has one.
    const wifiOnly = snapshot({
      info: { hosts: [HOSTS[0]], port: 18789, token: "a".repeat(64), broadcast_enabled: true },
    });
    const body = pairPhoneBody(wifiOnly);
    expect(body).toContain("Pair over");
    expect(body).toContain('data-action="pick-pair-host" data-kind="wifi"');
    expect(body).not.toContain("No Wi-Fi address");

    // Both present: two segments, still no hint.
    const both = pairPhoneBody(snapshot());
    expect(both).not.toContain("No Wi-Fi address");
    expect(both).toContain('data-kind="custom"');
    expect(both).toContain('data-kind="wifi"');
  });

  it("keeps the custom-address field collapsed until it matters", () => {
    // The default flow is scan-the-code: the address editor is noise beside a
    // lone Wi-Fi segment, so it waits behind the affordance.
    const wifiOnly = snapshot({
      info: { hosts: [HOSTS[0]], port: 18789, token: "a".repeat(64), broadcast_enabled: true },
    });
    const body = pairPhoneBody(wifiOnly);
    expect(body).toContain("Use another address");
    expect(body).not.toContain("pair-address-input");
    // Asked for, it appears.
    const open = pairPhoneBody(snapshot({ addressOpen: true }));
    expect(open).toContain("pair-address-input");
    expect(open).toContain('data-action="save-pair-address"');
    // Picking the custom address is asking for it too: the field edits it.
    const picked = pairPhoneBody(snapshot({ hostKind: "custom" }));
    expect(picked).toContain("pair-address-input");
    // A saved custom address shows as its own segment, not as a standing field.
    const both = pairPhoneBody(snapshot());
    expect(both).toContain('data-kind="custom"');
    expect(both).not.toContain("pair-address-input");
  });

  it("offers the address field where a QR would otherwise have no address", () => {
    // No Wi-Fi, no saved address: the modal must still be the place to fix
    // that, not a dead end that only says "no address".
    const body = pairPhoneBody(
      snapshot({ info: { hosts: [], port: 18789, token: "a".repeat(64), broadcast_enabled: true } }),
    );
    expect(body).toContain("No Wi-Fi address");
    expect(body).toContain('data-action="save-pair-address"');
  });

  it("shows no QR until broadcasting is on", () => {
    const body = pairPhoneBody(snapshot({ info: { ...snapshot().info, broadcast_enabled: false } }));
    expect(body).not.toContain("pair-qr-img");
    expect(body).toContain("Not Broadcasting");
    expect(body).toContain('data-action="start-broadcast"');
  });

  it("hands the operator a scan target while waiting", () => {
    const body = pairPhoneBody(snapshot());
    expect(body).toContain('class="pair-qr-img" role="img" aria-label="Pairing QR code"');
    expect(body).toContain('data-action="copy-pairing-link"');
    expect(body).toContain('data-action="stop-broadcast"');
    expect(body).toContain("Waiting for a Device");
    // The Wi-Fi address is the one encoded by default.
    expect(body).toContain("http://192.168.1.20:18789");
  });

  it("switches the QR to the picked address, scheme included", () => {
    const body = pairPhoneBody(snapshot({ hostKind: "custom" }));
    expect(body).toContain("https://ox.example.com/#pair=482913");
    expect(body).not.toContain("https://ox.example.com:18789");
    expect(body).toContain('data-action="pick-pair-host" data-kind="wifi"');
  });

  it("carries a single-use code, never the master token", () => {
    const body = pairPhoneBody(snapshot());
    expect(body).toContain("#pair=482913");
    // The whole point: the image on screen is worthless after one claim, so a
    // photographed QR is not the operator's credential.
    expect(body).not.toContain("#token=");
    expect(body).not.toContain("a".repeat(64));
    expect(body).toContain("482913");
  });

  it("shows the arm button, not a QR, when there is no code", () => {
    const body = pairPhoneBody(snapshot({ code: null }));
    expect(body).toContain("Arm Pairing");
    expect(body).not.toContain("pair-qr-img");
    // No silent fallback to the token link.
    expect(body).not.toContain("#token=");
    expect(body).toContain('data-action="arm-pairing"');
  });

  it("shows when the paired device's credential expires", () => {
    const body = pairPhoneBody(
      snapshot({
        devices: [
          {
            device_id: "dev-1",
            name: "iPhone",
            last_seen_at: "2026-10-22T10:00:00Z",
            // The list carries the deadline: an expiry the operator never sees
            // is indistinguishable from the phone randomly breaking.
            expires_at: "2027-01-20T10:00:00Z",
            revoked_at: null,
          },
        ],
      }),
    );
    expect(body).toContain("expires 2027-01-20");
    // A gateway that predates the field degrades quietly instead of rendering
    // an "Invalid Date".
    const legacy = pairPhoneBody(
      snapshot({
        devices: [{ device_id: "dev-2", name: "iPad", last_seen_at: null, revoked_at: null }],
      }),
    );
    expect(legacy).not.toMatch(/· expires \d{4}-/);
  });

  it("lists paired devices with a per-device Kick", () => {
    const body = pairPhoneBody(
      snapshot({
        devices: [
          {
            device_id: "dev-1",
            name: "David's iPhone",
            last_seen_at: "2026-10-22T10:00:00Z",
            revoked_at: null,
          },
          { device_id: "dev-2", name: "Old iPad", last_seen_at: null, revoked_at: null },
        ],
      }),
    );
    expect(body).toContain("Paired Devices");
    expect(body).toContain("David's iPhone");
    expect(body).toContain('data-action="kick-device" data-id="dev-1"');
    expect(body).toContain('data-action="kick-device" data-id="dev-2"');
    // More than one live row gets a bulk Kick in the header: a ledger left
    // behind by an older build is otherwise cleared one confirm at a time.
    expect(body).toContain('data-action="kick-all-devices"');
    // Revoked devices collapse into one count row with a Clear — the flat
    // graveyard read as an ever-growing list of dead entries.
    const revoked = pairPhoneBody(
      snapshot({
        devices: [
          {
            device_id: "dev-3",
            name: "Kicked phone",
            last_seen_at: null,
            revoked_at: "2026-10-22T11:00:00Z",
          },
          {
            device_id: "dev-4",
            name: "Kicked iPad",
            last_seen_at: null,
            revoked_at: "2026-10-22T12:00:00Z",
          },
        ],
      }),
    );
    expect(revoked).toContain("2 retired devices");
    expect(revoked).toContain('data-action="purge-revoked-devices"');
    expect(revoked).not.toContain('data-id="dev-3"');
    expect(revoked).not.toContain('data-id="dev-4"');
    expect(revoked).not.toContain("Kicked phone");
  });

  it("offers no bulk Kick once the ledger is one device again", () => {
    // The single live row is the designed state (one device at a time); a bulk
    // destroy sitting beside it would only ever be a stray tap.
    const body = pairPhoneBody(
      snapshot({
        devices: [
          { device_id: "dev-1", name: "David's iPhone", last_seen_at: null, revoked_at: null },
        ],
      }),
    );
    expect(body).toContain("Paired Device");
    expect(body).not.toContain("Paired Devices");
    expect(body).not.toContain('data-action="kick-all-devices"');
    expect(body).toContain('data-action="kick-device" data-id="dev-1"');
  });

  it("keeps the device ledger and its Clear reachable without broadcasting", () => {
    // A grant the operator can only see while the network is open is a grant
    // they cannot retire from the state they are actually in.
    const body = pairPhoneBody(
      snapshot({
        info: { ...snapshot().info, broadcast_enabled: false },
        devices: [
          { device_id: "dev-1", name: "David's iPhone", last_seen_at: null, revoked_at: null },
          {
            device_id: "dev-2",
            name: "Retired iPad",
            last_seen_at: null,
            revoked_at: "2026-10-22T09:00:00Z",
          },
        ],
      }),
    );
    expect(body).toContain("Not Broadcasting");
    expect(body).toContain("David's iPhone");
    expect(body).toContain('data-action="kick-device" data-id="dev-1"');
    expect(body).toContain('data-action="purge-revoked-devices"');
    // The one-at-a-time rule is stated, so a one-row ledger is not a mystery.
    expect(body).toContain("One at a time");
  });

  it("keeps the ledger on screen when the failure is an action, not the facts", () => {
    const body = pairPhoneBody(
      snapshot({
        error: "Request failed (HTTP 500)",
        devices: [{ device_id: "dev-1", name: "David's iPhone", last_seen_at: null, revoked_at: null }],
      }),
    );
    // The banner names the failure; the sheet keeps working around it.
    expect(body).toContain("Request failed (HTTP 500)");
    expect(body).not.toContain("Something Went Wrong");
    expect(body).toContain('data-action="kick-device" data-id="dev-1"');
    expect(body).toContain("pair-qr-img");
  });

  it("says it is reading instead of claiming failure before the facts land", () => {
    const body = pairPhoneBody(snapshot({ info: null }));
    expect(body).toContain("Reading Pairing Facts");
    expect(body).not.toContain("Something Went Wrong");
    expect(body).not.toContain('data-action="start-broadcast"');
  });

  it("offers a way back in when the facts could not be read", () => {
    const body = pairPhoneBody(snapshot({ info: null, error: "boom" }));
    expect(body).toContain("Something Went Wrong");
    expect(body).toContain("boom");
    // The status note already names the failure — the banner would repeat it
    // right below.
    expect(body.match(/boom/g)).toHaveLength(1);
    // A dead sheet with no retry leaves quitting the app as the only exit.
    expect(body).toContain('data-action="pair-phone"');
  });

  it("offers the HTTPS switch beside the code in the opt-out state", () => {
    // HTTPS is the pairing default; this state is what an explicit
    // opt-out (or a pre-default config) renders — switch, not config advice.
    const body = pairPhoneBody(snapshot());
    expect(body).toContain('data-action="toggle-pair-tls" data-enabled="true"');
    expect(body).toContain("Turn on HTTPS");
    // The scope line points at the button, never at a config key.
    expect(body).toContain("Turn on HTTPS below");
    expect(body).not.toContain("[gateway] tls");
  });

  it("shows the off switch once the gateway serves HTTPS", () => {
    const fingerprint = "c".repeat(64);
    const body = pairPhoneBody(
      snapshot({ info: { ...snapshot().info, tls_fingerprint: fingerprint } }),
    );
    expect(body).toContain('data-action="toggle-pair-tls" data-enabled="false"');
    expect(body).toContain("Turn off HTTPS");
    // The QR still carries the fingerprint for clients that support pinning.
    expect(body).toContain(`print=${fingerprint}`);
  });

  it("keeps the TLS switch reachable while not broadcasting", () => {
    const body = pairPhoneBody(snapshot({ info: { ...snapshot().info, broadcast_enabled: false } }));
    expect(body).toContain('data-action="toggle-pair-tls"');
  });

  it("tells a phone-profile page that pairing is the Mac's job", () => {
    const body = pairPhoneBody(snapshot({ phoneProfile: true }));
    expect(body).toContain("This Device Is Paired");
    expect(body).not.toContain("pick-pair-host");
    expect(body).not.toContain("data-action=\"start-broadcast\"");
  });

  it("confirms the pairing instead of asking for another scan", () => {
    const body = pairPhoneBody(snapshot({ paired: { at: Date.now(), ip: "192.168.1.44" } }));
    expect(body).toContain("pair-status--ok");
    expect(body).toContain("Paired");
    expect(body).toContain("You're all set");
    expect(body).toContain('data-action="pair-another"');
    // The code has done its job — a success screen that still says "point your
    // camera at the code" reads as if nothing happened.
    expect(body).not.toContain("pair-qr-img");
  });

  it("keeps the off switch reachable when the address does not answer", () => {
    const body = pairPhoneBody(
      snapshot({ probe: { reachable: false, ui_served: false, failure: "refused" } }),
    );
    expect(body).toContain('data-action="stop-broadcast"');
  });

  it("tells the operator what to fix when the address does not answer", () => {
    const body = pairPhoneBody(
      snapshot({ probe: { reachable: false, ui_served: false, failure: "refused" } }),
    );
    expect(body).toContain("Can't Reach");
    expect(body).toContain('data-action="arm-pairing"');
    expect(body).not.toContain("pair-qr-img");
  });

  it("explains a gateway built without the browser bundle", () => {
    const body = pairPhoneBody(snapshot({ probe: { reachable: true, ui_served: false } }));
    expect(body).toContain("Rebuild the Gateway");
    expect(body).not.toContain("pair-qr-img");
  });
});

describe("manual pairing lifecycle", () => {
  const content = () => document.querySelector("#modalContent").innerHTML;
  const requestPaths = () => invokeMock.mock.calls.filter(([command]) => command === "gateway_request")
    .map(([, args]) => [args.method, args.path]);
  const close = () => document.querySelector("#modal").dispatchEvent(new Event("close"));

  function mockGateway() {
    const device = { device_id: "old", created_at: new Date().toISOString(), last_ip: "192.168.1.44" };
    const ledger = { devices: [device] };
    invokeMock.mockReset();
    invokeMock.mockImplementation(async (command, args) => {
      if (command === "remote_pairing_info") return { hosts: HOSTS, port: 18789, broadcast_enabled: true };
      if (command === "verify_pairing_reachability") return { reachable: true, ui_served: true };
      if (command !== "gateway_request") throw new Error(`unexpected command ${command}`);
      switch (args.path) {
        case "/api/v1/devices": return { status: 200, body: JSON.stringify(ledger) };
        case "/api/v1/pairing/code": return { status: 200, body: JSON.stringify({ id: "arm-1", code: "482913", expires_in_seconds: 120 }) };
        case "/api/v1/pairing/code/arm-1": return { status: 204, body: "" };
        default: throw new Error(`unexpected path ${args.path}`);
      }
    });
    return { device, ledger };
  }

  it("does not mint or poll until armed and does not mistake a reconnect for pairing", async () => {
    vi.useFakeTimers();
    try {
      const { device, ledger } = mockGateway();
      await openPairPhoneModal();
      expect(content()).toContain("Pairing Is Off");
      expect(content()).not.toContain("pair-qr-img");
      await vi.advanceTimersByTimeAsync(10_000);
      expect(requestPaths()).toEqual([["GET", "/api/v1/devices"]]);
      await armPairing();
      expect(content()).toContain("Waiting for a Device");
      expect(content()).toContain("pair-qr-img");
      device.last_seen_at = new Date().toISOString();
      await vi.advanceTimersByTimeAsync(2000);
      expect(content()).toContain("Waiting for a Device");
      ledger.devices = [{ ...device, device_id: "arm-1" }];
      await vi.advanceTimersByTimeAsync(2000);
      expect(content()).toContain("You're all set");
      expect(content()).toContain("192.168.1.44");
      const requests = requestPaths();
      await vi.advanceTimersByTimeAsync(10_000);
      expect(requestPaths()).toEqual(requests);
    } finally {
      close();
      vi.useRealTimers();
    }
  });

  it.each(["cancel", "close", "expire"])("disarms on %s and reopens without a QR", async (reason) => {
    vi.useFakeTimers();
    try {
      mockGateway();
      await openPairPhoneModal();
      await armPairing();
      if (reason === "cancel") await cancelPairing();
      if (reason === "close") close();
      if (reason === "expire") await vi.advanceTimersByTimeAsync(120_000);
      expect(requestPaths()).toContainEqual(["DELETE", "/api/v1/pairing/code/arm-1"]);
      const requests = requestPaths();
      await vi.advanceTimersByTimeAsync(10_000);
      expect(requestPaths()).toEqual(requests);
      await openPairPhoneModal();
      expect(content()).toContain("Pairing Is Off");
      expect(content()).not.toContain("pair-qr-img");
    } finally {
      close();
      vi.useRealTimers();
    }
  });

  it("cancels a code that arrives after close without reopening the sheet", async () => {
    mockGateway();
    await openPairPhoneModal();
    const normal = invokeMock.getMockImplementation();
    let resolveIssue;
    invokeMock.mockImplementation((command, args) => args?.path === "/api/v1/pairing/code"
      ? new Promise((resolve) => { resolveIssue = resolve; }) : normal(command, args));
    const arm = armPairing();
    await vi.waitFor(() => expect(resolveIssue).toBeTypeOf("function"));
    close();
    resolveIssue({ status: 200, body: JSON.stringify({ id: "arm-1", code: "482913", expires_in_seconds: 120 }) });
    await arm;
    expect(requestPaths()).toContainEqual(["DELETE", "/api/v1/pairing/code/arm-1"]);
    expect(content()).not.toContain("pair-qr-img");
  });
});

// The overlay close-retain audit: the pairing facts carry the
// gateway host list + pairing token, and the waiting state can hold a peer
// event. A closed sheet must not keep them resident — reopening after a
// failed facts read must show the fresh error, never the previous sheet's
// hosts/QR.
describe("pair sheet close releases the last fetched facts", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("drops the pairing info when the dialog closes", async () => {
    vi.useFakeTimers();
    try {
      invokeMock.mockImplementation(async (command) => {
        if (command === "remote_pairing_info") {
          return { hosts: HOSTS, port: 18789, token: "a".repeat(64), broadcast_enabled: true };
        }
        if (command === "verify_pairing_reachability") {
          return { reachable: true, ui_served: true, failure: null, detail: "ok" };
        }
        if (command === "gateway_request") {
          return { status: 200, body: JSON.stringify({ events: [] }) };
        }
        throw new Error(`unexpected command ${command}`);
      });

      const opened = openPairPhoneModal();
      await vi.advanceTimersByTimeAsync(0);
      await opened;
      const content = () => document.querySelector("#modalContent").innerHTML;
      expect(content()).toContain("Pair over");

      document.querySelector("#modal").dispatchEvent(new Event("close"));

      // A reopen that cannot read fresh facts renders the failure with no
      // stale host list or QR: `session.info` was released on close.
      invokeMock.mockImplementation(async () => {
        throw new Error("pairing facts unavailable");
      });
      const reopened = openPairPhoneModal();
      await vi.advanceTimersByTimeAsync(0);
      await reopened;
      expect(content()).toContain("pairing facts unavailable");
      expect(content()).not.toContain("Pair over");
      expect(content()).not.toContain("pair-qr-img");
    } finally {
      vi.useRealTimers();
    }
  });
});

// The pre-pairing sheet teaches in ONE render (F-DEL-39): the status pill is
// the state readout and the broadcast card beside it is the teacher — payoff,
// cost, safety, and exactly one action. The phase tests below pin the enum;
// these pin the composition, because dropping the idle clause from the sheet
// would lose the entire lesson while every other suite stayed green.
describe("the pre-pairing sheet teaches — pill and card as one unit", () => {
  const idleBody = () =>
    pairPhoneBody(snapshot({ info: { ...snapshot().info, broadcast_enabled: false } }));

  it("ships the state readout AND its teacher in the same render", () => {
    const body = idleBody();
    // The pill states the condition...
    expect(body).toContain("Not Broadcasting");
    // ...and the card states the payoff, the cost, the default, and the
    // safety rule.
    expect(body).toContain("Start Broadcasting");
    expect(body).toContain("so your phone can reach it");
    expect(body).toContain("active runs are interrupted");
    expect(body).toContain("Pairing rides HTTPS by default");
    expect(body).toContain("pair on a network you trust");
  });

  it("exactly one action: one start control, no stop while nothing broadcasts", () => {
    const body = idleBody();
    expect(body.match(/data-action="start-broadcast"/g) || []).toHaveLength(1);
    expect(body).not.toContain('data-action="stop-broadcast"');
  });

  it("the pairing clause is source-pinned — losing idle loses the teacher", () => {
    const src = readFileSync(join(import.meta.dirname, "pair-phone.js"), "utf8");
    expect(src).toMatch(
      /phase === "idle" \? broadcastCard\(\) : ""/,
    );
  });

  it("the teacher's body stays inside the house help budget", () => {
    const body = idleBody();
    const teacher = (body.match(/<p>[^]*?<\/p>/g) || []).find((p) =>
      p.includes("Bind the gateway"),
    );
    expect(teacher, "broadcast card body").toBeTruthy();
    const text = teacher.replace(/<\/?p>/g, "").replace(/\s+/g, " ").trim();
    expect(text.length).toBeLessThanOrEqual(240);
  });
});

// One sheet, one direction: a local window pairs a device. Mac-to-Mac pairing
// is off for now, so the sheet advertises no second direction, and a window that
// is already a client gets the way back to local instead of pairing controls.
describe("the Pair sheet's only direction", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("offers no second direction", () => {
    const body = pairPhoneBody(snapshot());
    expect(body).not.toContain('data-action="pair-side"');
    expect(body).not.toContain("Connect to a Mac");
    // The QR is still the hero of the one flow that remains.
    expect(body).toContain("pair-qr-img");
  });

  it("renders the client notice as the whole sheet", () => {
    const body = pairPhoneBody(snapshot({ clientWindow: true }));
    expect(body).toContain("This Window Is a Client");
    expect(body).toContain('data-action="disconnect-client"');
    expect(body).not.toContain("pair-status");
    expect(body).not.toContain("start-broadcast");
  });

  it("reads no facts for a client window — the host owns the pairing", async () => {
    const previousBaseUrl = state.baseUrl;
    try {
      state.baseUrl = "";
      state.clientMode = true;
      await openPairPhoneModal();
      const content = document.querySelector("#modalContent").innerHTML;
      expect(content).toContain("This Window Is a Client");
      expect(content).toContain('data-action="disconnect-client"');
      expect(content).not.toContain("pair-qr");
      expect(invokeMock).not.toHaveBeenCalled();
    } finally {
      state.clientMode = false;
      state.baseUrl = previousBaseUrl;
    }
  });
});
