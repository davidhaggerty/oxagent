// The web-push service worker (ZCode phone-parity Phase 2). Registered from
// the paired-browser app (src/web/push.js) at scope "/"; the gateway serves
// this file at /sw.js from the embedded UI.
//
// Suppression lives HERE, not on the server: whether a client is actually
// looking at the app is browser state the gateway cannot see. A push that
// arrives while a focused, visible OxAgent window exists is swallowed — the
// operator is already looking at the run; a notification would be noise.
//
// The operator's blanket mute rides the same channel. The worker cannot read
// localStorage, so the client posts the flag (web/push.js) and the worker
// keeps it in Cache Storage — which is what makes it survive the app being
// closed, the one case a client handshake cannot cover. A worker that has
// never been told anything is unmuted: a lost message may fail open, never
// swallow a run that needs the operator.

const MUTE_STATE_CACHE = "oxagent-sw-state";
const MUTE_STATE_KEY = "/__oxagent_mute";

// Android's NotificationOptions.vibration: [buzz, pause, buzz, …] in ms.
// Two moments buzz: the approval knock (the run is parked on the operator —
// the felt half of the push's high urgency) and the softer run terminal.
// Patterns key off the payload's `kind`, never its title (display copy
// that may change); an unknown kind falls back to the softer pattern.
// Platforms that ignore the option render a normal notification; mute
// returns before showNotification, so a muted phone never vibrates either.
const VIBRATION_BY_KIND = {
  approval: [150, 80, 150],
  run: [60, 40, 60],
};

async function readMuted() {
  try {
    const cache = await caches.open(MUTE_STATE_CACHE);
    const stored = await cache.match(MUTE_STATE_KEY);
    if (!stored) return false;
    return (await stored.json()) === true;
  } catch {
    return false;
  }
}

async function writeMuted(muted) {
  try {
    const cache = await caches.open(MUTE_STATE_CACHE);
    await cache.put(MUTE_STATE_KEY, new Response(JSON.stringify(muted === true)));
  } catch {
    // A worker that cannot persist the flag keeps this session's memory only;
    // the next push falls back to unmuted rather than guessing.
  }
}

self.addEventListener("message", (event) => {
  if (event.data?.type !== "oxagent-mute") return;
  event.waitUntil(writeMuted(event.data.muted));
});

self.addEventListener("push", (event) => {
  let payload = {};
  try {
    payload = event.data ? event.data.json() : {};
  } catch {
    payload = { title: "OxAgent", body: "" };
  }
  event.waitUntil(
    (async () => {
      if (await readMuted()) return;
      const clients = await self.clients.matchAll({
        type: "window",
        includeUncontrolled: true,
      });
      const operatorIsLooking = clients.some(
        (client) => client.visibilityState === "visible" && client.focused,
      );
      if (operatorIsLooking) return;
      await self.registration.showNotification(payload.title || "OxAgent", {
        body: payload.body || "",
        tag: payload.tag || "oxagent",
        renotify: true,
        vibration: VIBRATION_BY_KIND[payload.kind] || VIBRATION_BY_KIND.run,
        data: { url: payload.url || "/" },
      });
    })(),
  );
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const url = event.notification.data?.url || "/";
  event.waitUntil(
    (async () => {
      const clients = await self.clients.matchAll({
        type: "window",
        includeUncontrolled: true,
      });
      for (const client of clients) {
        if (client.url.startsWith(self.location.origin) && "focus" in client) {
          return client.focus();
        }
      }
      return self.clients.openWindow(url);
    })(),
  );
});
