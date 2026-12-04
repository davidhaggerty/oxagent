// What the approval chime can and cannot hear (F-DEL-19). Whole
// premise was "the operator misses runs stalling on permission" — so the
// honest question is which sessions can ever deliver an `approval_requested`
// into the reducer that calls `playApprovalSound`.
//
// Two facts, read from the source before any claim:
//
//   1. The chime itself does NOT filter by which thread is on screen. The
//      `approval_requested` case calls `playApprovalSound()` inside the
//      replayed gate and nothing else — no viewed-session guard (the only
//      other guard is the 4s coalescing window in sounds.js).
//      So the sound is not the limitation — delivery is.
//   2. `attachActiveRun` has exactly ONE production call site, inside
//      `if (state.oxloop && sessionId === state.selectedSessionId)`. A run
//      adopted while a different thread is on screen gets no stream, so no
//      `approval_requested` ever reaches it.
//
// Net: approvals on a thread this client is actively sending to are audible
// (the send-stream is per-session and survives a view switch — the code calls
// them "parallel streams"). Approvals on a thread that was adopted rather than
// sent-to, while another thread is on screen, are not. That is a coverage
// limit in the stream topology, not in the sound — which is why this pins the
// fact instead of changing stream adoption from inside the delight loop: a
// change there is a paint-cost, cross-lane decision (desktop-perf's ratchets,
// runtime's stream registry), and the limit is now explicit and testable.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const streamingSrc = readFileSync(join(import.meta.dirname, "../state/streaming.js"), "utf8");
const soundsSrc = readFileSync(join(import.meta.dirname, "../state/sounds.js"), "utf8");

describe("what the approval chime can hear", () => {
  it("the chime itself never filters by which thread is on screen", () => {
    // The `approval_requested` case must call it plainly, beside the banner,
    // under the replayed gate only. A viewed-guard added here would silently
    // Narrow promise to the viewed thread — and the coalescing that
    // stops machine-gunning lives in sounds.js, not here.
    expect(streamingSrc).toMatch(
      /if \(activity\.replayed !== true\) \{\s*playApprovalSound\(\);\s*notifyApproval\(s\.sessionId\);/,
    );
    expect(streamingSrc).not.toMatch(/selectedSessionId[^)]{0,80}playApprovalSound/);
  });

  it("but adoption is gated to the selected session — one call site only", () => {
    const productionCalls = (streamingSrc.match(/\battachActiveRun\(/g) || []).length;
    // One is the definition; anything above two means a second caller, and
    // the gate below may no longer describe them all.
    expect(productionCalls, "attachActiveRun call sites in streaming.js").toBe(2);
    const gate = streamingSrc.indexOf(
      "if (state.oxloop && sessionId === state.selectedSessionId) {",
    );
    expect(gate).toBeGreaterThan(-1);
    expect(streamingSrc.indexOf("attachActiveRun(sessionId);")).toBeGreaterThan(gate);
  });

  it("so the sound's coalescing is what caps bursts, not a viewed-guard", () => {
    // If a background thread ever does deliver, it must not machine-gun: the
    // 4s window is the whole defense, and it is shared with the run-terminal
    // and retry sounds.
    expect(soundsSrc).toContain("APPROVAL_CHIME_MIN_INTERVAL_MS");
    expect(soundsSrc).toMatch(/export function playApprovalSound\(\) \{[\s\S]{0,200}APPROVAL_CHIME_MIN_INTERVAL_MS/);
  });

  it("parallel streams are named in the source, so the send-stream case is documented", () => {
    expect(streamingSrc).toContain("parallel streams");
  });
});