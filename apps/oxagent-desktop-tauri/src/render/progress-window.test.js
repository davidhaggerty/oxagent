// Tests for the Progress HUD (render/progress-window.js): the floating todo
// checklist. Covers the regrouped body (in-progress leads, pending, completed
// under a disclosure), the goal line, the summary meter, the empty state, the
// float-window chrome wiring (minimize instead of close, the done/total
// badge), the session-scoped todo resolver it shares with the goal overlay,
// and the auto-open fold in state/streaming.js (first non-empty todos update
// of a viewed run, settings-gated, never re-opened mid-run).

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { progressWindowBody, progressFloatWindow } from "./progress-window.js";
import { todoCounts } from "./tool-row.js";
import { freshStreamingState, applyStreamActivityPayload } from "../state/streaming.js";
import { setGoalPendingAction } from "../state/goal.js";

function resetWindow(open = false) {
  state.floatWindows.progress = { open, pinned: false, minimized: false, x: null, y: null, w: 320, h: 380, z: 0 };
}

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.todos = [];
  state.streaming = null;
  state.swarm = null;
  state.goal = null;
  state.progressHud = "auto";
  resetWindow(false);
});

const TODOS = [
  { title: "Wire the parser", status: "in_progress", note: "blocked on types" },
  { title: "Write tests", status: "pending" },
  { title: "Update docs", status: "done" },
  { title: "Ship it", status: "done" },
];

describe("todoCounts", () => {
  it("tallies the three statuses", () => {
    const counts = todoCounts([
      { title: "a", status: "done" },
      { title: "b", status: "in_progress" },
      { title: "c", status: "pending" },
      { title: "d", status: "done" },
    ]);
    expect(counts).toEqual({ pending: 1, inProgress: 1, done: 2 });
  });

  it("collapses missing/unknown status to pending", () => {
    const counts = todoCounts([
      { title: "a" },
      { title: "b", status: "???" },
      { title: "c", status: null },
    ]);
    expect(counts).toEqual({ pending: 3, inProgress: 0, done: 0 });
  });

  it("handles an empty list", () => {
    expect(todoCounts([])).toEqual({ pending: 0, inProgress: 0, done: 0 });
  });
});

describe("progressWindowBody", () => {
  it("leads with the in-progress items, then pending, with completed collapsed", () => {
    state.streaming = { sessionId: "s1", todos: TODOS };
    const html = progressWindowBody("s1");
    // Summary row: done/total + meter.
    expect(html).toContain("2/4 done");
    expect(html).toContain('style="width:50%"');
    // Grouping order: the live item's title appears before the pending one;
    // completed items live inside the disclosure.
    const liveIdx = html.indexOf("Wire the parser");
    const pendingIdx = html.indexOf("Write tests");
    const doneIdx = html.indexOf('class="progress-done"');
    expect(liveIdx).toBeGreaterThanOrEqual(0);
    expect(pendingIdx).toBeGreaterThan(liveIdx);
    expect(doneIdx).toBeGreaterThan(pendingIdx);
    expect(html).toContain("2 completed");
    expect(html).toContain("plan-list__item--is-active");
    expect(html).toContain("plan-list__item--is-todo");
    expect(html).toContain("plan-list__item--is-done");
    expect(html).toContain("blocked on types");
  });

  it("leads with the goal panel when the session has a goal", () => {
    state.goal = goal({ objective: "Ship the parser rewrite end to end", title: "" });
    state.streaming = { sessionId: "s1", todos: TODOS };
    const html = progressWindowBody("s1");
    expect(html).toContain('class="progress-goal-panel"');
    expect(html).toContain('aria-label="Session goal details"');
    expect(html).toContain("Ship the parser rewrite end to end");
    expect(html).toContain("active · window 3");
    expect(html).toContain("goal-status-dot--active");
    // The panel leads the checklist.
    expect(html.indexOf("progress-goal-panel")).toBeLessThan(html.indexOf("progress-summary"));
  });

  it("carries the live run's pace line while this session's stream is attached", () => {
    state.goal = goal();
    state.streaming = {
      sessionId: "s1",
      todos: TODOS,
      turn: 14,
      events: [{ kind: "tool" }, { kind: "reasoning" }, { kind: "tool", done: true }, { kind: "tool" }],
    };
    const html = progressWindowBody("s1");
    expect(html).toContain("goal-overlay__current-run");
    expect(html).toContain("Current run: turn 14 · 3 tool calls");
    // Another thread's stream never paints this panel, and a stream that has
    // not crossed a turn boundary stays silent — no guessed zero. The stream
    // map is per-session: swapping threads means replacing this session's
    // entry, not the whole slot.
    state.streams = { other: { sessionId: "other", todos: TODOS, turn: 9, events: [{ kind: "tool" }] } };
    expect(progressWindowBody("s1")).not.toContain("Current run:");
    state.streams = { s1: { sessionId: "s1", todos: TODOS, turn: 0, events: [] } };
    expect(progressWindowBody("s1")).not.toContain("Current run:");
  });

  it("carries the F12 basis head over the checklist for goal sessions", () => {
    state.goal = goal();
    state.streaming = { sessionId: "s1", todos: TODOS };
    const html = progressWindowBody("s1");
    expect(html).toContain("goal-overlay__checklist-head");
    expect(html).toContain("Working checklist · 2 of 4 done");
    expect(html).toContain("the agent's regrouping of the objective");
    // A session without a goal gets the plain checklist — no reconciliation
    // head to explain a goal count that does not exist.
    state.goal = null;
    expect(progressWindowBody("s1")).not.toContain("goal-overlay__checklist-head");
  });

  it("ignores a goal from a different session", () => {
    state.goal = { sessionId: "other", objective: "Not mine", status: "active", iteration: 1 };
    state.streaming = { sessionId: "s1", todos: TODOS };
    expect(progressWindowBody("s1")).not.toContain("Not mine");
  });

  it("renders the empty state when there are no todos", () => {
    expect(progressWindowBody("s1")).toContain("No checklist items yet");
  });

  it("reads the same resolver as the goal overlay: live todos win over cold", () => {
    state.todos = [{ title: "stale", status: "pending" }];
    state.streaming = { sessionId: "s1", todos: [{ title: "live item", status: "in_progress" }] };
    const html = progressWindowBody("s1");
    expect(html).toContain("live item");
    expect(html).toContain("0/1 done");
  });

  it("ignores live todos from a DIFFERENT session's background run", () => {
    // Switching from a session whose run is still emitting todos_updated must
    // not show the previous thread's plan on the new one.
    state.todos = [{ title: "cold", status: "pending" }];
    state.streaming = { sessionId: "other-session", todos: [{ title: "other-plan", status: "done" }] };
    expect(progressWindowBody("s1")).toContain("cold");
    expect(progressWindowBody("s1")).not.toContain("other-plan");
  });

  it("falls back to state.swarm.todos during a swarm run before the bubble seeds", () => {
    // The swarm banner tracks children only; the Big Brain's plan lives in
    // the HUD. Its poll-backed source (state.swarm.todos) keeps the plan
    // visible across a reload, before any live bubble exists to carry it.
    state.swarm = {
      sessionId: "s1",
      status: "running",
      todos: [{ title: "swarm plan step", status: "done" }],
    };
    const html = progressWindowBody("s1");
    expect(html).toContain("swarm plan step");
  });

  it("ignores swarm todos from a DIFFERENT session", () => {
    state.todos = [{ title: "cold", status: "pending" }];
    state.swarm = {
      sessionId: "other-session",
      status: "running",
      todos: [{ title: "other plan", status: "done" }],
    };
    const html = progressWindowBody("s1");
    expect(html).toContain("cold");
    expect(html).not.toContain("other plan");
  });
});

function goal(overrides = {}) {
  return {
    sessionId: "s1",
    objective: "impl docs/runtime-contracts.md § Goal mode",
    title: null,
    status: "active",
    token_budget: 50_000,
    tokens_used: 12_400,
    iteration: 3,
    latest_verification: null,
    ...overrides,
  };
}

const GOAL_TODOS = [
  { title: "config.js: unit + building defs", status: "done" },
  { title: "entities.js: unit meshes", status: "in_progress" },
  { title: "combat.js: splash damage", status: "pending" },
];

/// The HUD body with a goal in state — the goal panel's own scope. The panel
/// is the goal card's content, moved here when the pill became a launcher.
function withGoal(overrides = {}, todos = GOAL_TODOS) {
  state.goal = goal(overrides);
  state.streaming = { sessionId: "s1", todos };
  return progressWindowBody("s1");
}

describe("goal panel (the goal card's content, now the HUD's head)", () => {
  it("a titled goal shows the title header and folds the objective under an expander (F5)", () => {
    const long = "Build the StarForge game loop — economy, combat, tech tree, and the win condition, with tests";
    const html = withGoal({ title: "Build the StarForge game loop", objective: long }, []);
    expect(html).toContain("goal-overlay__title-header");
    expect(html).toContain("Build the StarForge game loop");
    expect(html).toContain("goal-overlay__objective-details");
    expect(html).toContain("Show full objective");
    // The raw objective still renders — inside the collapsed expander.
    expect(html).toContain(long);
  });

  it("an untitled goal keeps the raw objective inline with no expander (F5)", () => {
    const html = withGoal({}, []);
    expect(html).not.toContain("goal-overlay__title-header");
    expect(html).not.toContain("goal-overlay__objective-details");
    expect(html).toContain("goal-overlay__objective");
  });

  it("renders the used/budget fill with the right width", () => {
    const html = withGoal({ tokens_used: 12_400, token_budget: 50_000 }, []);
    expect(html).toContain("12.4k / 50k tokens");
    expect(html).toContain('style="width:25%"');
    expect(html).not.toContain("is-exhausted");
  });

  it("flags exhaustion and clamps past 100%", () => {
    const html = withGoal({ tokens_used: 60_000, token_budget: 50_000 }, []);
    expect(html).toContain('style="width:100%"');
    expect(html).toContain("is-exhausted");
  });

  it("renders unbounded goals without a track", () => {
    const html = withGoal({ token_budget: null, tokens_used: 900 }, []);
    expect(html).toContain("900 tokens used · no budget");
    expect(html).not.toContain("goal-budget-track");
  });

  it("renders a failed verification with the next action", () => {
    const html = withGoal({
      latest_verification: {
        passed: false,
        reason: "the suite never ran",
        next_action: "run the tests",
      },
    }, []);
    expect(html).toContain("the suite never ran");
    expect(html).toContain("Next: run the tests");
    expect(html).toContain("is-failed");
  });

  it("renders a passed verification", () => {
    const html = withGoal({
      status: "complete",
      latest_verification: { passed: true, reason: "all requirements verified" },
    }, []);
    expect(html).toContain("all requirements verified");
    expect(html).toContain("is-passed");
  });

  it("offers Pause while active and Resume while paused/budget-limited; replace + clear always", () => {
    let html = withGoal({ status: "active" }, []);
    expect(html).toContain('data-action="goal-pause"');
    expect(html).not.toContain('data-action="goal-resume"');

    html = withGoal({ status: "paused" }, []);
    expect(html).toContain('data-action="goal-resume"');
    expect(html).not.toContain('data-action="goal-pause"');

    html = withGoal({ status: "budget_limited" }, []);
    expect(html).toContain('data-action="goal-resume"');

    expect(html).toContain('data-action="goal-replace"');
    expect(html).toContain('data-action="goal-clear"');
    expect(html).toContain('data-session="s1"');
  });

  it("disables the in-flight action and labels it with an ellipsis", () => {
    // Six clicks in six seconds was itself a symptom: the panel gives no sign
    // an action is in flight, so the operator clicked again.
    setGoalPendingAction("goal-resume");
    try {
      const html = withGoal({ status: "paused" }, []);
      expect(html).toMatch(/data-action="goal-resume"[^>]*disabled/);
      expect(html).toContain("Resume…");
      // Every sibling verb is disabled too — one action in flight at a time.
      expect(html).toMatch(/data-action="goal-clear"[^>]*disabled/);
    } finally {
      setGoalPendingAction(null);
    }
  });

  // The parked-goal report's rule: the panel must never offer a verb that
  // cannot work, and must say why a goal is parked.
  describe("action set by status and park reason", () => {
    it("says why a goal is parked, with the park detail", () => {
      const html = withGoal({
        status: "paused",
        paused_reason: "verifier_unavailable",
        paused_detail: "completion verifier unavailable (3 consecutive failures)",
      }, []);
      expect(html).toContain("completion verifier unavailable (3 consecutive failures)");
    });

    it("shows the granted ceiling and the resume count", () => {
      const html = withGoal({
        status: "active",
        iteration: 26,
        iteration_ceiling: 50,
        resume_count: 1,
      }, []);
      expect(html).toContain("window 26/50");
      expect(html).not.toContain("window 26 · window");
      expect(html).toContain("resumed ×1");
    });

    it("offers Retry verification on a verifier-outage park", () => {
      const html = withGoal({ status: "paused", paused_reason: "verifier_unavailable" }, []);
      expect(html).toContain('data-action="goal-verify"');
      expect(html).toContain('data-action="goal-resume"');
    });

    it("labels the resume that grants a new window on a cap park", () => {
      const html = withGoal({ status: "paused", paused_reason: "iteration_cap" }, []);
      expect(html).toContain("Resume (grants a new window)");
      expect(html).not.toContain('data-action="goal-verify"');
    });

    it("offers Raise budget, never Resume, when the budget is spent", () => {
      const html = withGoal({ status: "budget_limited", tokens_used: 60_000, token_budget: 50_000 }, []);
      expect(html).toContain('data-action="goal-budget"');
      expect(html).not.toContain('data-action="goal-resume"');
    });

    it("a completed goal shows its basis and no lifecycle buttons", () => {
      const accepted = withGoal({
        status: "complete",
        latest_verification: { passed: true, reason: "checked by hand", source: "operator" },
      }, []);
      expect(accepted).toContain("Accepted by operator");
      expect(accepted).not.toContain('data-action="goal-resume"');
      expect(accepted).not.toContain('data-action="goal-pause"');
      expect(accepted).not.toContain('data-action="goal-verify"');
      expect(accepted).toContain("Replace… to keep working toward a related objective.");
      expect(accepted).toContain('data-action="goal-replace"');

      const verified = withGoal({
        status: "complete",
        latest_verification: { passed: true, reason: "all requirements verified", source: "verifier" },
      }, []);
      expect(verified).toContain("✓ verified");
      expect(verified).not.toContain("Accepted by operator");
    });

    it("names the checklist as the basis when the list decided", () => {
      const html = withGoal({
        status: "complete",
        latest_verification: { passed: true, reason: "goal checklist complete", source: "checklist" },
      }, []);
      expect(html).toContain("✓ checklist complete");
      expect(html).not.toContain("✓ verified");
    });

    it("shows the verifier's health while it is failing", () => {
      const html = withGoal({ status: "paused", consecutive_verifier_failures: 2 }, []);
      expect(html).toContain("verifier: 2 consecutive failure(s)");
      expect(withGoal({ status: "active" }, [])).not.toContain("consecutive failure");
    });

    it("shows the verdict-reject streak while it builds", () => {
      // The reject counter is its own surface: a productive run resets the
      // failure streak, so without this line a reject → relaunch → reject
      // loop reads as a healthy verifier on a green panel.
      const html = withGoal({ status: "active", consecutive_verdict_rejects: 2 }, []);
      expect(html).toContain("verifier: 2 consecutive reject(s)");
      expect(withGoal({ status: "active" }, [])).not.toContain("consecutive reject");
    });

    it("renders the computed block for a live goal", () => {
      expect(withGoal({ status: "active", blocked_by: "active_run" }, [])).toContain("waiting on: active run");
    });

    it("names the queued message a pending-input block is waiting on", () => {
      // The panel says which message the loop is held on, not just the guard's
      // name — "pending operator input" is the one block the operator cannot
      // read for themselves.
      const html = withGoal({
        status: "active",
        blocked_by: "pending_operator_input",
        blocked_detail: 'queued 1h 13m ago · "focus on completion" · 2 failed launches',
      }, []);
      expect(html).toContain("waiting on: queued 1h 13m ago");
      expect(html).toContain("2 failed launches");
    });

    it("renders the re-park note in place of a toast", () => {
      const html = withGoal({ status: "paused", note: "parked again: verifier unavailable" }, []);
      expect(html).toContain("parked again: verifier unavailable");
    });
  });
});

describe("progressFloatWindow", () => {
  it("renders nothing while the window is closed", () => {
    expect(progressFloatWindow()).toBe("");
  });

  it("wraps the body in the generic chrome keyed to the progress window", () => {
    resetWindow(true);
    state.streaming = { sessionId: "s1", todos: TODOS };
    const html = progressFloatWindow();
    expect(html).toContain('id="floatWindow-progress"');
    expect(html).toContain('data-float-window="progress"');
    expect(html).toContain("Progress");
    expect(html).toContain("data-action=\"float-window-pin\" data-window=\"progress\"");
    expect(html).toContain("2/4 done");
  });

  it("minimizes instead of closing: a minimize toggle, never a close button", () => {
    resetWindow(true);
    const html = progressFloatWindow();
    expect(html).toContain('data-action="float-window-min" data-window="progress"');
    expect(html).not.toContain('data-action="float-window-close"');
    // Open (not minimized): the body renders, the persisted size applies.
    expect(html).toContain("float-window-body");
    expect(html).not.toContain("float-window--minimized");
    expect(html).toContain("width:320px");
    expect(html).toContain("height:380px");
  });

  it("minimized collapses to the capsule: expand affordance + current item + count", () => {
    resetWindow(true);
    state.floatWindows.progress.minimized = true;
    state.streaming = { sessionId: "s1", todos: TODOS };
    const html = progressFloatWindow();
    expect(html).toContain("float-window--minimized");
    // The capsule: clicking it expands; it carries the live item + count.
    expect(html).toContain('class="float-window-capsule"');
    expect(html).toContain("Expand status");
    expect(html).toContain("Wire the parser");
    expect(html).toContain('class="float-window-badge"');
    expect(html).toContain("2/4");
    // No body, no resize grip; the WIDTH persists (same panel folded down),
    // the height drops.
    expect(html).not.toContain("float-window-body");
    expect(html).not.toContain("float-window-resize");
    expect(html).toContain("width:320px");
    expect(html).not.toContain("height:380px");
  });

  it("minimized capsule floor: all-done shows the total, pre-checklist says so — never a bare caret", () => {
    resetWindow(true);
    state.floatWindows.progress.minimized = true;
    // Every item done: the current-item label finds nothing, so the floor
    // reports the total instead of rendering an empty glyph (field F2: the
    // capsule degenerated to a lone caret square mid-run).
    state.streaming = { sessionId: "s1", todos: TODOS.map((t) => ({ ...t, status: "done" })) };
    let html = progressFloatWindow();
    expect(html).toContain("Progress · 4/4");
    // Pre-checklist (the setup window before the first plan write).
    state.streaming = { sessionId: "s1", todos: [] };
    html = progressFloatWindow();
    expect(html).toContain("No checklist yet");
  });
});

describe("iteration divider (render/chat.js)", () => {
  it("renders the first line as the label with the full note on hover", async () => {
    const { iterationDivider } = await import("./chat.js");
    const html = iterationDivider({
      role: "system",
      content: "Iteration 2 · verification failed — tests still red\n\nContinue working toward the session goal.",
    });
    expect(html).toContain("iteration-divider");
    expect(html).toContain("Iteration 2 · verification failed — tests still red");
    expect(html).toContain('role="note"');
    // Escaping: the label never injects raw note text.
    const evil = iterationDivider({ role: "system", content: "<img src=x onerror=alert(1)>" });
    expect(evil).not.toContain("<img");
  });

  it("renders nothing for an empty note", async () => {
    const { iterationDivider } = await import("./chat.js");
    expect(iterationDivider({ role: "system", content: "" })).toBe("");
  });
});

describe("auto-open fold (todos_updated)", () => {
  const activity = (todos) => ({
    sequence: 1,
    activity: { type: "todos_updated", todos },
  });

  it("auto-opens the HUD on the first non-empty update of a viewed run", () => {
    const s = freshStreamingState("s1");
    state.streaming = s;
    applyStreamActivityPayload(s, activity([{ title: "a", status: "pending" }]));
    expect(state.floatWindows.progress.open).toBe(true);
    // Auto-open never pins — an unpinned window dismisses on outside click.
    expect(state.floatWindows.progress.pinned).toBe(false);
  });

  it("does not auto-open on an empty list", () => {
    const s = freshStreamingState("s1");
    state.streaming = s;
    applyStreamActivityPayload(s, activity([]));
    expect(state.floatWindows.progress.open).toBe(false);
  });

  it("does not re-open after the operator closes it mid-run (per-run latch)", () => {
    const s = freshStreamingState("s1");
    state.streaming = s;
    applyStreamActivityPayload(s, activity([{ title: "a", status: "pending" }]));
    expect(state.floatWindows.progress.open).toBe(true);
    state.floatWindows.progress.open = false; // operator closes it
    applyStreamActivityPayload(s, { sequence: 2, activity: { type: "todos_updated", todos: [{ title: "b", status: "done" }] } });
    expect(state.floatWindows.progress.open).toBe(false);
  });

  it("never auto-opens for a background session's run", () => {
    const s = freshStreamingState("other");
    state.streaming = s;
    applyStreamActivityPayload(s, activity([{ title: "a", status: "pending" }]));
    expect(state.floatWindows.progress.open).toBe(false);
  });

  it("respects the off setting (the goal overlay and HUD stay the plan surfaces)", () => {
    state.progressHud = "off";
    const s = freshStreamingState("s1");
    state.streaming = s;
    applyStreamActivityPayload(s, activity([{ title: "a", status: "pending" }]));
    expect(state.floatWindows.progress.open).toBe(false);
  });
});

describe("progress chip (the persistent Progress entry)", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "Test" }];
    state.selectedSessionId = "s1";
    state.history = [];
    state.centerTab = "chat";
    state.viewMode = "chat";
  });

  it("renders with the done/total count while the session has checklist items", async () => {
    state.streaming = { sessionId: "s1", todos: TODOS };
    const { renderChat } = await import("./chat.js");
    const { chat } = await import("../test/_harness.js");
    renderChat();
    const chip = chat.querySelector('[data-action="toggle-progress-window"]');
    expect(chip).not.toBeNull();
    expect(chip.getAttribute("aria-pressed")).toBe("false");
    expect(chip.querySelector(".progress-chip__count").textContent).toBe("2/4");
  });

  it("renders icon-only for a goal session with no checklist items", async () => {
    state.goal = { sessionId: "s1", objective: "Ship it", status: "active", iteration: 1 };
    const { renderChat } = await import("./chat.js");
    const { chat } = await import("../test/_harness.js");
    renderChat();
    const chip = chat.querySelector('[data-action="toggle-progress-window"]');
    expect(chip).not.toBeNull();
    expect(chip.querySelector(".progress-chip__count")).toBeNull();
  });

  it("is absent on a session with neither a goal nor checklist items", async () => {
    const { renderChat } = await import("./chat.js");
    const { chat } = await import("../test/_harness.js");
    renderChat();
    expect(chat.querySelector('[data-action="toggle-progress-window"]')).toBeNull();
  });

  it("the chip's action toggles the HUD — the opener that survives a dismissal", async () => {
    const { clicks } = await import("../actions/float-windows.js");
    expect(state.floatWindows.progress.open).toBe(false);
    clicks["toggle-progress-window"]();
    expect(state.floatWindows.progress.open).toBe(true);
    clicks["toggle-progress-window"]();
    expect(state.floatWindows.progress.open).toBe(false);
  });

  it("the goal overlay stands down while the HUD is open and returns when it closes", async () => {
    state.goal = { sessionId: "s1", objective: "Ship the parser rewrite", status: "active", iteration: 2 };
    state.streaming = { sessionId: "s1", todos: TODOS };
    const { renderChat } = await import("./chat.js");
    const { chat } = await import("../test/_harness.js");
    renderChat();
    expect(chat.querySelector(".goal-overlay")).not.toBeNull();

    // HUD opens (auto-open or the chip): the overlay hides — the float host
    // paints above the overlay's cell, and an expanded card bleeding out from
    // under the window read as a rendering bug.
    state.floatWindows.progress.open = true;
    renderChat();
    expect(chat.querySelector(".goal-overlay")).toBeNull();
    expect(chat.querySelector('[data-action="toggle-progress-window"]').getAttribute("aria-pressed")).toBe("true");

    state.floatWindows.progress.open = false;
    renderChat();
    expect(chat.querySelector(".goal-overlay")).not.toBeNull();
  });
});
