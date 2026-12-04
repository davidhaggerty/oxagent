// Tests for the chat's run activity strip (render/run-activity.js): the
// single resolver across every run kind (chat stream, adopted gateway run,
// swarm, Auto router, goal loop), the held state (approval wait / blocked
// goal), session scoping, the strip markup, and the chatTab wiring (the strip
// is the composer's first row — the one activity glyph, no
// duplicates on the bubbles). Goal runs must ride the exact same animation as
// chat runs — one component, no density fork.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../test/_harness.js";
import { activeRunActivity, runActivityStrip, activeStreamStatus, refreshRunActivityStrip, formatElapsedMs, activityElapsedMs, forgetActivityEpoch, tickElapsedSpans } from "./run-activity.js";
import { liveToolRow } from "./tool-row.js";
import { renderChat } from "../render.js";
import { clearRecoveredApprovals } from "../state/streaming.js";
import { noteCompactionStarted, resetContextStoreForTest } from "../state/context-usage.js";

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.streaming = null;
  state.oxloop = null;
  state.swarm = null;
  state.router = null;
  state.goal = null;
  state.todos = [];
  clearRecoveredApprovals("s1");
  forgetActivityEpoch("s1");
  // The compaction store is module-level and keyed by session, so an in-flight
  // claim left by one case would make the next one read "Compacting" too.
  resetContextStoreForTest();
});

describe("activeStreamStatus", () => {
  it("marks exactly the producing statuses", () => {
    for (const status of ["thinking", "reasoning", "streaming", "executing"]) {
      expect(activeStreamStatus(status)).toBe(true);
    }
    for (const status of ["done", "stopped", "error", null, undefined]) {
      expect(activeStreamStatus(status)).toBe(false);
    }
  });
});

describe("activeRunActivity — client stream", () => {
  it("shows the running tool's target while executing", () => {
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      events: [
        { kind: "tool", toolCallId: "t1", name: "process_exec", done: true, argumentsJson: JSON.stringify({ command: "cargo fmt --all" }) },
        { kind: "tool", toolCallId: "t2", name: "process_exec", done: false, argumentsJson: JSON.stringify({ command: "cargo check -p gateway" }) },
      ],
      activeTool: { toolCallId: "t2", name: "process_exec" },
    };
    expect(activeRunActivity("s1")).toMatchObject({ spinning: true, label: "Running", target: "cargo check -p gateway" });
  });

  it("falls back to the activeTool mirror when rows never folded", () => {
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      events: [],
      activeTool: { toolCallId: "t1", name: "grep", summary: "pattern in src" },
    };
    const activity = activeRunActivity("s1");
    expect(activity.spinning).toBe(true);
    expect(activity.label).toBe("Running");
    expect(activity.target).toBeTruthy();
  });

  it("labels the reasoning / streaming phases", () => {
    state.streaming = { sessionId: "s1", status: "reasoning", events: [] };
    expect(activeRunActivity("s1").label).toBe("Thinking");
    state.streaming = { sessionId: "s1", status: "streaming", events: [] };
    expect(activeRunActivity("s1").label).toBe("Responding");
  });

  it("labels the generation window honestly — thinking with no running tool never reads bare Running (F-DP-11)", () => {
    // Post-settle state the reducer produces (tool_completed resets the stale
    // executing): the last tool row is done, no activeTool, next model call
    // in flight. The strip must fall through to the honest between-activities
    // labels — never "Running" with no target and a restarted counter.
    state.streaming = {
      sessionId: "s1",
      status: "thinking",
      events: [
        { kind: "tool", toolCallId: "t1", name: "process_exec", done: true, argumentsJson: JSON.stringify({ command: "xcrun simctl install dev" }) },
      ],
      activeTool: null,
    };
    const gap = activeRunActivity("s1");
    expect(gap.spinning).toBe(true);
    expect(gap.label).toBe("Working");
    // The runner's iteration-boundary activity line wins when published.
    state.streaming.activity = "Reviewing changes";
    expect(activeRunActivity("s1").label).toBe("Reviewing changes");
  });

  it("names the in-flight call from the run-watch summary when folds cannot (BG-1)", () => {
    // An attached-but-silent run: no activity envelopes survive a reload, so
    // the reducer has no rows — the supervisor's RunSnapshot is server truth.
    state.oxloop = {
      status: "running",
      run_id: "r1",
      steps: [
        { iteration: 1, tool_calls: [
          { name: "process_exec", arguments: JSON.stringify({ command: "xcodebuild", args: ["test"] }) },
        ], tool_results: [{ exit_code: 0 }], finished_at: "t" },
        { iteration: 2, tool_calls: [
          { name: "process_exec", arguments: JSON.stringify({ command: "sleep", args: ["120"] }) },
        ], tool_results: [], finished_at: null },
      ],
    };
    // Between activities (no runner status line yet): server truth names the call.
    state.streaming = { sessionId: "s1", status: "thinking", events: [], activity: null };
    expect(activeRunActivity("s1")).toMatchObject({ spinning: true, label: "Running", target: "sleep 120" });
    // And the executing branch falls back to it when rows never folded.
    state.streaming.status = "executing";
    state.streaming.events = [];
    state.streaming.activeTool = null;
    expect(activeRunActivity("s1")).toMatchObject({ label: "Running", target: "sleep 120" });
    // A finished run's summary must not impersonate a live one.
    state.oxloop.status = "completed";
    expect(activeRunActivity("s1").target ?? "").toBe("");
  });

  it("names the in-flight call from the light snapshot's running_step (PC-4.2)", () => {
    // The ?detail=false poll ships `running_step` (the newest step with an
    // in-flight call, chosen server-side) instead of the whole steps
    // history — the strip reads it exactly as it read the backward walk.
    state.oxloop = {
      status: "running",
      run_id: "r1",
      running_step: {
        iteration: 2,
        tool_calls: [
          { name: "process_exec", arguments: JSON.stringify({ command: "sleep", args: ["120"] }) },
        ],
        tool_results: [],
        finished_at: null,
      },
    };
    state.streaming = { sessionId: "s1", status: "thinking", events: [], activity: null };
    expect(activeRunActivity("s1")).toMatchObject({ spinning: true, label: "Running", target: "sleep 120" });
    // A light snapshot with settled steps names no target.
    state.oxloop = {
      status: "running",
      run_id: "r1",
      running_step: null,
    };
    expect(activeRunActivity("s1").target ?? "").toBe("");
  });

  it("spins through the between-activities gap — the run never reads idle", () => {
    // A gap with rows behind it is "Working", not a first-frame wait: the
    // silence there is a fresh call after settled tools.
    state.streaming = { sessionId: "s1", status: "thinking", events: [], activity: null };
    const activity = activeRunActivity("s1");
    expect(activity.spinning).toBe(true);
    expect(activity.label).toBe("Thinking");
    // The runner's own iteration status line is the better label when present.
    state.streaming.activity = "iterating on the failing test";
    expect(activeRunActivity("s1").label).toBe("iterating on the failing test");
  });

  it("carries the stream-waiting detail beside the phase during a silent pause", () => {
    // A minutes-long thinking pause (GLM observed) used to render as a static
    // label — indistinguishable from a hang. The provider's stream_waiting
    // announcement must show up beside the phase so the pause reads as
    // waiting-on-the-model.
    state.streaming = {
      sessionId: "s1",
      status: "reasoning",
      events: [],
      streamWaiting: { silentMs: 45000, at: Date.now() },
    };
    expect(activeRunActivity("s1")).toMatchObject({
      spinning: true,
      label: "Thinking",
      detail: "model silent 45s — stream alive",
    });
    // The same fact decorates the between-activities phase (a slow first
    // token), not just the reasoning phase.
    state.streaming.status = "thinking";
    state.streaming.activity = null;
    expect(activeRunActivity("s1")).toMatchObject({
      spinning: true,
      label: "Thinking",
      detail: "model silent 45s — stream alive",
    });
  });

  it("shows no waiting detail when the provider has not announced silence", () => {
    state.streaming = { sessionId: "s1", status: "reasoning", events: [] };
    const activity = activeRunActivity("s1");
    expect(activity.label).toBe("Thinking");
    expect(activity.detail ?? "").toBe("");
  });
});

describe("the honest waiting phase (provider latency vs. silence vs. frozen)", () => {
  it("names a wait that has produced nothing as waiting on the model, not Thinking", () => {
    // One standing "Thinking" cannot cover a slow provider, a thinking model,
    // and a frozen app at once. Past the grace window the strip says which of
    // those it is waiting on.
    const sent = Date.now() - 40_000;
    state.streaming = { sessionId: "s1", status: "thinking", events: [], sentAt: sent, lastEventAt: sent };
    expect(activeRunActivity("s1")).toMatchObject({ spinning: true, label: "Waiting on the model" });
  });

  it("keeps Thinking inside the first-frame grace, so a warm provider does not flicker", () => {
    state.streaming = { sessionId: "s1", status: "thinking", events: [], sentAt: Date.now(), lastEventAt: Date.now() };
    expect(activeRunActivity("s1").label).toBe("Thinking");
  });

  it("dates the silence from the last frame of any kind, not from dispatch", () => {
    // A run that reasoned for a minute and then went quiet is quiet for the
    // recent gap. Reading dispatch instead would over-report every long turn.
    const now = Date.now();
    state.streaming = {
      sessionId: "s1",
      status: "reasoning",
      events: [],
      sentAt: now - 120_000,
      lastEventAt: now - 20_000,
    };
    const phase = activeRunActivity("s1");
    expect(phase.label).toBe("Thinking");
    expect(phase.quietSince).toBe(now - 20_000);
    expect(phase.spinning).toBe(true);
  });

  it("stays silent about a gap shorter than the announce threshold", () => {
    const now = Date.now();
    state.streaming = {
      sessionId: "s1",
      status: "streaming",
      events: [],
      sentAt: now - 60_000,
      lastEventAt: now - 5_000,
    };
    const phase = activeRunActivity("s1");
    expect(phase.label).toBe("Responding");
    expect(phase.quietSince).toBeUndefined();
    expect(phase.spinning).toBe(true);
  });

  it("drops the spinner once the silence is suspect — pulsing dot, not a lasso", () => {
    const now = Date.now();
    state.streaming = {
      sessionId: "s1",
      status: "reasoning",
      events: [],
      sentAt: now - 300_000,
      lastEventAt: now - 120_000,
    };
    const phase = activeRunActivity("s1");
    expect(phase.spinning).toBe(false);
    expect(phase.quietSince).toBe(now - 120_000);
    // The held treatment rides the strip markup, as for an approval wait.
    expect(runActivityStrip("s1")).toContain("run-activity--held");
  });

  it("never calls a running tool quiet — a long command emits nothing by design", () => {
    // Its own row's elapsed counter is the proof of life; flagging that would
    // cry wolf over healthy work for the whole duration of a build.
    const now = Date.now();
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      events: [{ kind: "tool", toolCallId: "t1", name: "process_exec", done: false, startedAt: now - 200_000, argumentsJson: JSON.stringify({ command: "cargo test --workspace" }) }],
      sentAt: now - 400_000,
      lastEventAt: now - 200_000,
    };
    const phase = activeRunActivity("s1");
    expect(phase).toMatchObject({ spinning: true, label: "Running", target: "cargo test --workspace" });
    expect(phase.quietSince).toBeUndefined();
  });

  it("prefers the runner's own warm-stream announcement over the client clock", () => {
    // stream_waiting proves bytes are arriving and only the MODEL is silent —
    // a stronger, more specific claim than "nothing has reached us".
    const now = Date.now();
    state.streaming = {
      sessionId: "s1",
      status: "thinking",
      events: [],
      sentAt: now - 60_000,
      lastEventAt: now - 60_000,
      streamWaiting: { silentMs: 45_000, at: now },
    };
    const phase = activeRunActivity("s1");
    expect(phase.detail).toBe("model silent 45s — stream alive");
    expect(phase.quietSince).toBeUndefined();
  });

  it("renders the silence as its own ticking span and drops the generic elapsed", () => {
    const now = Date.now();
    state.streaming = {
      sessionId: "s1",
      status: "thinking",
      events: [],
      activity: null,
      sentAt: now - 60_000,
      lastEventAt: now - 30_000,
    };
    const html = runActivityStrip("s1");
    expect(html).toContain("Waiting on the model");
    expect(html).toContain("no output for");
    expect(html).toContain(`data-start="${now - 30_000}"`);
    // One number for one fact: the phase's age and the silence are the same
    // fact here, so the trailing counter stands down.
    expect(html).not.toContain("run-activity__elapsed");
  });

  it("advances the silence span on the 1 Hz ticker, like the elapsed counter", () => {
    const now = Date.now();
    state.streaming = {
      sessionId: "s1",
      status: "thinking",
      events: [],
      activity: null,
      sentAt: now - 60_000,
      lastEventAt: now - 30_000,
    };
    const host = document.createElement("div");
    host.innerHTML = runActivityStrip("s1");
    document.body.appendChild(host);
    try {
      expect(host.querySelector(".run-activity__quiet span").textContent).toBe("30s");
      tickElapsedSpans(now + 5_000);
      expect(host.querySelector(".run-activity__quiet span").textContent).toBe("35s");
    } finally {
      host.remove();
    }
  });
});

describe("activeRunActivity — approvals", () => {
  it("reads a resolve-in-flight as resuming", () => {
    state.streaming = { sessionId: "s1", status: "executing", resolvingApproval: { approved: true }, events: [] };
    expect(activeRunActivity("s1")).toMatchObject({ spinning: true, label: "Resuming" });
  });

  it("holds (pulse, not spinner) while parked on an approval", () => {
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      events: [],
      pendingApproval: { approvalId: "a1", toolName: "process_exec", preview: "npm install" },
    };
    const activity = activeRunActivity("s1");
    expect(activity.spinning).toBe(false);
    expect(activity.label).toBe("Waiting for approval");
    expect(activity.detail).toContain("process_exec");
  });
});

describe("activeRunActivity — other run kinds", () => {
  it("covers an adopted-but-unattached gateway run", () => {
    state.oxloop = { run_id: "run-1", status: "running" };
    expect(activeRunActivity("s1")).toMatchObject({ spinning: true, label: "Working" });
  });

  it("covers swarm and router runs", () => {
    state.swarm = { sessionId: "s1", status: "running" };
    expect(activeRunActivity("s1").label).toBe("Swarm");
    state.swarm = null;
    state.router = { sessionId: "s1", status: "launching" };
    expect(activeRunActivity("s1").label).toBe("Auto");
  });

  it("keeps the goal loop alive between continuation runs", () => {
    state.goal = { sessionId: "s1", status: "active", iteration: 3, next_action: "Re-run the web_ui tests" };
    expect(activeRunActivity("s1")).toMatchObject({
      spinning: true,
      label: "Goal · window 3",
      detail: "Re-run the web_ui tests",
    });
  });

  it("marks a blocked goal as held, with the blocker named", () => {
    state.goal = { sessionId: "s1", status: "active", iteration: 1, blocked_by: "live_run" };
    const activity = activeRunActivity("s1");
    expect(activity.spinning).toBe(false);
    expect(activity.detail).toContain("waiting on live run");
  });

  it("prefers the server's own sentence for a queued-message block", () => {
    // `pending operator input` alone reads as the operator owing the loop
    // something. The server's detail names the queued message, its age, and its
    // failed launches — the only way to see what the loop is actually held on.
    state.goal = {
      sessionId: "s1",
      status: "active",
      iteration: 0,
      blocked_by: "pending_operator_input",
      blocked_detail: 'queued 1h 13m ago · "focus on completion" · 2 failed launches',
    };
    const activity = activeRunActivity("s1");
    expect(activity.spinning).toBe(false);
    expect(activity.detail).toContain("waiting on queued 1h 13m ago");
    expect(activity.detail).toContain("2 failed launches");
  });

  it("counts the checklist into the goal detail when todos are provided", () => {
    state.goal = { sessionId: "s1", status: "active", iteration: 2 };
    const todos = [
      { title: "a", status: "done" },
      { title: "b", status: "done" },
      { title: "c", status: "in_progress" },
    ];
    expect(activeRunActivity("s1", todos).detail).toBe("2/3 checklist");
  });

  it("ignores a parked or complete goal", () => {
    state.goal = { sessionId: "s1", status: "paused", iteration: 4 };
    expect(activeRunActivity("s1")).toBeNull();
    state.goal = { sessionId: "s1", status: "complete", iteration: 9 };
    expect(activeRunActivity("s1")).toBeNull();
  });
});

describe("scoping and priority", () => {
  it("never paints another session's run onto this thread", () => {
    state.streaming = { sessionId: "s2", status: "streaming", events: [] };
    expect(activeRunActivity("s1")).toBeNull();
  });

  it("a live stream wins over the generic gateway-run mirror", () => {
    state.oxloop = { run_id: "run-1" };
    state.streaming = { sessionId: "s1", status: "reasoning", events: [] };
    expect(activeRunActivity("s1").label).toBe("Thinking");
  });
});

describe("runActivityStrip markup", () => {
  it("renders empty when nothing is live", () => {
    expect(runActivityStrip("s1")).toBe("");
  });

  it("renders spinner + label + target while a command runs", () => {
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      events: [{ kind: "tool", toolCallId: "t1", name: "process_exec", done: false, argumentsJson: JSON.stringify({ command: "cargo test -p gateway web_ui" }) }],
    };
    const node = parse(runActivityStrip("s1"));
    expect(node.querySelector(".loading-spinner")).not.toBeNull();
    expect(node.querySelector(".run-activity__label").textContent).toBe("Running");
    expect(node.querySelector(".run-activity__target").textContent).toBe("cargo test -p gateway web_ui");
    expect(node.querySelector(".run-activity--held")).toBeNull();
    expect(node.querySelector(".run-activity__elapsed")).not.toBeNull();
  });

  it("renders the pulsing dot in the held state", () => {
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      events: [],
      pendingApproval: { approvalId: "a1", toolName: "write" },
    };
    const node = parse(runActivityStrip("s1"));
    expect(node.querySelector(".run-activity__dot")).not.toBeNull();
    expect(node.querySelector(".loading-spinner")).toBeNull();
    expect(node.querySelector(".run-activity__label").textContent).toBe("Waiting for approval");
  });

  it("carries no density fork — one markup shape for terminal and classic", () => {
    state.goal = { sessionId: "s1", status: "active", iteration: 1 };
    const html = runActivityStrip("s1");
    expect(html).not.toMatch(/terminal|classic/);
  });
});

describe("activeRunActivity — the operator's /compact", () => {
  // `/compact` is dispatched server-side (it must window + summarize the
  // history before anything reads it), so it emits no tool rows and no oxloop
  // frames. With nothing to name, the strip falls through to the generic
  // between-activities label, which reads as a frozen app for the seconds an
  // LLM summary takes.
  it("names the compaction instead of the generic working label", () => {
    state.streaming = { sessionId: "s1", status: "thinking", events: [], lastMessage: "/compact" };
    expect(activeRunActivity("s1")).toMatchObject({ spinning: true, label: "Compacting", animated: true });
  });

  it("animates the word and keeps the lasso as the only spinner", () => {
    state.streaming = { sessionId: "s1", status: "thinking", events: [], lastMessage: "/compact" };
    const node = parse(runActivityStrip("s1"));
    const label = node.querySelector(".run-activity__label");
    expect(label.textContent).toBe("Compacting");
    expect(label.className).toContain("run-activity__label--sweep");
    expect(node.querySelector(".loading-spinner")).not.toBeNull();
  });

  it("does not claim a compaction for an ordinary message", () => {
    state.streaming = { sessionId: "s1", status: "thinking", events: [], lastMessage: "please compact the docs" };
    expect(activeRunActivity("s1").label).not.toBe("Compacting");
  });

  it("does not claim a compaction for a different slash command", () => {
    state.streaming = { sessionId: "s1", status: "thinking", events: [], lastMessage: "/status" };
    expect(activeRunActivity("s1").label).not.toBe("Compacting");
  });

  it("stands down once the command's stream reaches a terminal status", () => {
    state.streaming = { sessionId: "s1", status: "done", events: [], lastMessage: "/compact" };
    expect(activeRunActivity("s1")).toBeNull();
  });
});

describe("activeRunActivity — a compaction fired from a button", () => {
  // The board's row, the Context window's button, and the thread menu's item
  // all POST the route the typed command does and all three mark the
  // session-scoped store, but none of them writes the stream's `lastMessage`.
  // The store's claim is the only signal that covers every entry point, so the
  // strip has to read it: a text match names the typed command and nothing else.
  it("names it while the thread's stream is still producing", () => {
    state.streaming = { sessionId: "s1", status: "executing", events: [], lastMessage: "run the tests" };
    noteCompactionStarted("s1");
    expect(activeRunActivity("s1")).toMatchObject({ spinning: true, label: "Compacting", animated: true });
  });

  it("names it with no stream on the thread at all", () => {
    noteCompactionStarted("s1");
    expect(activeRunActivity("s1")).toMatchObject({ spinning: true, label: "Compacting", animated: true });
  });
});

describe("liveToolRow running verb", () => {
  it("reads the in-progress form while the call runs", () => {
    const row = { kind: "tool", toolCallId: "t1", name: "process_exec", done: false, argumentsJson: JSON.stringify({ command: "cargo check" }) };
    const node = parse(liveToolRow(row, "s1"));
    expect(node.querySelector(".tc-verb").textContent).toContain("running");
    expect(node.querySelector(".tc-verb").textContent).not.toContain("ran command");
  });

  it("keeps the past tense once done", () => {
    const row = { kind: "tool", toolCallId: "t1", name: "process_exec", done: true, success: true, argumentsJson: JSON.stringify({ command: "cargo check" }) };
    const node = parse(liveToolRow(row, "s1"));
    expect(node.querySelector(".tc-verb").textContent).toContain("ran command");
  });
});

describe("refreshRunActivityStrip", () => {
  // A scratch host appended to <body>; removed after each case so the
  // harness's shell skeleton stays intact for the chatTab tests below.
  function mountStrip() {
    const host = document.createElement("div");
    host.innerHTML = `<div class="run-activity"><span class="loading-spinner" aria-hidden="true"></span><span class="run-activity__label">Working</span></div>`;
    document.body.appendChild(host);
    return host;
  }

  it("flips the label in place and keeps the spinner node (animation never restarts)", () => {
    const host = mountStrip();
    state.streaming = { sessionId: "s1", status: "streaming", events: [] };
    const spinner = host.querySelector(".run-activity .loading-spinner");
    refreshRunActivityStrip("s1");
    expect(host.querySelector(".run-activity .run-activity__label").textContent).toBe("Responding");
    expect(host.querySelector(".run-activity .loading-spinner")).toBe(spinner);
    expect(host.querySelector(".run-activity").classList.contains("run-activity--held")).toBe(false);
    host.remove();
  });

  it("syncs the held class without a template render", () => {
    const host = mountStrip();
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      events: [],
      pendingApproval: { approvalId: "a1", toolName: "write" },
    };
    refreshRunActivityStrip("s1");
    const strip = host.querySelector(".run-activity");
    expect(strip.classList.contains("run-activity--held")).toBe(true);
    expect(strip.querySelector(".run-activity__dot")).not.toBeNull();
    expect(strip.querySelector(".run-activity__label").textContent).toBe("Waiting for approval");
    host.remove();
  });

  it("is silent when the strip is not mounted or nothing is live", () => {
    expect(() => refreshRunActivityStrip("s1")).not.toThrow();
    state.streaming = { sessionId: "s1", status: "streaming", events: [] };
    expect(() => refreshRunActivityStrip("s1")).not.toThrow();
  });
});

describe("elapsed counter", () => {
  it("formats seconds, minutes, and hours compactly", () => {
    expect(formatElapsedMs(0)).toBe("0s");
    expect(formatElapsedMs(43_000)).toBe("43s");
    expect(formatElapsedMs(59_999)).toBe("59s");
    expect(formatElapsedMs(60_000)).toBe("1m 00s");
    expect(formatElapsedMs(72_000)).toBe("1m 12s");
    expect(formatElapsedMs(3_600_000)).toBe("1h 00m");
    expect(formatElapsedMs(3_840_000)).toBe("1h 04m");
    expect(formatElapsedMs(-5_000)).toBe("0s");
  });

  it("prefers the running tool row's true start over first sight", () => {
    const startedAt = Date.now() - 30_000;
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      events: [{ kind: "tool", toolCallId: "t1", name: "process_exec", done: false, startedAt, argumentsJson: JSON.stringify({ command: "cargo test" }) }],
    };
    const activity = activeRunActivity("s1");
    const elapsed = activityElapsedMs("s1", activity);
    expect(elapsed).toBeGreaterThanOrEqual(30_000);
    expect(elapsed).toBeLessThan(32_000);
  });

  it("restarts the count when the activity identity changes", () => {
    const first = { spinning: true, label: "Running", target: "cargo test" };
    const second = { spinning: true, label: "Running", target: "cargo clippy" };
    const now = Date.now();
    expect(activityElapsedMs("s1", first, now)).toBe(0);
    expect(activityElapsedMs("s1", first, now + 5_000)).toBe(5_000);
    expect(activityElapsedMs("s1", second, now + 5_000)).toBe(0);
    expect(activityElapsedMs("s1", second, now + 8_000)).toBe(3_000);
  });

  it("forgets the epoch when the run goes idle, so a re-run counts fresh", () => {
    const activity = { spinning: true, label: "Working" };
    const now = Date.now();
    activityElapsedMs("s1", activity, now);
    expect(activityElapsedMs("s1", activity, now + 10_000)).toBe(10_000);
    forgetActivityEpoch("s1");
    expect(activityElapsedMs("s1", activity, now + 10_000)).toBe(0);
  });

  it("tickElapsedSpans advances mounted counters from data-start — no render, no state", () => {
    const host = document.createElement("div");
    const startedAt = Date.now() - 43_000;
    host.innerHTML = `<div class="run-activity"><span class="loading-spinner" aria-hidden="true"></span><span class="run-activity__label">Running</span><span class="run-activity__elapsed" data-start="${startedAt}">0s</span></div>`;
    document.body.appendChild(host);
    try {
      tickElapsedSpans();
      expect(host.querySelector(".run-activity__elapsed").textContent).toBe("43s");
    } finally {
      host.remove();
    }
  });
});

describe("chatTab wiring", () => {
  it("mounts the strip inside the composer, above the input, while a run is live", () => {
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.fleet = { agents: [] };
    state.providerConfig = { providers: [] };
    state.info = { model: "m" };
    state.history = [];
    state.viewMode = "chat";
    state.centerTab = "chat";
    localStorage.removeItem("oxagent.lastAgent");
    state.streaming = { sessionId: "s1", status: "thinking", events: [] };
    renderChat();
    const form = document.querySelector('[data-form="send-message"]');
    const strip = document.querySelector(".run-activity");
    expect(strip).not.toBeNull();
    // One activity glyph, and it belongs to the composer: a workspace grid row
    // of its own cost two 16px gaps for a single line of type.
    expect(strip.closest('[data-form="send-message"]')).toBe(form);
    expect(document.querySelector(".chat-workspace > .run-activity")).toBeNull();
    // It sits in the composer's notices row, above the operator's input row.
    expect(strip.parentElement).toBe(form.querySelector(".composer-notices"));
    const DOCUMENT_POSITION_FOLLOWING = 4;
    const inputRow = form.querySelector(".composer-input-row");
    expect(strip.compareDocumentPosition(inputRow) & DOCUMENT_POSITION_FOLLOWING)
      .toBe(DOCUMENT_POSITION_FOLLOWING);
    expect(strip.querySelector(".loading-spinner")).not.toBeNull();
    expect(strip.querySelector(".run-activity__elapsed[data-start]")).not.toBeNull();
  });

  it("leaves the chat clean when idle", () => {
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.fleet = { agents: [] };
    state.providerConfig = { providers: [] };
    state.info = { model: "m" };
    state.history = [];
    state.viewMode = "chat";
    state.centerTab = "chat";
    localStorage.removeItem("oxagent.lastAgent");
    renderChat();
    expect(document.querySelector(".run-activity")).toBeNull();
  });
});

describe("activeRunActivity — held by a gate (C2)", () => {
  it("labels a hold-class gate frame as held instead of working", () => {
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      events: [],
      hold: {
        name: "oxloop.verification.nudge",
        message: "Holding completion: source changed but no executed command ran tests",
        iteration: 4,
      },
    };
    const activity = activeRunActivity("s1");
    expect(activity).toMatchObject({
      spinning: false,
      label: "held: verification nudge",
      detail: "Holding completion: source changed but no executed command ran tests",
    });
    // The held class rides the strip markup (not-spinning = held treatment).
    const strip = runActivityStrip("s1");
    expect(strip).toContain("run-activity--held");
    expect(strip).toContain("held: verification nudge");
  });

  it("humanizes non-nudge gate names without the suffix", () => {
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      events: [],
      hold: { name: "oxloop.context.exhausted", message: "answer now", iteration: 2 },
    };
    expect(activeRunActivity("s1").label).toBe("held: context exhausted");
  });

  it("prefers an approval over a held label", () => {
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      events: [],
      resolvingApproval: { approved: false },
      hold: { name: "oxloop.completion_gate.nudge", message: "open todos", iteration: 3 },
    };
    expect(activeRunActivity("s1").label).toBe("Continuing");
  });
});
