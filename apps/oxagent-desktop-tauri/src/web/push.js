// Web push (ZCode phone-parity Phase 2): the browser half of the gateway's
// VAPID notifications. Two entry points:
// - `initPushOnLoad` — browser-mode bootstrap: registers the service worker
//   and silently re-subscribes when the operator has ALREADY granted
//   permission (no prompt from a page load — that road leads to muted sites).
// - `enablePushNotifications` — the gesture-driven path behind the Pair
//   sheet's "Enable Notifications" button: requests permission, subscribes,
//   and posts the subscription to the gateway.
// The gateway does the sending (run-terminal, approval-pending); the service
// worker (`public/sw.js`) suppresses the notification while the app is
// visible — that is where "no live viewer" is actually knowable.

import { gateway } from "../api.js";
import { state } from "../state/core.js";
import { isWebMode } from "./browser-transport.js";

/// VAPID application server keys arrive as base64url (no padding); the Push
/// API wants the raw bytes. Pure — unit-tested.
export function url_b64_to_uint8_array(text) {
  const padding = "=".repeat((4 - (text.length % 4)) % 4);
  const base64 = (text + padding).replaceAll("-", "+").replaceAll("_", "/");
  const raw = atob(base64);
  const bytes = new Uint8Array(raw.length);
  for (let index = 0; index < raw.length; index += 1) {
    bytes[index] = raw.charCodeAt(index);
  }
  return bytes;
}

/// Whether the silent path may subscribe: only an already-granted permission
/// subscribes without a user gesture; "default" waits for the button,
/// "denied" stays denied. Pure — unit-tested.
export function should_subscribe_automatically(permission) {
  return permission === "granted";
}

function subscriptionPayload(subscription) {
  const json = subscription.toJSON();
  const keys = json.keys ?? {};
  return {
    endpoint: json.endpoint,
    keys: { p256dh: keys.p256dh ?? "", auth: keys.auth ?? "" },
  };
}

async function serviceWorkerRegistration() {
  if (!("serviceWorker" in navigator)) return null;
  try {
    return await navigator.serviceWorker.register("/sw.js");
  } catch (error) {
    console.debug("push: service worker registration failed", error);
    return null;
  }
}

/// Hand the worker the current mute state. The worker cannot read
/// localStorage (that is exactly why suppression lives in it), so the client
/// is the only place the preference exists and has to say it out loud.
/// Fire-and-forget and best-effort: a worker that has never been told is
/// treated as unmuted, so a missed post can only ever let a notification
/// through, never swallow a run that needs the operator.
export async function syncMuteToServiceWorker(muted) {
  try {
    if (!("serviceWorker" in navigator)) return false;
    const registration = await navigator.serviceWorker.getRegistration("/");
    const worker = registration?.active;
    if (!worker) return false;
    worker.postMessage({ type: "oxagent-mute", muted: muted === true });
    return true;
  } catch (error) {
    console.debug("push: mute sync failed", error);
    return false;
  }
}

async function subscribeExisting(registration) {
  const publicKey = (await gateway("/api/v1/push/vapid-key")).public_key;
  let subscription = await registration.pushManager.getSubscription();
  if (!subscription) {
    subscription = await registration.pushManager.subscribe({
      userVisibleOnly: true,
      applicationServerKey: url_b64_to_uint8_array(publicKey),
    });
  }
  // Upsert every time: the gateway's row may have been pruned (a kicked
  // device, a 404 cleanup) while the browser's subscription stayed valid.
  await gateway("/api/v1/push/subscribe", {
    method: "POST",
    body: subscriptionPayload(subscription),
  });
  return subscription;
}

/// The silent bootstrap path. Browser mode only, and only when permission is
/// already granted. Every failure is swallowed — push is an enhancement; the
/// app must boot clean when the browser lacks the API or the SW fails to
/// register.
export async function initPushOnLoad() {
  try {
    if (!isWebMode() || typeof Notification === "undefined") return false;
    if (!should_subscribe_automatically(Notification.permission)) return false;
    const registration = await serviceWorkerRegistration();
    if (!registration) return false;
    await subscribeExisting(registration);
    // Re-state the mute preference on every boot: the worker outlives a page
    // load and may have been restarted with no memory of it.
    await syncMuteToServiceWorker(state.muted);
    return true;
  } catch (error) {
    console.debug("push: silent subscription failed", error);
    return false;
  }
}

/// The gesture-driven path behind "Enable Notifications". Requests
/// permission (this must ride a user gesture — Safari rejects otherwise),
/// then registers + subscribes + posts. Returns a user-facing outcome string.
export async function enablePushNotifications() {
  if (typeof Notification === "undefined") return "This browser does not support notifications.";
  const permission = await Notification.requestPermission();
  if (permission !== "granted") return "Notifications stay off until you allow them in the browser.";
  const registration = await serviceWorkerRegistration();
  if (!registration) return "Could not register the notification service.";
  await subscribeExisting(registration);
  return "Notifications on — the phone pings when a run finishes or needs an approval.";
}
