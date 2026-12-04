// Keyed <details> intent-book contract: the user's
// expand/collapse survives EVERY render path — including the chat-pane parent
// patch that carries an empty transcript section and the element REPLACEMENTS
// a keyed diff produces — while a changed template default still wins (the
// live trace's auto-open/fold). The parent-patch test reproduces the reported
// collapse-on-refresh: every full render used to clobber the recorded intent
// for keys the parent template doesn't carry, so the next scoped patch
// re-imposed the collapsed default over the operator's toggle.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";
import { patch, sweepDetailsIntentBook, sweepTranscriptDetails } from "./_internal.js";
import { armReasoningCarry } from "../state/live-trace-open.js";
import "../actions.js"; // wires the contextmenu listener the sweep menu opens through

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "deepseek-v4-flash" };
  state.streaming = null;
  state.history = [];
  state.attachments = [];
  state.messageQueue = {};
  state.drafts = {};
  state.editingMessageIndex = null;
  state.error = null;
  state.lastRun = null;
  state.swarm = null;
  state.router = null;
  state.oxloop = null;
  state.todos = [];
  state.objective = null;
  state.fleet = { selected_agent_id: null };
  // Fresh transcript root: clears the DOM and the identical-HTML fast-path
  // cache together. The intent book itself is intent-only (never user state),
  // so leftovers across tests can't restore anything — a fresh element's
  // first patch has no pre-diff open state to restore from.
  patch(chat, "");
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

function paintPersistedTrace() {
  state.history = [
    { role: "user", content: "hi", timestamp: "2026-08-12T00:00:00Z" },
    {
      role: "assistant",
      content: "Done.",
      reasoning_content: "Step one. Step two.",
      timestamp: "2026-08-12T00:00:01Z",
    },
  ];
  renderChat();
  return chat.querySelector('details[data-details-key^="reasoning:msg:"]');
}

describe("disclosure intent across the two-patch chat cadence", () => {
  it("keeps an expanded thought open when the parent patch AND the transcript both re-diff", () => {
    const trace = paintPersistedTrace();
    expect(trace.hasAttribute("open")).toBe(false);
    trace.open = true;
    // The production shape of a background/recency refresh: the chat-pane
    // template changes (here the thread title in the header) so its morph
    // actually runs over the transcript it skips, AND the transcript template
    // changes so the scoped re-patch diffs instead of hitting its
    // identical-HTML fast path. Only this combination exposes the clobber.
    state.sessions[0].title = "T — renamed";
    state.history[1].content = "Done. Updated.";
    renderChat();
    const after = chat.querySelector('details[data-details-key^="reasoning:msg:"]');
    expect(after.hasAttribute("open")).toBe(true);
  });

  it("keeps the operator's collapse through the same cadence", () => {
    const trace = paintPersistedTrace();
    expect(trace.hasAttribute("open")).toBe(false);
    state.sessions[0].title = "T — renamed";
    state.history[1].content = "Done. Updated.";
    renderChat();
    expect(chat.querySelector('details[data-details-key^="reasoning:msg:"]').hasAttribute("open")).toBe(false);
  });
});

describe("intent survives element replacement (same key)", () => {
  it("restores the toggle when the diff discards and recreates the details", () => {
    const section = document.createElement("div");
    document.body.appendChild(section);
    const paint = (html) => patch(section, html, { force: true });
    paint(`<details data-details-key="k"><summary>s</summary><p>body</p></details>`);
    section.querySelector("details").open = true;
    // Nesting the details inside a new wrapper makes the positional diff
    // discard the old element and create a fresh one under the same key —
    // the idx-shift / live→persisted handoff shape.
    paint(`<div><div class="wrap"><details data-details-key="k"><summary>s</summary><p>body</p></details></div></div>`);
    const trace = section.querySelector('details[data-details-key="k"]');
    expect(trace).not.toBeNull();
    expect(trace.hasAttribute("open")).toBe(true);
    section.remove();
  });
});

describe("template intent change wins over the book (live-trace auto-open/fold)", () => {
  it("lets a flipped template default re-impose its state on an untouched disclosure", () => {
    const section = document.createElement("div");
    document.body.appendChild(section);
    const paint = (html) => patch(section, html, { force: true });
    paint(`<details data-details-key="k" open><summary>s</summary></details>`);
    expect(section.querySelector("details").hasAttribute("open")).toBe(true);
    // Template intent flips open → closed; the operator never touched it.
    paint(`<details data-details-key="k"><summary>s</summary></details>`);
    expect(section.querySelector("details").hasAttribute("open")).toBe(false);
    section.remove();
  });
});

describe("sweepDetailsIntentBook bounds", () => {
  it("drops entries abandoned past the tail window and keeps fresh ones", () => {
    const book = new Map();
    book.set("stale", { intent: false, seen: 1 });
    book.set("boundary", { intent: false, seen: 372 });
    book.set("fresh", { intent: true, seen: 500 });
    expect(sweepDetailsIntentBook(book, 500)).toBe(2);
    expect(book.has("stale")).toBe(false);
    expect(book.has("boundary")).toBe(true);
    expect(book.has("fresh")).toBe(true);
  });

  it("keeps a live key through 200 consecutive sweeps", () => {
    const book = new Map();
    book.set("live", { intent: false, seen: 0 });
    for (let epoch = 1; epoch <= 200; epoch++) {
      book.get("live").seen = epoch;
      sweepDetailsIntentBook(book, epoch);
    }
    expect(book.has("live")).toBe(true);
  });
});

describe("live→persisted handoff carry", () => {
  const paintCarriedHistory = () => {
    state.history = [
      { role: "user", content: "hi", timestamp: "2026-08-12T00:00:00Z" },
      {
        role: "assistant",
        id: 41,
        content: "Done.",
        reasoning_content: "Step one. Step two.",
        timestamp: "2026-08-12T00:00:01Z",
      },
    ];
    renderChat();
    return chat.querySelector('details[data-details-key="reasoning:msg:41"]');
  };

  it("opens the persisted thought the operator was reading when the run finalized", () => {
    armReasoningCarry("s1", ["Step one. Step two."], 0);
    const trace = paintCarriedHistory();
    expect(trace.hasAttribute("open")).toBe(true);
  });

  it("keeps the carried row open across transcript re-diffs, then hands it to the intent book", () => {
    armReasoningCarry("s1", ["Step one. Step two."], 0);
    expect(paintCarriedHistory().hasAttribute("open")).toBe(true);
    // First TRANSCRIPT RE-DIFF after the handoff: a follow-up message changes
    // the template. (Mutating the existing message's content would NOT — the
    // markdown cache serves the same HTML under the same msg key, the scoped
    // patch skips, and the assert passes vacuously.) The template closes the
    // carry now that it's spent; the grace patch must restore the carried
    // open instead of letting the template-change rule snap it shut.
    state.history.push({ role: "user", content: "follow-up", timestamp: "2026-08-12T00:00:02Z" });
    renderChat();
    expect(chat.innerHTML.includes("follow-up")).toBe(true);
    expect(chat.querySelector('details[data-details-key="reasoning:msg:41"]').hasAttribute("open")).toBe(true);
    // From here the row is ordinary book-owned state.
    state.history.push({ role: "user", content: "follow-up 2", timestamp: "2026-08-12T00:00:03Z" });
    renderChat();
    expect(chat.querySelector('details[data-details-key="reasoning:msg:41"]').hasAttribute("open")).toBe(true);
  });

  it("loses the carry when the operator folds the row before the first re-diff", () => {
    armReasoningCarry("s1", ["Step one. Step two."], 0);
    const trace = paintCarriedHistory();
    expect(trace.hasAttribute("open")).toBe(true);
    trace.open = false;
    state.history.push({ role: "user", content: "follow-up", timestamp: "2026-08-12T00:00:02Z" });
    renderChat();
    expect(chat.innerHTML.includes("follow-up")).toBe(true);
    expect(chat.querySelector('details[data-details-key="reasoning:msg:41"]').hasAttribute("open")).toBe(false);
  });

  it("never opens on a text or session mismatch", () => {
    armReasoningCarry("s1", ["A different thought entirely"], 0);
    expect(paintCarriedHistory().hasAttribute("open")).toBe(false);
    armReasoningCarry("s2", ["Step one. Step two."], 0);
    expect(paintCarriedHistory().hasAttribute("open")).toBe(false);
  });
});

describe("transcript disclosure sweep (expand-all / collapse-all)", () => {
  function paintSweepFixture() {
    // Two assistant turns with reasoning traces + one tool cell on the last
    // turn: three keyed details inside the transcript. state.history messages
    // carry ids (the persisted shape), so the keys are the stable row-keyed
    // form the sweep will meet in production.
    state.history = [
      {
        id: 11,
        role: "user",
        content: "hi",
        timestamp: "2026-08-12T00:00:00Z",
      },
      {
        id: 12,
        role: "assistant",
        content: "Working.",
        reasoning_content: "Step one.",
        timestamp: "2026-08-12T00:00:01Z",
      },
      {
        id: 13,
        role: "assistant",
        content: "Done.",
        reasoning_content: "Step two.",
        timestamp: "2026-08-12T00:00:02Z",
      },
    ];
    renderChat();
  }

  it("exposes the sweep from the transcript's right-click menu, not the header", () => {
    paintSweepFixture();
    // The sweep lives on the transcript's data-context menu — the header
    // carries no sweep controls.
    for (const action of ["transcript-expand-all", "transcript-collapse-all"]) {
      const button = chat.querySelector(`.chat-controls [data-action="${action}"]`);
      expect(button, `sweep control leaked back into the header: ${action}`).toBeNull();
    }
    const transcript = chat.querySelector("#transcript");
    expect(transcript.getAttribute("data-context")).toBe("transcript");
    transcript.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 10, detail: 1 }));
    const menu = document.querySelector("#threadContextMenu");
    expect(menu, "transcript context menu did not open").not.toBeNull();
    const actions = [...menu.querySelectorAll('[role="menuitem"][data-action]')].map((b) => b.dataset.action);
    expect(actions).toEqual(["transcript-expand-all", "transcript-collapse-all"]);
    state.contextMenu = null;
    document.querySelector("#threadContextMenu")?.remove();
  });

  it("opens every keyed disclosure in the transcript and nothing outside it", () => {
    paintSweepFixture();
    // A composer-keyed details OUTSIDE the transcript: the perm pill. The
    // sweep is transcript-scoped — a picker is not a disclosure to read.
    // (The composer's model/thinking pickers render inside `chat` too but
    // outside `#transcript`; the raw transcript query below must exclude
    // them, and the sweep must not touch them.)
    const outside = document.createElement("details");
    outside.setAttribute("data-details-key", "perm-pill");
    outside.open = false;
    document.querySelector("#modalContent").appendChild(outside);

    const transcript = document.querySelector("#transcript");
    const inside = [...transcript.querySelectorAll("details[data-details-key]")];
    const composerMenus = [...chat.querySelectorAll('details[data-details-key="model-picker"], details[data-details-key="thinking-picker"]')];
    expect(inside.length).toBe(2);
    expect(composerMenus.length).toBeGreaterThanOrEqual(1);
    const count = sweepTranscriptDetails(transcript, true);
    expect(count).toBe(inside.length);
    for (const el of inside) expect(el.open).toBe(true);
    for (const el of composerMenus) expect(el.open).toBe(false);
    expect(outside.open).toBe(false);

    sweepTranscriptDetails(transcript, false);
    for (const el of inside) expect(el.open).toBe(false);
    for (const el of composerMenus) expect(el.open).toBe(false);
    expect(outside.open).toBe(false);
  });

  it("keeps an expand-all sweep through the two-patch cadence", () => {
    paintSweepFixture();
    sweepTranscriptDetails(document.querySelector("#transcript"), true);
    // The production refresh shape: parent template change + transcript
    // content change so BOTH morphs run (the identical-HTML fast path would
    // otherwise skip the diff and prove nothing).
    state.sessions[0].title = "T — renamed";
    state.history[2].content = "Done. Updated.";
    renderChat();
    // Transcript-scoped: the composer's keyed menus keep their own state.
    for (const el of document.querySelector("#transcript").querySelectorAll("details[data-details-key]")) {
      expect(el.open).toBe(true);
    }
  });

  it("keeps a collapse-all sweep through the same cadence", () => {
    paintSweepFixture();
    // Open one row by hand first (the operator-toggle shape), then sweep all
    // closed: the collapse must survive the refresh too.
    chat.querySelector('details[data-details-key^="reasoning:msg:"]').open = true;
    sweepTranscriptDetails(document.querySelector("#transcript"), false);
    state.sessions[0].title = "T — renamed again";
    state.history[2].content = "Done. Updated twice.";
    renderChat();
    for (const el of document.querySelector("#transcript").querySelectorAll("details[data-details-key]")) {
      expect(el.open).toBe(false);
    }
  });
});
