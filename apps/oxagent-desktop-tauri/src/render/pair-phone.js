// Pair a Device — the desktop half of the remote-pairing flow.
//
// Network access can stay enabled for already paired devices. A new device
// needs an explicit arm and a short-lived QR claim code, never the master token.

import { invoke } from "@tauri-apps/api/core";
import qrcode from "../lib/qrcode.js";
import { state } from "../state.js";
import { esc, railTimeText } from "../state/format.js";
import { icon } from "../lib/icons.js";
import { gateway } from "../api.js";
import {
  confirmModal,
  modalHead,
  showModal,
  showToast,
} from "./_internal.js";

/// How often the waiting modal asks whether a device connected. Two seconds
/// is under the threshold where a human wonders whether the scan registered,
/// and each poll is one loopback request.
const PAIR_POLL_MS = 2000;

/// Everything the modal renders from. Module-scoped because the single
/// `<dialog>` is re-rendered in place (never stacked); the close listener
/// below clears it so a poll can't outlive the modal.
const session = {
  open: false,
  info: null,
  /// Which of `info.hosts` the QR encodes — a host kind, so a re-render after
  /// fresh facts keeps the operator's choice.
  hostKind: null,
  /// Last `verify_pairing_reachability` result for the selected address.
  probe: null,
  /// The one-time claim code the QR carries while pairing is armed.
  code: null,
  /// Paired devices, for the Kick row. Empty until the read succeeds.
  devices: [],
  /// True while the operator has the custom-address field expanded from the
  /// quiet "Pair over" row; the field otherwise only shows when a custom
  /// address is picked (or none exists to pick).
  addressOpen: false,
  /// True when this page itself runs under a device (phone-profile) token —
  /// pairing and device management then belong to the operator's Mac.
  phoneProfile: false,
  /// The peer event that turned the modal green: `{ at, ip }`.
  paired: null,
  error: null,
  /// What a pending toggle is doing, shown while `phase === "busy"`.
  pending: "",
  generation: 0,
  armId: null,
  expiry: null,
  issuing: false,
  poll: null,
};

/// True when this window is a client of another Mac (see `openPairPhoneModal`):
/// the sheet then carries only the way back to local.
session.clientWindow = false;

const dialog = document.querySelector("#modal");
dialog?.addEventListener("close", () => {
  session.open = false;
  void disarm();
  session.info = null;
  session.devices = [];
  session.hostKind = null;
  session.probe = null;
  session.paired = null;
  session.error = null;
  session.pending = "";
});
window.addEventListener("pagehide", () => { void disarm(); });

/* ─── Wire + view contracts (pure — unit-tested) ─── */

/// The browser pairing link. The token rides the fragment (`#token=…`), which
/// browsers never send with a request and the served page removes from the
/// address bar on load. Pure — unit-tested.
export function pairBrowserLink(ip, port, token) {
  return `http://${ip}:${port}/#token=${encodeURIComponent(token)}`;
}

/// The origin a host entry is dialed at: an operator-supplied entry IS an
/// origin — scheme, port, and all — so it is used verbatim, which is what lets
/// a TLS-fronted domain produce an `https://` code; a Wi-Fi entry is assembled
/// from its address and this gateway's port. Pure — unit-tested.
export function hostOrigin(host, port) {
  if (host?.origin) return host.origin.replace(/\/+$/, "");
  return `http://${host?.ip ?? ""}:${port}`;
}

/// The pairing link for one host entry. Pure — unit-tested.
export function pairHostLink(host, port, token) {
  return `${hostOrigin(host, port)}/#token=${encodeURIComponent(token)}`;
}

/// The QR link: a one-time claim code, not a token. The phone exchanges it for
/// its own device token, so a photographed code is worth nothing after the one
/// use and the image on screen never holds the operator's master credential.
/// Native clients can use the `print` fingerprint. The browser uses its own
/// certificate trust checks. Pure — unit-tested.
export function pairCodeLink(host, port, code, fingerprint = null) {
  const base = `${hostOrigin(host, port)}/#pair=${encodeURIComponent(code)}`;
  return fingerprint ? `${base}&print=${encodeURIComponent(fingerprint)}` : base;
}

/// The QR for a pairing link, as an inline SVG string (crisp at any size,
/// theme-agnostic black-on-white modules).
export function pairingQrSvg(link) {
  const qr = qrcode(0, "M");
  qr.addData(link);
  qr.make();
  return qr.createSvgTag({ cellSize: 4, margin: 2 });
}

/// The address the QR encodes: the operator's pick when it still exists, else
/// the first host (the shell orders Wi-Fi before tailnet). Pure.
export function currentHost(info, hostKind) {
  const hosts = info?.hosts ?? [];
  return hosts.find((host) => host.kind === hostKind) ?? hosts[0] ?? null;
}

/// The modal's phase, derived from the facts rather than tracked separately —
/// every render recomputes it, so a stale phase can't survive a refresh. Pure.
///
/// "No facts yet" is its own phase, not a failure: the sheet paints
/// synchronously before the shell's file-reading invoke settles, and an error
/// card in that frame reads as "pairing is broken" when nothing has gone wrong.
/// An error with facts in hand stays a banner over a working sheet — a failed
/// clear must not take the device list away with it.
export function pairPhase(state) {
  if (!state.info) return state.error ? "error" : "loading";
  if (state.pending) return "busy";
  if (!(state.info.hosts ?? []).length) return "nohost";
  if (!state.info.broadcast_enabled) return "idle";
  if (state.paired) return "paired";
  if (state.probe && !state.probe.reachable) return "unreachable";
  if (state.probe && !state.probe.ui_served) return "noserve";
  return state.code ? "waiting" : "disarmed";
}

/// The status pill's tone, glyph, and copy for a phase. Tone maps onto the
/// shared status colors: `off` grey, `wait` accent, `ok` green, `warn` red.
export function pairStatusView(phase, state) {
  const host = currentHost(state.info, state.hostKind);
  switch (phase) {
    case "loading":
      return {
        tone: "wait",
        glyph: spinnerGlyph(),
        title: "Reading Pairing Facts",
        note: "Checking this Mac's addresses and paired devices.",
      };
    case "busy":
      return { tone: "wait", glyph: spinnerGlyph(), title: state.pending || "Working…", note: "" };
    case "idle":
      return {
        tone: "off",
        glyph: dotGlyph(),
        title: "Not Broadcasting",
        note: "This Mac's gateway is open to itself only — nothing on your network can reach it.",
      };
    case "disarmed":
      return {
        tone: "off",
        glyph: dotGlyph(),
        title: "Pairing Is Off",
        note: "Already paired devices can still connect. Arm pairing only when you’re ready to scan.",
      };
    case "waiting":
      return {
        tone: "wait",
        glyph: spinnerGlyph(),
        title: "Waiting for a Device",
        note: "Scan the code below with your phone's camera.",
      };
    case "paired":
      return {
        tone: "ok",
        glyph: checkGlyph(),
        title: "Paired",
        note: `Opened from ${state.paired?.ip ?? "your device"} · ${railTimeText(new Date(state.paired?.at ?? Date.now()).toISOString())}.`,
      };
    case "unreachable":
      return {
        tone: "warn",
        glyph: warnGlyph(),
        title: host ? `Can't Reach ${host.origin}` : "Can't Reach This Mac",
        note:
          state.probe?.failure === "timeout"
            ? "The address didn't answer. If a VPN is connected, try again — or check the address below."
            : "Nothing answered there. Check that your phone is on the same network as this Mac.",
      };
    case "noserve":
      return {
        tone: "warn",
        glyph: warnGlyph(),
        title: "The App Isn't Being Served",
        note: "The gateway is reachable but has no browser build compiled in.",
      };
    case "nohost":
      return {
        tone: "warn",
        glyph: warnGlyph(),
        title: "No Network Address Found",
        note: "This Mac has no Wi-Fi address. Set the address your phone reaches it by.",
      };
    default:
      return {
        tone: "warn",
        glyph: warnGlyph(),
        title: "Something Went Wrong",
        note: state.error || "The pairing facts could not be read.",
      };
  }
}

function dotGlyph() {
  return `<span class="pair-dot"></span>`;
}

function spinnerGlyph() {
  return `<span class="pair-spinner" aria-hidden="true"></span>`;
}

function checkGlyph() {
  return `<span class="pair-check">${icon("check")}</span>`;
}

function warnGlyph() {
  return `<span class="pair-warn">${icon("warning")}</span>`;
}

/* ─── Markup ─── */

/// The modal body for a state snapshot. Pure — unit-tested: the tests assert
/// the per-phase markup (QR while waiting, the check once paired) without
/// mounting the dialog.
export function pairPhoneBody(state) {
  // A phone-profile page (its token is a device token) has no pairing powers:
  // minting codes, reading pairing activity, and kicking siblings are all
  // operator-only server-side, so the sheet says where they live instead of
  // rendering controls that would fail.
  if (state.phoneProfile) {
    return `
    <div class="modal-body pair-body">
      <div class="settings-card pair-card">
        <div>
          <h3>This Device Is Paired</h3>
          <p>Pairing and device management belong to the Mac's own app. This
          phone holds its own token — it cannot mint codes, watch pairing
          activity, or kick its siblings, by design. Kicking this device is one
          row on the Mac.</p>
        </div>
      </div>
    </div>`;
  }
  // A client window cannot pair anything — the host owns its devices — so the
  // sheet drops the QR machinery and keeps only the way back to local.
  if (state.clientWindow) return clientWindowBody();
  const phase = pairPhase(state);
  const view = pairStatusView(phase, state);
  const host = currentHost(state.info, state.hostKind);
  const detail = phase === "noserve" ? noserveCard() : "";
  // A sheet that could not read its facts still needs a way back in, and a
  // broadcast that is on but answering nothing still needs its off switch —
  // otherwise the only way out of either state is quitting the app.
  const failed =
    phase === "unreachable" || phase === "noserve"
      ? `<div class="pair-footnote">
          <button type="button" data-action="arm-pairing">Check and Arm Again</button>
          <button type="button" data-action="stop-broadcast">Stop Broadcasting</button>
        </div>`
      : phase === "error"
        ? `<div class="pair-footnote">
          <button type="button" data-action="pair-phone">Try Again</button>
        </div>`
        : "";
  const broadcastOff = phase === "idle" ? broadcastCard() : "";
  const arm = phase === "disarmed" ? `
    <div class="settings-card pair-card">
      <div><h3>Pair a New Device</h3><p>Show a single-use QR code for up to two minutes.</p><p>Use HTTPS on a trusted network and share the QR only with your device. A paired device can access your sessions whenever it can reach the gateway, until its access expires or is revoked.</p></div>
      <div class="pair-actions">
        <button type="button" class="primary" data-action="arm-pairing">Arm Pairing</button>
        <button type="button" data-action="stop-broadcast">Stop Broadcasting</button>
      </div>
    </div>` : "";
  const qr = phase === "waiting" ? qrCard(state, host) : "";
  // The HTTPS switch sits right under the code, where the plain-HTTP warning
  // points: the fix for an unencrypted pairing is one button, not a config
  // key the operator has to go find.
  const tlsRow = ["idle", "disarmed", "waiting"].includes(phase) ? tlsFootnote(state) : "";
  const done = phase === "paired" ? pairedCard() : "";
  // The address switch sits above the code: on a small window the whole QR
  // card can fill the viewport, and a picker below the fold might as well not
  // exist — the operator picks the network first, then scans.
  const picker = ["disarmed", "waiting", "nohost", "unreachable", "noserve"].includes(phase) ? hostPicker(state) : "";
  const rotate = ["idle", "disarmed", "waiting", "paired"].includes(phase) ? masterTokenRow() : "";
  const devices = devicesCard(state);
  // The error phase names the failure in its own status note; the banner is
  // for a failure over a sheet that still works.
  const banner =
    state.error && phase !== "error" ? `<div class="modal-error">${esc(state.error)}</div>` : "";
  return `
    <div class="modal-body pair-body">
      <div class="pair-status pair-status--${view.tone}" role="status" aria-live="polite">
        <span class="pair-status-badge" aria-hidden="true">${view.glyph}</span>
        <div class="pair-status-copy">
          <strong>${esc(view.title)}</strong>
          ${view.note ? `<span>${esc(view.note)}</span>` : ""}
        </div>
      </div>
      ${banner}
      ${broadcastOff}
      ${arm}
      ${detail}
      ${picker}
      ${qr}
      ${tlsRow}
      ${done}
      ${devices}
      ${failed}
      ${rotate}
    </div>`;
}

/// The client window's whole sheet. This window is showing another Mac's
/// gateway, so pairing and its paired-device ledger belong to that Mac; the one
/// useful control is the way back to this Mac's own gateway.
function clientWindowBody() {
  return `
    <div class="modal-body pair-body">
      <div class="settings-card pair-card">
        <div>
          <h3>This Window Is a Client</h3>
          <p>It is showing another Mac's OxAgent — pairing and paired devices
          belong to that Mac, and are managed there. Disconnecting brings this
          window back to its own Mac.</p>
        </div>
        <button type="button" class="primary" data-action="disconnect-client">Disconnect</button>
      </div>
    </div>`;
}

/// The HTTPS switch: current state plus the one-click move. `tls_fingerprint`
/// is present exactly when `[gateway] tls` is configured (the shell reads the
/// config and hashes the certificate), so it is the state — no second guess.
/// The web build has no shell to mint a certificate through, so it renders
/// nothing (the phone-profile guard above already routes phones away).
function tlsFootnote(state) {
  if (state.webMode || !state.info) return "";
  const on = Boolean(state.info.tls_fingerprint);
  return `
    <div class="pair-footnote pair-tls">
      <button type="button" ${on ? "" : 'class="primary"'} data-action="toggle-pair-tls" data-enabled="${on ? "false" : "true"}">
        ${on ? "Turn off HTTPS" : "Turn on HTTPS"}
      </button>
      <span>${
        on
          ? "HTTPS is on — this Mac uses its own certificate. Your browser must trust that certificate separately."
          : "HTTPS is off — pairing rides plain HTTP. Turning it on mints a certificate and restarts the gateway."
      }</span>
    </div>`;
}

function broadcastCard() {
  return `
    <div class="settings-card pair-card">
      <div>
        <h3>Start Broadcasting</h3>
        <p>Bind the gateway to this network so your phone can reach it. The
        gateway restarts — active runs are interrupted.
        Pairing rides HTTPS by default — the QR pins this Mac's
        certificate; pair on a network you trust.</p>
      </div>
      <button type="button" class="primary" data-action="start-broadcast">
        Start Broadcasting
      </button>
    </div>`;
}

function qrCard(state, host) {
  if (!host) return "";
  const scope = state.info.tls_fingerprint
    ? "HTTPS. Your browser must trust the certificate; the QR code does not establish browser trust."
    : host.kind === "custom"
      ? "Your own address — whatever carries it (a VPN, a proxy, or HTTPS below) is what encrypts the traffic."
      : "Plain HTTP on this Wi-Fi — anyone on the network can read the traffic. Turn on HTTPS below, or pair over a network that encrypts it.";
  const link = pairCodeLink(host, state.info.port, state.code, state.info.tls_fingerprint);
  return `
    <div class="settings-card pair-qr">
      <div class="pair-qr-img" role="img" aria-label="Pairing QR code">${pairingQrSvg(link)}</div>
      <div class="pair-qr-meta">
        <code class="pair-qr-url">${esc(hostOrigin(host, state.info.port))}</code>
        <p class="pair-qr-code-line">Code <code class="pair-qr-code">${esc(state.code)}</code></p>
        <p class="pair-qr-scope">${esc(scope)}</p>
        <p class="pair-qr-scope">Single use, expires in two minutes. This Mac keeps
        one paired device at a time — pairing a phone or another Mac retires the
        one it replaces, so a lost device is kicked below instead of resetting
        everything.</p>
        <div class="pair-actions">
          <button type="button" class="primary" data-action="copy-pairing-link" data-link="${esc(link)}">Copy Link</button>
          <button type="button" data-action="cancel-pairing">Cancel Pairing</button>
          <button type="button" data-action="stop-broadcast">Stop Broadcasting</button>
        </div>
      </div>
    </div>`;
}

/// The paired-device ledger with per-device revocation. One device at a time
/// is the rule: a fresh claim retires the device it replaces, so this never
/// grows into a column of live grants nobody remembers minting. The live row
/// keeps the Kick that makes a lost phone a one-tap problem; the retired ones
/// collapse into one count row with a Clear, because a record the operator
/// cannot clear is not a record, it is a leak.
///
/// A ledger that already holds several live rows (they predate the rule) gets
/// one bulk Kick in the header: sixteen rows is sixteen confirms, and the
/// operator has no per-row reason to pick among them.
/// The credential's remaining life, shown beside the last-seen stamp. Expiry is
/// invisible state otherwise, and a phone that stops working with no warning
/// reads as a fault rather than a policy.
function deviceExpiryNote(device) {
  if (!device?.expires_at) return "";
  const expires = new Date(device.expires_at);
  if (Number.isNaN(expires.getTime())) return "";
  return ` · expires ${expires.toISOString().slice(0, 10)}`;
}

function devicesCard(state) {
  if (state.webMode) return "";
  const devices = state.devices ?? [];
  const active = devices.filter((device) => !device.revoked_at);
  const revokedCount = devices.length - active.length;
  if (!devices.length) return "";
  return `
    <div class="settings-card pair-devices">
      <div class="pair-devices-head">
        <span><strong>${active.length === 1 ? "Paired Device" : "Paired Devices"}</strong></span>
        ${active.length > 1 ? `<button type="button" class="link" data-action="kick-all-devices">Kick all</button>` : ""}
      </div>
      <small class="pair-devices-note">One at a time — pairing another retires the
      one it replaces, and a retired device's token stops working.</small>
      <ul>
        ${active
          .map(
            (device) => `
          <li>
            <span>${esc(device.name)}</span>
            <small>${device.last_seen_at ? esc(railTimeText(new Date(device.last_seen_at))) : "never connected"}${deviceExpiryNote(device)}</small>
            <button type="button" data-action="kick-device" data-id="${esc(device.device_id)}">Kick</button>
          </li>`,
          )
          .join("")}
        ${revokedCount
          ? `
          <li class="pair-devices-revoked">
            <span>${revokedCount} retired device${revokedCount === 1 ? "" : "s"}</span>
            <button type="button" class="link" data-action="purge-revoked-devices">Clear</button>
          </li>`
          : ""}
      </ul>
    </div>`;
}

/// The success state: the scan resolved, so the QR has done its job and the
/// modal stops asking for one. What matters now is that the device is in and
/// what to do next.
function pairedCard() {
  return `
    <div class="settings-card pair-qr pair-done">
      <div class="pair-done-badge" aria-hidden="true">${icon("check")}</div>
      <h3>You're all set</h3>
      <p>OxAgent is open on your phone — same threads, same workspace. Add it to
      your Home Screen for one-tap access.</p>
      <p class="pair-push-hint">Turn on push and this phone pings when a run
      finishes or an approval is waiting — even with the app closed.</p>
      <div class="pair-actions">
        <button type="button" class="primary" data-action="enable-push">Enable Notifications</button>
        <button type="button" data-action="pair-another">Pair Another Device</button>
        <button type="button" data-action="stop-broadcast">Stop Broadcasting</button>
      </div>
    </div>`;
}

function hostPicker(state) {
  const hosts = state.info?.hosts ?? [];
  const selected = currentHost(state.info, state.hostKind);
  // Every address kind that exists stays on screen — a switch that vanishes
  // when the network changes reads as a modal that lost the choice. A missing
  // Wi-Fi address gets a hint rather than a segment that would encode nothing.
  const kinds = new Set(hosts.map((host) => host.kind));
  const hint = !kinds.has("wifi")
    ? "No Wi-Fi address — set the address your phone reaches this Mac by."
    : "";
  const custom = hosts.find((host) => host.kind === "custom");
  const segments = hosts.length
    ? `<div class="segment-control pair-host-picker" role="group" aria-label="Pairing address">
        ${hosts
          .map(
            (host) => `
          <button type="button" class="${host.kind === selected?.kind ? "active" : ""}"
            aria-pressed="${host.kind === selected?.kind}"
            data-action="pick-pair-host" data-kind="${esc(host.kind)}">${esc(host.label)}</button>`,
          )
          .join("")}
      </div>`
    : "";
  // The address field is the custom-address editor, not a standing fixture:
  // it shows when a custom address is picked (editing), when there is nothing
  // else to pick (the no-host fix), or when the operator asks for it. An
  // always-open field next to a lone Wi-Fi segment reads as UI noise.
  const addressOpen = Boolean(state.addressOpen) || selected?.kind === "custom" || !hosts.length;
  const addAddress =
    !state.webMode && !custom && hosts.length
      ? `<button type="button" class="pair-over-add" data-action="toggle-pair-address">
          ${state.addressOpen ? "Hide address" : "Use another address…"}</button>`
      : "";
  return `
    <div class="pair-over">
      <span class="pair-over-row">
        <span class="pair-over-label">Pair over</span>
        ${segments}
        ${addAddress}
        ${hint ? `<small class="pair-over-hint">${esc(hint)}</small>` : ""}
      </span>
      ${addressOpen ? pairAddressRow(custom) : ""}
    </div>`;
}

/// The operator's own address: the one way a QR works from another network
/// without the product shipping a tunnel. The shell stores a finished origin,
/// so this field accepts a host, a host and port, or a full http(s) URL. The
/// browser build has no shell to write it through, so it renders nothing.
function pairAddressRow(custom) {
  if (state.webMode) return "";
  return `
      <div class="pair-address">
        <div class="pair-address-row">
          <label for="pair-address-input">This Mac's address</label>
          <input id="pair-address-input" type="text" inputmode="url" autocomplete="off"
            spellcheck="false" placeholder="host, host:port, or https://…"
            value="${esc(custom?.ip ?? "")}" />
          <button type="button" data-action="save-pair-address">Save</button>
        </div>
        <small class="pair-address-note">A name, a domain, or a VPN address your phone
        reaches this Mac by. A bare host pairs over this gateway's port.</small>
      </div>`;
}

function noserveCard() {
  return `
    <div class="settings-card pair-card">
      <div>
        <h3>Rebuild the Gateway</h3>
        <p>The running gateway binary was compiled without the browser build, so
        a phone opening the link would get an empty page. Rebuild it with the
        frontend bundle (<code>npm run web:build</code>, then restart the
        gateway), then check again.</p>
      </div>
    </div>`;
}

function masterTokenRow() {
  return `
    <div class="pair-footnote">
      <button type="button" class="link" data-action="rotate-pairing-token">Rotate Master Token…</button>
      <span>Invalidates the old master token. Does not revoke paired devices;
      use Kick in the device list for that.</span>
    </div>`;
}

/* ─── Flows ─── */

/// Open the sheet and read the current facts. The entry point behind the
/// Settings card's button and the sheet's own retry affordance.
export async function openPairPhoneModal() {
  void disarm();
  const generation = session.generation;
  session.open = true;
  session.clientWindow = Boolean(state.clientMode);
  session.info = null;
  session.paired = null;
  session.error = null;
  session.pending = "";
  session.probe = null;
  session.devices = [];
  session.addressOpen = false;
  session.phoneProfile = String(state.token ?? "").startsWith("oxd_");
  render();
  if (session.clientWindow || session.phoneProfile) return;
  try {
    const [info, devices] = await Promise.all([invokePairingInfo(), fetchDevices()]);
    if (!isCurrent(generation)) return;
    session.info = info;
    session.devices = devices;
    session.hostKind = currentHost(info, session.hostKind)?.kind ?? null;
  } catch (error) {
    if (!isCurrent(generation)) return;
    session.error = String(error?.message ?? error);
  }
  render();
}

/// Take this client window back to its own Mac. The shell owns the persisted
/// pair (config-dir files), so it clears it; the reload then boots local.
export async function disconnectClient() {
  try {
    await invoke("client_disconnect");
  } catch (error) {
    showToast(`Couldn't disconnect: ${error}`, "error");
    return;
  }
  localStorage.removeItem("oxagent.gatewayUrl");
  state.clientMode = false;
  showToast("Disconnected — restarting against this Mac's gateway…", "info");
  setTimeout(() => location.reload(), 600);
}

/// Turn broadcasting on: bind the gateway to the network, then verify the
/// address actually answers before showing a QR that would dead-end.
export async function startBroadcast() {
  session.pending = "Starting broadcast…";
  session.error = null;
  render();
  try {
    await invoke("set_remote_broadcast", { baseUrl: state.baseUrl, enabled: true });
    session.pending = "";
    await openPairPhoneModal();
    showToast("Broadcasting is on. Arm pairing when ready to scan.", "good");
  } catch (error) {
    session.pending = "";
    session.error = String(error?.message ?? error);
    render();
  }
}

/// Rebind to loopback without revoking device credentials.
export async function stopBroadcast() {
  void disarm();
  confirmModal({
    title: "Stop Broadcasting?",
    message:
      "The gateway restarts and listens on this Mac only. Paired devices are disconnected, not revoked. They can reconnect if you broadcast again. Use Kick to revoke a device.",
    confirmLabel: "Stop Broadcasting",
    destructive: true,
    onConfirm: () => {
      void runStopBroadcast();
    },
  });
}

async function runStopBroadcast() {
  session.pending = "Stopping broadcast…";
  session.error = null;
  render();
  try {
    await invoke("set_remote_broadcast", { baseUrl: state.baseUrl, enabled: false });
    session.pending = "";
    session.paired = null;
    session.probe = null;
    await openPairPhoneModal();
    showToast("Broadcasting stopped — the gateway is back on this Mac only.", "info");
  } catch (error) {
    session.pending = "";
    session.error = String(error?.message ?? error);
    render();
  }
}

/// Rotate only the master credential. Device tokens are revoked separately.
export async function rotatePairingToken() {
  void disarm();
  confirmModal({
    title: "Rotate Master Token?",
    message:
      "The gateway restarts with a new master token. Clients using the old master token lose access. Paired devices keep their own tokens; use Kick to revoke them.",
    confirmLabel: "Rotate Master Token",
    destructive: true,
    onConfirm: () => {
      void runRotatePairingToken();
    },
  });
}

async function runRotatePairingToken() {
  session.pending = "Regenerating token…";
  session.error = null;
  render();
  try {
    await invoke("rotate_gateway_token", { baseUrl: state.baseUrl });
    session.pending = "";
    await openPairPhoneModal();
    showToast("Master token rotated. Paired device access is unchanged.", "good");
  } catch (error) {
    session.pending = "";
    session.error = String(error?.message ?? error);
    render();
  }
}

/// Changing the destination requires a fresh arm, not a new link to the old code.
export function pickPairHost(kind) {
  if (!kind || kind === session.hostKind) return;
  if (session.armId) void cancelPairing();
  session.hostKind = kind;
  session.paired = null;
  session.probe = null;
  render();
}

export function togglePairAddress() {
  session.addressOpen = !session.addressOpen;
  render();
}

export async function armPairing() {
  const host = currentHost(session.info, session.hostKind);
  if (!session.open || session.clientWindow || session.phoneProfile ||
      !session.info?.broadcast_enabled || !host || session.pending || session.armId || session.issuing) return;
  const generation = ++session.generation;
  session.issuing = true;
  session.paired = null;
  session.probe = null;
  session.error = null;
  session.pending = "Arming pairing…";
  render();
  try {
    const startedAt = Date.now();
    const result = await gateway("/api/v1/pairing/code", { method: "POST" });
    if (!isCurrent(generation)) {
      if (result?.id) await cancelCode(result.id);
      return;
    }
    if (!result?.id || !result.code || !Number.isFinite(result.expires_in_seconds) || result.expires_in_seconds <= 0) {
      if (result?.id) await cancelCode(result.id);
      throw new Error("Pairing requires a gateway that supports cancelable codes.");
    }
    const probe = await probeHost(host, session.info.port);
    if (!isCurrent(generation) || (probe && (!probe.reachable || !probe.ui_served)) ||
        startedAt + result.expires_in_seconds * 1000 <= Date.now()) {
      await cancelCode(result.id);
      if (isCurrent(generation)) session.probe = probe;
      return;
    }
    session.probe = probe;
    session.armId = result.id;
    session.code = result.code;
    const remaining = Math.max(0, startedAt + result.expires_in_seconds * 1000 - Date.now());
    session.expiry = setTimeout(() => {
      if (!isCurrent(generation)) return;
      void cancelPairing();
      showToast("Pairing expired. Arm it again to show a new code.", "info");
    }, remaining);
    session.poll = setTimeout(() => void pollForPairing(generation), PAIR_POLL_MS);
  } catch (error) {
    if (isCurrent(generation)) session.error = String(error?.message ?? error);
  } finally {
    session.issuing = false;
    if (isCurrent(generation)) {
      session.pending = "";
      render();
    }
  }
}

export async function cancelPairing() {
  const cancellation = disarm();
  session.pending = "";
  session.probe = null;
  if (session.open) render();
  await cancellation;
}

/// Save (or clear) the address a phone should dial. The shell owns validation
/// and persistence; this only repaints from fresh facts, so a rejected address
/// shows the shell's reason instead of a stale QR.
export async function savePairAddress(address) {
  void disarm();
  session.error = null;
  session.pending = "Saving address…";
  render();
  try {
    await invoke("set_pairing_address", { baseUrl: state.baseUrl, address: address ?? "" });
    session.pending = "";
    // A saved address is saved for scanning: encode it, or the toast would
    // promise a QR that still carries the Wi-Fi host.
    if (address?.trim()) session.hostKind = "custom";
    await openPairPhoneModal();
    showToast(
      address?.trim() ? "Address saved. Arm pairing when ready to scan." : "Address cleared.",
      "good",
    );
  } catch (error) {
    session.pending = "";
    session.error = String(error?.message ?? error);
    render();
  }
}

/// The paired-device list. A gateway that refuses the read (older build, a
/// phone-profile token) leaves the section out rather than showing an error
/// card beside a working QR.
async function fetchDevices() {
  try {
    const result = await gateway("/api/v1/devices");
    return Array.isArray(result?.devices) ? result.devices : [];
  } catch {
    return [];
  }
}

/// Revoke one device. This is the revocation that spares the operator: the
/// token being killed is that device's own, so nothing else re-pairs.
export async function kickDevice(deviceId) {
  if (!deviceId) return;
  void disarm();
  confirmModal({
    title: "Kick this device?",
    message:
      "Its token stops working on its very next request. Every other device — and this Mac — keeps its access.",
    confirmLabel: "Kick",
    destructive: true,
    onConfirm: () => {
      void runKickDevice(deviceId);
    },
  });
}

async function runKickDevice(deviceId) {
  session.error = null;
  try {
    await gateway(`/api/v1/devices/${encodeURIComponent(deviceId)}`, { method: "DELETE" });
    session.devices = await fetchDevices();
    render();
    showToast("Device revoked.", "good");
  } catch (error) {
    session.error = String(error?.message ?? error);
    render();
  }
}

/// Revoke every live device in one sweep. The ledger this clears is the one an
/// older build left behind: rows minted before pairing became one-at-a-time,
/// which the operator would otherwise destroy one confirm at a time. This Mac
/// keeps its own access — its credential is the master token, not a row here —
/// so the only thing the sweep costs is the phones and browsers, which pair
/// again with a fresh QR.
export function kickAllDevices() {
  void disarm();
  confirmModal({
    title: "Kick every paired device?",
    message:
      "Every phone and browser loses access on its next request — each one re-pairs with a new QR. This Mac is not in the list, so its own access stays.",
    confirmLabel: "Kick all",
    destructive: true,
    onConfirm: () => {
      void runKickAllDevices();
    },
  });
}

async function runKickAllDevices() {
  session.error = null;
  try {
    const result = await gateway("/api/v1/devices", { method: "DELETE" });
    session.devices = await fetchDevices();
    render();
    const revoked = Number(result?.revoked ?? 0);
    showToast(
      revoked
        ? `Kicked ${revoked} device${revoked === 1 ? "" : "s"}.`
        : "No live device to kick.",
      "good",
    );
  } catch (error) {
    session.error = String(error?.message ?? error);
    render();
  }
}

/// The HTTPS switch (see tlsFootnote): mint-once, write `[gateway] tls`,
/// restart. The confirm is honest about the cost — the restart interrupts
/// active runs, and the certificate is self-signed until the operator
/// trusts it on the phone.
export function togglePairTls(enabled) {
  void disarm();
  confirmModal({
    title: enabled ? "Turn on HTTPS?" : "Turn off HTTPS?",
    message: enabled
      ? "The gateway uses a self-signed certificate and restarts, interrupting active runs. Your browser must trust the certificate separately."
      : "The gateway restarts and pairing goes back to plain HTTP — anyone on this network can read the traffic.",
    confirmLabel: enabled ? "Turn on HTTPS" : "Turn off HTTPS",
    destructive: !enabled,
    onConfirm: () => {
      void runTogglePairTls(enabled);
    },
  });
}

async function runTogglePairTls(enabled) {
  session.pending = enabled ? "Enabling HTTPS…" : "Disabling HTTPS…";
  session.error = null;
  render();
  try {
    await invoke("set_gateway_tls", { baseUrl: state.baseUrl, enabled });
    session.pending = "";
    await openPairPhoneModal();
    showToast(
      enabled
        ? "HTTPS on — the QR now carries the certificate's fingerprint."
        : "HTTPS off — pairing is back on plain HTTP.",
      enabled ? "good" : "info",
    );
  } catch (error) {
    session.pending = "";
    session.error = String(error?.message ?? error);
    render();
  }
}

/// Empty the revoked tail of the device list. The kicked rows are the only
/// audit trail a kick has, so the confirm names the permanence — live
/// devices and their tokens are untouched.
export function purgeRevokedDevices() {
  void disarm();
  confirmModal({
    title: "Clear revoked devices?",
    message:
      "Every kicked device's row is deleted — this is the only record they held. Live devices keep their access.",
    confirmLabel: "Clear",
    destructive: true,
    onConfirm: () => {
      void runPurgeRevokedDevices();
    },
  });
}

async function runPurgeRevokedDevices() {
  session.error = null;
  try {
    await gateway("/api/v1/devices/revoked", { method: "DELETE" });
    session.devices = await fetchDevices();
    render();
    showToast("Revoked devices cleared.", "good");
  } catch (error) {
    session.error = String(error?.message ?? error);
    render();
  }
}

/* ─── Plumbing ─── */

function render() {
  showModal(`
    ${modalHead({
      eyebrow: "Experimental Remote Access",
      title: "Pair a Device",
      subtitle:
        "Open this Mac's OxAgent in a browser. Use HTTPS on a trusted local network or private VPN; do not expose the gateway publicly.",
    })}
    ${pairPhoneBody(session)}`);
}

function invokePairingInfo() {
  return invoke("remote_pairing_info", { baseUrl: state.baseUrl });
}

async function probeHost(host, port) {
  if (host.kind !== "wifi") return null;
  try {
    return await invoke("verify_pairing_reachability", { host: host.ip, port });
  } catch {
    return null;
  }
}

function isCurrent(generation) {
  return session.open && dialog?.open && generation === session.generation;
}

async function cancelCode(id) {
  try {
    await gateway(`/api/v1/pairing/code/${encodeURIComponent(id)}`, { method: "DELETE" });
  } catch {
    showToast("Couldn’t confirm cancellation. The code will expire automatically.", "error");
  }
}

function disarm() {
  const id = session.armId;
  ++session.generation;
  session.armId = null;
  session.code = null;
  clearTimeout(session.poll);
  clearTimeout(session.expiry);
  session.poll = session.expiry = null;
  return id ? cancelCode(id) : Promise.resolve();
}

async function pollForPairing(generation) {
  if (!isCurrent(generation) || !session.armId) return;
  try {
    const { devices } = await gateway("/api/v1/devices");
    if (!isCurrent(generation)) return;
    const paired = devices.find((device) => !device.revoked_at && device.device_id === session.armId);
    if (paired) {
      const replaced = devices.some((device) => device.revoked_at &&
        session.devices.some((prior) => prior.device_id === device.device_id && !prior.revoked_at));
      void disarm();
      session.paired = { ip: paired.last_ip, at: paired.created_at };
      session.devices = devices;
      render();
      showToast(replaced ? "Paired — the previous device is now retired." : "Paired — your device is connected.", "good");
      return;
    }
  } catch {
    // A transient read failure is retried only until this arm expires.
  }
  if (isCurrent(generation)) {
    session.poll = setTimeout(() => void pollForPairing(generation), PAIR_POLL_MS);
  }
}
