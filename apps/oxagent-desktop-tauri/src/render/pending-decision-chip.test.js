// The header's cross-thread waiting chip (render/chat.js pendingDecisionChip):
// a run holding on a decision in a NON-viewed thread is otherwise discoverable
// only through the rail's thin strip or a closed drawer — the founding report
// was an operator on a phone who never found the question. The chip stands
// down when the viewed thread owns the decision (the floater/sheet already
// shows it) and jumps with the same select-session action the rail cards use.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { pendingDecisionChip } from "./chat.js";
import { recoverPendingApprovals } from "../state/streaming.js";

beforeEach(() => {
  state.sessions = [
    { session_id: "s1", title: "Here" },
    { session_id: "s2", title: "Other thread" },
    { session_id: "s3", title: "Third" },
  ];
  state.selectedSessionId = "s1";
  recoverPendingApprovals("s2", []);
  recoverPendingApprovals("s3", []);
});

describe("pendingDecisionChip", () => {
  it("stands down when nothing is waiting", () => {
    expect(pendingDecisionChip()).toBe("");
  });

  it("stands down when the VIEWED thread owns the decision — the floater is on screen", () => {
    recoverPendingApprovals("s1", [{ id: "a1", tool_name: "process_exec", command: "make test" }]);
    expect(pendingDecisionChip()).toBe("");
  });

  it("names the count and the first waiting thread, and jumps via select-session", () => {
    recoverPendingApprovals("s2", [{ id: "a1", tool_name: "process_exec", command: "make test" }]);
    const chip = pendingDecisionChip();
    expect(chip).toContain('<strong>1</strong> waiting — Other thread');
    expect(chip).toContain('data-action="select-session"');
    expect(chip).toContain('data-session="s2"');
  });

  it("aggregates across threads and names the remainder", () => {
    recoverPendingApprovals("s2", [
      { id: "a1", tool_name: "process_exec", command: "make test" },
      { id: "a2", tool_name: "process_exec", command: "cargo test" },
    ]);
    recoverPendingApprovals("s3", [{ id: "a3", tool_name: "process_exec", command: "ls" }]);
    const chip = pendingDecisionChip();
    expect(chip).toContain("<strong>3</strong> waiting — Other thread");
    expect(chip).toContain("+1 more");
  });
});
