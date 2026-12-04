// Tests for the approval-recovery store: approvals that were pending when the
// page died (dev full-reload / app relaunch) are recovered from the gateway's
// pending-approvals listing and render through the same floater accessor until
// a resolve, an approval_resolved event, or the run's terminal retires them.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import {
  recoverPendingApprovals,
  approvalsForSession,
  retireRecoveredApproval,
  clearRecoveredApprovals,
} from "./streaming.js";

const ROW = (id, tool_name = "process_exec") => ({
  id,
  tool_name,
  command: `cargo test ${id}`,
  reason: null,
  age_seconds: 5,
  expires_in_seconds: 1795,
});

beforeEach(() => {
  state.streaming = null;
  state.selectedSessionId = "s1";
  clearRecoveredApprovals("s1");
  clearRecoveredApprovals("s2");
});

describe("approval recovery store", () => {
  it("maps gateway rows into floater cards, questions answerable", () => {
    // The listing carries each row's structured arguments_json, so a
    // recovered question card is fully answerable — the steer-followup
    // failure was exactly an invisible question approval.
    recoverPendingApprovals("s1", [
      ROW("a1"),
      {
        id: "q1",
        tool_name: "question",
        command: "",
        reason: "which one?",
        arguments_json: JSON.stringify({
          question: "which one?",
          options: [{ label: "a" }, { label: "b" }],
          multi_select: false,
        }),
      },
    ]);
    const approvals = approvalsForSession("s1");
    expect(approvals).toHaveLength(2);
    expect(approvals[0]).toMatchObject({
      approvalId: "a1",
      toolName: "process_exec",
      preview: "cargo test a1",
      recovered: true,
    });
    expect(approvals[1]).toMatchObject({
      approvalId: "q1",
      toolName: "question",
      recovered: true,
    });
    expect(JSON.parse(approvals[1].argumentsJson).options).toHaveLength(2);
  });

  it("an empty gateway listing clears the session's recovered cards", () => {
    recoverPendingApprovals("s1", [ROW("a1")]);
    expect(approvalsForSession("s1")).toHaveLength(1);
    recoverPendingApprovals("s1", []);
    expect(approvalsForSession("s1")).toHaveLength(0);
  });

  it("a live stream card wins over the same recovered approvalId", () => {
    recoverPendingApprovals("s1", [ROW("a1")]);
    state.streaming = {
      sessionId: "s1",
      pendingApprovals: [{ approvalId: "a1", toolName: "process_exec", preview: "live" }],
      pendingApproval: null,
    };
    const approvals = approvalsForSession("s1");
    expect(approvals).toHaveLength(1);
    expect(approvals[0].preview).toBe("live");
  });

  it("keeps recovered cards for other sessions out of the viewed session", () => {
    recoverPendingApprovals("s2", [ROW("a2")]);
    expect(approvalsForSession("s1")).toHaveLength(0);
    state.selectedSessionId = "s2";
    expect(approvalsForSession("s2")).toHaveLength(1);
  });

  it("retire drops one card; clear drops the session's whole set", () => {
    recoverPendingApprovals("s1", [ROW("a1"), ROW("a2")]);
    retireRecoveredApproval("s1", "a1");
    expect(approvalsForSession("s1").map((a) => a.approvalId)).toEqual(["a2"]);
    clearRecoveredApprovals("s1");
    expect(approvalsForSession("s1")).toHaveLength(0);
  });
});
