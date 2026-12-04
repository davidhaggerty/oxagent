// Tests for the Command Center render surface (render/command-center.js): the
// cross-session in-flight view — summary chips, run cards (agent chip, session
// click-through, pause/resume/cancel controls), swarm-child nesting, the
// benchmark section, and the empty/loading states — plus its floating-window
// wrapper (the generic chrome itself is covered in float-window.test.js).
// Pure HTML-string asserts over `state` via the harness DOM parser.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, parse, invokeMock } from "../test/_harness.js";
import { commandCenterPanel, commandCenterWindow, toggleCommandCenterSection } from "./command-center.js";
import { contextFrame, resetContextStoreForTest, seedContextFrame, noteCompactionStarted } from "../state/context-usage.js";

function run(overrides = {}) {
  return {
    run_id: "run-1",
    kind: "chat",
    status: "running",
    session_id: "s1",
    session_title: "Fix the build",
    project_root: "/work/oxagent",
    parent_run_id: null,
    wave_index: null,
    agent: { profile_id: "deepseek-pro", model: "deepseek-v3", provider: "deepseek", role: "big" },
    label: null,
    created_at: "2026-08-08T10:00:00Z",
    duration_ms: 42_000,
    tokens_used: 1234,
    error: null,
    pending_approvals: 0,
    ...overrides,
  };
}

beforeEach(() => {
  localStorage.clear();
  state.commandCenter = { runs: [], recentlyEnded: [], loading: false, error: null, lastRefresh: null, endedFilter: "all", endedLimit: 40 };
  state.floatWindows.command = { open: false, pinned: false, x: null, y: null, w: 420, h: 480, z: 0 };
});



describe("commandCenterPanel", () => {
  it("shows a loading spinner before the first snapshot lands", () => {
    state.commandCenter.loading = true;
    const html = commandCenterPanel();
    expect(html).toContain("Loading in-flight runs");
    expect(html).toContain("spinner");
  });

  it("shows the empty state when nothing is in flight — with its reason", () => {
    const html = commandCenterPanel();
    expect(html).toContain("Nothing in flight");
    // The em-dash clause IS the recorded reason the line stays bare (c8):
    // "nothing to do" is only self-evident once the state explains itself,
    // so the FULL line — reason included — is the contract, not the
    // substring's first half.
    expect(html).toContain("Nothing in flight — every session is idle.");
  });

  it("surfaces a fetch error with a local retry", () => {
    state.commandCenter.error = "gateway unreachable";
    const node = parse(commandCenterPanel());
    // The remedy lives INSIDE the error block — sentence and button as one
    // unit (c25's pair, c43's adjacency): the Retry answers THIS error, so
    // the query is scoped to the block rather than the whole panel.
    const error = node.querySelector(".cc-error");
    expect(error?.textContent).toContain("gateway unreachable");
    expect(error?.querySelector('[data-action="command-refresh"]')).not.toBeNull();
  });

  it("renders summary chips from the snapshot", () => {
    state.commandCenter.runs = [
      run({ status: "running" }),
      run({ run_id: "run-2", kind: "swarm", status: "paused" }),
      run({ run_id: "run-3", kind: "auto", status: "queued", pending_approvals: 2 }),
    ];
    const node = parse(commandCenterPanel());
    const chips = [...node.querySelectorAll(".cc-chips .metric strong")].map((el) => el.textContent.trim());
    expect(chips).toEqual(["2", "1", "2"]);
  });

  it("renders a run card with the agent chip, thread click-through, and controls", () => {
    state.commandCenter.runs = [run()];
    const node = parse(commandCenterPanel());
    const card = node.querySelector(".cc-card");
    expect(card).not.toBeNull();
    // Agent chip: role badge + profile + model/provider.
    const agent = node.querySelector(".cc-agent");
    expect(agent.querySelector(".cc-role")?.textContent.trim()).toBe("BIG");
    expect(agent.querySelector("strong")?.textContent.trim()).toBe("deepseek-pro");
    expect(agent.querySelector("small")?.textContent.trim()).toContain("deepseek-v3");
    // Session title is a click-through button into the thread.
    const thread = node.querySelector(".cc-thread");
    expect(thread?.textContent.trim()).toBe("Fix the build");
    expect(thread?.dataset.session).toBe("s1");
    expect(thread?.dataset.action).toBe("command-open-thread");
    // Kind + status pills.
    expect(node.querySelector(".cc-kind")?.textContent.trim()).toBe("Chat");
    expect(node.querySelector(".cc-status")?.textContent.trim()).toBe("running");
    // Meta row: elapsed + tokens.
    expect(node.querySelector(".cc-card-meta")?.textContent).toContain("42s");
    expect(node.querySelector(".cc-card-meta")?.textContent).toContain("1.23k tokens");
    // Controls: Pause (running, pausable kind) + Cancel.
    const actions = [...node.querySelectorAll(".cc-card-controls button")].map((b) => b.dataset.action);
    expect(actions).toContain("command-pause");
    expect(actions).toContain("command-cancel");
    expect(actions).not.toContain("command-resume");
  });

  it("shows Resume instead of Pause on a paused run", () => {
    state.commandCenter.runs = [run({ status: "paused" })];
    const node = parse(commandCenterPanel());
    const actions = [...node.querySelectorAll(".cc-card-controls button")].map((b) => b.dataset.action);
    expect(actions).toContain("command-resume");
    expect(actions).not.toContain("command-pause");
    expect(node.querySelector(".cc-card--paused")).not.toBeNull();
  });

  it("omits Pause for benchmark runs (no agent-loop pause gate) and keeps Cancel", () => {
    state.commandCenter.runs = [
      run({ run_id: "bench-run", kind: "benchmark", session_id: "benchmark:bench-run", agent: null, label: "oxmark-14" }),
    ];
    const node = parse(commandCenterPanel());
    const actions = [...node.querySelectorAll(".cc-card-controls button")].map((b) => b.dataset.action);
    expect(actions).toContain("command-cancel");
    expect(actions).not.toContain("command-pause");
    // Benchmark rows are not click-through threads (static title), and the
    // run's own label IS the headline: `benchmark:<uuid>` is an implementation
    // id, not something to read.
    expect(node.querySelector(".cc-thread--static")?.textContent.trim()).toBe("oxmark-14");
    expect(node.querySelector(".cc-label")).toBeNull();
    // A benchmark has models under test, never a brain tier: the chip says
    // MODEL rather than claiming BIG/SMALL for a cell that has no planner.
    expect(node.querySelector(".cc-role")?.textContent.trim()).toBe("MODEL");
  });

  it("names a multi-model benchmark run's targets instead of claiming no agent", () => {
    state.commandCenter.runs = [
      run({
        run_id: "bench-multi",
        kind: "benchmark",
        session_id: "benchmark:bench-multi",
        agent: null,
        label: "jade-pagoda-garden",
        targets: ["deepseek_flash", "glm_5"],
      }),
    ];
    const node = parse(commandCenterPanel());
    // A designed "no single agent" answer must never render as a failure.
    expect(node.textContent).not.toContain("not resolved");
    expect(node.querySelector(".cc-role")?.textContent.trim()).toBe("2 MODELS");
    expect(node.querySelector(".cc-agent--targets")?.textContent).toContain("deepseek_flash");
  });

  it("nests swarm children under their parent run", () => {
    state.commandCenter.runs = [
      run({ run_id: "swarm-1", kind: "swarm", session_title: "Refactor the CLI" }),
      run({
        run_id: "child-1",
        kind: "swarm_child",
        parent_run_id: "swarm-1",
        session_title: "w1 · child 1",
        agent: { profile_id: "grug", model: "deepseek-flash", provider: "deepseek", role: "small" },
      }),
    ];
    const node = parse(commandCenterPanel());
    const cards = [...node.querySelectorAll(".cc-card")];
    expect(cards).toHaveLength(2);
    expect(cards[1].classList.contains("cc-card--child")).toBe(true);
    // The small-brain role badge renders on the child card.
    expect(cards[1].querySelector(".cc-role")?.textContent.trim()).toBe("SMALL");
  });

  // The badge is the go-decide target on a parked run: on a thread-backed
  // row it opens the thread, so the loudest chip on the card is also the
  // shortest path to resolving the approval.
  it("shows the approval badge as a click-through to the waiting thread", () => {
    state.commandCenter.runs = [run({ pending_approvals: 1 })];
    const node = parse(commandCenterPanel());
    const badge = node.querySelector("button.cc-approval-badge");
    expect(badge?.dataset.action).toBe("command-open-thread");
    expect(badge?.dataset.session).toBe("s1");
    expect(badge?.textContent).toContain("1 approval waiting");
  });

  it("keeps the badge a plain alert on a non-thread row — there is nothing to open", () => {
    state.commandCenter.runs = [run({ kind: "benchmark", session_id: null, pending_approvals: 1 })];
    const node = parse(commandCenterPanel());
    const badge = node.querySelector(".cc-approval-badge");
    expect(badge?.tagName).toBe("SPAN");
    expect(badge?.getAttribute("role")).toBe("alert");
    expect(badge?.textContent).toContain("1 approval waiting");
  });

  it("gives each card a status rail modifier so the column reads at a glance", () => {
    state.commandCenter.runs = [
      run({ run_id: "r1", status: "running" }),
      run({ run_id: "r2", status: "queued" }),
      run({ run_id: "r3", status: "paused" }),
      run({ run_id: "r4", status: "failed" }),
    ];
    const node = parse(commandCenterPanel());
    // The rail paints from --cc-rail, set by these modifiers — the status is
    // a leading-edge read, not only a pill.
    const classes = [...node.querySelectorAll(".cc-card")].map((el) => el.className);
    expect(classes.some((c) => c.includes("cc-card--running"))).toBe(true);
    expect(classes.some((c) => c.includes("cc-card--queued"))).toBe(true);
    expect(classes.some((c) => c.includes("cc-card--paused"))).toBe(true);
    expect(classes.some((c) => c.includes("cc-card--failed"))).toBe(true);
  });

  it("counts each section's runs, children included", () => {
    state.commandCenter.runs = [
      run({ run_id: "swarm-1", kind: "swarm" }),
      run({ run_id: "child-1", kind: "swarm_child", parent_run_id: "swarm-1" }),
      run({ run_id: "bench", kind: "benchmark", session_id: "benchmark:bench", agent: null, label: "oxmark-14" }),
    ];
    const node = parse(commandCenterPanel());
    const counts = [...node.querySelectorAll(".cc-section")].map((section) =>
      section.querySelector(".cc-section-count")?.textContent);
    expect(counts).toEqual(["2", "1"]);
  });

  it("dims a zero summary tile instead of dropping it, so the board keeps its shape", () => {
    state.commandCenter.runs = [run({ status: "running" })];
    const node = parse(commandCenterPanel());
    const idle = [...node.querySelectorAll(".cc-chips .metric")].filter((el) => el.dataset.idle === "true");
    expect(idle).toHaveLength(2);
    const live = node.querySelector(".cc-chips .metric.live");
    expect(live.dataset.idle).toBeUndefined();
  });
});

// The board can be long — a full attention list over a day of ended runs — so
// every section folds, and the fold is the operator's: it persists, and the
// board repaints from state rather than from a native disclosure whose `open`
// the next 2-second poll would re-impose.
describe("section folds", () => {
  const endedRow = (overrides = {}) => ({
    run_id: "run-e1",
    session_id: "s1",
    channel: "chat",
    session_title: "Fix the build",
    project_root: null,
    status: "completed",
    started_at: "2026-08-08T10:00:00Z",
    finished_at: new Date().toISOString(),
    duration_ms: 1000,
    tokens_used: 10,
    error: null,
    ...overrides,
  });

  it("ships every section open — the board reads as it did before folds existed", () => {
    state.commandCenter.runs = [run()];
    state.commandCenter.recentlyEnded = [endedRow()];
    const node = parse(commandCenterPanel());
    const heads = [...node.querySelectorAll(".cc-section-head")];
    expect(heads.map((head) => head.dataset.section)).toEqual(["work", "ended"]);
    expect(heads.every((head) => head.getAttribute("aria-expanded") === "true")).toBe(true);
  });

  it("folds a section's rows away and keeps its count", () => {
    state.commandCenter.runs = [run()];
    state.commandCenter.sections = { work: false };
    const node = parse(commandCenterPanel());
    const head = node.querySelector(".cc-section-head");
    expect(head.getAttribute("aria-expanded")).toBe("false");
    expect(node.querySelector(".cc-card")).toBeNull();
    // A folded section still says how much is behind it — the count is the
    // whole reason folding is safe.
    expect(head.querySelector(".cc-section-count").textContent).toBe("1");
  });

  it("keeps the ended tail's filter chips outside the fold control", () => {
    // A click on a chip must filter, never fold.
    state.commandCenter.recentlyEnded = [endedRow()];
    const node = parse(commandCenterPanel());
    const head = node.querySelector(".cc-section-ended .cc-section-head");
    const chips = node.querySelector(".cc-section-ended .cc-ended-filters");
    expect(chips).not.toBeNull();
    expect(head.contains(chips)).toBe(false);
  });

  it("toggles a fold into state and the store, so it survives a restart", () => {
    expect(toggleCommandCenterSection("ended")).toBe(false);
    expect(state.commandCenter.sections.ended).toBe(false);
    expect(JSON.parse(localStorage.getItem("oxagent.ccSections"))).toEqual({ ended: false });
    expect(toggleCommandCenterSection("ended")).toBe(true);
    expect(JSON.parse(localStorage.getItem("oxagent.ccSections"))).toEqual({ ended: true });
  });
});

describe("recently ended", () => {
  const endedRow = (overrides = {}) => ({
    run_id: "run-e1",
    session_id: "s1",
    channel: "chat",
    session_title: "Fix the build",
    project_root: "/work/oxagent",
    status: "failed",
    started_at: "2026-08-08T10:00:00Z",
    finished_at: new Date(Date.now() - 120_000).toISOString(),
    duration_ms: 42_000,
    tokens_used: 204,
    error: "provider exploded",
    ...overrides,
  });

  // A thread that is idle but NOT done has no live run, so the board's `runs`
  // cannot carry it: its state rides the tail row for the same thread. The
  // gateway reports the row once per session (kind, reason, resumable stall
  // age), and the client decides the ink.
  const waiting = (overrides = {}) => ({
    session_id: "s1",
    session_title: "Fix the build",
    kind: "goal_parked",
    reason: "operator_stop",
    detail: "operator stopped the run",
    resumable: true,
    stalled_since: new Date(Date.now() - 5 * 60_000).toISOString(),
    ...overrides,
  });

  it("renders no surface of its own — the waiting state rides the tail", () => {
    state.commandCenter.attention = [waiting()];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-alerts")).toBeNull();
    expect(node.textContent).not.toContain("Needs attention");
  });

  it("wears the thread's waiting state on its tail row, and swaps in Resume", () => {
    state.commandCenter.attention = [waiting()];
    state.commandCenter.recentlyEnded = [endedRow({ status: "cancelled", error: null })];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-ended-card .cc-waiting").textContent).toBe("paused");
    // The run's own status pill stays: "cancelled" is the run's fact, "paused"
    // is the goal's, and the row carries both without merging them.
    expect(node.querySelector(".cc-status--cancelled")).not.toBeNull();
    // A parked goal's way back is the loop, so it REPLACES the run's verbs.
    expect(node.querySelector('[data-action="command-resume-idle"]').dataset.session).toBe("s1");
    expect(node.querySelector('[data-action="command-retry"]')).toBeNull();
  });

  it("leaves a thread the gateway did not report alone", () => {
    state.commandCenter.recentlyEnded = [endedRow({ status: "cancelled", error: null })];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-waiting")).toBeNull();
    // Nothing is muted by the decoration's absence: a cancelled run keeps the
    // re-run verbs it would have had.
    expect(node.querySelector('[data-action="command-retry"]')).not.toBeNull();
  });

  it("wears warn, and says why, only for a loop blocked at a guard", () => {
    state.commandCenter.attention = [
      waiting({ kind: "goal_blocked", reason: "failure_streak", resumable: false }),
    ];
    state.commandCenter.recentlyEnded = [endedRow({ status: "cancelled", error: null })];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-waiting--blocked")).not.toBeNull();
    // The sentence names a state the loop will not leave on its own — the whole
    // reason the row is worth its ink.
    expect(node.textContent).toContain("consecutive failures hit the pause threshold");
    // A guard the verb cannot clear is a config answer, not a button.
    expect(node.querySelector('[data-action="command-resume-idle"]')).toBeNull();
  });

  it("keeps an armed session's row neutral — no plan is not an alarm", () => {
    state.commandCenter.attention = [
      waiting({ kind: "autonomous_no_plan", reason: null, detail: null, resumable: false }),
    ];
    state.commandCenter.recentlyEnded = [endedRow({ status: "cancelled", error: null })];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-waiting").textContent).toBe("no plan");
    expect(node.querySelector(".cc-waiting--blocked")).toBeNull();
    expect(node.querySelector('[data-action="command-resume-idle"]')).toBeNull();
  });

  it("stops shouting once a stall is older than the configured age", () => {
    // Past `[command_center] stalled_after_minutes` a stall is not news: the
    // pill keeps naming the state, only the ink drops. Warn that fires on every
    // parked goal is warn that means nothing.
    state.commandCenter.stalledAfterMinutes = 120;
    state.commandCenter.recentlyEnded = [endedRow()];
    state.commandCenter.attention = [
      waiting({ kind: "goal_blocked", reason: "failure_streak", resumable: false }),
    ];
    expect(parse(commandCenterPanel()).querySelector(".cc-waiting--blocked")).not.toBeNull();

    state.commandCenter.attention = [
      waiting({
        kind: "goal_blocked",
        reason: "failure_streak",
        resumable: false,
        stalled_since: new Date(Date.now() - 3 * 86_400_000).toISOString(),
      }),
    ];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-waiting--blocked")).toBeNull();
    expect(node.querySelector(".cc-waiting").textContent).toBe("blocked");
  });

  it("never shouts about an age the board cannot date", () => {
    // An unknown age is not a licence to alarm — the loud direction is the one
    // that turns a board into a wall of orange.
    state.commandCenter.stalledAfterMinutes = 120;
    state.commandCenter.recentlyEnded = [endedRow()];
    state.commandCenter.attention = [
      waiting({
        kind: "goal_blocked",
        reason: "failure_streak",
        resumable: false,
        stalled_since: undefined,
      }),
    ];
    expect(parse(commandCenterPanel()).querySelector(".cc-waiting--blocked")).toBeNull();
  });

  it("wears the state on every row of the waiting thread", () => {
    // The state belongs to the THREAD while the tail carries RUNS: a thread
    // with two recent runs must not read idle on one row and stuck on the next.
    state.commandCenter.attention = [waiting()];
    state.commandCenter.recentlyEnded = [
      endedRow({ error: null }),
      endedRow({ run_id: "run-e2", status: "cancelled", error: null }),
    ];
    const node = parse(commandCenterPanel());
    expect(node.querySelectorAll(".cc-ended-card .cc-waiting")).toHaveLength(2);
  });

  it("colours nothing when the waiting thread has no row in the tail", () => {
    // Accepted limit of answering this from the tail: it is bounded (24h, a
    // page of 40), so a thread whose last run aged out has no row to wear its
    // state. Its state is still the goal's own, in the thread and the HUD.
    state.commandCenter.attention = [waiting({ session_id: "s9" })];
    state.commandCenter.recentlyEnded = [endedRow()];
    expect(parse(commandCenterPanel()).querySelector(".cc-waiting")).toBeNull();
  });

  it("renders the tail with outcome tinting, the error line, and click-through", () => {
    state.commandCenter.recentlyEnded = [
      endedRow(),
      endedRow({ run_id: "run-e2", status: "completed", error: null }),
    ];
    const node = parse(commandCenterPanel());
    const cards = [...node.querySelectorAll(".cc-ended-card")];
    expect(cards).toHaveLength(2);
    // Red reads for the failure, with the reason one line under the title.
    expect(cards[0].classList.contains("cc-ended--bad")).toBe(true);
    expect(cards[0].querySelector(".cc-ended-error")?.textContent).toContain("provider exploded");
    // The success stays quiet: green dot, no error line.
    expect(cards[1].classList.contains("cc-ended--good")).toBe(true);
    expect(cards[1].querySelector(".cc-ended-error")).toBeNull();
    // Click-through into the thread, same contract as the live cards.
    const thread = cards[0].querySelector('[data-action="command-open-thread"]');
    expect(thread?.dataset.session).toBe("s1");
    expect(thread?.textContent.trim()).toBe("Fix the build");
    // Section head count + the "ended … ago" recency stamp.
    expect(node.querySelector(".cc-section-ended .cc-section-count")?.textContent).toBe("2");
    expect(node.querySelector(".cc-ended-meta")?.textContent).toContain("ended");
  });

  it("renders a cancelled run neutral — neither celebrated nor alarmist", () => {
    state.commandCenter.recentlyEnded = [endedRow({ status: "cancelled", error: null })];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-ended--ended")).not.toBeNull();
    expect(node.querySelector(".cc-ended-error")).toBeNull();
  });

  // "Something failed — take me to the thread" is the gesture the tail exists
  // for, so a thread-backed row is click-through end to end: the card surface
  // carries the action (the inner verbs win a click by the dispatcher's
  // closest() rule), and a non-thread row stays a plain surface.
  it("makes a thread-backed row clickable from its whole surface", () => {
    state.commandCenter.recentlyEnded = [
      endedRow(),
      endedRow({ run_id: "run-e2", channel: "benchmark", session_id: "benchmark:run-9" }),
    ];
    const node = parse(commandCenterPanel());
    const cards = [...node.querySelectorAll(".cc-ended-card")];
    expect(cards[0].classList.contains("is-clickable")).toBe(true);
    expect(cards[0].dataset.action).toBe("command-open-thread");
    expect(cards[0].dataset.session).toBe("s1");
    expect(cards[1].classList.contains("is-clickable")).toBe(false);
    expect(cards[1].dataset.action).toBeUndefined();
  });

  it("answers the completion sound with nothing in flight — the tail still renders", () => {
    state.commandCenter.recentlyEnded = [endedRow()];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-section-ended")).not.toBeNull();
    expect(node.textContent).not.toContain("Nothing in flight");
  });

  it("omits the section entirely when nothing recently ended", () => {
    state.commandCenter.recentlyEnded = [];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-section-ended")).toBeNull();
    expect(node.textContent).toContain("Nothing in flight");
  });

  it("keeps non-thread channels static instead of a dead click-through", () => {
    state.commandCenter.recentlyEnded = [endedRow({ channel: "benchmark" })];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-ended-card .cc-thread--static")).not.toBeNull();
    expect(node.querySelector('[data-action="command-open-thread"]')).toBeNull();
  });

  // The durable audit records the SENDING CLIENT's channel, not the
  // supervisor's run kind the live cards carry — every desktop-originated
  // run lands as `channel: "desktop"`. Gating the tail on the live-card
  // vocabulary turned every operator-visible row into a dead static span:
  // the section exists to answer "which thread just ended?", and it could
  // not open one.
  it("opens the thread for a real client channel", () => {
    state.commandCenter.recentlyEnded = [
      endedRow({ channel: "desktop" }),
      endedRow({ run_id: "run-e2", channel: "cli" }),
      endedRow({ run_id: "run-e3", channel: "api" }),
      endedRow({ run_id: "run-e4", channel: "swarm-task" }),
    ];
    const node = parse(commandCenterPanel());
    const threads = [...node.querySelectorAll('.cc-ended-card [data-action="command-open-thread"]')];
    expect(threads.map((button) => button.dataset.session)).toEqual(["s1", "s1", "s1", "s1"]);
    expect(node.querySelector(".cc-ended-card .cc-thread--static")).toBeNull();
    // The channel reads as the client it came from, not a raw wire value.
    expect(node.querySelector(".cc-ended-card .cc-kind")?.textContent).toBe("Desktop");
  });

  it("keeps benchmark runs static — a cell is not a thread", () => {
    state.commandCenter.recentlyEnded = [
      endedRow({ channel: "benchmark", session_id: "benchmark:run-9" }),
      endedRow({
        run_id: "run-e2",
        channel: "benchmark-task",
        session_id: "benchmark-task:run-9:0:0",
      }),
      // A pseudo-session id is decisive on its own: the harness channels are
      // runner-set, but a renamed/aliased channel must not fake a thread.
      endedRow({ run_id: "run-e3", channel: "swarm-task", session_id: "benchmark-task:run-9:1:2" }),
    ];
    const node = parse(commandCenterPanel());
    expect(node.querySelector('[data-action="command-open-thread"]')).toBeNull();
    expect(node.querySelectorAll(".cc-ended-card .cc-thread--static")).toHaveLength(3);
  });

  it("stays static without a session to open", () => {
    state.commandCenter.recentlyEnded = [endedRow({ session_id: null, session_title: null })];
    const node = parse(commandCenterPanel());
    expect(node.querySelector('[data-action="command-open-thread"]')).toBeNull();
  });

  // The re-run controls are the whole point of the row: reaching a failed
  // thread's retry must never require opening that thread first, and a red
  // run offers BOTH ways forward — replay the request, or nudge the
  // persisted state onward without redoing the work.
  it("offers Retry and Continue on a failed thread row, pointing at that session", () => {
    state.commandCenter.recentlyEnded = [endedRow({ status: "failed" })];
    const node = parse(commandCenterPanel());
    const retry = node.querySelector('[data-action="command-retry"]');
    expect(retry?.dataset.session).toBe("s1");
    expect(retry?.textContent).toContain("Retry");
    const carryOn = node.querySelector('.cc-ended-card [data-action="command-continue"]');
    expect(carryOn?.dataset.session).toBe("s1");
    expect(carryOn?.textContent).toContain("Continue");
  });

  it("offers Retry on an interrupted or timed-out row too", () => {
    state.commandCenter.recentlyEnded = [
      endedRow({ run_id: "run-i", status: "interrupted" }),
      endedRow({ run_id: "run-t", status: "timed_out" }),
    ];
    const node = parse(commandCenterPanel());
    expect(node.querySelectorAll('[data-action="command-retry"]')).toHaveLength(2);
  });

  // max_iterations stopped a half-done run with its state persisted: re-sending
  // the original request would redo the work and hit the same budget.
  it("offers Continue — not Retry — on a max_iterations row", () => {
    state.commandCenter.recentlyEnded = [endedRow({ status: "max_iterations", error: null })];
    const node = parse(commandCenterPanel());
    expect(node.querySelector('[data-action="command-continue"]')?.textContent).toContain("Continue");
    expect(node.querySelector('[data-action="command-retry"]')).toBeNull();
  });

  // A green row's next move is a carry-on prompt, one click from the row —
  // the work landed, the thread is warm, and re-sending the original request
  // would redo it.
  it("offers Continue on a green (completed/succeeded) row", () => {
    state.commandCenter.recentlyEnded = [
      endedRow({ run_id: "run-c", status: "completed", error: null }),
      endedRow({ run_id: "run-s", status: "succeeded", error: null }),
    ];
    const node = parse(commandCenterPanel());
    const continues = [...node.querySelectorAll('[data-action="command-continue"]')];
    expect(continues.map((button) => button.dataset.session)).toEqual(["s1", "s1"]);
    expect(continues.every((button) => button.textContent.includes("Continue"))).toBe(true);
    expect(node.querySelector('[data-action="command-retry"]')).toBeNull();
  });

  // A cancelled run stopped mid-work — operator stop or a rebuild-and-relaunch
  // kill leaves the same half-done state — so it gets the same pair of ways
  // forward as a failure. This is the relaunch path: kill, rebuild, relaunch,
  // and the row offers the resume with one click.
  it("offers Retry and Continue on a cancelled row", () => {
    state.commandCenter.recentlyEnded = [endedRow({ run_id: "run-x", status: "cancelled", error: null })];
    const node = parse(commandCenterPanel());
    expect(node.querySelector('[data-action="command-retry"]')?.dataset.session).toBe("s1");
    expect(node.querySelector('.cc-ended-card [data-action="command-continue"]')?.dataset.session).toBe("s1");
  });

  // A benchmark cell is not an operator conversation — there is no thread to
  // send a message into, so the row must not grow a button that cannot work.
  it("offers no re-run on a non-thread (benchmark) row", () => {
    state.commandCenter.recentlyEnded = [
      endedRow({ channel: "benchmark", session_id: "benchmark:run-9" }),
      endedRow({ run_id: "run-e2", channel: "benchmark-task", session_id: "benchmark-task:run-9:0:0" }),
    ];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-ended-restart")).toBeNull();
  });

  it("offers no re-run on a row with no session to send into", () => {
    state.commandCenter.recentlyEnded = [endedRow({ session_id: null, session_title: null })];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-ended-restart")).toBeNull();
  });

  // The filter row splits the tail the same way the live board sections it —
  // chat-side work vs benchmark rows — with the classification living
  // server-side (the gateway owns the channel vocabulary). While a filter is
  // narrowed the chips stay up even on zero rows: the way back to "All" must
  // never depend on an eligible row.
  describe("ended filters", () => {
    it("renders the chips and marks the active side", () => {
      state.commandCenter.endedFilter = "bench";
      state.commandCenter.recentlyEnded = [endedRow({ channel: "benchmark", session_id: "benchmark:run-9" })];
      const node = parse(commandCenterPanel());
      const chips = [...node.querySelectorAll(".cc-ended-filter")];
      expect(chips.map((chip) => chip.dataset.filter)).toEqual(["all", "chat", "bench"]);
      expect(node.querySelector('.cc-ended-filter[data-filter="bench"]').classList.contains("is-active")).toBe(true);
      expect(node.querySelector('.cc-ended-filter[data-filter="all"]').classList.contains("is-active")).toBe(false);
    });

    it("keeps the chips up when the narrowed side has no rows", () => {
      state.commandCenter.endedFilter = "bench";
      state.commandCenter.recentlyEnded = [];
      const node = parse(commandCenterPanel());
      expect(node.querySelector(".cc-section-ended")).not.toBeNull();
      expect(node.querySelectorAll(".cc-ended-filter")).toHaveLength(3);
      expect(node.querySelector(".cc-ended-empty")).not.toBeNull();
    });

    it("omits the section on zero rows only while unfiltered", () => {
      state.commandCenter.endedFilter = "all";
      state.commandCenter.recentlyEnded = [];
      const node = parse(commandCenterPanel());
      expect(node.querySelector(".cc-section-ended")).toBeNull();
    });
  });

  // "Show older" pages the tail deeper into the audit and retires itself at
  // the gateway's clamp — past it, no click can widen the page.
  it("offers Show older under the page ceiling and retires it at the clamp", () => {
    state.commandCenter.recentlyEnded = [endedRow()];
    state.commandCenter.endedLimit = 40;
    let node = parse(commandCenterPanel());
    expect(node.querySelector('[data-action="command-ended-more"]')).not.toBeNull();
    state.commandCenter.endedLimit = 200;
    node = parse(commandCenterPanel());
    expect(node.querySelector('[data-action="command-ended-more"]')).toBeNull();
  });

  it("stores the gateway tail on load, requesting the current filter + page depth", async () => {
    const { loadCommandCenter } = await import("../api.js");
    const requestedPaths = [];
    invokeMock.mockImplementation(async (_command, args) => {
      if (args.path.startsWith("/api/v1/command-center")) {
        requestedPaths.push(args.path);
        return {
          status: 200,
          body: JSON.stringify({
            runs: [],
            recently_ended: [endedRow()],
            // The gateway's clamped page bound — adopted over the local guess.
            recently_ended_limit: 40,
          }),
        };
      }
      return { status: 200, body: "{}" };
    });
    await loadCommandCenter();
    expect(state.commandCenter.recentlyEnded).toHaveLength(1);
    expect(state.commandCenter.recentlyEnded[0].status).toBe("failed");
    // Defaults: no channel param on "all", the page bound rides along.
    expect(requestedPaths[0]).toBe("/api/v1/command-center?ended_limit=40");
    // A narrowed filter rides the request as the channel split.
    state.commandCenter.endedFilter = "bench";
    await loadCommandCenter();
    expect(requestedPaths[1]).toBe("/api/v1/command-center?ended_channel=bench&ended_limit=40");
    expect(state.commandCenter.endedLimit).toBe(40);
  });
});

describe("commandCenterWindow", () => {
  it("returns empty markup when the window is closed", () => {
    state.floatWindows.command.open = false;
    expect(commandCenterWindow()).toBe("");
  });

  it("wraps the panel in the generic float-window chrome", () => {
    state.floatWindows.command.open = true;
    state.commandCenter.runs = [run()];
    const node = parse(commandCenterWindow());
    const win = node.querySelector("#floatWindow-command");
    expect(win).not.toBeNull();
    expect(win.dataset.floatWindow).toBe("command");
    expect(node.querySelector(".float-window-title")?.textContent).toContain("Command Center");
    // The panel body rides inside the chrome (run card present).
    expect(node.querySelector(".cc-card")).not.toBeNull();
    // The generic pin/close/resize affordances (render/float-window.js).
    expect(node.querySelector('[data-action="float-window-pin"][data-window="command"]')).not.toBeNull();
    expect(node.querySelector('[data-action="float-window-close"][data-window="command"]')).not.toBeNull();
    expect(node.querySelector("[data-float-drag]")).not.toBeNull();
    expect(node.querySelector("[data-float-resize]")).not.toBeNull();
    // …plus this surface's edge grips, so one axis can be resized alone.
    expect(node.querySelector('[data-float-resize-dir="e"]')).not.toBeNull();
    expect(node.querySelector('[data-float-resize-dir="s"]')).not.toBeNull();
  });
});

describe("watching badges", () => {
  it("renders an eye chip on a run row whose thread another client is watching", () => {
    state.commandCenter.runs = [run()];
    state.commandCenter.viewers = { s1: [{ viewer: "phone", view: "run" }] };
    const node = parse(commandCenterPanel());
    const chip = node.querySelector(".cc-card-meta .watching-chip");
    expect(chip).not.toBeNull();
    expect(chip.textContent).toContain("phone · run");
  });

  it("renders nothing on rows nobody else is watching", () => {
    state.commandCenter.runs = [run()];
    state.commandCenter.viewers = { s1: [] };
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-card-meta .watching-chip")).toBeNull();
  });

  it("collapses several viewers to a count and skips session-less benchmark rows", () => {
    state.commandCenter.runs = [
      run({ run_id: "run-1", session_id: "s1" }),
      run({ run_id: "run-bench", kind: "benchmark", session_id: null, session_title: "oxmark-14" }),
    ];
    state.commandCenter.viewers = { s1: [{ viewer: "phone" }, { viewer: "tablet" }] };
    const node = parse(commandCenterPanel());
    const chips = [...node.querySelectorAll(".cc-card-meta .watching-chip")];
    expect(chips).toHaveLength(1);
    expect(chips[0].textContent).toContain("2 watching");
  });

  it("survives a snapshot before the viewer fan-out ever landed", () => {
    state.commandCenter.runs = [run()];
    state.commandCenter.viewers = undefined;
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-card-meta .watching-chip")).toBeNull();
  });
});

describe("loadCommandCenter viewer fan-out", () => {
  // Drive the real loader with the invoke mock routing by path: the snapshot
  // plus one read-only view-state GET per distinct thread-backed session,
  // self excluded, benchmark rows skipped, per-session failures degrading to
  // an empty list.
  it("fans out read-only view-state GETs and stores others-only lists", async () => {
    const { loadCommandCenter } = await import("../api.js");
    const { viewerLabel } = await import("./watching.js");
    const me = viewerLabel();
    invokeMock.mockImplementation(async (command, args) => {
      if (args.path.startsWith("/api/v1/command-center")) {
        return {
          status: 200,
          body: JSON.stringify({
            runs: [
              run({ run_id: "run-1", session_id: "s1" }),
              run({ run_id: "run-2", session_id: "s2" }),
              run({ run_id: "run-dup", session_id: "s1" }),
              run({ run_id: "run-bench", kind: "benchmark", session_id: null }),
            ],
          }),
        };
      }
      if (args.path === "/api/v1/sessions/s1/view-state") {
        return {
          status: 200,
          body: JSON.stringify({
            viewers: [{ viewer: me }, { viewer: "phone", view: "run" }],
          }),
        };
      }
      if (args.path === "/api/v1/sessions/s2/view-state") {
        return { status: 404, body: JSON.stringify({ error: "not found" }) };
      }
      throw new Error(`unexpected path ${args.path}`);
    });

    await loadCommandCenter();
    const fetches = invokeMock.mock.calls.filter(([, args]) => args.path.includes("/view-state"));
    expect(fetches.map(([, args]) => args.path)).toEqual([
      "/api/v1/sessions/s1/view-state",
      "/api/v1/sessions/s2/view-state",
    ]);
    expect(fetches.every(([, args]) => args.method === "GET"));
    // s1: self excluded, the phone stays. s2: the failed read degrades to [].
    expect(state.commandCenter.viewers.s1).toEqual([{ viewer: "phone", view: "run" }]);
    expect(state.commandCenter.viewers.s2).toEqual([]);
  });
});

describe("the hero's freshness affordance (F-DEL-45)", () => {
  it("every branch the panel can land in offers a refresh — no state strands the operator", () => {
    // The c45 card claimed the healthy surface had no refresh path; the
    // gating read disproved it — hero() carries the button unconditionally
    // and commandCenterPanel() leads with hero() in all four branches.
    const branches = [
      ["loading", () => { state.commandCenter.loading = true; }],
      ["error", () => { state.commandCenter.error = "gateway unreachable"; }],
      ["settled empty", () => {}],
      ["data", () => { state.commandCenter.runs = [run({ status: "running" })]; }],
    ];
    for (const [name, apply] of branches) {
      state.commandCenter = { runs: [], recentlyEnded: [], loading: false, error: null, lastRefresh: null, endedFilter: "all", endedLimit: 40 };
      apply();
      const node = parse(commandCenterPanel());
      expect(node.querySelector('.cc-hero-refresh[data-action="command-refresh"]'), `${name} branch`).not.toBeNull();
    }
  });

  it("the stamp and its refresh share one foot row — a freshness claim beside its renewal", () => {
    state.commandCenter.runs = [run({ status: "running" })];
    state.commandCenter.lastRefresh = new Date().toISOString();
    const node = parse(commandCenterPanel());
    const row = node.querySelector(".cc-foot-row");
    expect(row?.querySelector(".cc-last-refresh")).not.toBeNull();
    expect(row?.querySelector(".cc-hero-refresh")).not.toBeNull();
  });

  it("the settled-empty branch says WHEN idle was confirmed", () => {
    // The poll keeps `lastRefresh` current while the window is open, so an
    // honest "idle" carries its confirmation time instead of a bare claim.
    state.commandCenter.lastRefresh = new Date().toISOString();
    const html = commandCenterPanel();
    expect(html).toContain("Nothing in flight — every session is idle.");
    expect(html).toContain("cc-last-refresh");
    expect(html).toContain("Updated ");
  });

  it("loading and error hide the stamp — a timestamp beside a skeleton or a failure would claim freshness the data lacks", () => {
    state.commandCenter.lastRefresh = new Date().toISOString();
    state.commandCenter.loading = true;
    expect(commandCenterPanel()).not.toContain("cc-last-refresh");
    state.commandCenter.loading = false;
    state.commandCenter.error = "gateway unreachable";
    expect(commandCenterPanel()).not.toContain("cc-last-refresh");
  });

  it("a pier cell's chip names the target model, harness, and reasoning pin", () => {
    // The gateway resolves pier chips from the pier target's own config —
    // never the pool default, which labeled a Pro run with the default
    // Flash profile once already.
    state.commandCenter.runs = [
      run({
        kind: "benchmark_cell",
        session_id: "benchmark-task:r1:0:0",
        agent: {
          profile_id: "pier:oxagent-mimo26pro",
          model: "xiaomi/mimo-v2.6-pro",
          provider: "pier (external harness)",
          role: "big",
          reasoning_effort: "high",
        },
      }),
    ];
    const html = commandCenterPanel();
    expect(html).toContain("pier:oxagent-mimo26pro");
    expect(html).toContain("xiaomi/mimo-v2.6-pro");
    expect(html).toContain("pier (external harness)");
    expect(html).toContain("reasoning high");
  });

  it("a chip without a reasoning pin renders no reasoning suffix", () => {
    state.commandCenter.runs = [run({ agent: { profile_id: "deepseek-pro", model: "deepseek-v3", provider: "deepseek", role: "big" } })];
    const html = commandCenterPanel();
    expect(html).toContain("deepseek-v3");
    expect(html).not.toContain("reasoning ");
  });
});

describe("context-left chip + row Compact command", () => {
  const endedRow = (overrides = {}) => ({
    run_id: "run-e1",
    session_id: "s1",
    channel: "chat",
    session_title: "Fix the build",
    project_root: "/work/oxagent",
    status: "failed",
    started_at: "2026-08-08T10:00:00Z",
    finished_at: new Date(Date.now() - 120_000).toISOString(),
    duration_ms: 42_000,
    tokens_used: 204,
    error: "provider exploded",
    ...overrides,
  });

  beforeEach(() => {
    invokeMock.mockReset();
    resetContextStoreForTest();
  });

  it("renders the context-left chip on a thread-backed run card from the shared frame", () => {
    // The same session-scoped frame the header meter reads — so the board and
    // the thread quote one number by construction.
    seedContextFrame("s1", { tokens: 22_000, budget: 524_288, window: 1_048_576, pressure: 22_000 / 524_288 });
    state.commandCenter.runs = [run()];
    const chip = parse(commandCenterPanel()).querySelector(".cc-card .cc-ctx");
    expect(chip).not.toBeNull();
    // The ring is the shared context ring at reminder size: fill = used share
    // of the window, one visual language with the header meter.
    const ring = chip.querySelector(".context-ring");
    expect(ring?.className).toContain("context-ring--sm");
    expect(ring?.getAttribute("style")).toContain("--ring-pct:2");
    // The face answers the question the operator asked: what is LEFT.
    expect(chip.textContent).toContain("98% left");
    // The title carries the full facts: used/window + the compaction point.
    const title = chip.getAttribute("title");
    expect(title).toContain("22k / 1.05M tokens");
    expect(title).toContain("compacts at 524k (50%)");
    expect(title).toContain("98% of the window left");
  });

  it("hides the chip until a frame exists — never a fabricated 0%", () => {
    state.commandCenter.runs = [run()];
    expect(parse(commandCenterPanel()).querySelector(".cc-ctx")).toBeNull();
    seedContextFrame("s1", { tokens: 0, budget: 0, window: 0, pressure: 0 });
    expect(parse(commandCenterPanel()).querySelector(".cc-ctx")).toBeNull();
  });

  it("turns the chip amber at the compaction pressure thresholds", () => {
    seedContextFrame("s1", { tokens: 28_000, budget: 32_000, window: 32_000, pressure: 0.875 });
    state.commandCenter.runs = [run()];
    const chip = parse(commandCenterPanel()).querySelector(".cc-ctx");
    expect(chip.classList.contains("is-high")).toBe(true);
    expect(chip.textContent).toContain("12% left");
  });

  it("puts the Compact command on thread-backed rows with the session it acts on", () => {
    state.commandCenter.runs = [
      run(),
      run({ run_id: "bench-run", kind: "benchmark", session_id: "benchmark:bench-run", agent: null, label: "oxmark-14" }),
    ];
    const node = parse(commandCenterPanel());
    const compact = [...node.querySelectorAll('[data-action="command-compact"]')];
    expect(compact).toHaveLength(1);
    expect(compact[0].dataset.session).toBe("s1");
    expect(compact[0].textContent).toContain("Compact");
  });

  it("reads Compacting… on the row whose session is compacting — per session, not per board", () => {
    // The in-flight claim lives in the one session-scoped store
    // (state/context-usage.js), so one thread compacting leaves every other
    // row's command live — and a compaction fired from the chat reads here too.
    noteCompactionStarted("s1");
    state.commandCenter.runs = [run(), run({ run_id: "run-2", session_id: "s2", session_title: "Second" })];
    const node = parse(commandCenterPanel());
    const buttons = [...node.querySelectorAll('[data-action="command-compact"]')];
    expect(buttons).toHaveLength(2);
    const mine = buttons.find((b) => b.dataset.session === "s1");
    const other = buttons.find((b) => b.dataset.session === "s2");
    expect(mine.textContent).toContain("Compacting…");
    expect(mine.disabled).toBe(true);
    expect(mine.getAttribute("aria-busy")).toBe("true");
    // Per SESSION: the other row is still live, and its title still offers the
    // command rather than explaining another thread's work.
    expect(other.disabled).toBe(false);
    expect(other.textContent).toContain("Compact");
    expect(other.getAttribute("title")).toContain("Compact this thread's context now");
  });

  it("carries the chip and the Compact command on the recently-ended tail's thread rows", () => {
    seedContextFrame("s1", { tokens: 22_000, budget: 524_288, window: 1_048_576, pressure: 22_000 / 524_288 });
    state.commandCenter.recentlyEnded = [endedRow()];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-ended-card .cc-ctx")).not.toBeNull();
    const compact = node.querySelector('.cc-ended-card [data-action="command-compact"]');
    expect(compact?.dataset.session).toBe("s1");
  });

  it("keeps a benchmark-channel ended row free of both", () => {
    seedContextFrame("benchmark-task:r:0:0", { tokens: 22_000, budget: 524_288, window: 1_048_576, pressure: 0.04 });
    state.commandCenter.recentlyEnded = [endedRow({ channel: "benchmark", session_id: "benchmark-task:r:0:0" })];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-ended-card .cc-ctx")).toBeNull();
    expect(node.querySelector('[data-action="command-compact"]')).toBeNull();
  });

  it("fans the context reads out with the snapshot — thread-backed rows only", async () => {
    invokeMock.mockImplementation(async (command, args) => {
      if (command !== "gateway_request") return { status: 200, body: "{}" };
      const path = args.path || "";
      if (path.startsWith("/api/v1/command-center")) {
        return {
          status: 200,
          body: JSON.stringify({
            runs: [run(), run({ run_id: "bench-run", kind: "benchmark", session_id: "benchmark:bench-run", agent: null })],
            recently_ended: [],
            generated_at: new Date().toISOString(),
          }),
        };
      }
      if (path.includes("/context")) {
        return {
          status: 200,
          body: JSON.stringify({ context: { projected_total_tokens: 12_000, total_estimated_tokens: 12_000, budget_tokens: 210_000, context_window_tokens: 262_000 } }),
        };
      }
      return { status: 200, body: "{}" };
    });
    const { loadCommandCenter } = await import("../api.js");
    await loadCommandCenter();
    await vi.waitFor(() => expect(contextFrame("s1")?.tokens).toBe(12_000));
    const contextReads = invokeMock.mock.calls
      .filter(([, args]) => (args.path || "").includes("/context"))
      .map(([, args]) => args.path);
    expect(contextReads).toEqual(["/api/v1/sessions/s1/context"]);
    // The frame the read landed feeds the chip the board shows on that row.
    expect(parse(commandCenterPanel()).querySelector(".cc-ctx-left")?.textContent).toContain("% left");
  });
});

// A finished benchmark row in the tail answers "what just finished?" — and
// for a cell, the session title is the HARNESS'S PROMPT (the instruction the
// cell was sent), not a name. The gateway sends the row's own name (`label`:
// the run's label, or the task a cell ran) and the tail must show that, so
// the finished work is named by what it ran.
describe("the ended tail names a benchmark row by what it ran", () => {
  const benchRow = (overrides = {}) => ({
    run_id: "benchmark-task:run-1:0:0",
    session_id: "benchmark-task:run-1:0:0",
    channel: "benchmark",
    session_title: "[Benchmark task 1/5: fixed-point-iteration] Compute the following exactly.",
    label: "fixed-point-iteration",
    project_root: null,
    status: "completed",
    started_at: new Date().toISOString(),
    finished_at: new Date().toISOString(),
    duration_ms: 1200,
    tokens_used: 30,
    error: null,
    ...overrides,
  });

  it("shows the row's own name, not the harness's prompt", () => {
    state.commandCenter.recentlyEnded = [benchRow()];
    const node = parse(commandCenterPanel());
    const title = node.querySelector(".cc-ended-card .cc-thread");
    expect(title.textContent.trim()).toBe("fixed-point-iteration");
    expect(title.getAttribute("title")).toBe("fixed-point-iteration");
  });

  it("falls back to the session title for a row that carries no name", () => {
    state.commandCenter.recentlyEnded = [benchRow({ label: null })];
    const node = parse(commandCenterPanel());
    expect(node.querySelector(".cc-ended-card .cc-thread").textContent).toContain("Benchmark task");
  });
});
