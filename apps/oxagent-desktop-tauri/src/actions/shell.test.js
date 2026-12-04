// Shell action tests: the sidebar rail (rendering + provider-group collapse
// persistence), the window footer, the modal-as-topmost-layer guard, the modal
// backdrop close (mousedown-origin), the mutate-failure toast surfacing, and
// the overlay dismissal (Escape layer-peel + outside-click). Moved here from the
// former test/ux.test.js.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, chat, modal, invokeMock } from "../test/_harness.js";
import { setRenderCallback } from "../state.js";
import { renderSidebar, renderActivityRail, renderFooter, showModal, closeModal, renderChat, popPendingConfirm } from "../render.js";
import "../actions.js";

describe("renderSidebar — docked nav rail", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.sessions = [
      { session_id: "s1", title: "Alpha", updated_at: "2026-06-20T01:00:00Z", message_count: 2, agent_id: "local" },
      { session_id: "s2", title: "Beta", updated_at: "2026-06-19T01:00:00Z", message_count: 1, agent_id: "cloud" },
    ];
    state.providerConfig = { providers: [
      { agent_id: "local", display_name: "LM Studio", provider_kind: "local" },
      { agent_id: "cloud", display_name: "OpenAI", provider_type: "openai" },
    ] };
    state.selectedSessionId = "s1";
    state.benchmarkResults = { benchmarks: [], runs: [] };
    state.search = "";
    state.messageHits = [];
    state.messageSearchQuery = "";
    state.messageSearching = false;
    state.centerTab = "chat";
    state.selectedBenchmarkRunId = null;
    state.loading = false;
    state.info = { version: "0.2.3", workspace: "/ws" };
    state.contextMenu = null;
    state.collapsedProviderGroups = new Set();
    state.pinnedProjects = new Set();
    state.threadGroupMode = "project";
    document.querySelector("#threadContextMenu")?.remove();
    document.querySelector("#modal").close();
    document.querySelector("#modalContent").innerHTML = "";
  });

  it("renders an activity rail with Chat/Command/Benchmarks/Analytics", () => {
    // The rail is the collapsed-sidebar nav — with the sidebar open it hosts
    // the nav cluster and the rail hides (renderActivityRail skips it).
    state.sidebarOpen = false;
    state.centerTab = "chat";
    renderActivityRail();
    // The activity rail hosts the primary nav in the collapsed state: on the
    // chat tab it shows the sidebar-expand button (cycle: edge-rail strip
    // removal), the four tab selectors (Chat, Command Center, Benchmarks,
    // Analytics), a spacer, and the Terminal toggle at the bottom (always
    // available).
    const items = [...document.querySelectorAll("#activityRail .activity-rail-item")];
    // The first is the sidebar expand toggle (no data-tab); the next four are
    // tab selectors; then the Terminal toggle and the compact Settings menu
    // trigger (no data-tab).
    expect(items.map((b) => b.dataset.tab)).toEqual([undefined, "chat", "command", "benchmarks", "analytics", undefined, undefined]);
    // The active item reflects state.centerTab.
    expect(items[0].getAttribute("data-action")).toBe("toggle-sidebar");
    expect(items[1].classList.contains("active")).toBe(true);
    expect(items[2].classList.contains("active")).toBe(false);
    // Switching to benchmarks marks that item active.
    state.centerTab = "benchmarks";
    renderActivityRail();
    const updated = [...document.querySelectorAll("#activityRail .activity-rail-item")];
    expect(updated[3].classList.contains("active")).toBe(true);
    // 7 items on every tab: the expand toggle, the four tab selectors, the
    // Terminal toggle, and the Settings trigger (Terminal/Settings are
    // always available).
    expect(updated.length).toBe(7);
    // With the sidebar open the rail renders nothing (nav lives in the sidebar).
    state.sidebarOpen = true;
    renderActivityRail();
    expect(document.querySelectorAll("#activityRail .activity-rail-item").length).toBe(0);
  });

  it("renders a THREADS section under the Chat tab", () => {
    state.centerTab = "chat";
    renderSidebar();
    // Provider-group labels (LOCAL/OPENAI/…) nest inside the threads section,
    // so read the section label directly.
    const threadLabel = document.querySelector("#threadSidebar .rail-section-threads > .rail-section-label span:first-child")?.textContent.trim();
    expect(threadLabel).toBe("Threads");
    expect(document.querySelector("#threadSidebar .rail-section-runs")).toBeNull();
  });

  it("gives the Bench tab its own runs rail and no chat content", () => {
    state.centerTab = "benchmarks";
    state.benchmarkResults = { benchmarks: [], runs: [
      { run_id: "r1", benchmark_id: "oxmark-14", status: "complete", score: 0.8, updated_at: "2026-06-20T01:00:00Z" },
    ] };
    renderSidebar();
    // The nav cluster (compose + capsule tabs + tools) stays on every tab, but
    // no chat content leaks in — the thread list is chat-only.
    expect(document.querySelector("#threadSidebar .sidebar-nav")).not.toBeNull();
    expect(document.querySelector("#threadSidebar .thread-card")).toBeNull();
    expect(document.querySelector('#threadSidebar [data-input="search"]')).toBeNull();
    // The Bench body is the run → cells rail (a cell is a session you can read).
    expect(document.querySelector("#threadSidebar .rail-section-threads")).not.toBeNull();
    expect(document.querySelector("#threadSidebar .bench-rail-run")).not.toBeNull();
    // Analytics has no body at all.
    state.centerTab = "analytics";
    renderSidebar();
    expect(document.querySelector("#threadSidebar .thread-card")).toBeNull();
    expect(document.querySelector("#threadSidebar .rail-section")).toBeNull();
  });

  it("renders a permanent settings menu in the sidebar header", () => {
    renderSidebar();
    const trigger = document.querySelector('#threadSidebar button[data-menu="app-settings"]');
    expect(trigger).not.toBeNull();
    state.menuOpen = "app-settings";
    renderSidebar();
    expect(document.querySelector('#threadSidebar .overflow-menu button[data-action="show-skills"]')).not.toBeNull();
  });

  it("lists threads with the selected one marked active", () => {
    renderSidebar();
    const cards = document.querySelectorAll('#threadSidebar .rail-section-list.threads .thread-card');
    expect(cards).toHaveLength(2);
    const active = document.querySelector('#threadSidebar .thread-card.active[data-session="s1"]');
    expect(active).not.toBeNull();
  });

  it("marks each project group and card with group/list/listitem semantics", () => {
    // A11y: with project grouping the threads container owns N group blocks, so
    // the outer wrapper stays unlabelled (the visible "Threads" heading names
    // the section) and the list semantics live on each group's
    // .provider-group-list. A role=list on the outer container would require
    // every one of its a11y-tree children to be a listitem — the groups'
    // controls would violate aria-required-children. Cards inside the nested
    // list are role=listitem (and stay buttons).
    state.sessions = [
      { session_id: "s1", title: "Alpha", updated_at: "2026-06-20T01:00:00Z", message_count: 2, agent_id: "local", project_root: "/Users/me/repo-a" },
      { session_id: "s2", title: "Beta", updated_at: "2026-06-19T01:00:00Z", message_count: 1, agent_id: "cloud", project_root: "/Users/me/repo-b" },
    ];
    renderSidebar();
    const groups = document.querySelectorAll('#threadSidebar .rail-section-list.threads .provider-group');
    expect(groups).toHaveLength(2);
    for (const group of groups) {
      expect(group.getAttribute("role")).toBe("group");
      expect(group.querySelector(".provider-group-list").getAttribute("role")).toBe("list");
    }
    const items = document.querySelectorAll('#threadSidebar .provider-group-list .thread-card[role="listitem"]');
    expect(items).toHaveLength(2);
  });

  it("keeps every thread list owning only listitem children (aria-required-children)", () => {
    // The nested .provider-group-list must own only listitems: the group's
    // controls (collapse toggle, pin, show-more) live OUTSIDE the list, inside
    // the labelled group. A control or bare wrapper inside the list fails the
    // ARIA required-children rule (axe, critical) and the list announces as
    // empty. The outer container holds empty guides / skeletons freely (no
    // list role there).
    const listItemsOnly = (list) => {
      const roles = [...list.children].map((el) => el.getAttribute("role"));
      expect(roles.every((r) => r === "listitem")).toBe(true);
    };

    // Cold start: the empty guide renders inside the plain (non-list) container.
    state.sessions = [];
    renderSidebar();
    let container = document.querySelector('#threadSidebar .rail-section-list.threads');
    expect(container.querySelector(".empty-guide")).not.toBeNull();
    expect(container.querySelector('[role="list"]')).toBeNull();

    // Project grouping: list owns only cards; the thread-cap chip (when past
    // the cap) rides the header row, not among the list's children.
    state.sessions = [
      { session_id: "s1", title: "Alpha", updated_at: "2026-06-20T01:00:00Z", message_count: 2, agent_id: "local", project_root: "/Users/me/repo-a" },
      { session_id: "s2", title: "Beta", updated_at: "2026-06-19T01:00:00Z", message_count: 1, agent_id: "cloud", project_root: "/Users/me/repo-a" },
    ];
    renderSidebar();
    container = document.querySelector('#threadSidebar .rail-section-list.threads');
    const group = container.querySelector(".provider-group");
    listItemsOnly(group.querySelector(".provider-group-list"));
    expect(group.querySelector(".rail-cap-toggle")).toBeNull();

    // A group past the 30-thread cap adds the cap chip on its header row — it
    // must live outside the nested list (it is a control, not an item).
    const overCap = Array.from({ length: 31 }, (_, i) => ({
      session_id: `s${i}`, title: `Thread ${i}`, updated_at: `2026-06-${String(20 - (i % 10)).padStart(2, "0")}T01:00:00Z`,
      message_count: 1, agent_id: "local", project_root: "/Users/me/repo-a",
    }));
    state.sessions = overCap;
    renderSidebar();
    container = document.querySelector('#threadSidebar .rail-section-list.threads');
    const cappedGroup = container.querySelector(".provider-group");
    const capChip = cappedGroup.querySelector(".rail-cap-toggle");
    expect(capChip).not.toBeNull();
    expect(capChip.closest(".provider-group-head")).not.toBeNull();
    expect(cappedGroup.querySelector(".provider-group-list").contains(capChip)).toBe(false);
    listItemsOnly(cappedGroup.querySelector(".provider-group-list"));

    // Message-content search hits: the match cards are listitems too, so the
    // matches wrapper must own the list role (a listitem without a list parent
    // fails aria-required-parent, axe, critical).
    state.sessions = [];
    state.search = "hello";
    state.messageSearchQuery = "hello";
    state.messageHits = [
      { session_id: "s1", title: "Alpha", role: "user", snippet: "…hello…" },
    ];
    renderSidebar();
    container = document.querySelector('#threadSidebar .rail-section-list.threads');
    const matches = container.querySelector(".message-matches");
    expect(matches.getAttribute("role")).toBe("list");
    listItemsOnly(matches);
  });

  it("shows a distinct no-results message when a search matches nothing", () => {
    // Regression: a non-matching search showed the same "No threads yet." empty
    // state as a fresh install, implying no threads exist rather than that the
    // query didn't match. The empty state must reflect which case it is.
    state.search = "nonexistent-query";
    renderSidebar();
    const guide = document.querySelector('#threadSidebar .rail-section-list.threads .empty-guide');
    expect(guide).not.toBeNull();
    expect(guide.textContent).toMatch(/no threads match/i);
    expect(guide.textContent).toContain("nonexistent-query");
  });

  it("matches threads by project_root, not just title and id", () => {
    // Regression: the filter excluded project_root, so searching for a repo
    // folder name returned nothing even though it was visible in the group label.
    state.sessions = [
      { session_id: "s1", title: "Alpha", updated_at: "2026-06-20T01:00:00Z", message_count: 1, agent_id: "local", project_root: "/home/me/oxagent" },
    ];
    state.search = "oxagent";
    renderSidebar();
    const cards = document.querySelectorAll('#threadSidebar .rail-section-list.threads .thread-card');
    expect(cards).toHaveLength(1);
  });

  it("renders message-content matches under the thread list with snippets", () => {
    // The sidebar filter matches title/metadata only; a query that finds no
    // thread by name still lands hits when the words were *said*. Content
    // matches render as cards with the snippet, deduped against metadata hits.
    state.search = "deadlock";
    state.messageSearchQuery = "deadlock";
    state.messageSearching = false;
    state.messageHits = [
      { session_id: "s1", title: "Alpha", role: "user", snippet: "How do I fix the 401 deadlock?", timestamp: "2026-06-20T01:00:00Z" },
      { session_id: "s2", title: "Beta", role: "assistant", snippet: "The deadlock is in the token cache.", timestamp: "2026-06-19T01:00:00Z" },
    ];
    renderSidebar();
    // With ONLY content matches, the section head itself reads
    // "Message matches · N" and the inner group head is redundant (a head
    // reading "Threads 0" above the matches was the bug being fixed).
    const head = document.querySelector('#threadSidebar .thread-section-head');
    expect(head.querySelector("span").textContent).toBe("Message matches");
    expect(head.querySelector("small").textContent).toBe("2");
    expect(document.querySelector('#threadSidebar .message-match-head')).toBeNull();
    const cards = [...document.querySelectorAll('#threadSidebar .message-matches .thread-card')];
    expect(cards).toHaveLength(2);
    // Snippet + speaker role render so the user sees why the thread matched.
    const first = cards[0].querySelector(".message-match-snippet");
    expect(first.textContent).toContain("deadlock");
    expect(first.textContent).toMatch(/^You:/);
    // Clicking a match opens that session (same select-session contract).
    cards[1].querySelector('[data-action="select-session"]').click();
    expect(state.selectedSessionId).toBe("s2");
  });

  it("dedupes content matches against metadata matches", () => {
    state.search = "alpha";
    state.messageSearchQuery = "alpha";
    state.messageHits = [
      { session_id: "s1", title: "Alpha", role: "user", snippet: "alpha", timestamp: "2026-06-20T01:00:00Z" },
    ];
    renderSidebar();
    // s1 already matched by title — the message-match group must not re-list it.
    expect(document.querySelector('#threadSidebar .message-match-head')).toBeNull();
  });

  it("shows a searching indicator while content search is in flight", () => {
    state.search = "zzz";
    state.messageSearching = true;
    state.messageSearchQuery = ""; // no completed results for this term yet
    renderSidebar();
    const guide = document.querySelector('#threadSidebar .rail-section-list.threads .empty-guide');
    expect(guide).not.toBeNull();
    expect(guide.textContent).toMatch(/searching messages/i);
  });

  it("stores routing-decision hits from the search response and clears them with the box", async () => {
    vi.useFakeTimers();
    invokeMock.mockResolvedValue(JSON.stringify({
      query: "deadlock",
      hits: [],
      decisions: [{
        run_id: "r1", session_id: "s1", title: "Parser tuning", chosen_agent: "big-1",
        chosen_role: "big", strategy: "prompt", confidence: 0.87,
        rationale: "deadlock needs the big brain", message_excerpt: "", created_at: "2026-08-25T00:00:00Z",
      }],
      decision_count: 1,
    }));
    const input = document.createElement("input");
    input.dataset.input = "search";
    document.body.appendChild(input);
    input.value = "deadlock";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.advanceTimersByTimeAsync(300);
    expect(state.messageSearchDecisions).toHaveLength(1);
    expect(state.messageSearchDecisions[0].chosen_agent).toBe("big-1");
    // Clearing the box empties the decision slot with the hits.
    input.value = "";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.advanceTimersByTimeAsync(300);
    expect(state.messageSearchDecisions).toEqual([]);
    expect(state.messageHits).toEqual([]);
    input.remove();
    vi.useRealTimers();
  });

  it("archives a right-clicked thread after confirmation", () => {
    invokeMock.mockImplementation(() => new Promise(() => {}));
    renderSidebar();
    const card = document.querySelector('#threadSidebar .thread-card[data-session="s1"]');
    card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 100, clientY: 100 }));
    const menu = document.querySelector("#threadContextMenu");
    expect(menu).not.toBeNull();
    const archive = menu.querySelector('button[data-action="archive-session"]');
    expect(archive).not.toBeNull();
    archive.click();
    expect(document.querySelector("#modal").open).toBe(true);
    const form = document.querySelector('#modal form[data-form="confirm"]');
    expect(form).not.toBeNull();
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/sessions/s1/archive",
      method: "POST",
    }));
  });

  it("deletes a right-clicked thread after confirmation", () => {
    invokeMock.mockImplementation(() => new Promise(() => {}));
    renderSidebar();
    const card = document.querySelector('#threadSidebar .thread-card[data-session="s2"]');
    card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 100, clientY: 100 }));
    document.querySelector('#threadContextMenu button[data-action="delete-session"]').click();
    document.querySelector('#modal form[data-form="confirm"]').dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/sessions/s2",
      method: "DELETE",
    }));
  });

  it("hides a project group's threads when it is collapsed in state", () => {
    state.collapsedProviderGroups = new Set(["project:/Users/me/repo-a"]);
    state.sessions = [
      { session_id: "s1", title: "Repo A", updated_at: "2026-06-20T01:00:00Z", message_count: 1, project_root: "/Users/me/repo-a" },
      { session_id: "s2", title: "Repo B", updated_at: "2026-06-20T02:00:00Z", message_count: 1, project_root: "/Users/me/repo-b" },
    ];
    state.threadGroupMode = "project";
    renderSidebar();
    // The repo-a group carries the collapsed class (which CSS uses to hide its
    // list and rotate the caret right); repo-b stays open.
    const collapsed = document.querySelector('#threadSidebar .provider-group[data-provider="project:/Users/me/repo-a"]');
    const open = document.querySelector('#threadSidebar .provider-group[data-provider="project:/Users/me/repo-b"]');
    expect(collapsed.classList.contains("collapsed")).toBe(true);
    expect(open.classList.contains("collapsed")).toBe(false);
    // The caret is now an inline SVG (not a text glyph); both states render it.
    expect(collapsed.querySelector(".group-caret svg")).not.toBeNull();
    expect(open.querySelector(".group-caret svg")).not.toBeNull();
    // The label is a clickable toggle carrying the provider key.
    const toggle = collapsed.querySelector('button[data-action="toggle-provider-group"][data-provider="project:/Users/me/repo-a"]');
    expect(toggle).not.toBeNull();
    state.collapsedProviderGroups = new Set();
    state.threadGroupMode = "project";
  });

  it("toggles a project group's collapse state on label click and persists it", () => {
    state.collapsedProviderGroups = new Set();
    state.sessions = [
      { session_id: "s1", title: "Repo A", updated_at: "2026-06-20T01:00:00Z", message_count: 1, project_root: "/Users/me/repo-a" },
      { session_id: "s2", title: "Repo B", updated_at: "2026-06-20T02:00:00Z", message_count: 1, project_root: "/Users/me/repo-b" },
    ];
    state.threadGroupMode = "project";
    renderSidebar();
    const toggle = document.querySelector('#threadSidebar button[data-action="toggle-provider-group"][data-provider="project:/Users/me/repo-a"]');
    expect(toggle).not.toBeNull();
    toggle.click();
    expect(state.collapsedProviderGroups.has("project:/Users/me/repo-a")).toBe(true);
    expect(JSON.parse(localStorage.getItem("oxagent.collapsedGroups"))).toEqual(["project:/Users/me/repo-a"]);
    // Clicking again expands it.
    document.querySelector('#threadSidebar button[data-action="toggle-provider-group"][data-provider="project:/Users/me/repo-a"]').click();
    expect(state.collapsedProviderGroups.has("project:/Users/me/repo-a")).toBe(false);
    expect(JSON.parse(localStorage.getItem("oxagent.collapsedGroups"))).toEqual([]);
    state.threadGroupMode = "project";
  });

  it("does NOT render a Projects/Recent grouping toggle (Projects is the only mode)", () => {
    state.sessions = [{ session_id: "s1", title: "Alpha", message_count: 0, agent_id: "local" }];
    state.threadGroupMode = "project";
    renderSidebar();
    // The toggle and its action button are gone — Projects is now the only mode.
    expect(document.querySelector("#threadSidebar .group-mode-toggle")).toBeNull();
    expect(document.querySelector('#threadSidebar button[data-action="set-thread-group"]')).toBeNull();
  });

  it("groups threads by project_root when threadGroupMode is 'project'", () => {
    // Three sessions: two share one project root, one has a different root,
    // one has no root (auto-derived → "Unsorted").
    state.sessions = [
      { session_id: "s1", title: "Repo A work", updated_at: "2026-06-20T01:00:00Z", message_count: 0, agent_id: "local", project_root: "/Users/me/repo-a" },
      { session_id: "s2", title: "Repo A more", updated_at: "2026-06-21T01:00:00Z", message_count: 0, agent_id: "local", project_root: "/Users/me/repo-a" },
      { session_id: "s3", title: "Repo B work", updated_at: "2026-06-19T01:00:00Z", message_count: 0, agent_id: "cloud", project_root: "/Users/me/repo-b" },
      { session_id: "s4", title: "Auto thread", updated_at: "2026-06-22T01:00:00Z", message_count: 0, agent_id: "local" },
    ];
    state.threadGroupMode = "project";
    state.collapsedProviderGroups = new Set();
    renderSidebar();
    const groups = [...document.querySelectorAll("#threadSidebar .provider-group")];
    // Groups are keyed by the FULL project_root path (not the basename), so two
    // folders with the same basename can't collide. "Unsorted" sorts last.
    const keys = groups.map((g) => g.dataset.provider);
    expect(keys).toContain("project:/Users/me/repo-a");
    expect(keys).toContain("project:/Users/me/repo-b");
    expect(keys).toContain("project:__unsorted__");
    // repo-a holds both its sessions (s2 newest first); Unsorted holds s4.
    const repoA = groups.find((g) => g.dataset.provider === "project:/Users/me/repo-a");
    expect([...repoA.querySelectorAll(".thread-card")].map((c) => c.dataset.session)).toEqual(["s2", "s1"]);
    const unsorted = groups.find((g) => g.dataset.provider === "project:__unsorted__");
    expect([...unsorted.querySelectorAll(".thread-card")].map((c) => c.dataset.session)).toEqual(["s4"]);
    // "Unsorted" sorts last regardless of its newest session being the freshest.
    expect(keys[keys.length - 1]).toBe("project:__unsorted__");
    state.threadGroupMode = "project";
  });

  it("buckets auto-derived workspaces under one 'Default workspace' group", () => {
    // The gateway's per-title auto workspaces live directly under the
    // configured workspace (state.info.workspace) named `<slug>-<16hex>`.
    // They must share ONE bucket so plain New Threads don't each spawn a
    // `new_thread_*` group; explicit projects keep their own groups.
    state.sessions = [
      { session_id: "s1", title: "New Thread · 21:19", updated_at: "2026-06-20T01:00:00Z", message_count: 0, project_root: "/ws/new_thread_2119-23539ea75b28b15a" },
      { session_id: "s2", title: "New Thread · 21:19", updated_at: "2026-06-21T01:00:00Z", message_count: 0, project_root: "/ws/new_thread_2119-f0d262708b7ac0bd" },
      { session_id: "s3", title: "Repo work", updated_at: "2026-06-19T01:00:00Z", message_count: 0, project_root: "/Users/me/repo-a" },
    ];
    state.threadGroupMode = "project";
    state.collapsedProviderGroups = new Set();
    renderSidebar();
    const groups = [...document.querySelectorAll("#threadSidebar .provider-group")];
    const keys = groups.map((g) => g.dataset.provider);
    expect(keys).toContain("project:__default_workspace__");
    expect(keys).toContain("project:/Users/me/repo-a");
    // Both auto threads land in the single default bucket, newest first.
    const def = groups.find((g) => g.dataset.provider === "project:__default_workspace__");
    expect(def.querySelector(".provider-group-name").textContent).toBe("Default workspace");
    expect([...def.querySelectorAll(".thread-card")].map((c) => c.dataset.session)).toEqual(["s2", "s1"]);
    // The default bucket sorts by recency like any unpinned project: it holds
    // the freshest activity, so a plain New Thread surfaces at the TOP of the
    // rail instead of hiding below every real project group (forced-last was
    // the "new thread invisible" bug).
    expect(keys[0]).toBe("project:__default_workspace__");
    // Its inline "+" creates a plain thread (no folder binding), like Unsorted.
    expect(def.querySelector('button[data-action="create-session"]')).not.toBeNull();
    state.threadGroupMode = "project";
  });

  it("does NOT merge two folders that share the same basename (full-path bucketing)", () => {
    // /a/repo and /b/repo both → label "repo", but they're distinct projects
    // and must land in separate groups with separate collapse state.
    state.sessions = [
      { session_id: "s1", title: "A repo", updated_at: "2026-06-20T01:00:00Z", message_count: 0, agent_id: "local", project_root: "/a/repo" },
      { session_id: "s2", title: "B repo", updated_at: "2026-06-21T01:00:00Z", message_count: 0, agent_id: "local", project_root: "/b/repo" },
    ];
    state.threadGroupMode = "project";
    state.collapsedProviderGroups = new Set();
    renderSidebar();
    const groups = [...document.querySelectorAll("#threadSidebar .provider-group")];
    expect(groups.map((g) => g.dataset.provider)).toEqual(["project:/b/repo", "project:/a/repo"]);
    // Both display the "repo" label but carry distinct collapse keys.
    const labels = groups.map((g) => g.querySelector(".provider-group-name").textContent);
    expect(labels).toEqual(["repo", "repo"]);
    state.threadGroupMode = "project";
  });

  it("hides swarm children from the top-level list and shows a badge on the parent", () => {
    // A parent with 2 swarm children: the children must NOT appear as their own
    // thread cards (that was the "WORKTREE" slop), and the parent shows a badge
    // whose count matches. Children are hidden by default; expanding reveals
    // them inline.
    state.sessions = [
      { session_id: "parent", title: "Big Brain run", updated_at: "2026-06-22T01:00:00Z", message_count: 1, project_root: "/me/repo" },
      { session_id: "c1", title: "swarm child: or_small_grug", updated_at: "2026-06-22T01:01:00Z", message_count: 0, parent_session_id: "parent", wave_index: 1 },
      { session_id: "c2", title: "swarm child: or_small_grug", updated_at: "2026-06-22T01:02:00Z", message_count: 0, parent_session_id: "parent", wave_index: 1 },
    ];
    state.threadGroupMode = "project";
    state.collapsedProviderGroups = new Set();
    state.swarmChildrenOpen = new Set(); // children default collapsed
    renderSidebar();
    // Only the parent is a top-level thread card.
    const cards = [...document.querySelectorAll("#threadSidebar .thread-card")];
    expect(cards.map((c) => c.dataset.session)).toEqual(["parent"]);
    // The parent shows a swarm-children badge with the right count + toggle key.
    const badge = document.querySelector('#threadSidebar .swarm-children-badge[data-provider="swarm:parent"]');
    expect(badge).not.toBeNull();
    expect(badge.textContent).toContain("2 swarm children");
    // Children are NOT rendered while collapsed.
    expect(document.querySelectorAll("#threadSidebar .thread-card--child")).toHaveLength(0);
  });

  it("expands swarm children inline when the parent badge is toggled open", () => {
    state.sessions = [
      { session_id: "parent", title: "Big Brain run", updated_at: "2026-06-22T01:00:00Z", message_count: 1, project_root: "/me/repo" },
      { session_id: "c1", title: "swarm child: or_small_grug", updated_at: "2026-06-22T01:01:00Z", message_count: 0, parent_session_id: "parent", wave_index: 1 },
      { session_id: "c2", title: "swarm child: kimi_small", updated_at: "2026-06-22T01:02:00Z", message_count: 0, parent_session_id: "parent", wave_index: 2 },
    ];
    state.threadGroupMode = "project";
    state.swarmChildrenOpen = new Set(["swarm:parent"]); // badge toggled open
    state.collapsedProviderGroups = new Set();
    renderSidebar();
    const children = [...document.querySelectorAll("#threadSidebar .thread-card--child")];
    expect(children.map((c) => c.dataset.session)).toEqual(["c1", "c2"]);
    // Labels are the compact `w{wave} · child {n}` form.
    const labels = children.map((c) => c.querySelector("strong").textContent);
    expect(labels).toEqual(["w1 · child 1", "w2 · child 2"]);
  });

  it("the badge toggle writes swarmChildrenOpen, never the persisted collapse set", () => {
    state.sessions = [
      { session_id: "parent", title: "Big Brain run", updated_at: "2026-06-22T01:00:00Z", message_count: 1, project_root: "/me/repo" },
      { session_id: "c1", title: "swarm child: or_small_grug", updated_at: "2026-06-22T01:01:00Z", message_count: 0, parent_session_id: "parent", wave_index: 1 },
    ];
    state.threadGroupMode = "project";
    state.collapsedProviderGroups = new Set();
    state.swarmChildrenOpen = new Set();
    renderSidebar();
    // Default collapsed.
    expect(document.querySelectorAll("#threadSidebar .thread-card--child")).toHaveLength(0);
    document.querySelector('#threadSidebar .swarm-children-badge[data-provider="swarm:parent"]').click();
    // The toggle lands in the session-only open set — not the localStorage-
    // persisted project-collapse set.
    expect(state.swarmChildrenOpen.has("swarm:parent")).toBe(true);
    expect(state.collapsedProviderGroups.has("swarm:parent")).toBe(false);
    // requestRender is coalesced, so paint explicitly to assert the DOM
    // contract: the child row renders from the one-pass index.
    renderSidebar();
    expect(document.querySelectorAll("#threadSidebar .thread-card--child")).toHaveLength(1);
    // A second click collapses again.
    document.querySelector('#threadSidebar .swarm-children-badge[data-provider="swarm:parent"]').click();
    renderSidebar();
    expect(document.querySelectorAll("#threadSidebar .thread-card--child")).toHaveLength(0);
  });

  it("omits the wave prefix when wave_index is missing instead of printing 'w?'", () => {
    // Regression: a child with no wave_index rendered "w? · child 1", which
    // reads as a broken template. The label should just be "child N".
    state.sessions = [
      { session_id: "parent", title: "Big Brain run", updated_at: "2026-06-22T01:00:00Z", message_count: 1, project_root: "/me/repo" },
      { session_id: "c1", title: "swarm child: or_small_grug", updated_at: "2026-06-22T01:01:00Z", message_count: 0, parent_session_id: "parent" },
    ];
    state.threadGroupMode = "project";
    state.swarmChildrenOpen = new Set([`swarm:parent`]);
    renderSidebar();
    const child = document.querySelector("#threadSidebar .thread-card--child");
    expect(child).not.toBeNull();
    expect(child.querySelector("strong").textContent).toBe("child 1");
    expect(child.querySelector("strong").textContent).not.toContain("w?");
  });

  it("pins a project to the top of the list and persists the choice", () => {
    // repo-b is older than repo-a, but pinning it surfaces it first.
    state.sessions = [
      { session_id: "s1", title: "A", updated_at: "2026-06-22T01:00:00Z", message_count: 0, project_root: "/me/repo-a" },
      { session_id: "s2", title: "B", updated_at: "2026-06-20T01:00:00Z", message_count: 0, project_root: "/me/repo-b" },
    ];
    state.threadGroupMode = "project";
    state.collapsedProviderGroups = new Set();
    state.pinnedProjects = new Set(["/me/repo-b"]);
    renderSidebar();
    const keys = [...document.querySelectorAll("#threadSidebar .provider-group")].map((g) => g.dataset.provider);
    expect(keys).toEqual(["project:/me/repo-b", "project:/me/repo-a"]);
    // The pinned group carries the marker class; the unpinned one does not.
    const pinned = document.querySelector('#threadSidebar .provider-group[data-provider="project:/me/repo-b"]');
    expect(pinned.classList.contains("pinned")).toBe(true);
    // The pin toggle button reflects the state.
    const pinBtn = pinned.querySelector('button[data-action="toggle-pinned-project"]');
    expect(pinBtn).not.toBeNull();
    expect(pinBtn.dataset.projectRoot).toBe("/me/repo-b");
    expect(pinBtn.classList.contains("is-on")).toBe(true);
    // Toggling it off unpins and persists.
    pinBtn.click();
    expect(state.pinnedProjects.has("/me/repo-b")).toBe(false);
    expect(JSON.parse(localStorage.getItem("oxagent.pinnedProjects"))).toEqual([]);
    state.pinnedProjects = new Set();
  });

  it("renders a '+' new-thread-in-project button on each real project group", () => {
    state.sessions = [
      { session_id: "s1", title: "A", updated_at: "2026-06-22T01:00:00Z", message_count: 0, project_root: "/me/repo-a" },
      { session_id: "s2", title: "Unsorted", updated_at: "2026-06-22T01:00:00Z", message_count: 0 },
    ];
    state.threadGroupMode = "project";
    state.collapsedProviderGroups = new Set();
    renderSidebar();
    // Real project group carries the trimmed cluster: pin and the primary
    // "+"; the full project menu is right-click-only. Unsorted gets no
    // here-bound "+" — no real path to act on.
    const plusBtn = document.querySelector('#threadSidebar .provider-group[data-provider="project:/me/repo-a"] button[data-action="create-session-here"]');
    expect(plusBtn).not.toBeNull();
    expect(plusBtn.dataset.projectRoot).toBe("/me/repo-a");
    // No kebab anywhere: the header row is too narrow for a control one
    // right-click away.
    const kebab = document.querySelector('#threadSidebar button[data-action="open-project-menu"]');
    expect(kebab).toBeNull();
    const unsorted = document.querySelector('#threadSidebar .provider-group[data-provider="project:__unsorted__"]');
    expect(unsorted.querySelector('button[data-action="create-session-here"]')).toBeNull();
  });

  it("offers 'New thread here' when right-clicking a project group header", () => {
    state.sessions = [
      { session_id: "s1", title: "Repo A work", updated_at: "2026-06-20T01:00:00Z", message_count: 0, project_root: "/Users/me/repo-a" },
    ];
    state.threadGroupMode = "project";
    state.collapsedProviderGroups = new Set();
    renderSidebar();
    // Real project groups carry data-context="project-group" + data-project-root.
    const group = document.querySelector('#threadSidebar .provider-group[data-context="project-group"]');
    expect(group).not.toBeNull();
    expect(group.dataset.projectRoot).toBe("/Users/me/repo-a");
    // Right-clicking opens the context menu with the "New Thread here" action.
    group.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 10, clientY: 10 }));
    const menu = document.querySelector("#threadContextMenu");
    expect(menu).not.toBeNull();
    const item = menu.querySelector('button[data-action="create-session-here"]');
    expect(item).not.toBeNull();
    expect(item.dataset.projectRoot).toBe("/Users/me/repo-a");
    state.threadGroupMode = "project";
  });

  it("sidebar footer holds the tool toggles — the mark/version stay in the window footer", () => {
    renderSidebar();
    const footer = document.querySelector("#threadSidebar .sidebar-footer");
    expect(footer).not.toBeNull();
    // Terminal (+ Pair, desktop) pills; the brand mark is not duplicated.
    expect(footer.querySelector('[data-action="toggle-terminal"]')).not.toBeNull();
    expect(document.querySelector("#threadSidebar .oxagent-mark")).toBeNull();
    // Equal thirds: no spacer; the row is exactly Terminal, Pair,
    // and the Settings wrapper, wrapper LAST so its right-anchored dropdown
    // can never open off-window (F-VIS-15). CSS deals each child the same
    // flex third (styles.css `.sidebar-footer > …`).
    expect(footer.querySelector(".sidebar-footer-spacer")).toBeNull();
    const children = [...footer.children];
    expect(children.map((el) => el.tagName)).toEqual(["BUTTON", "BUTTON", "DIV"]);
    expect(children[2].classList.contains("menu-wrap--up")).toBe(true);
    expect(children[2].querySelector('[data-action="toggle-menu"]')).not.toBeNull();
  });
});

describe("renderFooter — always-visible window footer", () => {
  beforeEach(() => {
    state.error = null;
    state.info = { version: "0.2.3", workspace: "/home/dev/project" };
    state.fleet = null;
    state.providerConfig = null;
  });

  it("shows the mark, version, workspace, and a Connected chip when healthy", () => {
    renderFooter();
    const footer = document.querySelector("#appFooter");
    expect(footer.querySelector(".oxagent-mark")).not.toBeNull();
    expect(footer.textContent).toContain("v0.2.3");
    expect(footer.textContent).toContain("/home/dev/project");
    expect(footer.querySelector(".conn-chip.ok")).not.toBeNull();
    expect(footer.textContent).toContain("Connected");
    // The Connected chip names its state on hover — the Disconnected chip's
    // Pair-parity.
    expect(footer.querySelector(".conn-chip.ok").getAttribute("title")).toBe("Connected — gateway reachable");
    // The version chip discloses what it is on hover — now with
    // the build id, the skew-triage aid (an info payload without one falls
    // back to "dev").
    expect(footer.querySelector(".version").getAttribute("title")).toBe("OxAgent v0.2.3 · build dev");
  });

  it("flips to a Disconnected chip (with error tooltip) when state.error is set", () => {
    state.error = "gateway refused connection";
    renderFooter();
    const footer = document.querySelector("#appFooter");
    const chip = footer.querySelector(".conn-chip.bad");
    expect(chip).not.toBeNull();
    expect(footer.textContent).toContain("Disconnected");
    expect(chip.getAttribute("title")).toContain("gateway refused connection");
  });

  it("the Disconnected chip re-polls the gateway on click", async () => {
    state.error = "gateway refused connection";
    renderFooter();
    const chip = document.querySelector("#appFooter .conn-chip.bad");
    // It is a button, not a dead span: the title explains the click and the
    // label names the affordance.
    expect(chip.tagName).toBe("BUTTON");
    expect(chip.dataset.action).toBe("recheck-connection");
    expect(chip.getAttribute("title")).toContain("click to recheck");
    expect(chip.textContent).toContain("Recheck");
    invokeMock.mockReset();
    invokeMock.mockResolvedValue("{}");
    const { clicks } = await import("./shell.js");
    clicks["recheck-connection"]();
    // Drain refreshAll's fan-out (loadCore + loadSupporting) so no straggler
    // gateway call leaks into the next test's mock.calls, then clear ours.
    await new Promise((resolve) => setTimeout(resolve, 150));
    // refreshAll → loadCore → the info endpoint.
    expect(invokeMock.mock.calls.some(([name, opts]) => name === "gateway_request" && opts?.path === "/api/v1/info")).toBe(true);
    invokeMock.mockClear();
  });

  it("the Connected chip stays a non-interactive span", () => {
    renderFooter();
    const chip = document.querySelector("#appFooter .conn-chip.ok");
    expect(chip.tagName).toBe("SPAN");
    expect(chip.hasAttribute("data-action")).toBe(false);
  });

  it("reads as Disconnected before info has loaded", () => {
    state.info = null;
    renderFooter();
    expect(document.querySelector("#appFooter .conn-chip.bad")).not.toBeNull();
  });

  it("renders a fleet chip showing healthy/total when fleet metadata has loaded", () => {
    state.fleet = { agents: [
      { agent_id: "a1", healthy: true },
      { agent_id: "a2", healthy: true },
      { agent_id: "a3", healthy: false },
    ] };
    renderFooter();
    const chip = document.querySelector("#appFooter .fleet-chip");
    expect(chip).not.toBeNull();
    expect(chip.dataset.action).toBe("providers");
    expect(chip.textContent).toContain("2/3");
  });

  it("states the fleet ratio's meaning in the title and aria-label", () => {
    state.fleet = { agents: [
      { agent_id: "a1", healthy: true },
      { agent_id: "a2", healthy: false },
    ] };
    renderFooter();
    const chip = document.querySelector("#appFooter .fleet-chip");
    const label = "1/2 agents healthy — manage providers";
    expect(chip.getAttribute("title")).toBe(label);
    expect(chip.getAttribute("aria-label")).toBe(label);
    // The accessible name is the explanation, not the bare ratio.
    expect(chip.textContent).toContain("1/2");
  });

  it("flags fleet health with the ok/warn/bad state class (dot + ink)", () => {
    const fleet = (healthy) => ({ agents: healthy.map((h, i) => ({ agent_id: `a${i}`, healthy: h })) });
    state.fleet = fleet([true, true, true]);
    renderFooter();
    expect(document.querySelector("#appFooter .fleet-chip").classList.contains("ok")).toBe(true);
    state.fleet = fleet([true, false, true]);
    renderFooter();
    const warnChip = document.querySelector("#appFooter .fleet-chip");
    expect(warnChip.classList.contains("warn")).toBe(true);
    expect(warnChip.classList.contains("ok")).toBe(false);
    state.fleet = fleet([false, false]);
    renderFooter();
    const badChip = document.querySelector("#appFooter .fleet-chip");
    expect(badChip.classList.contains("bad")).toBe(true);
    expect(badChip.classList.contains("warn")).toBe(false);
  });

  it("hides the fleet chip before fleet metadata has loaded", () => {
    state.fleet = null;
    renderFooter();
    expect(document.querySelector("#appFooter .fleet-chip")).toBeNull();
  });
});

describe("modal as topmost layer — no jerk back to main view", () => {
  // Regression: opening a modal while an overlay (overflow menu, card menu,
  // context menu) must not let the capture-phase outside-click handler
  // treat the modal-opening click as an overlay dismiss, flipping the overlay
  // off and force a full re-render behind the modal. The native <dialog>
  // modal is the topmost layer: while one is open, outside-click dismiss
  // and Escape overlay-peeling are both suppressed.
  beforeEach(() => {
    state.menuOpen = "app-settings";
    state.cardMenu = null;
    state.contextMenu = null;
    if (modal.open) closeModal();
  });

  it("does not collapse an open overlay when a click lands while a modal is open", () => {
    showModal("<p>provider form</p>");
    expect(modal.open).toBe(true);
    // A click anywhere (here, inside the modal content) must not be treated as
    // an outside click that dismisses the app-settings menu.
    modal.querySelector("#modalContent").click();
    expect(state.menuOpen).toBe("app-settings");
    closeModal();
  });

  it("does not peel overlays on Escape while a modal is open (browser closes the modal instead)", () => {
    showModal("<p>settings</p>");
    expect(modal.open).toBe(true);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(state.menuOpen).toBe("app-settings");
    closeModal();
  });

  it("resumes normal outside-click dismiss once the modal has closed", () => {
    showModal("<p>transient</p>");
    closeModal();
    expect(modal.open).toBe(false);
    // With the modal gone, an outside click should dismiss the app-settings menu
    // again — the guard only applies while a modal is open.
    document.body.click();
    expect(state.menuOpen).toBe(false);
  });
});

describe("modal backdrop close — mousedown origin guard", () => {
  // Regression: a bare click listener on the <dialog> also fired for the
  // synthetic click a native control emits when a dropdown/datalist dismisses
  // over the dialog, closing rename/provider modals mid-edit. The close now
  // requires the press to start AND end on the backdrop.
  beforeEach(() => {
    if (modal.open) closeModal();
  });

  it("closes when a click starts and ends on the backdrop", () => {
    showModal("<p>rename</p>");
    expect(modal.open).toBe(true);
    modal.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    modal.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    expect(modal.open).toBe(false);
  });

  it("does not close when the press started inside the content (dropdown-dismiss case)", () => {
    showModal("<input id='modelField'>");
    expect(modal.open).toBe(true);
    // mousedown originates inside the content; the synthetic click targets the
    // dialog. The modal must stay open.
    modal.querySelector("#modelField").dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    modal.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    expect(modal.open).toBe(true);
    closeModal();
  });
});

describe("mutate — failures surface above an open modal", () => {
  beforeEach(() => {
    state.error = null;
    state.toasts = [];
    if (modal.open) closeModal();
  });

  it("echoes a failure as a toast when a modal is open (banner is hidden behind it)", async () => {
    showModal("<p>provider form</p>");
    expect(modal.open).toBe(true);
    const { mutate } = await import("../api.js");
    await mutate(async () => { throw new Error("boom"); });
    expect(state.error).toBe("boom");
    expect(state.toasts.some((t) => t.message === "boom" && t.type === "bad")).toBe(true);
  });

  it("does not toast when no modal is open (the center-pane banner is visible)", async () => {
    expect(modal.open).toBe(false);
    const { mutate } = await import("../api.js");
    await mutate(async () => { throw new Error("boom"); });
    expect(state.error).toBe("boom");
    expect(state.toasts.some((t) => t.message === "boom")).toBe(false);
  });
});

describe("overlay dismissal — Escape peels one layer at a time", () => {
  beforeEach(() => {
    state.menuOpen = "app-settings";
    state.cardMenu = null;
    state.contextMenu = null;
    if (modal.open) closeModal();
  });

  it("closes the app-settings menu on Escape", () => {
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(state.menuOpen).toBe(false);
  });
});

describe("overlay dismissal — outside-click closes each overlay", () => {
  beforeEach(() => {
    if (modal.open) closeModal();
  });

  it("closes the app-settings menu on an outside click", () => {
    state.menuOpen = "app-settings";
    document.body.click();
    expect(state.menuOpen).toBe(false);
  });

  it("does NOT collapse the docked sidebar on an outside click", () => {
    // The nav rail is part of the layout, not an overlay — clicking the chat
    // surface must never collapse it (only the ‹ button or ☰ strip does).
    state.sidebarOpen = true;
    document.body.click();
    expect(state.sidebarOpen).toBe(true);
  });
});

describe("agent-settings submit — projects root", () => {
  it("PATCHes the projects root and keeps the scratch workspace read-only", async () => {
    state.info = {
      workspace: "/Users/me/OxAgent/workspaces",
      projects_root: "/Users/me/Developer",
    };
    state.agentLoopSettings = { project_memory: true, repo_map: true };
    const { settingsModal } = await import("../render/providers.js");
    state.settingsTab = "advanced";
    settingsModal();
    const form = document.querySelector('#modalContent form[data-form="agent-settings"]');
    expect(form).not.toBeNull();
    // The card shows both knobs, but only the projects root is an input.
    expect(form.querySelector('[name="projects_root"]').value).toBe("/Users/me/Developer");
    expect(form.querySelector('[name="workspace"]')).toBeNull();
    expect(form.textContent).toContain("/Users/me/OxAgent/workspaces");

    form.querySelector('[name="projects_root"]').value = "/Users/me/Code";
    invokeMock.mockClear();
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    const call = invokeMock.mock.calls.find((c) => c[1]?.path === "/api/v1/agent-settings");
    expect(call).toBeTruthy();
    expect(call[1].method).toBe("PATCH");
    expect(JSON.parse(call[1].body)).toEqual({ projects_root: "/Users/me/Code" });
  });

  it("refuses a relative projects root without calling the gateway", async () => {
    state.info = { workspace: "/ws", projects_root: "/Users/me/Developer" };
    state.agentLoopSettings = { project_memory: true, repo_map: true };
    const { settingsModal } = await import("../render/providers.js");
    state.settingsTab = "advanced";
    settingsModal();
    const form = document.querySelector('#modalContent form[data-form="agent-settings"]');
    form.querySelector('[name="projects_root"]').value = "relative/projects";
    invokeMock.mockClear();
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    expect(
      invokeMock.mock.calls.filter((c) => c[1]?.path === "/api/v1/agent-settings"),
    ).toHaveLength(0);
    expect(state.toasts.some((t) => /absolute path/i.test(t.message))).toBe(true);
  });
});

describe("agent-loop-settings submit — brief budget switches", () => {
  it("renders the Brief budget card in Settings → Advanced from the payload", async () => {
    invokeMock.mockImplementation(() => new Promise(() => {}));
    document.querySelector("#modalContent").innerHTML = "";
    document.querySelector("#modal").close();
    const { settingsModal } = await import("../render/providers.js");
    state.settingsTab = "advanced";
    state.agentLoopSettings = { project_memory: true, repo_map: false, max_instruction_file_chars: 4000, instruction_budget_chars: 32000 };
    settingsModal();
    expect(document.querySelector('#modalContent form[data-form="agent-loop-settings"]')).not.toBeNull();
    // Rendered state follows the payload rather than a hardcoded default:
    // repo_map is off and both caps are populated from the gateway.
    expect(document.querySelector('[name="project_memory"]').checked).toBe(true);
    expect(document.querySelector('[name="repo_map"]').checked).toBe(false);
    expect(document.querySelector('[name="max_instruction_file_chars"]').value).toBe("4000");
    expect(document.querySelector('[name="instruction_budget_chars"]').value).toBe("32000");
    // Commit attribution renders from the payload, defaulting to the shipped
    // oxagent mode when the gateway predates the knob.
    expect(document.querySelector('[name="commit_attribution"]').value).toBe("oxagent");
    // The compaction-strategy select defaults to the shipped LLM recap and
    // retention 5 when the gateway predates the knobs.
    expect(document.querySelector('[name="compaction_strategy"]').value).toBe("llm");
    expect(document.querySelector('[name="compaction_archive_retention"]').value).toBe("5");
    state.agentLoopSettings = { project_memory: true, repo_map: false, max_instruction_file_chars: 4000, instruction_budget_chars: 32000, commit_attribution: "strip", compression_threshold: 0.9, compaction_strategy: "archive", compaction_archive_retention: 9 };
    settingsModal();
    expect(document.querySelector('[name="commit_attribution"]').value).toBe("strip");
    // The strategy select's markup carries the payload selection. The value
    // itself is asserted only for the default case above: happy-dom's parser
    // honors `selected` on the first option but not a later one, while the
    // shipped WebKit engine and morphdom patches honor both.
    const strategyOptions = document.querySelector('[name="compaction_strategy"]').options;
    expect(strategyOptions[2].value).toBe("archive");
    expect(strategyOptions[2].hasAttribute("selected")).toBe(true);
    expect(strategyOptions[0].hasAttribute("selected")).toBe(false);
    expect(document.querySelector('[name="compaction_archive_retention"]').value).toBe("9");
    // The compaction level renders from the payload, and the percent readout
    // beside the slider quotes the value the gateway would actually save.
    expect(document.querySelector('[name="compression_threshold"]').value).toBe("0.9");
    expect(document.querySelector(".loop-threshold-value").textContent).toBe("90%");
  });

  it("PATCHes both switches explicitly and both caps under their canonical keys", async () => {
    // formData() omits unchecked checkboxes entirely, so a cleared switch must
    // submit `false` explicitly — relying on the gateway default would silently
    // re-enable the knob on every unrelated edit.
    invokeMock.mockImplementation(() => new Promise(() => {}));
    document.querySelector("#modalContent").innerHTML = "";
    document.querySelector("#modal").close();
    state.settingsTab = "advanced";
    state.agentLoopSettings = { project_memory: true, repo_map: true, max_instruction_file_chars: null, instruction_budget_chars: null };
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    const form = document.querySelector('#modal form[data-form="agent-loop-settings"]');
    form.querySelector('[name="repo_map"]').checked = false;
    form.querySelector('[name="max_instruction_file_chars"]').value = "6000";
    form.querySelector('[name="instruction_budget_chars"]').value = "24000";
    form.querySelector('[name="compression_threshold"]').value = "0.9";
    form.querySelector('[name="compaction_strategy"]').value = "archive";
    form.querySelector('[name="compaction_archive_retention"]').value = "7";
    form.querySelector('[name="verification_nudge"]').value = "off";
    form.querySelector('[name="repeated_thrash_success"]').value = "on";
    invokeMock.mockClear();
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    const call = invokeMock.mock.calls.find((c) => c[1]?.path === "/api/v1/agent-loop-settings");
    expect(call).toBeTruthy();
    expect(call[1].method).toBe("PATCH");
    const body = JSON.parse(call[1].body);
    expect(body.project_memory).toBe(true);
    expect(body.repo_map).toBe(false);
    expect(body.max_instruction_file_chars).toBe(6000);
    expect(body.instruction_budget_chars).toBe(24000);
    // The compaction level is a slider, so it always submits the number it is
    // resting on — the gateway validates the same > 0..1 bound.
    expect(body.compression_threshold).toBe(0.9);
    // The strategy select and archive retention submit their canonical wire
    // values alongside every other knob the form carries.
    expect(body.compaction_strategy).toBe("archive");
    expect(body.compaction_archive_retention).toBe(7);
    // The attribution select submits its canonical wire value.
    expect(body.commit_attribution).toBe("oxagent");
    // The persona select submits its canonical wire value: "" maps to null
    // (clear), a name maps to the name string.
    expect(body.persona).toBeNull();
    // The nudge dials ride the same submit: the verification hold is a plain
    // bool, the two repeat tripwires are posture pins (null = follow posture).
    expect(body.verification_nudge).toBe(false);
    expect(body.repeated_thrash_success).toBe(true);
    expect(body.repeated_thrash_failure).toBeNull();
  });

  describe("persona pin — global, Basic tab, saves immediately", () => {
    beforeEach(() => {
      invokeMock.mockReset();
      document.querySelector("#modalContent").innerHTML = "";
      document.querySelector("#modal").close();
      state.toasts = [];
      state.settingsTab = "basic";
      state.agentLoopSettings = { project_memory: true, persona: null };
      state.personas = { personas: [{ name: "concise", source: "bundled" }, { name: "my-voice", source: "user" }] };
    });

    it("renders the persona card at the top of Basic from the payload", async () => {
      const { settingsModal } = await import("../render/providers.js");
      settingsModal();
      // FIRST card on the landing tab: the global pin is unmissable, and its
      // copy says what it pins — every session, every model.
      const cards = document.querySelectorAll("#modalContent .settings-list > *");
      expect(cards[0].textContent).toContain("Persona");
      expect(cards[0].textContent).toContain("every session and every model");
      const select = document.querySelector('[data-action="set-persona"]');
      expect(select).not.toBeNull();
      expect(select.options[1].value).toBe("concise");
      expect(select.options[1].textContent).toContain("bundled");
      expect(select.options[2].value).toBe("my-voice");
      // A configured name whose file vanished from every scope still renders,
      // marked missing, so a save never silently drops the pin. happy-dom
      // ignores `selected` on later options — assert the markup attributes.
      state.agentLoopSettings = { ...state.agentLoopSettings, persona: "ghost-persona" };
      settingsModal();
      const ghost = document.querySelector('[data-action="set-persona"]').options;
      expect(ghost[ghost.length - 1].textContent).toContain("missing");
      expect(ghost[ghost.length - 1].hasAttribute("selected")).toBe(true);
    });

    it("PATCHes only the persona key on change and toasts the pin", async () => {
      invokeMock.mockResolvedValue({ status: 200, body: '{"persona":"concise"}' });
      const { settingsModal } = await import("../render/providers.js");
      settingsModal();
      const select = document.querySelector('[data-action="set-persona"]');
      select.value = "concise";
      select.dispatchEvent(new Event("change", { bubbles: true }));
      await new Promise((r) => setTimeout(r, 10));
      const call = invokeMock.mock.calls.find((c) => c[1]?.path === "/api/v1/agent-loop-settings");
      expect(call).toBeTruthy();
      expect(call[1].method).toBe("PATCH");
      expect(JSON.parse(call[1].body)).toEqual({ persona: "concise" });
      expect(state.toasts.some((t) => /pinned/i.test(t.message))).toBe(true);
    });

    it("clears to null on No persona and blocks a hostile name with a named toast", async () => {
      invokeMock.mockResolvedValue({ status: 200, body: '{"persona":null}' });
      const { settingsModal } = await import("../render/providers.js");
      settingsModal();
      const select = document.querySelector('[data-action="set-persona"]');
      select.value = "";
      select.dispatchEvent(new Event("change", { bubbles: true }));
      await new Promise((r) => setTimeout(r, 10));
      const call = invokeMock.mock.calls.find((c) => c[1]?.path === "/api/v1/agent-loop-settings");
      expect(JSON.parse(call[1].body)).toEqual({ persona: null });

      // A hostile name never reaches the gateway: client-side named toast.
      // A select only accepts .value from an existing option, so the hostile
      // name is injected as one.
      invokeMock.mockClear();
      state.toasts = [];
      settingsModal();
      const hostile = document.querySelector('[data-action="set-persona"]');
      const option = document.createElement("option");
      option.value = "../escape";
      option.textContent = "../escape";
      hostile.appendChild(option);
      hostile.value = "../escape";
      hostile.dispatchEvent(new Event("change", { bubbles: true }));
      await new Promise((r) => setTimeout(r, 10));
      expect(
        invokeMock.mock.calls.filter(
          (c) => c[1]?.path === "/api/v1/agent-loop-settings" && c[1]?.method === "PATCH",
        ),
      ).toHaveLength(0);
      expect(state.toasts.some((t) => /safe file name/i.test(t.message))).toBe(true);
    });
  });

  it("blocks a negative instruction budget with a named toast", async () => {
    invokeMock.mockImplementation(() => new Promise(() => {}));
    document.querySelector("#modalContent").innerHTML = "";
    document.querySelector("#modal").close();
    state.toasts = [];
    state.settingsTab = "advanced";
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    const form = document.querySelector('#modal form[data-form="agent-loop-settings"]');
    form.querySelector('[name="max_instruction_file_chars"]').value = "0";
    form.querySelector('[name="instruction_budget_chars"]').value = "-5";
    invokeMock.mockClear();
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    expect(invokeMock.mock.calls.filter((c) => c[1]?.path === "/api/v1/agent-loop-settings")).toHaveLength(0);
    expect(state.toasts.some((t) => /budget/i.test(t.message))).toBe(true);
  });

  it("renders and PATCHes the dispatch-failover knobs under their canonical keys", async () => {
    invokeMock.mockImplementation(() => new Promise(() => {}));
    document.querySelector("#modalContent").innerHTML = "";
    document.querySelector("#modal").close();
    state.settingsTab = "advanced";
    // A gateway predating the knobs renders the shipped defaults rather than
    // blanks — the card must be honest about what the loop will actually do.
    state.agentLoopSettings = { project_memory: true, repo_map: true };
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    const form = document.querySelector('#modal form[data-form="agent-loop-settings"]');
    expect(form.querySelector('[name="failover_max_rounds"]').value).toBe("2");
    expect(form.querySelector('[name="failover_backoff_base_seconds"]').value).toBe("5");
    expect(form.querySelector('[name="failover_backoff_cap_seconds"]').value).toBe("60");
    form.querySelector('[name="failover_max_rounds"]').value = "3";
    form.querySelector('[name="failover_backoff_base_seconds"]').value = "10";
    form.querySelector('[name="failover_backoff_cap_seconds"]').value = "120";
    invokeMock.mockClear();
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    const call = invokeMock.mock.calls.find((c) => c[1]?.path === "/api/v1/agent-loop-settings");
    expect(call).toBeTruthy();
    expect(call[1].method).toBe("PATCH");
    const body = JSON.parse(call[1].body);
    expect(body.failover_max_rounds).toBe(3);
    expect(body.failover_backoff_base_seconds).toBe(10);
    expect(body.failover_backoff_cap_seconds).toBe(120);
  });

  it("blocks an out-of-range ladder re-walk count with a named toast", async () => {
    invokeMock.mockImplementation(() => new Promise(() => {}));
    document.querySelector("#modalContent").innerHTML = "";
    document.querySelector("#modal").close();
    state.toasts = [];
    state.settingsTab = "advanced";
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    const form = document.querySelector('#modal form[data-form="agent-loop-settings"]');
    form.querySelector('[name="failover_max_rounds"]').value = "9";
    invokeMock.mockClear();
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    expect(invokeMock.mock.calls.filter((c) => c[1]?.path === "/api/v1/agent-loop-settings")).toHaveLength(0);
    expect(state.toasts.some((t) => /re-walks/i.test(t.message))).toBe(true);
  });
});

describe("persona editor — author personas inside the desktop", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    document.querySelector("#modalContent").innerHTML = "";
    document.querySelector("#modal").close();
    state.toasts = [];
    state.settingsTab = "basic";
    state.agentLoopSettings = { project_memory: true, persona: null };
    state.personas = {
      personas: [
        { name: "concise", source: "bundled" },
        { name: "mine", source: "user" },
      ],
    };
  });

  afterEach(() => {
    // The save/delete handlers refresh the scope list asynchronously; reset
    // the mock so a trailing refresh never lands in the NEXT test's
    // mock.calls[0].
    invokeMock.mockReset();
  });

  it("opens the editor from the Persona card and lists user personas with delete", async () => {
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    expect(document.querySelector('[data-action="persona-editor"]')).not.toBeNull();
    const { clicks } = await import("./shell.js");
    clicks["persona-editor"]({});
    expect(document.querySelector('#modalContent form[data-form="persona-editor"]')).not.toBeNull();
    // User personas carry delete; bundled voices are read-only with a
    // copy-and-edit path instead.
    const deleteButton = document.querySelector('[data-action="persona-delete"][data-name="mine"]');
    expect(deleteButton).not.toBeNull();
    expect(document.querySelector('[data-action="persona-delete"][data-name="concise"]')).toBeNull();
    expect(document.querySelector('[data-action="persona-edit"][data-name="concise"]')).not.toBeNull();
  });

  it("POSTs name and content on save and refreshes the scope list", async () => {
    invokeMock.mockImplementation((cmd, opts) => {
      if (opts?.path === "/api/v1/personas" && opts?.method === "POST") {
        return Promise.resolve({ status: 201, body: '{"name":"mine","source":"user"}' });
      }
      if (opts?.path === "/api/v1/personas") {
        return Promise.resolve({ status: 200, body: '{"personas":[]}' });
      }
      return Promise.reject(new Error(`unexpected: ${opts?.path}`));
    });
    const { clicks } = await import("./shell.js");
    clicks["persona-editor"]({});
    const form = document.querySelector('#modalContent form[data-form="persona-editor"]');
    form.querySelector('[name="persona_name"]').value = "mine";
    form.querySelector('[name="persona_content"]').value = "sass rules";
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await new Promise((r) => setTimeout(r, 10));
    const post = invokeMock.mock.calls.find(
      (c) => c[1]?.path === "/api/v1/personas" && c[1]?.method === "POST",
    );
    expect(post).toBeTruthy();
    expect(JSON.parse(post[1].body)).toEqual({ name: "mine", content: "sass rules" });
    expect(state.toasts.some((t) => /saved machine-wide/i.test(t.message))).toBe(true);
  });

  it("blocks a hostile name with a named toast and no POST", async () => {
    invokeMock.mockImplementation(() => new Promise(() => {}));
    const { clicks } = await import("./shell.js");
    clicks["persona-editor"]({});
    const form = document.querySelector('#modalContent form[data-form="persona-editor"]');
    form.querySelector('[name="persona_name"]').value = "../escape";
    form.querySelector('[name="persona_content"]').value = "x";
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await new Promise((r) => setTimeout(r, 10));
    expect(invokeMock).not.toHaveBeenCalled();
    expect(state.toasts.some((t) => /letters, digits/i.test(t.message))).toBe(true);
  });

  it("DELETEs through the row button and refreshes", async () => {
    invokeMock.mockImplementation((cmd, opts) => {
      if (opts?.method === "DELETE") {
        return Promise.resolve({ status: 200, body: '{"deleted":"mine"}' });
      }
      return Promise.resolve({ status: 200, body: '{"personas":[]}' });
    });
    const { clicks } = await import("./shell.js");
    clicks["persona-delete"]({ target: { dataset: { name: "mine" } } });
    await new Promise((r) => setTimeout(r, 10));
    const del = invokeMock.mock.calls.find(
      (c) => c[1]?.path === "/api/v1/personas/mine" && c[1]?.method === "DELETE",
    );
    expect(del).toBeTruthy();
    expect(state.toasts.some((t) => /deleted persona/i.test(t.message))).toBe(true);
  });
});

describe("gateway-settings submit — provider-health field round-trips", () => {
  // Vocabulary contract: the modal
  // title must match the gear-menu item that opens it ("Gateway Settings…"),
  // so the label the user clicked doesn't vanish on open. Was "Gateway
  // Performance" — a second name for the same surface.
  it("renders inline in Settings → Advanced with the runtime heading and samples field", async () => {
    invokeMock.mockImplementation(() => new Promise(() => {}));
    document.querySelector("#modalContent").innerHTML = "";
    document.querySelector("#modal").close();
    // The Advanced tab is where the gateway runtime form now lives — enter it
    // via the settings action, then the tab switch, exactly like a user.
    const { settingsModal } = await import("../render/providers.js");
    state.gatewaySettings = { background_refresh_seconds: 60, benchmark_default_samples: 3 };
    state.settingsTab = "advanced";
    settingsModal();
    const text = document.querySelector("#modalContent").textContent;
    expect(text).toContain("Gateway runtime");
    expect(document.querySelector('#modalContent form[data-form="gateway-settings"]')).not.toBeNull();
    // benchmark_default_samples finally has a field (was REST-only).
    expect(document.querySelector('[name="benchmark_default_samples"]')).not.toBeNull();
    // The cell fan-out knob lives in the same card.
    expect(document.querySelector('[name="benchmark_cell_concurrency"]')).not.toBeNull();
  });

  // Regression: the form emits `provider_health_refresh_seconds` but the
  // handler must not read `data.provider_health_seconds` (a different key),
  // which carries NaN for the provider-health interval in the PATCH body. The
  // submitted value must reach the gateway under the canonical key.
  it("sends the entered provider-health value under provider_health_refresh_seconds", async () => {
    invokeMock.mockImplementation(() => new Promise(() => {}));
    document.querySelector("#modalContent").innerHTML = "";
    document.querySelector("#modal").close();
    // Render the Advanced tab (the gateway form's new home) so the form is in
    // the DOM. The modal render is synchronous (showModal writes innerHTML).
    state.settingsTab = "advanced";
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    const form = document.querySelector('#modal form[data-form="gateway-settings"]');
    expect(form).not.toBeNull();
    // Fill every field with a known value.
    form.querySelector('[name="background_refresh_seconds"]').value = "90";
    form.querySelector('[name="provider_health_refresh_seconds"]').value = "45";
    form.querySelector('[name="benchmark_max_concurrency"]').value = "8";
    form.querySelector('[name="benchmark_default_samples"]').value = "5";
    form.querySelector('[name="benchmark_cell_concurrency"]').value = "3";
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/gateway-settings",
      method: "PATCH",
    }));
    // The body is a JSON string — parse it and assert the provider-health value
    // landed under the canonical key (regression for the provider_health_seconds
    // vs provider_health_refresh_seconds mismatch — a mismatch sends NaN).
    const body = JSON.parse(invokeMock.mock.calls[0][1].body);
    expect(body.provider_health_refresh_seconds).toBe(45);
    expect(body.background_refresh_seconds).toBe(90);
    expect(body.benchmark_max_concurrency).toBe(8);
    expect(body.benchmark_default_samples).toBe(5);
    // Cell fan-out rides the same PATCH under its canonical key.
    expect(body.benchmark_cell_concurrency).toBe(3);
  });

  it("blocks a non-positive benchmark_max_concurrency instead of silently coercing", async () => {
    // Regression: `Number("") || 1` silently coerced an empty/0 concurrency
    // field to 1 — sinking a wrong value with no feedback. Now surfaces a
    // validation toast and does NOT call the gateway.
    invokeMock.mockImplementation(() => new Promise(() => {}));
    document.querySelector("#modalContent").innerHTML = "";
    document.querySelector("#modal").close();
    state.toasts = [];
    // Use a fresh module so `submits` reflects the current import.
    const { submits } = await import("./shell.js");
    state.settingsTab = "advanced";
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    const form = document.querySelector('#modal form[data-form="gateway-settings"]');
    form.querySelector('[name="background_refresh_seconds"]').value = "90";
    form.querySelector('[name="provider_health_refresh_seconds"]').value = "45";
    form.querySelector('[name="benchmark_max_concurrency"]').value = "";
    form.querySelector('[name="benchmark_default_samples"]').value = "3";
    // Clear prior tests' gateway calls so the assertion below sees only THIS
    // dispatch (the sibling test in this describe also PATCHes gateway-settings).
    invokeMock.mockClear();
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    // No gateway call fired — the invalid value was rejected up front.
    expect(invokeMock.mock.calls.filter((c) => c[0] === "gateway_request" && c[1]?.path === "/api/v1/gateway-settings")).toHaveLength(0);
    expect(state.toasts.some((t) => /concurrency/i.test(t.message))).toBe(true);
  });

  it("blocks a below-minimum refresh interval with a toast naming the constraint", async () => {
    // F1: the form is novalidate, so a below-minimum refresh (native min
    // constraint ignored) reaches the handler — which must reject it with a
    // named toast instead of silently PATCHing (the server clamps) or, worse,
    // silently doing nothing. Uses the minimum_refresh_seconds the settings
    // payload advertises (falls back to 5).
    invokeMock.mockImplementation(() => new Promise(() => {}));
    document.querySelector("#modalContent").innerHTML = "";
    document.querySelector("#modal").close();
    state.toasts = [];
    state.gatewaySettings = { background_refresh_seconds: 60, benchmark_default_samples: 3, minimum_refresh_seconds: 15 };
    const { submits } = await import("./shell.js");
    state.settingsTab = "advanced";
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    const form = document.querySelector('#modal form[data-form="gateway-settings"]');
    form.querySelector('[name="background_refresh_seconds"]').value = "2";
    form.querySelector('[name="provider_health_refresh_seconds"]').value = "45";
    form.querySelector('[name="benchmark_max_concurrency"]').value = "2";
    form.querySelector('[name="benchmark_default_samples"]').value = "3";
    invokeMock.mockClear();
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    expect(invokeMock.mock.calls.filter((c) => c[0] === "gateway_request" && c[1]?.path === "/api/v1/gateway-settings")).toHaveLength(0);
    expect(state.toasts.some((t) => /at least 15 seconds/.test(t.message))).toBe(true);
  });
});

describe("settings / auto-settings — close the loading stub on fetch failure", () => {
  // Regression: both modals opened a "Loading…" stub then awaited a fetch. On
  // failure they toasted/set state.error but left the bare stub modal open — a
  // header with no body and no way forward. They now close on error, mirroring
  // the session-settings pattern.
  beforeEach(() => {
    state.error = null;
    state.toasts = [];
    if (modal.open) closeModal();
    invokeMock.mockReset();
  });

  it("closes the Settings loading stub and toasts when recovery settings fail to load", async () => {
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.path === "/api/v1/recovery-settings") {
        return Promise.reject(new Error("gateway down"));
      }
      return Promise.resolve("{}");
    });
    const { clicks } = await import("./shell.js");
    clicks["settings"]({});
    // The stub opens synchronously.
    expect(modal.open).toBe(true);
    // Let the rejected fetch's .catch run.
    await vi.waitFor(() => expect(modal.open).toBe(false));
    expect(state.toasts.some((t) => /couldn't load harness settings/i.test(t.message))).toBe(true);
  });

  it("closes the Auto settings loading stub and toasts when router settings fail to load", async () => {
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.path === "/api/v1/brain-router-settings") {
        return Promise.reject(new Error("gateway down"));
      }
      return Promise.resolve("{}");
    });
    const { clicks } = await import("./shell.js");
    clicks["auto-settings"]({});
    expect(modal.open).toBe(true);
    await vi.waitFor(() => expect(modal.open).toBe(false));
    expect(state.toasts.some((t) => /couldn't load auto settings/i.test(t.message))).toBe(true);
  });
});

describe("settings — slow memory-settings still populates the retention card", () => {
  // Regression: the settings modal rendered the moment recovery-settings
  // landed, and a memory-settings response arriving later never re-rendered —
  // the Data & retention card stranded on "Loading…" even though the payload
  // was already in state (verified live: a forced tab-switch re-render
  // populated it instantly). The handler now awaits both loads before its
  // single render, so the losing side of the race still reaches the screen.
  beforeEach(() => {
    state.error = null;
    state.toasts = [];
    if (modal.open) closeModal();
    invokeMock.mockReset();
  });

  it("renders the retention knobs when memory-settings resolves after recovery-settings", async () => {
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd !== "gateway_request") return Promise.resolve("{}");
      if (opts?.path === "/api/v1/memory-settings") {
        // Deliberately the slower of the two — the losing side of the race
        // this test pins. The delay must outlast recovery-settings' microtask
        // resolution so the old code would have rendered without it.
        return new Promise((resolve) => setTimeout(() => resolve(JSON.stringify({
          database: { db_bytes: 1024, wal_bytes: 0, page_count: 0, freelist_pages: 0 },
          last_sweep: null,
          retention: { run_diagnostics_days: 30, benchmark_runs_days: 90, archived_session_days: 0, backup_files_days: 90, sweep_interval_hours: 24 },
        })), 25));
      }
      return Promise.resolve("{}");
    });
    const { clicks } = await import("./shell.js");
    clicks["settings"]({});
    expect(modal.open).toBe(true);
    await vi.waitFor(() => {
      expect(document.querySelector('#modalContent form[data-form="memory-retention"] input[name="run_diagnostics_days"]')).not.toBeNull();
    });
    // The arrived payload is on screen — not the pre-data stub.
    expect(document.querySelector('#modalContent input[name="run_diagnostics_days"]').value).toBe("30");
    expect(document.querySelector("#modalContent").textContent).not.toContain("Loading…");
  });
});

describe("rebuild-gateway — terminal event doesn't re-lock the modal", () => {
  // Regression: channel.onmessage unconditionally called updateRebuildModal(lines)
  // after the finished/error branch, clobbering the "done"/"failed" status back
  // to "building" and re-disabling the Close button on finish. The build appeared
  // to succeed then immediately re-locked itself.
  beforeEach(() => {
    if (modal.open) closeModal();
    invokeMock.mockReset();
  });

  it("leaves the modal in 'done' state (Close enabled) after a successful build", async () => {
    let channel;
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "rebuild_gateway") {
        channel = opts?.onEvent;
        return new Promise(() => {}); // never resolves; events drive the modal
      }
      return Promise.resolve("{}");
    });
    const { clicks } = await import("./shell.js");
    clicks["rebuild-gateway"]();
    // Emit some output then the terminal event.
    channel.onmessage?.({ type: "output", text: "Compiling oxagent…" });
    channel.onmessage?.({ type: "finished", success: true, code: 0 });
    // The modal must show the success pill and an enabled Close button.
    const content = document.querySelector("#modalContent").textContent;
    expect(content).toMatch(/done/i);
    // The footer Close button (not the modalHead × which is also data-action=
    // close-modal). Target the foot's button explicitly.
    const closeBtn = document.querySelector('#modalContent .modal-foot button[data-action="close-modal"]');
    expect(closeBtn).not.toBeNull();
    expect(closeBtn.disabled).toBe(false);
    expect(closeBtn.textContent).toMatch(/close/i);
  });

  it("leaves the modal in 'failed' state after a failed build", async () => {
    let channel;
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "rebuild_gateway") {
        channel = opts?.onEvent;
        return new Promise(() => {});
      }
      return Promise.resolve("{}");
    });
    const { clicks } = await import("./shell.js");
    clicks["rebuild-gateway"]();
    channel.onmessage?.({ type: "output", text: "error[E0308]: mismatched types" });
    channel.onmessage?.({ type: "finished", success: false, code: 1 });
    const content = document.querySelector("#modalContent").textContent;
    expect(content).toMatch(/failed/i);
    expect(content).not.toMatch(/rebuilding/i);
  });

  it("uses modalHead so the dialog has an accessible name (#modalTitle)", async () => {
    let channel;
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "rebuild_gateway") { channel = opts?.onEvent; return new Promise(() => {}); }
      return Promise.resolve("{}");
    });
    const { clicks } = await import("./shell.js");
    clicks["rebuild-gateway"]();
    // The dialog's aria-labelledby (set in index.html) points at #modalTitle,
    // which modalHead emits. The hand-rolled <h3> didn't carry that id.
    const title = document.querySelector("#modalContent #modalTitle");
    expect(title).not.toBeNull();
    expect(title.textContent).toBe("Rebuild Gateway");
  });
});

describe("pivot-ask — 'Ask about this' pre-fills the composer", () => {
  beforeEach(() => {
    state.pivot = {
      groupBy: "model",
      metric: "pass_rate",
      filters: { status: "failed" },
    };
    state.drafts = {};
    state.selectedSessionId = "s1";
    state.centerTab = "analytics";
  });

  it("writes a natural-language question into the active session's draft and switches to chat", async () => {
    const { clicks } = await import("./shell.js");
    clicks["pivot-ask"]({});
    expect(state.drafts["s1"]).toContain("grouped by model (pass_rate)");
    expect(state.drafts["s1"]).toContain("filtered by status=failed");
    expect(state.centerTab).toBe("chat");
  });
});

describe("center-tab — warns when a run is live and the chat pane is left", () => {
  beforeEach(() => {
    state.centerTab = "chat";
    state.selectedSessionId = "s1";
    state.streaming = null;
    state.oxloop = null;
    state.swarm = null;
    state.router = null;
    state.toasts = [];
  });

  it("toasts when leaving chat while a swarm is running", async () => {
    state.swarm = { sessionId: "s1", status: "running" };
    const { clicks } = await import("./shell.js");
    clicks["center-tab"]({ target: { dataset: { tab: "analytics" } } });
    expect(state.centerTab).toBe("analytics");
    expect(state.toasts.some((t) => /still active/i.test(t.message))).toBe(true);
  });

  it("does not toast on a normal tab switch from an idle session", async () => {
    const { clicks } = await import("./shell.js");
    clicks["center-tab"]({ target: { dataset: { tab: "analytics" } } });
    expect(state.centerTab).toBe("analytics");
    expect(state.toasts.some((t) => /still active/i.test(t.message))).toBe(false);
  });

  it("does not toast when switching between non-chat tabs", async () => {
    state.centerTab = "analytics";
    state.streaming = { sessionId: "s1", status: "streaming", content: "" };
    const { clicks } = await import("./shell.js");
    clicks["center-tab"]({ target: { dataset: { tab: "benchmarks" } } });
    expect(state.toasts.some((t) => /still active/i.test(t.message))).toBe(false);
  });

  it("re-reads the run window when the Benchmarks tab is entered", async () => {
    // The Benchmarks tab is a live read of the run list: a run launched
    // beside the app must appear without the operator switching tabs. The
    // re-read also arms the benchmark poll — the poll arms itself from the
    // loaded runs, so a tab that never refreshed could never discover the
    // run that would have armed it.
    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ benchmarks: [], runs: [], has_runs: [] }) });
    const { clicks } = await import("./shell.js");
    clicks["center-tab"]({ target: { dataset: { tab: "benchmarks" } } });
    await new Promise((resolve) => setTimeout(resolve, 0));
    const paths = invokeMock.mock.calls.map(([, opts]) => opts?.path || "");
    expect(paths.some((p) => p.includes("/api/v1/benchmark-results"))).toBe(true);
  });
});

describe("settings modal — theme/density segments stay in sync", () => {
  beforeEach(() => {
    state.theme = "dark";
    state.density = "terminal";
    state.recoverySettings = null;
    if (modal.open) closeModal();
  });

  it("flips the theme segment highlight in the open modal on click", async () => {
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    expect(document.querySelector(".theme-segment .active")?.dataset.theme).toBe("dark");
    const { clicks } = await import("./shell.js");
    clicks["set-theme"]({ target: { dataset: { theme: "light" } } });
    expect(state.theme).toBe("light");
    // The modal stays open with its highlight flipped in place — the app is
    // light and the Light button reads as selected.
    expect(document.querySelector(".theme-segment .active")?.dataset.theme).toBe("light");
  });

  it("toggles the rich-blur preference and persists it (F-DP-31)", async () => {
    const { applyBlurHeavy } = await import("../state/core.js");
    applyBlurHeavy(false);
    // The card re-tiered to Advanced: the jargon knob
    // lives one tab flip deep now.
    state.settingsTab = "advanced";
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    expect(document.querySelector('[data-action="set-blur-heavy"].active')?.dataset.blurHeavy).toBe("0");
    const { clicks } = await import("./shell.js");
    clicks["set-blur-heavy"]();
    expect(state.blurHeavy).toBe(true);
    expect(localStorage.getItem("oxagent.blurHeavy")).toBe("1");
    expect(document.documentElement.dataset.blurHeavy).toBe("1");
    // The modal re-rendered with Rich selected.
    expect(document.querySelector('[data-action="set-blur-heavy"].active')?.dataset.blurHeavy).toBe("1");
    // The tab persists across tests in this file — leave it where the rest
    // of the describe expects it (Basic).
    state.settingsTab = "basic";
  });

  it("flips the density segment when Chat style changes", async () => {
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    expect(document.querySelector(".density-segment .active")?.dataset.density).toBe("terminal");
    const { clicks } = await import("./shell.js");
    clicks["set-density"]({ target: { dataset: { density: "classic" } } });
    expect(state.density).toBe("classic");
    expect(document.querySelector(".density-segment .active")?.dataset.density).toBe("classic");
  });

  it("carries no Interface level card — the Simple/Advanced split is gone", async () => {
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    // One calm composer for everyone: the level segment, its handler, and the
    // state slot are all gone (power lives one popover deeper instead).
    const content = document.querySelector("#modalContent").textContent;
    expect(content).not.toContain("Interface level");
    expect(document.querySelector(".ui-level-segment")).toBeNull();
    const { clicks } = await import("./shell.js");
    expect(clicks["set-ui-level"]).toBeUndefined();
    expect(state.uiLevel).toBeUndefined();
    // The remaining Basic cards still render — the tab was not gutted.
    // (Rich blur, Verbose tool rows, Group tool rows, Canvas panel, and
    // Progress HUD re-tiered to Advanced — settings-ux -4 and 8.)
    for (const label of ["Appearance", "Accent color", "Code theme", "Chat style", "Animations"]) {
      expect(content).toContain(label);
    }
  });

  it("flips the code-theme chip and stamps the picker's choice", async () => {
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    expect(document.querySelector('.code-theme-chip[aria-pressed="true"]')?.dataset.codeTheme).toBe("oxagent");
    const { clicks } = await import("./shell.js");
    clicks["set-code-theme"]({ target: { dataset: { codeTheme: "dracula" } } });
    expect(state.codeTheme).toBe("dracula");
    expect(localStorage.getItem("oxagent.codeTheme")).toBe("dracula");
    expect(document.documentElement.dataset.codeTheme).toBe("dracula");
    // The open modal's chip highlight flipped in place (no focus-stealing
    // re-render) — the Dracula chip reads as selected.
    expect(document.querySelector('.code-theme-chip[aria-pressed="true"]')?.dataset.codeTheme).toBe("dracula");
  });

  it("flips the canvas-panel segment and closes an open dock on disable", async () => {
    // The card re-tiered to Advanced.
    state.settingsTab = "advanced";
    const { settingsModal } = await import("../render/providers.js");
    settingsModal();
    const content = document.querySelector("#modalContent").textContent;
    expect(content).toContain("Canvas panel");
    expect(document.querySelector(".canvas-segment .active")?.dataset.enabled).toBe("on");
    const { clicks } = await import("./shell.js");
    clicks["set-canvas-enabled"]({ target: { dataset: { enabled: "off" } } });
    expect(state.canvasEnabled).toBe(false);
    expect(localStorage.getItem("oxagent.canvas")).toBe("off");
    expect(document.querySelector(".canvas-segment .active")?.dataset.enabled).toBe("off");
    // A dock that was open when the operator disabled the panel closes.
    state.sidePanel.open = true;
    state.sidePanel.tabs = [{ id: "canvas", type: "canvas" }];
    state.sidePanel.activeTabId = "canvas";
    clicks["set-canvas-enabled"]({ target: { dataset: { enabled: "off" } } });
    expect(state.sidePanel.tabs.length).toBe(0);
    clicks["set-canvas-enabled"]({ target: { dataset: { enabled: "on" } } });
    expect(state.canvasEnabled).toBe(true);
    expect(localStorage.getItem("oxagent.canvas")).toBe("on");
    // The tab persists across tests in this file — leave it where the rest
    // of the describe expects it (Basic).
    state.settingsTab = "basic";
  });
});

describe("modal save — double-submit latch", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    if (modal.open) closeModal();
  });

  it("fires a single PATCH when the same form submits twice in flight", async () => {
    // Hold the first gateway response open so a second submit hits the latch.
    invokeMock.mockImplementation(() => new Promise((resolve) => setTimeout(() => resolve({ status: 200, body: "{}" }), 30)));
    document.querySelector("#modalContent").innerHTML = `
      <form data-form="rename-session">
        <input name="title" value="Renamed">
        <input name="session_id" value="s1">
        <button type="submit">Save</button>
      </form>`;
    modal.showModal();
    const form = document.querySelector("#modalContent form");
    // Enter / double-click before the first round-trip settles.
    form.requestSubmit();
    form.requestSubmit();
    await new Promise((resolve) => setTimeout(resolve, 80));
    const patches = invokeMock.mock.calls.filter(([, opts]) => opts?.path === "/api/v1/sessions/s1" && opts?.method === "PATCH");
    expect(patches.length).toBe(1);
  });
});

describe("set-session-setting — validates number bounds before PATCHing", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    if (modal.open) closeModal();
    state.selectedSessionId = "s1";
    state.sessionSettings = null;
    state.toasts = [];
  });

  it("rejects a temperature above 2.0 with a toast and does not PATCH", async () => {
    invokeMock.mockResolvedValue({ status: 200, body: "{}" });
    const { clicks } = await import("./shell.js");
    clicks["set-session-setting"]({ target: { dataset: { field: "temperature", input: "number" }, value: "50" } });
    expect(invokeMock).not.toHaveBeenCalled();
    expect(state.toasts.some((t) => /temperature must be/i.test(t.message))).toBe(true);
  });

  it("rejects a negative max_history_window", async () => {
    invokeMock.mockResolvedValue({ status: 200, body: "{}" });
    const { clicks } = await import("./shell.js");
    clicks["set-session-setting"]({ target: { dataset: { field: "max_history_window", input: "number" }, value: "-3" } });
    expect(invokeMock).not.toHaveBeenCalled();
    expect(state.toasts.some((t) => /must be/i.test(t.message))).toBe(true);
  });

  it("PATCHes an in-bounds temperature", async () => {
    invokeMock.mockResolvedValue({ status: 200, body: '{"temperature":0.7}' });
    const { clicks } = await import("./shell.js");
    clicks["set-session-setting"]({ target: { dataset: { field: "temperature", input: "number" }, value: "0.7" } });
    await new Promise((r) => setTimeout(r, 10));
    expect(invokeMock).toHaveBeenCalled();
  });

  it("restores focus to the just-changed control after the save re-render", async () => {
    // The save re-renders the whole modal (showModal), replacing every control
    // — without a restore, focus falls to <body>, forcing keyboard users to re-click
    // before chaining the next setting.
    invokeMock.mockResolvedValue({ status: 200, body: '{"temperature":0.7}' });
    state.sessionSettings = { temperature: { value: null, default: 0.7 } };
    const { clicks } = await import("./shell.js");
    const { sessionSettingsModal } = await import("../render/session-settings.js");
    showModal(sessionSettingsModal());
    const input = document.querySelector('input[data-field="temperature"]');
    input.focus();
    clicks["set-session-setting"]({ target: { dataset: { field: "temperature", input: "number" }, value: "0.7" } });
    await new Promise((r) => setTimeout(r, 10));
    const fresh = document.querySelector('input[data-field="temperature"]');
    expect(fresh).not.toBeNull();
    expect(document.activeElement).toBe(fresh);
  });
});

describe("session-settings selects — dispatch on change, not click", () => {
  // Regression: approval-policy / sandbox-mode / recovery selects carried
  // data-action + data-input="select" but only the number branch of the change
  // handler dispatched set-session-setting, and the click dispatcher fired the
  // handler on open (PATCHing the old value + re-rendering mid-interaction).
  // Selects must commit on `change` and be ignored on click.
  beforeEach(() => {
    invokeMock.mockReset();
    if (modal.open) closeModal();
    state.selectedSessionId = "s1";
    state.sessionSettings = {};
    state.toasts = [];
    document.querySelector("#modalContent").innerHTML = "";
  });

  it("does not dispatch set-session-setting on a click inside a select", () => {
    // A click is the user opening the dropdown — must NOT PATCH.
    const select = document.createElement("select");
    select.dataset.action = "set-session-setting";
    select.dataset.field = "approval_policy";
    select.dataset.input = "select";
    select.innerHTML = '<option value="">Default</option><option value="unattended">Unattended</option>';
    document.body.append(select);
    // Focus it as if the user clicked to open.
    select.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("dispatches set-session-setting on a select change (approval policy commits)", async () => {
    invokeMock.mockResolvedValue({ status: 200, body: '{"approval_policy":"unattended"}' });
    const select = document.createElement("select");
    select.dataset.action = "set-session-setting";
    select.dataset.field = "approval_policy";
    select.dataset.input = "select";
    select.innerHTML = '<option value="">Default</option><option value="unattended">Unattended</option>';
    select.value = "unattended";
    document.body.append(select);
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await new Promise((r) => setTimeout(r, 10));
    // The change routed set-session-setting → PATCH fired with the new value.
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: expect.stringContaining("/api/v1/sessions/"),
    }));
  });
});

describe("pivot-drill — rotates groupBy so the drilled group breaks down", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    // The real pivot filter shape (from state/core.js) — setPivotFilter only
    // writes keys that already exist on the filters object.
    state.pivot = { groupBy: "model", metric: "failure_count", filters: { benchmarkId: null, targetAgent: null, status: null, model: null, provider: null }, data: null, error: null, loading: false, chartType: "bar" };
  });

  it("sets the filter AND rotates groupBy to task when drilling from model", async () => {
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ rows: [], group_by: "task", metric: "failure_count" }) });
    const { clicks } = await import("./shell.js");
    clicks["pivot-drill"]({ target: { dataset: { key: "model", value: "alpha" } } });
    // The filter narrows to alpha…
    expect(state.pivot.filters.model).toBe("alpha");
    // …and groupBy rotates so the table shows alpha's task breakdown, not a
    // single "alpha" row (which would read as broken).
    expect(state.pivot.groupBy).toBe("task");
  });

  it("rotates to task when drilling from a non-task dimension (benchmark)", async () => {
    state.pivot.groupBy = "benchmark";
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ rows: [], group_by: "task", metric: "failure_count" }) });
    const { clicks } = await import("./shell.js");
    clicks["pivot-drill"]({ target: { dataset: { key: "benchmarkId", value: "oxmark-14" } } });
    expect(state.pivot.filters.benchmarkId).toBe("oxmark-14");
    expect(state.pivot.groupBy).toBe("task");
  });
});

describe("project sidebar — 30-thread cap with show-more", () => {
  beforeEach(() => {
    state.sidebarThreadCapsOpen = new Set();
    state.threadGroupMode = "project";
    // Earlier tests leave centerTab on analytics/benchmarks and may leave the
    // sidebar in explorer mode; threads only render on the chat tab.
    state.centerTab = "chat";
    state.sidebarMode = "threads";
    state.loading = false;
    state.search = "";
    // 35 sessions in one project: 3 shown by default, 32 hidden behind the
    // View more toggle. Count badge must be honest (35), not the truncated 3.
    state.sessions = Array.from({ length: 35 }, (_, i) => ({
      session_id: `s${i}`,
      title: `Thread ${i}`,
      updated_at: `2026-06-${String(20 - Math.floor(i / 10)).padStart(2, "0")}T0${i % 10}:00:00Z`,
      message_count: 1,
      project_root: "/Users/me/repo-a",
    }));
  });

  it("shows a header chip naming the hidden count and an honest count when a group exceeds the cap", () => {
    renderSidebar();
    const group = document.querySelector('#threadSidebar .provider-group[data-provider="project:/Users/me/repo-a"]');
    // Honest count: 35, not the 3 on screen.
    expect(group.querySelector(".provider-group-label small").textContent).toBe("35");
    // 3 cards + a header chip.
    expect(group.querySelectorAll(".thread-card").length).toBe(3);
    expect(group.querySelector(".rail-cap-toggle").textContent).toBe("+32 more");
  });

  it("reveals all threads after toggling the header chip, and offers a way back", () => {
    renderSidebar();
    const group = document.querySelector('#threadSidebar .provider-group[data-provider="project:/Users/me/repo-a"]');
    group.querySelector('button[data-action="toggle-sidebar-thread-cap"]').click();
    // The action flips the cap-tracking set then defers full re-render via rAF;
    // flush it like the first test does.
    renderSidebar();
    const group2 = document.querySelector('#threadSidebar .provider-group[data-provider="project:/Users/me/repo-a"]');
    expect(group2.querySelectorAll(".thread-card").length).toBe(35);
    // The way back to the compact view stays reachable — an expanded group has
    // nothing hidden, so this chip must not be gated on the hidden count.
    const chip = group2.querySelector(".rail-cap-toggle");
    expect(chip).not.toBeNull();
    expect(chip.getAttribute("aria-pressed")).toBe("true");
  });
});

describe("overflow menus — WAI-ARIA keyboard pattern", () => {
  // The gear/header/card overflow menus implement the same keyboard contract
  // as the thread context menu (#322): focus moves into the menu on open,
  // ArrowDown/ArrowUp navigate between items (wrapping), and keyboard closes
  // return focus to the trigger. The toggle actions call render() through the
  // registered callback — register a mini render (as main.js does) so the
  // menu DOM follows the state in these tests.
  beforeEach(() => {
    invokeMock.mockReset();
    state.centerTab = "chat";
    state.menuOpen = false;
    state.cardMenu = null;
    state.contextMenu = null;
    state.selectedSessionId = "s1";
    setRenderCallback(() => { renderSidebar(); renderChat(); });
    // Earlier suites leave their modals and DOM behind — close any modal and
    // render a clean closed state so the triggers exist for the click to open.
    if (modal.open) closeModal();
    renderSidebar();
    renderChat();
  });
  afterEach(() => {
    setRenderCallback(null);
  });

  it("moves focus into the gear menu on open", () => {
    const trigger = document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]');
    trigger.click();
    expect(state.menuOpen).toBe("app-settings");
    const first = document.querySelector(".overflow-menu [data-menu-item]");
    expect(document.activeElement).toBe(first);
  });

  it("navigates items with ArrowDown/ArrowUp and wraps at the ends", () => {
    document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]').click();
    const items = [...document.querySelectorAll(".overflow-menu [data-menu-item]")];
    expect(items.length).toBeGreaterThan(1);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    expect(document.activeElement).toBe(items[1]);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
    expect(document.activeElement).toBe(items[0]);
    // Wrap: ArrowUp from the first item lands on the last.
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
    expect(document.activeElement).toBe(items.at(-1));
  });

  it("restores focus to the trigger on Escape close", () => {
    const trigger = document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]');
    trigger.click();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(state.menuOpen).toBe(false);
    expect(document.activeElement).toBe(trigger);
  });

  it("restores focus to the trigger after picking an item", () => {
    const trigger = document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]');
    trigger.click();
    const first = document.querySelector(".overflow-menu [data-menu-item]");
    first.click(); // Settings… — opens the modal, focus moves into it
    expect(state.menuOpen).toBe(false);
    expect(document.querySelector("dialog[open]")).not.toBeNull();
  });

  it("paints the menu away when an item opens a modal (no ghost behind the dialog)", () => {
    // A modal-opening handler never renders the shell itself, so clearing
    // menuOpen alone left the menu painted under the dialog's scrim until some
    // Unrelated render happened.
    const trigger = document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]');
    trigger.click();
    expect(document.querySelector(".overflow-menu[data-menu]")).not.toBeNull();
    const settings = [...document.querySelectorAll(".overflow-menu [data-menu-item]")]
      .find((el) => el.dataset.action === "settings");
    settings.click();
    expect(state.menuOpen).toBe(false);
    expect(document.querySelector("dialog[open]")).not.toBeNull();
    // Gone from the DOM even though the handler never rendered.
    expect(document.querySelector(".overflow-menu[data-menu]")).toBeNull();
  });

  it("opens the app-settings menu with the menu/menuitem roles and first-item focus", () => {
    const trigger = document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]');
    trigger.click();
    expect(state.menuOpen).toBe("app-settings");
    const first = document.querySelector(".overflow-menu [data-menu-item]");
    expect(document.activeElement).toBe(first);
    expect(first.getAttribute("role")).toBe("menuitem");
    expect(first.closest(".overflow-menu").getAttribute("role")).toBe("menu");
  });
});

describe("git-bootstrap — the swarm workspace fix", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.selectedSessionId = "s1";
    state.workspaceGit = { sessionId: "s1", isRepo: false, checked: true };
    state.toasts = [];
    if (modal.open) modal.close();
    document.querySelector("#modalContent").innerHTML = "";
  });

  it("initializes the workspace repo through the gateway route and re-arms readiness", async () => {
    invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", initialized: true }));
    const { clicks } = await import("./swarm.js");
    clicks["git-bootstrap"]();
    // The confirm modal explains the baseline commit before it fires.
    expect(document.querySelector("#modalContent").textContent).toContain("Initialize Git in this workspace?");
    const onConfirm = popPendingConfirm();
    expect(onConfirm).toBeTruthy();
    onConfirm();
    // The mutate(work, refresh) chain is two awaits deep — wait for the
    // refresh side effect rather than counting microtasks.
    await vi.waitFor(() => expect(state.workspaceGit).toEqual({ sessionId: "s1", isRepo: true, checked: true }));
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(call).toBeTruthy();
    expect(call[1].path).toBe("/api/v1/sessions/s1/git-bootstrap");
    expect(call[1].method).toBe("POST");
  });
});

describe("refreshWorkspaceGitState — the probe's 404-vs-failure semantics", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.selectedSessionId = "s1";
    state.workspaceGit = null;
  });

  it("treats the gateway's 404 as 'no repository' — the hint's signal", async () => {
    // The git-status route 404s exactly when the workspace isn't a repo.
    invokeMock.mockResolvedValue({ status: 404, body: JSON.stringify({ error: "git status unavailable for /ws: no repo" }) });
    const { refreshWorkspaceGitState } = await import("../api.js");
    expect(await refreshWorkspaceGitState()).toBe(false);
    expect(state.workspaceGit).toEqual({ sessionId: "s1", isRepo: false, checked: true });
  });

  it("records a repository on 200", async () => {
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ is_clean: true, dirty_files: [], head: "abc", branch: "main" }) });
    const { refreshWorkspaceGitState } = await import("../api.js");
    expect(await refreshWorkspaceGitState()).toBe(true);
    expect(state.workspaceGit).toEqual({ sessionId: "s1", isRepo: true, checked: true });
  });

  it("leaves the workspace unprobed on a network failure — never a false hint", async () => {
    // A gateway outage must NOT show the "Initialize Git…" hint: the state is
    // Unknown, not "no repository" (the #482 family —).
    invokeMock.mockRejectedValue(new Error("fetch failed"));
    const { refreshWorkspaceGitState } = await import("../api.js");
    expect(await refreshWorkspaceGitState()).toBeNull();
    expect(state.workspaceGit).toBeNull();
  });

  it("keeps a previous probe on a transient failure instead of erasing it", async () => {
    state.workspaceGit = { sessionId: "s1", isRepo: true, checked: true };
    invokeMock.mockRejectedValue(new Error("fetch failed"));
    const { refreshWorkspaceGitState } = await import("../api.js");
    await refreshWorkspaceGitState();
    expect(state.workspaceGit).toEqual({ sessionId: "s1", isRepo: true, checked: true });
  });

  it("requests a render when the probe changes the cache — the hint appears on its own", async () => {
    // The probe resolves AFTER the arming render, and the heartbeat only runs
    // during an active swarm — without requestRender the "Initialize Git…"
    // hint would wait for an unrelated render. Assert the render callback
    // fires when the cache changes.
    const { setRenderCallback } = await import("../state.js");
    const { refreshWorkspaceGitState } = await import("../api.js");
    let renders = 0;
    const previous = setRenderCallback(() => { renders += 1; });
    try {
      invokeMock.mockResolvedValue({ status: 404, body: JSON.stringify({ error: "git status unavailable" }) });
      await refreshWorkspaceGitState();
      expect(renders).toBe(1);
      renders = 0;
      invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ is_clean: true }) });
      await refreshWorkspaceGitState();
      expect(renders).toBe(1);
      // A failure leaves the cache alone — no render, no false hint.
      renders = 0;
      invokeMock.mockRejectedValue(new Error("fetch failed"));
      await refreshWorkspaceGitState();
      expect(renders).toBe(0);
    } finally {
      setRenderCallback(previous);
    }
  });
});

describe("thread-menu drill-downs open their modal", () => {
  // A menu row whose handler calls a render function that was never imported
  // fails as an uncaught ReferenceError inside the delegated click listener —
  // Visually a dead menu item with no error surface (visual-audit
  // the Export Thread… row did exactly this). Drive the registered action and
  // assert its modal actually landed.
  function clickAction(name) {
    const btn = document.createElement("button");
    btn.dataset.action = name;
    btn.dataset.session = "s1";
    document.body.appendChild(btn);
    btn.click();
    btn.remove();
  }

  beforeEach(() => {
    state.selectedSessionId = "s1";
    state.sessions = [{ session_id: "s1", title: "T", message_count: 1 }];
    if (modal.open) modal.close();
    document.querySelector("#modalContent").innerHTML = "";
  });

  it("open-export-modal opens the Export Thread modal", () => {
    clickAction("open-export-modal");
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle")?.textContent).toBe("Export Thread");
  });

  it("open-more-tools opens the More Tools modal", () => {
    clickAction("open-more-tools");
    expect(modal.open).toBe(true);
    expect(document.querySelector("#modalTitle")?.textContent).toBe("More Tools");
  });
});
