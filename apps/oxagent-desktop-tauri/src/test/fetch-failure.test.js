// One classifier: is the failure "gone" or "not right now"?
//
// The in-house precedent is `isMissingPathError` (state/project-diff.js): a
// path the gateway cannot resolve never comes back, so the panel says so and
// points at the explorer instead of offering a Retry that re-asks a question
// whose answer cannot change.
//
// A flight receipt is the same shape of problem and it was never classified.
// `GET /flight-recorder/receipts/:id` answers 404 `Receipt '<id>' not found`
// when it holds no row, and a receipt is an IMMUTABLE persisted artifact — no
// amount of re-fetching that id brings it back (a re-run mints a new one). Both
// receipt surfaces rendered Retry on every failure, so a pruned or never-written
// receipt offered the operator a button that fails identically forever.
//
// The strings here are the ones the gateway actually produces. `gateway()` in
// api.js throws a JSON error body's `error` field BARE, so the live shape has
// no status prefix — the `receipt-gone-no-retry` drill proved it, after a
// status-only version of this classifier passed these very tests and did
// nothing in the real app.

import { describe, it, expect } from "vitest";
import { isGoneError } from "../state/fetch-failure.js";

describe("isGoneError", () => {
  it("classifies a missing receipt as permanent — the real gateway shape", () => {
    expect(isGoneError("Receipt 'oxloop:benchmark-task:abc:0:11:s0' not found")).toBe(true);
  });

  it("classifies the status-prefixed form too", () => {
    expect(isGoneError("Request failed (HTTP 404): Receipt 'oxloop:r7' not found")).toBe(true);
  });

  it("classifies a missing path as permanent (the existing precedent)", () => {
    expect(isGoneError("Path not found in workspace: Scripts/last_crash.sh")).toBe(true);
    expect(isGoneError("Path not found: /etc/nope.png")).toBe(true);
  });

  it("keeps Retry for transient failures", () => {
    expect(isGoneError("Request failed (HTTP 504): upstream timeout")).toBe(false);
    expect(isGoneError("Gateway error (HTTP 503) — it may still be starting up")).toBe(false);
    expect(isGoneError("Gateway error (HTTP 500) — it may still be starting up or recovering. Retry in a moment.")).toBe(false);
    expect(isGoneError("The network connection was lost.")).toBe(false);
  });

  it("keeps Retry for a 404 that is not a missing resource", () => {
    // An unknown route can appear while the gateway is still starting up — the
    // same window its own banner tells the operator to retry through.
    expect(isGoneError("Request failed (HTTP 404)")).toBe(false);
    expect(isGoneError("Request failed (HTTP 404): Unknown route")).toBe(false);
  });

  it("tolerates empty and missing input", () => {
    expect(isGoneError("")).toBe(false);
    expect(isGoneError(undefined)).toBe(false);
    expect(isGoneError(null)).toBe(false);
  });
});