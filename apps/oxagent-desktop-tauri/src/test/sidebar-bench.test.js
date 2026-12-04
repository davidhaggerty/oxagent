// Measurement for the sidebar-search performance card: how expensive is a
// debounce-flush sidebar rebuild at N=500 sessions? This is a MEASUREMENT
// test — it asserts structural properties that keep the render bounded
// (per-group caps), and logs the timings so a cycle can record them.

import { describe, it, expect, beforeEach } from "vitest";
import { state, invokeMock } from "./_harness.js";
import { sidebar } from "../state.js";
import { renderSidebar } from "../render/nav.js";

function makeSessions(count, projects) {
  const sessions = [];
  const words = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta"];
  for (let i = 0; i < count; i++) {
    const project = `project-${(i % projects) + 1}`;
    sessions.push({
      session_id: `session-${String(i).padStart(6, "0")}`,
      title: `${words[i % words.length]}-thread-${i}`,
      project_root: i % projects === 0 ? "" : `/work/${project}`,
      updated_at: new Date(Date.UTC(2026, 7, 9, 0, i % 60)).toISOString(),
      preview: "Some preview text for the thread row.",
      message_count: 3,
    });
  }
  return sessions;
}

beforeEach(() => {
  state.sessions = makeSessions(500, 20);
  state.search = "";
  state.selectedSessionId = null;
  state.pinnedProjects = new Set();
  state.collapsedProviderGroups = new Set();
  state.sidebarThreadCapsOpen = new Set();
  state.messageHits = [];
  state.messageSearchQuery = "";
  state.messageSearching = false;
  state.loading = false;
  state.centerTab = "chat";
  state.info = { version: "0.3.173" };
});

function nodeCount() {
  return sidebar.querySelectorAll("*").length;
}

describe("sidebar render scaling (measurement)", () => {
  it("renders 500 sessions with bounded DOM and records timing", () => {
    const t0 = performance.now();
    renderSidebar();
    const cold = performance.now() - t0;
    const nodes = nodeCount();
    console.log(`[sidebar-bench] cold render 500 sessions: ${cold.toFixed(1)}ms, ${nodes} DOM nodes`);

    const t1 = performance.now();
    renderSidebar();
    const re = performance.now() - t1;
    console.log(`[sidebar-bench] re-render (unchanged): ${re.toFixed(1)}ms`);

    state.search = "alpha"; // narrows to ~63 of 500
    const t2 = performance.now();
    renderSidebar();
    const filtered = performance.now() - t2;
    console.log(`[sidebar-bench] search-narrowed render: ${filtered.toFixed(1)}ms, ${nodeCount()} DOM nodes`);

    // Structural bounds (the render contract, not timing): a session is a
    // single card — 500 sessions cannot render as 500 cards per project group
    // when groups cap at 30.
    const cards = sidebar.querySelectorAll(".thread-card").length;
    expect(cards).toBeLessThanOrEqual(500);
    expect(cards).toBeGreaterThan(0);
    expect(nodes).toBeLessThan(15000); // sanity: bounded DOM
  });

  it("renders 1000 sessions (2x scale) for the growth slope", () => {
    state.sessions = makeSessions(1000, 20);
    const t0 = performance.now();
    renderSidebar();
    const ms = performance.now() - t0;
    console.log(`[sidebar-bench] 1000 sessions: ${ms.toFixed(1)}ms, ${nodeCount()} DOM nodes`);
    expect(nodeCount()).toBeLessThan(30000);
  });

  it("skips the DOM patch when nothing sidebar-relevant changed (memo)", () => {
    renderSidebar();
    const html = sidebar.innerHTML;
    // Unrelated render inputs (streaming content, footer error) must not
    // re-patch the sidebar — the memo skips the morphdom diff.
    state.history = [{ role: "user", content: "streaming token" }];
    state.error = "gateway hiccup";
    renderSidebar();
    expect(sidebar.innerHTML).toBe(html);
  });

  it("re-renders when a sidebar-relevant input changes", () => {
    renderSidebar();
    const html = sidebar.innerHTML;
    state.search = "alpha";
    renderSidebar();
    expect(sidebar.innerHTML).not.toBe(html);
    // Active-card flip must also invalidate. Pick a card that is actually on
    // screen: the per-group cap renders only the newest few, so selecting an
    // off-screen session would prove nothing about the memo.
    renderSidebar(); // settle on the narrowed list
    const narrowed = sidebar.innerHTML;
    const rendered = sidebar.querySelector(".thread-card")?.dataset.session;
    expect(rendered).toBeTruthy();
    state.selectedSessionId = rendered;
    renderSidebar();
    expect(sidebar.innerHTML).not.toBe(narrowed);
  });
});

// CSS regression pin: the rail's grids shipped with auto tracks, which size to
// the widest row's max-content — a long nowrap thread title blew the card out
// past the sidebar edge (measured 633px card in a 276px rail), hard-clipped by
// the list's overflow with .thread-card strong's ellipsis never engaging.
// minmax(0, 1fr) pins every track to the rail's width so the shrink chain
// (list → group → rows → card → title → strong) actually converges.
// A delivery is silent and its trace — the queue chip or the
// inbox — only renders on the thread that made it. Measured live: while the
// operator sat on another thread, NOTHING anywhere said the other thread had a
// queued message. Both counts already live in per-session state, so the marker
// costs no new polling: it is the last-known truth for a thread the operator
// has been in.
describe("rail marks work queued where it cannot be seen", () => {
  const cardFor = (id) =>
    [...sidebar.querySelectorAll("[data-context='thread']")].find((n) => n.dataset.session === id);

  beforeEach(() => {
    state.sessions = [
      { session_id: "s1", title: "busy thread" },
      { session_id: "s2", title: "quiet thread" },
    ];
    state.selectedSessionId = "s2";
    state.messageQueue = {};
    state.inboxPending = {};
  });

  it("marks a thread with queued work and leaves a quiet thread unmarked", () => {
    state.messageQueue = { s1: [{ id: "q1", message: "waiting", attachments: [], kind: "queued" }] };
    state.inboxPending = { s1: 2 };
    renderSidebar();

    const queued = cardFor("s1").querySelector(".thread-queued");
    expect(queued).not.toBeNull();
    expect(queued.textContent).toContain("3 queued");
    expect(queued.getAttribute("aria-label")).toMatch(/3 messages queued/i);
    expect(cardFor("s2").querySelector(".thread-queued")).toBeNull();
  });

  it("counts the client queue and the gateway inbox together", () => {
    // Two different delivery families end up in two different per-session
    // stores; the marker is the one place that has to agree about both.
    state.inboxPending = { s1: 1 };
    renderSidebar();
    expect(cardFor("s1").querySelector(".thread-queued").textContent).toContain("1 queued");
    state.messageQueue = { s1: [{ id: "q1", message: "x", attachments: [], kind: "steer" }] };
    renderSidebar();
    expect(cardFor("s1").querySelector(".thread-queued").textContent).toContain("2 queued");
  });

  it("retires the marker once the queue drains", () => {
    state.messageQueue = { s1: [{ id: "q1", message: "x", attachments: [], kind: "queued" }] };
    renderSidebar();
    expect(cardFor("s1").querySelector(".thread-queued")).not.toBeNull();
    state.messageQueue = {};
    renderSidebar();
    expect(cardFor("s1").querySelector(".thread-queued")).toBeNull();
  });
});

//, measured live: the marker's number is whatever the 30s poll last
// saw, so it was wrong in BOTH directions. Nothing said a thread had work
// queued while a followup was genuinely pending (an under-report at the moment
// it mattered), and the rail still read "1 queued" fifteen seconds after the
// gateway had drained the inbox (a stale over-report that never retired).
describe("inbox counts are re-read where they can go stale", () => {
  // The api layer goes through the Tauri invoke seam, which is what the shared
  // harness already mocks — stub there rather than reassigning a module
  // namespace (ESM exports are frozen).
  const workResponse = (items) => JSON.stringify({ work: { inbox: items } });
  const stubWorkRoute = (asked) => {
    invokeMock.mockImplementation((cmd, args) => {
      if (cmd !== "gateway_request") return Promise.resolve(null);
      const path = String(args?.path || "");
      if (!path.endsWith("/work")) return Promise.resolve(JSON.stringify({}));
      const id = path.split("/")[4];
      asked.push(id);
      const items = id === "s1" ? [{ status: "processed" }] : [{ status: "pending" }];
      return Promise.resolve(JSON.stringify({ status: 200, body: workResponse(items) }));
    });
  };

  it("re-reads threads whose cached count is still positive", async () => {
    const { refreshStaleInboxCounts } = await import("../state/inbox-badge.js");
    state.inboxPending = { s1: 1, s2: 0 };
    const asked = [];
    stubWorkRoute(asked);
    await refreshStaleInboxCounts();
    // Only the thread that still claims work is re-read.
    expect(asked).toEqual(["s1"]);
    // …and its number retires, because the count it printed was stale.
    expect(state.inboxPending.s1).toBe(0);
  });

  it("costs nothing when no thread has pending work", async () => {
    const { refreshStaleInboxCounts } = await import("../state/inbox-badge.js");
    state.inboxPending = { s1: 0, s2: 0 };
    const asked = [];
    stubWorkRoute(asked);
    await refreshStaleInboxCounts();
    expect(asked).toEqual([]);
  });
});

describe("rail grid track containment", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");

  it("pins the threads list, group, and row-list tracks to the rail width", () => {
    for (const selector of [".rail-section-list", ".provider-group", ".provider-group-list"]) {
      // Anchor at a line start so compound selectors that merely END in
      // this class (e.g. ".rail-section-threads > .rail-section-list") don't match.
      const rule = css.match(new RegExp(`\\n${selector.replace(/\./g, "\\.")} \\{([^}]*)\\}`));
      expect(rule, `${selector} rule exists`).not.toBeNull();
      expect(rule[1], `${selector} track containment`).toMatch(/grid-template-columns:\s*minmax\(0,\s*1fr\)/);
    }
  });
});
