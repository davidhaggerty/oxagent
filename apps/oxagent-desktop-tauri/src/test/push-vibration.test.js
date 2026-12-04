// The phone's felt half (F-DEL-1): a paired phone's push had `renotify` but
// no `vibration`, so the two moments that page the operator landed sight-
// only — and the payload carried no way to tell an approval from a run
// terminal. The gateway now sends `kind`, and the worker maps it to a
// pattern.
//
// Source-pinned: `public/sw.js` cannot run under happy-dom (ServiceWorker
// globals), so the contracts guarded here are the ones a future edit would
// silently break — the pattern table, the kind-keyed lookup, and the mute
// gate sitting AHEAD of showNotification (mute returns first, so a muted
// phone can never buzz).

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const sw = () => readFileSync(join(import.meta.dirname, "../../public/sw.js"), "utf8");

describe("the push vibration (F-DEL-1)", () => {
  it("carries a pattern for both moments the gateway pushes", () => {
    expect(sw()).toMatch(/approval:\s*\[\s*\d+\s*,\s*\d+\s*,\s*\d+\s*\]/);
    expect(sw()).toMatch(/run:\s*\[\s*\d+\s*,\s*\d+\s*,\s*\d+\s*\]/);
  });

  it("keys the pattern off payload.kind, with the softer run as fallback", () => {
    const src = sw();
    expect(src).toMatch(/vibration:\s*VIBRATION_BY_KIND\[payload\.kind\]\s*\|\|\s*VIBRATION_BY_KIND\.run/);
    // Not the title — display copy that may change.
    expect(src).not.toMatch(/VIBRATION_BY_KIND\[payload\.title\]/);
  });

  it("passes the vibration to the notification alongside renotify", () => {
    const options = /showNotification\([\s\S]{0,400}?\)/.exec(sw())?.[0] || "";
    expect(options).toMatch(/renotify:\s*true/);
    expect(options).toMatch(/vibration:/);
  });

  it("mute returns BEFORE the notification is shown, so it gates the buzz too", () => {
    const src = sw();
    const mutedGate = src.indexOf("if (await readMuted()) return;");
    // The method call, not the word — comments name it too.
    const shown = src.indexOf(".showNotification(");
    expect(mutedGate, "the mute check must exist").toBeGreaterThan(-1);
    expect(shown, "showNotification must exist").toBeGreaterThan(-1);
    expect(mutedGate).toBeLessThan(shown);
  });
});

describe("the gateway payload's kind (F-DEL-1)", () => {
  const pushRs = () => readFileSync(
    join(import.meta.dirname, "../../../../crates/gateway/src/push.rs"),
    "utf8",
  );

  it("both trigger payloads carry a kind the worker can read", () => {
    const src = pushRs();
    expect(src).toMatch(/"kind": "run"/);
    expect(src).toMatch(/"kind": "approval"/);
  });

  it("the kind is pinned by the gateway's own test", () => {
    const src = pushRs();
    expect(src).toMatch(/payload\["kind"\], "run"/);
    expect(src).toMatch(/payload\["kind"\], "approval"/);
  });
});
