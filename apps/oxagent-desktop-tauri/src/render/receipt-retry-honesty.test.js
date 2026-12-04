// Retry honesty on the two flight-receipt surfaces: the benchmark scorecard's
// task-output panel, and a swarm child's expanded receipt.
//
// A flight receipt is an immutable persisted artifact. The gateway answers 404
// "Receipt '<id>' not found" when it holds no row — and no re-fetch of that id
// brings it back, because a re-run mints a NEW receipt. Both surfaces rendered
// Retry on every failure, so a pruned or never-written receipt offered the
// operator a button that fails identically forever.
//
// Metric for this family: retryable-share per error. Baseline was 100% of
// errors offered Retry (0% classified). Target: every error classified by the
// shared rule — Retry for transient, a stated absence for gone.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../test/_harness.js";
import { taskResultRow } from "../render.js";

const GONE = "Receipt 'oxloop:r1' not found";
const TRANSIENT = "Gateway error (HTTP 503) — it may still be starting up";

const TASK = {
  task_run_id: "tr-1",
  task_id: "exact-response",
  receipt_id: "oxloop:r1",
  passed: true,
  total_tokens: 40,
};

beforeEach(() => {
  state.expandedTaskRuns = new Set(["tr-1"]);
  state.receiptCache = {};
  state.receiptErrors = {};
  state.loadingReceipts = new Set();
});

describe("scorecard task output classifies its failure", () => {
  it("offers no Retry for a receipt that is gone", () => {
    state.receiptErrors["oxloop:r1"] = GONE;
    const block = parse(taskResultRow(TASK)).querySelector(".task-output-error");
    expect(block).not.toBeNull();
    expect(block.querySelector('[data-action="retry-receipt"]')).toBeNull();
    // It must still say what is missing — dropping the button alone would be
    // silence, not honesty.
    expect(block.textContent).toContain("no longer available");
  });

  it("keeps Retry for a transient failure", () => {
    state.receiptErrors["oxloop:r1"] = TRANSIENT;
    const block = parse(taskResultRow(TASK)).querySelector(".task-output-error");
    const retry = block.querySelector('[data-action="retry-receipt"]');
    expect(retry).not.toBeNull();
    expect(retry.dataset.receipt).toBe("oxloop:r1");
  });
});

describe("swarm child receipt classifies its failure", () => {
  it("offers no Retry for a receipt that is gone", async () => {
    const { childExpandBody } = await import("./swarm.js");
    const html = childExpandBody({ loading: false, error: GONE }, "w1", 0);
    expect(html).not.toContain('data-action="retry-child-receipt"');
    expect(html).toContain("no longer available");
  });

  it("offers no Retry when the producer says the receipt is an absence", async () => {
    const { childExpandBody } = await import("./swarm.js");
    // `state/swarm.js` marks "No receipt recorded for this child" non-retryable
    // at the source: an immutable artifact cannot appear on a second lookup.
    const html = childExpandBody(
      { loading: false, error: "No receipt recorded for this child", retryable: false },
      "w1",
      0,
    );
    expect(html).not.toContain('data-action="retry-child-receipt"');
    expect(html).toContain("no longer available");
  });

  it("keeps Retry for a transient failure", async () => {
    const { childExpandBody } = await import("./swarm.js");
    const html = childExpandBody({ loading: false, error: TRANSIENT }, "w1", 0);
    expect(html).toContain('data-action="retry-child-receipt"');
  });

  it("stays quiet for a child with no coordinates to retry against", async () => {
    const { childExpandBody } = await import("./swarm.js");
    const html = childExpandBody({ loading: false, error: TRANSIENT }, null, null);
    expect(html).not.toContain("Retry");
  });
});