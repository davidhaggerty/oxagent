// Why the rail's collapsed child rows carry no liveness chip (F-DEL-21). The
// parent rows got `thread-awaiting` in #1555; the child rows under a swarm
// parent did not, and this pins the reason they should not get one from this
// loop rather than leaving it as a pool card somebody re-derives.
//
// Child liveness is already carried by two surfaces built for it:
//
//   swarm.js:538 the chat-subagents strip renders each child as
//                 `chat-subagents-row swarm-child--<phase>` with a live label
//   swarm.js:1000 the swarm window's own child card is `swarm-child--<phase>`
//                 with a `swarm-child-status` cell
//   swarm.js:969 and a child parked on an approval renders its approval
//                 inline — `<strong>tool</strong> wants to run` + a preview
//   swarm.js:719 with a pending count in the header
//
// Meanwhile the rail's child rows are a collapsed convenience list behind a
// count badge, and their parent row already tells the operator that the
// cluster has activity. Duplicating the chip there would be the loop's
// "generic flourish" failure: a second indicator for a state that already has
// two, on the least-visible of the three.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const RENDER = join(import.meta.dirname, "..", "render");
const navSrc = readFileSync(join(RENDER, "nav.js"), "utf8");
const swarmSrc = readFileSync(join(RENDER, "swarm.js"), "utf8");

describe("child liveness lives where children are shown", () => {
  it("the liveness chips exist only on the parent-row renderer", () => {
    // If either chip ever appears in swarm.js, this premise changes and the
    // card's disproof goes with it — which is the point of asserting it.
    expect(navSrc).toContain("thread-awaiting");
    expect(navSrc).toContain("thread-running");
    expect(swarmSrc).not.toContain("thread-awaiting");
    expect(swarmSrc).not.toContain("thread-running");
  });

  it("the swarm window carries a per-child phase", () => {
    expect(swarmSrc).toContain("swarm-child--${esc(phase)}");
    expect(swarmSrc).toContain("swarm-child-status");
  });

  it("the chat subagents strip carries the live label too", () => {
    expect(swarmSrc).toContain("chat-subagents-row swarm-child--");
    expect(swarmSrc).toContain("chat-subagents-live");
  });

  it("a child parked on an approval shows the approval itself", () => {
    // Stronger than a chip: the actual approval the operator must answer is
    // rendered inside the card, plus a pending count in the header.
    expect(swarmSrc).toContain("swarm-child-approval-head");
    expect(swarmSrc).toContain("wants to run");
    expect(swarmSrc).toContain("approval${pendingApprovals === 1 ?");
  });

  it("and the rail's child rows are collapsed behind a badge anyway", () => {
    // The row this card wanted the chip on is not shown by default — the
    // parent's swarm badge carries the count until the operator expands.
    expect(navSrc).toContain("thread-card thread-card--child");
    expect(navSrc).toContain("swarm-children-badge");
    expect(navSrc).toContain('state.swarmChildrenOpen.has(`swarm:${session.session_id}`)');
  });
});