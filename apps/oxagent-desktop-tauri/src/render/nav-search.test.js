// Message-search hit cards: the time slot is the
// recency signal for global search. It renders the chat-appropriate time
//, not the message ROLE (redundant with the
// "You:"/"Assistant:" snippet prefix), with the full localized instant
// On hover, and is omitted entirely when the hit has no
// timestamp.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderSidebar } from "./nav.js";

function setupHits(hits) {
  state.sessions = [];
  state.search = "deadlock";
  state.selectedSessionId = null;
  state.pinnedProjects = new Set();
  state.collapsedProviderGroups = new Set();
  state.sidebarThreadCapsOpen = new Set();
  state.messageHits = hits;
  state.messageSearchQuery = "deadlock";
  state.messageSearching = false;
  state.loading = false;
  state.centerTab = "chat";
  renderSidebar();
}

function hitCard() {
  return document.querySelector('.thread-card[data-context="thread"]');
}

beforeEach(() => {
  state.sessions = [];
  state.messageHits = [];
  state.messageSearchDecisions = [];
  state.messageSearchQuery = "";
  state.messageSearching = false;
});

describe("message-search hit cards", () => {
  it("shows a compact relative time in the time slot, not the role", () => {
    // Five minutes ago renders the compact rail label ("5m"); the role
    // stays in the snippet prefix below.
    const ts = new Date(Date.now() - 5 * 60_000).toISOString();
    setupHits([{ session_id: "s1", title: "Race", role: "user", snippet: "deadlock in spawn", timestamp: ts }]);
    const time = hitCard().querySelector("time");
    expect(time).not.toBeNull();
    expect(time.textContent).toBe("5m");
    expect(time.textContent).not.toBe("user");
    // The hover carries the full localized instant (year + seconds).
    expect(time.getAttribute("title")).toMatch(/\d{4}/);
  });

  it("keeps the role in the snippet prefix", () => {
    const ts = new Date(2026, 7, 1, 19, 33).toISOString();
    setupHits([{ session_id: "s1", title: "Race", role: "assistant", snippet: "deadlock in spawn", timestamp: ts }]);
    expect(hitCard().querySelector(".message-match-snippet").textContent).toMatch(/^Assistant: deadlock in spawn$/);
  });

  it("omits the time element when the hit has no timestamp", () => {
    setupHits([{ session_id: "s1", title: "Race", role: "user", snippet: "deadlock" }]);
    expect(hitCard().querySelector("time")).toBeNull();
  });

  it("re-renders when a hit's timestamp changes", () => {
    // Two hits identical except the timestamp — the sidebar fingerprint must
    // cover timestamp (the hit card renders it), or the second render would
    // skip the patch and leave the stale time on screen.
    const earlier = new Date(2025, 6, 1, 9, 0).toISOString();
    const later = new Date(2026, 7, 1, 19, 33).toISOString();
    setupHits([{ session_id: "s1", title: "Race", role: "user", snippet: "deadlock", timestamp: earlier }]);
    expect(hitCard().querySelector("time").getAttribute("title")).toMatch(/2025/);
    setupHits([{ session_id: "s1", title: "Race", role: "user", snippet: "deadlock", timestamp: later }]);
    expect(hitCard().querySelector("time").getAttribute("title")).toMatch(/2026/);
  });

  it("discloses the full hit title on the truncated strong", () => {
    const longTitle = "Race conditions in the spawner — a very long thread title that will ellipsize on the rail";
    setupHits([{ session_id: "s1", title: longTitle, role: "user", snippet: "deadlock", timestamp: new Date(2026, 7, 1, 19, 33).toISOString() }]);
    const strong = hitCard().querySelector(".thread-card-title strong");
    expect(strong.getAttribute("title")).toBe(longTitle);
    expect(strong.textContent).toBe(longTitle);
  });
});

describe("rail thread-card recency", () => {
  function setupRail(sessions) {
    state.sessions = sessions;
    state.search = "";
    state.selectedSessionId = null;
    state.pinnedProjects = new Set();
    state.collapsedProviderGroups = new Set();
    state.swarmChildrenOpen = new Set();
    state.sidebarThreadCapsOpen = new Set();
    state.messageHits = [];
    state.messageSearchQuery = "";
    state.messageSearching = false;
    state.loading = false;
    state.centerTab = "chat";
    renderSidebar();
  }

  it("shows a compact relative time for a session updated today", () => {
    // Three hours ago renders the compact rail label ("3h"), not a bare date —
    // today's updates stay relative; the full instant rides on hover.
    const recent = new Date(Date.now() - 3 * 3_600_000).toISOString();
    setupRail([{ session_id: "s1", title: "Recent", updated_at: recent, preview: "p", message_count: 1 }]);
    const time = document.querySelector('.thread-card[data-context="thread"] time');
    expect(time).not.toBeNull();
    expect(time.textContent).toBe("3h");
    expect(time.getAttribute("title")).toMatch(/\d{4}/);
  });

  it("keeps the compact date for older sessions and omits the element without a timestamp", () => {
    const old = new Date(2025, 5, 15, 10, 0).toISOString();
    setupRail([
      { session_id: "s1", title: "Old", updated_at: old, preview: "p", message_count: 1 },
      { session_id: "s2", title: "No stamp", updated_at: null, preview: "p", message_count: 0 },
    ]);
    const times = [...document.querySelectorAll('.thread-card[data-context="thread"] time')];
    expect(times).toHaveLength(1);
    expect(times[0].textContent).toMatch(/2025|Jun/);
  });

  it("discloses the full session title on the truncated strong", () => {
    const longTitle = "A thread title far too long for the rail card — it must still be reachable on hover";
    setupRail([{ session_id: "s1", title: longTitle, updated_at: null, preview: "p", message_count: 1 }]);
    const strong = document.querySelector('.thread-card[data-context="thread"] .thread-card-title strong');
    expect(strong.getAttribute("title")).toBe(longTitle);
  });

  it("discloses the full preview on the row title", () => {
    const longPreview = "The last message excerpt continues far beyond what the rail card can show on one line";
    setupRail([{ session_id: "s1", title: "T", updated_at: null, preview: longPreview, message_count: 1 }]);
    // Single-line rows drop the visible preview span — the full text rides on
    // The row button's title (the #483 family).
    const row = document.querySelector('.thread-card[data-context="thread"] .thread-card-body');
    expect(row.getAttribute("title")).toBe(longPreview);
    expect(row.querySelector(".preview")).toBeNull();
  });
});

describe("search section head", () => {
  it("heads the section 'Message matches · N' when only content matched", () => {
    const ts = new Date(2026, 7, 1, 19, 33).toISOString();
    setupHits([
      { session_id: "s1", title: "Race", role: "user", snippet: "deadlock in spawn", timestamp: ts },
      { session_id: "s2", title: "Mutex", role: "assistant", snippet: "deadlock recovery", timestamp: ts },
    ]);
    const head = document.querySelector(".thread-section-head");
    expect(head.querySelector("span").textContent).toBe("Message matches");
    expect(head.querySelector("small").textContent).toBe("2");
    // The inner group head is redundant when it is the whole section.
    expect(document.querySelector(".message-match-head")).toBeNull();
  });

  it("keeps 'Threads · N' with the inner group head when titles also matched", () => {
    const ts = new Date(2026, 7, 1, 19, 33).toISOString();
    state.sessions = [{ session_id: "s1", title: "Deadlock notes", preview: "p", message_count: 1, updated_at: ts, project_root: "" }];
    state.search = "deadlock";
    state.selectedSessionId = null;
    state.pinnedProjects = new Set();
    state.collapsedProviderGroups = new Set();
    state.sidebarThreadCapsOpen = new Set();
    state.messageHits = [
      { session_id: "s1", title: "Deadlock notes", role: "user", snippet: "deadlock in spawn", timestamp: ts },
      { session_id: "s2", title: "Mutex", role: "user", snippet: "deadlock recovery", timestamp: ts },
    ];
    state.messageSearchQuery = "deadlock";
    state.messageSearching = false;
    state.loading = false;
    state.centerTab = "chat";
    renderSidebar();
    const head = document.querySelector(".thread-section-head");
    expect(head.querySelector("span").textContent).toBe("Threads");
    // s1 is deduped out of the content group, so the inner head counts 1.
    expect(head.querySelector("small").textContent).toBe("1");
    expect(document.querySelector(".message-match-head")).not.toBeNull();
  });
});

describe("swarm-child recency", () => {
  function setupChildren(sessions) {
    state.sessions = sessions;
    state.search = "";
    state.selectedSessionId = null;
    state.pinnedProjects = new Set();
    state.collapsedProviderGroups = new Set();
    state.swarmChildrenOpen = new Set(["swarm:s1"]);
    state.sidebarThreadCapsOpen = new Set();
    state.messageHits = [];
    state.messageSearchQuery = "";
    state.messageSearching = false;
    state.loading = false;
    state.centerTab = "chat";
    renderSidebar();
  }

  it("shows a compact relative time on a recently-updated child", () => {
    // Three hours ago renders the compact rail label ("3h"); the full instant
    // Rides on hover.
    const recent = new Date(Date.now() - 3 * 3_600_000).toISOString();
    setupChildren([
      { session_id: "s1", title: "Parent", message_count: 1, parent_session_id: null, updated_at: recent },
      { session_id: "c1", title: "swarm child: specialist", message_count: 1, parent_session_id: "s1", updated_at: recent },
    ]);
    const time = document.querySelector('.thread-card--child[data-session="c1"] time');
    expect(time).not.toBeNull();
    expect(time.textContent).toBe("3h");
    expect(time.getAttribute("title")).toMatch(/\d{4}/);
  });

  it("renders no time element for a child without a timestamp", () => {
    setupChildren([
      { session_id: "s1", title: "Parent", message_count: 1, parent_session_id: null },
      { session_id: "c1", title: "swarm child: specialist", message_count: 1, parent_session_id: "s1" },
    ]);
    expect(document.querySelector('.thread-card--child[data-session="c1"] time')).toBeNull();
  });

  it("discloses the specialist on the child card title", () => {
    const longSpecialist = "the researcher specialist with a very long display label indeed";
    setupChildren([
      { session_id: "s1", title: "Parent", message_count: 1, parent_session_id: null, wave_index: 1 },
      { session_id: "c1", title: `swarm child: ${longSpecialist}`, message_count: 1, parent_session_id: "s1", wave_index: 1 },
    ]);
    // The strong label is the short "w1 · child N"; the full specialist rides
    // on the card-body button's title (the truncation-family disclosure).
    const card = document.querySelector('.thread-card--child[data-session="c1"]');
    const strong = card.querySelector(".thread-card-title strong");
    expect(strong.getAttribute("title")).toBe(strong.textContent);
    expect(card.querySelector(".thread-card-body").getAttribute("title")).toContain(longSpecialist);
  });
});

describe("routing-decision matches", () => {
  function setupDecisions(decisions, opts = {}) {
    state.sessions = opts.sessions || [];
    state.search = "deadlock";
    state.selectedSessionId = null;
    state.pinnedProjects = new Set();
    state.collapsedProviderGroups = new Set();
    state.sidebarThreadCapsOpen = new Set();
    state.messageHits = opts.hits || [];
    state.messageSearchDecisions = decisions;
    state.messageSearchQuery = "deadlock";
    state.messageSearching = false;
    state.loading = false;
    state.centerTab = "chat";
    renderSidebar();
  }

  it("heads the section 'Decision matches · N' when only decisions matched", () => {
    setupDecisions([
      { session_id: "s1", title: "Parser tuning", chosen_agent: "big-1", chosen_role: "big", strategy: "prompt", confidence: 0.87, rationale: "deadlock is a concurrency failure — needs the big brain", message_excerpt: "should the big brain own this" },
    ]);
    const head = document.querySelector(".thread-section-head");
    expect(head.querySelector("span").textContent).toBe("Decision matches");
    expect(head.querySelector("small").textContent).toBe("1");
    // The inner group head is redundant when it is the whole section.
    expect(document.querySelector(".message-match-head")).toBeNull();
  });

  it("renders the labeled decision line with the brain label and confidence", () => {
    setupDecisions([
      { session_id: "s1", title: "Parser tuning", chosen_agent: "big-1", chosen_role: "big", strategy: "prompt", confidence: 0.87, rationale: "deadlock is a concurrency failure" },
    ]);
    const card = document.querySelector('.thread-card[data-context="thread"]');
    expect(card.querySelector(".thread-card-title strong").textContent).toBe("Parser tuning");
    expect(card.querySelector(".message-match-snippet").textContent).toBe(
      "[Auto → big-1] (Big Brain) · prompt · 87% — deadlock is a concurrency failure"
    );
  });

  it("formats the small brain and omits the percent segment without confidence", () => {
    setupDecisions([
      { session_id: "s2", title: "Quick win", chosen_agent: "small-2", chosen_role: "small", strategy: "deterministic", rationale: null, message_excerpt: "sort the list" },
    ]);
    const preview = document.querySelector(".message-match-snippet").textContent;
    expect(preview).toContain("[Auto → small-2] (Small Brain) · deterministic");
    expect(preview).not.toContain("%");
    expect(preview).toContain("— sort the list");
  });

  it("shows both groups with inner heads when threads also matched", () => {
    const ts = new Date(2026, 7, 1, 19, 33).toISOString();
    setupDecisions(
      [{ session_id: "s2", title: "Quick win", chosen_agent: "small-2", chosen_role: "small", strategy: "deterministic", confidence: 0.9, rationale: "deadlock recovery is local" }],
      {
        sessions: [{ session_id: "s1", title: "Deadlock notes", preview: "p", message_count: 1, updated_at: ts, project_root: "" }],
        hits: [{ session_id: "s2", title: "Quick win", role: "user", snippet: "deadlock recovery", timestamp: ts }],
      }
    );
    const heads = [...document.querySelectorAll(".message-match-head")];
    expect(heads).toHaveLength(2);
    expect(heads[0].querySelector("span").textContent).toBe("Message matches");
    expect(heads[1].querySelector("span").textContent).toBe("Decision matches");
    // Section head stays "Threads" (a title matched) — inner heads carry the
    // per-group identity and counts.
    const section = document.querySelector(".thread-section-head");
    expect(section.querySelector("span").textContent).toBe("Threads");
    expect(section.querySelector("small").textContent).toBe("1");
  });

  it("keeps the decision group's inner head when it shares a content-only section", () => {
    setupDecisions(
      [{ session_id: "s2", title: "Quick win", chosen_agent: "small-2", chosen_role: "small", strategy: "deterministic", confidence: 0.9, rationale: "deadlock recovery is local" }],
      { hits: [{ session_id: "s1", title: "Race", role: "user", snippet: "deadlock in spawn", timestamp: new Date(2026, 7, 1, 19, 33).toISOString() }] }
    );
    const heads = [...document.querySelectorAll(".message-match-head")];
    expect(heads).toHaveLength(1, "only the decision group needs an inner head");
    expect(heads[0].querySelector("span").textContent).toBe("Decision matches");
    // Section head names the dominant group and counts both.
    const section = document.querySelector(".thread-section-head");
    expect(section.querySelector("span").textContent).toBe("Message matches");
    expect(section.querySelector("small").textContent).toBe("2");
  });

  it("dedupes a decision hit whose session is already listed by metadata", () => {
    setupDecisions(
      [{ session_id: "s1", title: "Deadlock tuning", chosen_agent: "big-1", chosen_role: "big", strategy: "prompt", confidence: 0.87, rationale: "deadlock needs the big brain" }],
      { sessions: [{ session_id: "s1", title: "Deadlock tuning", preview: "p", message_count: 1, updated_at: null, project_root: "" }] }
    );
    // The thread itself renders from the metadata match — the decision group
    // must not re-list it (the message-hit dedupe contract).
    expect(document.querySelectorAll('.thread-card[data-context="thread"]')).toHaveLength(1);
    expect(document.querySelector(".message-match-head")).toBeNull();
    expect(document.querySelector(".message-matches")).toBeNull();
  });
});

describe("thread-search affordance (⌘K twin)", () => {
  beforeEach(() => {
    state.centerTab = "chat";
    state.sidebarOpen = true;
    state.search = "";
    state.selectedSessionId = null;
    state.pinnedProjects = new Set();
    state.collapsedProviderGroups = new Set();
    state.sidebarThreadCapsOpen = new Set();
    state.loading = false;
    state.drafts = {};
  });

  it("leads the sidebar header with a magnifier button that focuses the search input", async () => {
    renderSidebar();
    const button = document.querySelector(".brand-row .sidebar-search-btn");
    expect(button).not.toBeNull();
    expect(button.dataset.action).toBe("focus-thread-search");
    // The click routes through the dispatched handler (actions.js wiring) to
    // the search input.
    await import("../actions.js");
    button.click();
    await new Promise((resolve) => requestAnimationFrame(resolve));
    expect(document.activeElement?.dataset?.input).toBe("search");
  });

  it("Escape in the search field clears the query and its live results, then refocuses the draft", async () => {
    // The document-level keydown dispatcher lives in actions.js.
    await import("../actions.js");
    const { state: freshState } = await import("../state.js");
    renderSidebar();
    const input = document.querySelector('[data-input="search"]');
    input.value = "deadlock";
    freshState.search = "deadlock";
    freshState.messageHits = [{ session_id: "s9", snippet: "a deadlock happened" }];
    freshState.messageSearchQuery = "deadlock";
    freshState.drafts = { s1: "" };
    // The composer draft is the focus target; stub it (this suite renders only
    // the sidebar) and verify the hand-off lands there.
    const draft = document.createElement("textarea");
    draft.dataset.input = "draft";
    document.body.appendChild(draft);
    const event = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    input.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
    expect(freshState.search).toBe("");
    expect(freshState.messageHits).toEqual([]);
    expect(freshState.messageSearchQuery).toBe("");
    // Focus hands off to the composer draft — the transcript side of the detour.
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(document.activeElement?.dataset?.input).toBe("draft");
  });
});
