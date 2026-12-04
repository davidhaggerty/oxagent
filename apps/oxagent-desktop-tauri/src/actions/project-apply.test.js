// Tests for the swarm artifact apply action (actions/project.js): the
// `expected_head` the desktop sends must be the PARENT project's live HEAD
// (the gateway's new `artifact.head` field), NOT the child's `head_revision`.
// Previously it sent `head_revision` (a child-side commit) and apply could
// only succeed by accident. Also covers the confirm-modal → apply flow.

import { describe, it, expect, beforeEach } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { clicks } from "./project.js";
import { popPendingConfirm } from "../render.js";

beforeEach(() => {
  localStorage.clear();
  invokeMock.mockReset();
  invokeMock.mockResolvedValue({ status: 200, body: '{"status":"applied","new_head":"deadbeef"}' });
  state.selectedSessionId = "s1";
  state.artifactReview = {
    childIndex: 2,
    swarmRunId: "run-1",
    applying: false,
    result: null,
    artifact: {
      integration_state: "pending_review",
      // Child-side revisions (wrong to send as expected_head):
      head_revision: "childcommit111",
      artifact_commit: "childcommit111",
      base_revision: "parentbase000",
      // The live parent HEAD (correct to send):
      head: "parenthead9999",
    },
  };
});

// Drive the apply click → confirm modal → confirm → apply API call, returning
// the gateway_request call args captured by invokeMock.
async function applyAndCapture() {
  clicks["apply-artifact"]({ target: { dataset: { child: "2" } } });
  const onConfirm = popPendingConfirm();
  if (!onConfirm) throw new Error("confirm modal was not opened");
  onConfirm();
  // doApply is async; let the microtask queue drain.
  await Promise.resolve();
  await Promise.resolve();
  return invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
}

describe("apply-artifact — expected_head resolution (Bug 2)", () => {
  it("sends the live parent HEAD (artifact.head), not the child's head_revision", async () => {
    const call = await applyAndCapture();
    expect(call).toBeTruthy();
    const body = JSON.parse(call[1].body);
    expect(body.expected_head).toBe("parenthead9999");
    expect(body.expected_head).not.toBe("childcommit111");
  });

  it("falls back to base_revision when the live head field is absent", async () => {
    delete state.artifactReview.artifact.head;
    const call = await applyAndCapture();
    const body = JSON.parse(call[1].body);
    expect(body.expected_head).toBe("parentbase000");
  });

  it("sends null when neither live head nor base_revision is known", async () => {
    delete state.artifactReview.artifact.head;
    delete state.artifactReview.artifact.base_revision;
    const call = await applyAndCapture();
    const body = JSON.parse(call[1].body);
    expect(body.expected_head).toBeNull();
  });
});
