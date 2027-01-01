// Menu-consistency contract: the thread
// surfaces — the rail card kebab and the right-click context menu — render the
// SAME item list (threadMenuItems), so the two surfaces can't drift. The union
// means delete is reachable from the kebab and checkpoints/project-memory/
// skills from the context menu. The chat header carries no thread menu (the
// header-calm contract keeps it chrome-free); these pins keep the two sidebar
// surfaces honest.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../test/_harness.js";
import { appSettingsMenu, moreToolsModal, exportModal, benchmarkRunMenuItems, benchmarkDefinitionMenuItems, skillMenuItems, threadMenuItems, flattenMenuItems, renderContextMenu } from "./_internal.js";
import { setRenderCallback } from "../state.js";
import { renderSidebar } from "./nav.js";
import { runCardActions } from "./benchmarks/lab-panel.js";
import { definitionCardActions } from "./benchmarks/definition.js";
import { skillCardActions } from "./skills.js";
import { CUSTOM_ACCENT_VAR_NAMES } from "../lib/accent-family.js";
import "../actions.js"; // wires the contextmenu listener

const isVendoredDir = (dir) => /(?:^|[\\/])lib$/.test(dir);
const relFromSrc = (path) => path.replace(/\\/g, "/").replace(/^.*?\/src\//, "");

// The thread-action set both surfaces must agree on.
const THREAD_ACTIONS = new Set([
  "rename-session",
  "copy-session-id",
  "archive-session",
  "fork-session",
  "workspace",
  "session-settings",
  "clear-conversation",
  // The transfer group collapsed behind one drill-down: the raw
  // export/copy actions live in exportModal, not the shared menus.
  "open-export-modal",
  "open-more-tools",
  "delete-session",
]);

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T", message_count: 1 }];
  state.selectedSessionId = "s1";
  state.menuOpen = null;
  state.cardMenu = null;
  state.contextMenu = null;
  // The tests drive the connected DOM, so route renders through the real
  // context-menu renderer like main.js does for the app. Running the close
  // path clears the renderer's module-level trigger mirror too — every test
  // then opens fresh (focus-into-menu fires on the first render of an open).
  setRenderCallback(() => renderContextMenu());
  renderContextMenu();
  document.querySelector("#threadContextMenu")?.remove();
});

// The flattened union — the parity contract's enumerate. Every leaf of every
// fold-out group is reachable from both surfaces and from this list.
function flattenedThreadActions() {
  return flattenMenuItems(threadMenuItems("s1")).map((i) => i.action);
}

// Folds render closed, so a fresh open SHOWS the top level and hides its
// leaves; the leaves stay in the DOM either way — the enumerate above and the
// DOM-scan assertions both read the full set.

// Opens the rail card kebab's floating menu (the SAME shared thread item list
// the header's old ⋯ kebab rendered) and returns its action ids.
function cardKebabActions() {
  renderSidebar();
  const btn = document.querySelector('.thread-card[data-session="s1"] .thread-card-kebab [data-action="open-thread-menu"]');
  expect(btn, "rail card kebab missing").not.toBeNull();
  btn.click();
  const menu = document.querySelector("#threadContextMenu");
  expect(menu, "kebab floating menu did not open").not.toBeNull();
  return [...menu.querySelectorAll('[role="menuitem"][data-action]')].map((b) => b.dataset.action);
}

function closeCardKebabMenu() {
  state.cardMenu = null;
  state.contextMenu = null;
  document.querySelector("#threadContextMenu")?.remove();
}

function contextMenuActions() {
  const card = document.createElement("div");
  card.dataset.context = "thread";
  card.dataset.session = "s1";
  document.body.appendChild(card);
  card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 10, detail: 1 }));
  card.remove();
  const menu = document.querySelector("#threadContextMenu");
  return [...menu.querySelectorAll('[role="menuitem"][data-action]')].map((b) => b.dataset.action);
}

// Opens the real right-click menu for an arbitrary card kind and returns the
// action ids. `ds` keys become data-* attributes on the card.
function openContextMenu(kind, ds) {
  const card = document.createElement("div");
  Object.assign(card.dataset, { context: kind, ...ds });
  document.body.appendChild(card);
  card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 10, detail: 1 }));
  card.remove();
  const menu = document.querySelector("#threadContextMenu");
  return [...menu.querySelectorAll('[role="menuitem"][data-action]')].map((b) => b.dataset.action);
}

// Opens the thread right-click menu on s1 and returns the menu element.
function openFlatMenu() {
  const card = document.createElement("div");
  card.dataset.context = "thread";
  card.dataset.session = "s1";
  document.body.appendChild(card);
  card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 10, detail: 1 }));
  card.remove();
  return document.querySelector("#threadContextMenu");
}

describe("kebab ↔ context menu consistency", () => {
  it("exposes the same thread-action set on both surfaces", () => {
    const kebab = new Set(cardKebabActions());
    closeCardKebabMenu();
    const ctx = new Set(contextMenuActions());
    const expected = flattenedThreadActions();
    // The union is complete, and every union member renders on both surfaces.
    expect([...THREAD_ACTIONS].every((a) => expected.includes(a))).toBe(true);
    expect(expected.every((a) => kebab.has(a))).toBe(true);
    expect(expected.every((a) => ctx.has(a))).toBe(true);
    // Nothing renders on only one surface.
    expect(expected.filter((a) => !kebab.has(a))).toEqual([]);
    expect(expected.filter((a) => !ctx.has(a))).toEqual([]);
  });

  it("delete is a danger item in the kebab too", () => {
    cardKebabActions();
    const del = document.querySelector('#threadContextMenu [data-action="delete-session"]');
    expect(del).not.toBeNull();
    expect(del.classList.contains("danger")).toBe(true);
    closeCardKebabMenu();
  });

  it("the kebab's delete carries the session so the handler works", () => {
    cardKebabActions();
    const del = document.querySelector('#threadContextMenu [data-action="delete-session"]');
    expect(del.dataset.session).toBe("s1");
    closeCardKebabMenu();
  });

  it("Clear Conversation… carries the ellipsis and the session", () => {
    // The /clear slash command's desktop sibling: a dialog-opening item, so
    // it follows the ellipsis convention; the dataset round-trips the session.
    cardKebabActions();
    const clear = document.querySelector('#threadContextMenu [data-action="clear-conversation"]');
    expect(clear).not.toBeNull();
    expect(clear.textContent).toBe("Clear Conversation…");
    expect(clear.dataset.session).toBe("s1");
    closeCardKebabMenu();
  });

  it("Consults… carries the ellipsis and the session in the More-tools modal", () => {
    // The /consult slash + `sessions consults` CLI parity: a dialog-opening
    // item, so it follows the ellipsis convention; the dataset round-trips
    moreToolsModal("s1");
    const consults = document.querySelector("#modalContent").querySelector('.tool-list-btn[data-action="consults"]');
    expect(consults).not.toBeNull();
    expect(consults.textContent).toBe("Consults…");
    expect(consults.dataset.session).toBe("s1");
  });
});

describe("More tools drill-down", () => {
  // The operator long tail (workspace history, automation reads, review
  // surfaces) lives behind the thread menu's single "More tools…" item; the
  // drill-down modal keeps every action reachable with its session binding.
  it("the thread menu carries exactly one More tools… item with the session", () => {
    const more = flattenedThreadActions().filter((a) => a === "open-more-tools");
    expect(more.length).toBe(1);
    const leaf = flattenMenuItems(threadMenuItems("s1")).find((i) => i.action === "open-more-tools");
    expect(leaf.dataset.session).toBe("s1");
  });

  it("the modal lists the operator tail: Consults, Scheduled Tasks, Inbox, Checkpoints…", () => {
    moreToolsModal("s1");
    const modal = document.querySelector("#modalContent");
    expect(modal).toBeTruthy();
    const buttons = [...modal.querySelectorAll(".tool-list-btn")].map((b) => b.dataset.action);
    // Workspace history + automation reads + review surfaces, all bound to
    // the session the menu was opened on.
    for (const action of ["checkpoints", "project-memory", "undo-last-edit", "diff-last-edit", "consults", "scheduled-tasks", "inbox", "open-guidance-modal", "open-feedback-modal", "open-approved-prefixes"]) {
      expect(buttons, action).toContain(action);
    }
    for (const button of modal.querySelectorAll(".tool-list-btn")) {
      expect(button.dataset.session).toBe("s1");
    }
    // Skills stays a gear-level identity surface, not a per-thread tool.
    expect(buttons).not.toContain("show-skills");
  });
});

describe("export drill-down", () => {
  // The old Transfer & Export group — JSON export and the two markdown forms
  // — collapsed into ONE menu row whose modal carries the forms. The handlers
  // are unchanged; only the surface moved, so the pin is: one menu entry,
  // zero raw export rows in the shared menus, modal bound to the session.
  // Copy Session ID is the exception the operator asked back out: it is a
  // top-level thread-menu row again (and exportModal keeps its own copy row
  // for the export flow).
  it("the thread menu carries exactly one Export Thread… item and no raw export rows", () => {
    const actions = flattenedThreadActions();
    expect(actions.filter((a) => a === "open-export-modal").length).toBe(1);
    for (const gone of ["export-session", "export-thread-markdown", "copy-transcript-markdown"]) {
      expect(actions, gone).not.toContain(gone);
    }
    const leaf = flattenMenuItems(threadMenuItems("s1")).find((i) => i.action === "open-export-modal");
    expect(leaf.label).toBe("Export Thread…");
    expect(leaf.dataset.session).toBe("s1");
  });

  it("Copy Session ID is a top-level row on both surfaces", () => {
    const actions = flattenedThreadActions();
    expect(actions.filter((a) => a === "copy-session-id").length).toBe(1);
    const leaf = flattenMenuItems(threadMenuItems("s1")).find((i) => i.action === "copy-session-id");
    expect(leaf.label).toBe("Copy Session ID");
    expect(leaf.dataset.session).toBe("s1");
    // Not a fold: the whole point of the ask was one obvious click.
    const menu = openFlatMenu();
    expect(menu.querySelector(':scope > button[data-action="copy-session-id"]')).not.toBeNull();
    state.contextMenu = null;
    renderContextMenu();
  });

  it("the export modal carries the four transfer actions bound to the session", () => {
    exportModal("s1");
    const modal = document.querySelector("#modalContent");
    expect(modal).toBeTruthy();
    const buttons = [...modal.querySelectorAll(".tool-list-btn")].map((b) => b.dataset.action);
    for (const action of ["export-thread-markdown", "copy-transcript-markdown", "export-session", "copy-session-id"]) {
      expect(buttons, action).toContain(action);
    }
    for (const button of modal.querySelectorAll(".tool-list-btn")) {
      expect(button.dataset.session).toBe("s1");
    }
  });

  it("Full Access and System Prompt… are unconditional menu rows", () => {
    // The interface-level split is gone: the thread tree renders every leaf at
    // the single level, so the danger composition and the operator long-tail
    // ops must not disappear behind any level gate.
    state.uiLevel = "simple";
    const simple = flattenedThreadActions();
    expect(simple).toContain("full-access");
    expect(simple).toContain("open-system-prompt-modal");
    // Compaction is not a menu row: the context window's "Compact now" is the
    // desktop door, beside the pressure reading that motivates it.
    expect(simple).not.toContain("compact-session");
    state.uiLevel = "advanced";
    const advanced = flattenedThreadActions();
    expect(advanced).toContain("full-access");
    expect(advanced).toContain("open-system-prompt-modal");
    expect(advanced).not.toContain("compact-session");
    state.uiLevel = "simple";
  });
});

describe("thread menu fold-outs", () => {
  // The shared thread tree sections ("Conversation", "Workspace & Access",
  // "Transfer & Tools") render as CLICK-OPEN fold-outs: the frequent actions
  // stay top-level and the long tail reads as labeled rows instead of a flat
  // wall. The fold opens on click — never hover, which clipped and trapped
  // the expanded card menu inside the scrolling thread list — and every leaf
  // stays in the DOM while folded, so the parity enumerate is unchanged. The
  // summary is exempt from the click-anywhere-closes-menu dismissal (opening
  // a fold is not a pick); a leaf click still dismisses.
  function freshContextMenu() {
    openFlatMenu();
    return [...document.querySelector("#threadContextMenu").querySelectorAll('[role="menuitem"][data-action]')].map((b) => b.dataset.action);
  }

  function visibleMenuItems(menu) {
    return [...menu.querySelectorAll('[data-menu-item], [role="menuitem"]')].filter((el) => {
      const fold = el.closest("details.menu-group");
      return !fold || fold.open;
    });
  }

  it("frequent actions stay top-level; the long tail folds behind labeled groups", () => {
    const menu = openFlatMenu();
    const top = [...menu.querySelectorAll(":scope > button[role='menuitem']")].map((b) => b.dataset.action);
    for (const action of ["rename-session", "copy-session-id", "fork-session", "archive-session", "delete-session"]) {
      expect(top, action).toContain(action);
    }
    // Delete closes the visible list.
    expect(top[top.length - 1]).toBe("delete-session");
    const folds = [...menu.querySelectorAll("details.menu-group > summary")].map((s) => s.querySelector(".menu-group-name").textContent);
    expect(folds).toEqual(["Conversation", "Workspace & Access", "Transfer & Tools"]);
    // Folds ship closed: the fresh menu is the short form.
    expect([...menu.querySelectorAll("details.menu-group")].every((d) => !d.open)).toBe(true);
    state.contextMenu = null;
    renderContextMenu();
  });

  it("every action stays in the DOM from every surface (parity enumerate unchanged)", () => {
    const ctxActions = freshContextMenu();
    expect(ctxActions).toEqual(flattenedThreadActions());
    const kebabActionIds = cardKebabActions();
    closeCardKebabMenu();
    expect(kebabActionIds).toEqual(flattenedThreadActions());
    const ctx = new Set(contextMenuActions());
    expect(flattenedThreadActions().every((a) => ctx.has(a))).toBe(true);
  });

  it("clicking a fold summary opens it without dismissing the menu", () => {
    const menu = openFlatMenu();
    const fold = menu.querySelector("details.menu-group");
    const summary = fold.querySelector("summary[data-menu-group]");
    summary.click();
    expect(fold.open).toBe(true);
    // The menu is still open — the summary is a disclosure, not a pick.
    expect(state.contextMenu).not.toBeNull();
    expect(document.querySelector("#threadContextMenu")).toBe(menu);
    state.contextMenu = null;
    renderContextMenu();
  });

  it("ArrowDown walks the visible scan only — folded leaves stay out until the fold opens", () => {
    freshContextMenu();
    const menu = document.querySelector("#threadContextMenu");
    // The open pass focuses the first item.
    const first = menu.querySelector("button");
    expect(document.activeElement).toBe(first);
    const walkIsUniqueAndComplete = () => {
      const count = visibleMenuItems(menu).length;
      const seen = [document.activeElement];
      for (let i = 1; i < count; i += 1) {
        document.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
        seen.push(document.activeElement);
      }
      expect(seen.length).toBe(new Set(seen).size);
      expect(seen.length).toBe(count);
    };
    // Closed folds: top-level rows + the three summaries, no hidden leaves.
    walkIsUniqueAndComplete();
    // Open one fold: its leaves join the walk.
    menu.querySelectorAll("details.menu-group")[0].open = true;
    walkIsUniqueAndComplete();
    state.contextMenu = null;
    renderContextMenu();
  });
});

describe("gear settings menu vocabulary", () => {
  // Ellipsis convention: every gear
  // item that opens a modal ends in "…". The one exception is About (macOS
  // convention — About panels are not dialogs).
  it("every dialog-opening item carries the ellipsis", () => {
    state.menuOpen = "app-settings";
    const node = parse(appSettingsMenu());
    const items = [...node.querySelectorAll('[data-menu-item]')];
    const dialogOpeners = items.filter((b) => b.dataset.action !== "about");
    expect(dialogOpeners.length).toBeGreaterThan(3);
    for (const item of dialogOpeners) {
      expect(item.textContent.endsWith("…"), item.dataset.action).toBe(true);
    }
  });

  it("gear keeps one route per control — Settings Basic cards leave the gear (second slim)", () => {
    state.menuOpen = "app-settings";
    const node = parse(appSettingsMenu());
    // Theme, Pair with Phone, and Updates render as Settings → Basic cards,
    // so the gear carries no second copy of them; operator surfaces (Auto,
    // Swarm, archive, gateway runtime) stay under Settings → Advanced.
    for (const action of [
      "toggle-theme", "pair-phone", "check-for-updates",
      "gateway-settings", "auto-settings", "swarm-settings", "show-archive",
    ]) {
      expect(node.querySelector(`[data-menu-item][data-action="${action}"]`), action).toBeNull();
    }
    const actions = [...node.querySelectorAll("[data-menu-item]")].map((b) => b.dataset.action);
    expect(actions[0]).toBe("settings");
    for (const action of ["settings", "providers", "show-skills", "about"]) {
      expect(actions, action).toContain(action);
    }
  });
});

describe("one noun for the Skills view", () => {
  // The Skills surface is named "Agent Skills" (view heading + gear menu).
  // The chat kebab and the thread context menu must use the same noun —
  // "Skills…" was a second name for the same view (follow-up to
  // Menu→surface contract).
  it("the gear calls it 'Agent Skills…' and the thread surfaces leave it to the gear", () => {
    state.menuOpen = "app-settings";
    const gearNode = parse(appSettingsMenu());
    const gear = gearNode.querySelector('[data-menu-item][data-action="show-skills"]');
    expect(gear.textContent).toBe("Agent Skills…");
    // The context menu renders the shared item list — skills is absent there
    // (gear-only identity surface).
    const card = document.createElement("div");
    card.dataset.context = "thread";
    card.dataset.session = "s1";
    document.body.appendChild(card);
    card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 10, detail: 1 }));
    card.remove();
    const ctx = document.querySelector('#threadContextMenu [data-action="show-skills"]');
    expect(ctx).toBeNull();
    state.contextMenu = null;
    document.querySelector("#threadContextMenu")?.remove();
  });
});

describe("project-group context menu", () => {
  // Projects are grouping concepts, so their menu is frontend-only: New Thread
  // here, Pin/Unpin, Show in Finder on the root path, and Collapse/Expand —
  // mirroring the group-header buttons so the two surfaces can't drift.
  function openProjectMenu(projectRoot) {
    const card = document.createElement("div");
    card.dataset.context = "project-group";
    card.dataset.projectRoot = projectRoot;
    document.body.appendChild(card);
    card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 10, detail: 1 }));
    card.remove();
    const menu = document.querySelector("#threadContextMenu");
    return [...menu.querySelectorAll('[role="menuitem"][data-action]')].map((b) => ({
      action: b.dataset.action,
      label: b.textContent.trim(),
      projectRoot: b.dataset.projectRoot ?? null,
      path: b.dataset.path ?? null,
      provider: b.dataset.provider ?? null,
    }));
  }

  function setProjectFlags({ pinned = false, collapsed = false } = {}) {
    state.pinnedProjects = new Set(pinned ? ["/repo"] : []);
    state.collapsedProviderGroups = new Set(collapsed ? ["project:/repo"] : []);
  }

  it("offers the project actions with their datasets (cycle: project right-click)", () => {
    setProjectFlags();
    const items = openProjectMenu("/repo");
    expect(items.map((i) => i.action)).toEqual([
      "create-session-here",
      "toggle-pinned-project",
      "reveal-workspace",
      "toggle-provider-group",
    ]);
    const [create, pin, reveal, collapse] = items;
    expect(create.label).toBe("New Thread here");
    expect(create.projectRoot).toBe("/repo");
    expect(pin.label).toBe("Pin Project");
    expect(pin.projectRoot).toBe("/repo");
    expect(reveal.label).toBe("Show in Finder…");
    expect(reveal.path).toBe("/repo");
    expect(collapse.label).toBe("Collapse Project");
    expect(collapse.provider).toBe("project:/repo");
    state.contextMenu = null;
    renderContextMenu();
  });

  it("labels flip with the pinned/collapsed state (mirroring the header buttons)", () => {
    setProjectFlags({ pinned: true, collapsed: true });
    const items = openProjectMenu("/repo");
    const pin = items.find((i) => i.action === "toggle-pinned-project");
    const collapse = items.find((i) => i.action === "toggle-provider-group");
    expect(pin.label).toBe("Unpin Project");
    expect(collapse.label).toBe("Expand Project");
    state.contextMenu = null;
    renderContextMenu();
  });

  it("declines a group without a root path (Unsorted / Default workspace)", () => {
    setProjectFlags();
    const card = document.createElement("div");
    card.dataset.context = "project-group";
    document.body.appendChild(card);
    card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 10, detail: 1 }));
    card.remove();
    expect(document.querySelector("#threadContextMenu")).toBeNull();
  });
});

describe("benchmark card menus (run + definition)", () => {
  // The D9 pattern in the benchmark domain: the card kebab and the
  // right-click context menu render the SAME shared item lists
  // (benchmarkRunMenuItems / benchmarkDefinitionMenuItems). The kebab hides
  // the item its primary button covers (View Scorecard / Run), so the
  // contract is: kebab ∪ primary == context menu, exactly.
  const run = { run_id: "r1", name: "run", status: "completed" };
  const benchmark = { benchmark_id: "b1", name: "def", task_count: 1, runs: [] };

  function kebabActions(fn, key) {
    state.cardMenu = key;
    const node = parse(fn());
    state.cardMenu = null;
    const primary = node.querySelector('.run-actions > [data-action]')?.dataset.action;
    const menu = [...node.querySelectorAll('[data-menu-item][data-action]')].map((b) => b.dataset.action);
    return [...new Set([primary, ...menu])].filter(Boolean);
  }

  it("run kebab ∪ primary matches the context menu", () => {
    state.benchmarkResults = { runs: [run] };
    state.hiddenBenchmarkRunIds = new Set();
    state.comparisonRunIds = [];
    const kebab = kebabActions(() => runCardActions(run), "run:r1");
    const ctx = openContextMenu("benchmark-run", { run: "r1" });
    expect([...ctx].sort()).toEqual([...kebab].sort());
    // The union is exactly the shared list.
    expect(ctx).toEqual(benchmarkRunMenuItems("r1").filter((i) => i !== "hr").map((i) => i.action));
    state.contextMenu = null;
    document.querySelector("#threadContextMenu")?.remove();
  });

  it("definition kebab ∪ primary matches the context menu", () => {
    state.benchmarks = [{ benchmark_id: "b1", name: "def", task_count: 1, runs: [] }];
    const kebab = kebabActions(() => definitionCardActions(benchmark, false), "def:b1");
    const ctx = openContextMenu("benchmark-definition", { benchmark: "b1" });
    expect([...ctx].sort()).toEqual([...kebab].sort());
    expect(ctx).toEqual(benchmarkDefinitionMenuItems(benchmark).filter((i) => i !== "hr").map((i) => i.action));
    state.contextMenu = null;
    document.querySelector("#threadContextMenu")?.remove();
  });
});

describe("skill card menus (workspace + bundled scopes)", () => {
  // The D9 pattern, skill domain: the kebab and the context menu
  // render the ONE shared scope-aware list (skillMenuItems). Only
  // workspace-scope skills offer Edit/Delete — bundled/user copies are
  // toggle-only — so right-click on a bundled card shows View only, exactly
  // like the card.
  function skillKebabActions(skill) {
    state.cardMenu = `skill:${skill.scope || "workspace"}:${skill.name}`;
    const node = parse(skillCardActions(skill));
    state.cardMenu = null;
    const primary = node.querySelector('.run-actions > [data-action]')?.dataset.action;
    const menu = [...node.querySelectorAll('[data-menu-item][data-action]')].map((b) => b.dataset.action);
    return [...new Set([primary, ...menu])].filter(Boolean);
  }

  it("workspace-scope: kebab ∪ primary matches the context menu (View/Edit/Delete)", () => {
    const skill = { name: "my-skill", scope: "workspace" };
    const kebab = skillKebabActions(skill);
    const ctx = openContextMenu("skill", { skill: "my-skill", scope: "workspace" });
    expect([...ctx].sort()).toEqual([...kebab].sort());
    expect(ctx).toEqual(["show-skill", "edit-skill", "delete-skill"]);
    state.contextMenu = null;
    document.querySelector("#threadContextMenu")?.remove();
  });

  it("bundled scope: the context menu offers View only, like the card", () => {
    const skill = { name: "bundled-skill", scope: "bundled" };
    const kebab = skillKebabActions(skill);
    expect(kebab).toEqual(["show-skill"]);
    const ctx = openContextMenu("skill", { skill: "bundled-skill", scope: "bundled" });
    expect(ctx).toEqual(["show-skill"]);
    state.contextMenu = null;
    document.querySelector("#threadContextMenu")?.remove();
  });
});

describe("card kebab tooltip parity", () => {
  // The run/definition/skill card kebabs are the same component family — all
  // three must describe their menu in the tooltip ("More — …"), not the
  // Generic "More actions".
  it("run, definition, and skill kebabs all describe their actions", () => {
    state.cardMenu = "run:r1";
    const runNode = parse(runCardActions({ run_id: "r1", status: "completed" }));
    state.cardMenu = "def:b1";
    const defNode = parse(definitionCardActions({ benchmark_id: "b1" }, false));
    state.cardMenu = "skill:workspace:tool";
    const skillNode = parse(skillCardActions({ name: "tool", scope: "workspace" }));
    for (const node of [runNode, defNode, skillNode]) {
      const title = node.querySelector('.run-actions [data-action="toggle-card-menu"]').title;
      expect(title.startsWith("More — "), title).toBe(true);
      expect(title).not.toBe("More actions");
    }
    state.cardMenu = null;
  });
});

describe("rail thread-card kebab", () => {
  // Rename/archive/delete were right-click-only on rail cards — invisible to
  // anyone who doesn't know the convention. The kebab opens the SAME shared
  // item list as the right-click menu (threadMenuItems) as the FIXED floating
  // context menu anchored at the button — never clipped by the thread list's
  // scroll bounds.
  it("the kebab opens the floating menu with exactly the shared thread item list", () => {
    renderSidebar();
    const card = document.querySelector('.thread-card[data-session="s1"]');
    expect(card).not.toBeNull();
    const btn = card.querySelector('.thread-card-kebab [data-action="open-thread-menu"]');
    expect(btn).not.toBeNull();
    btn.click();
    const menu = document.querySelector("#threadContextMenu");
    expect(menu).not.toBeNull();
    const kebabActions = [...menu.querySelectorAll('[role="menuitem"][data-action]')].map((b) => b.dataset.action);
    expect(kebabActions).toEqual(flattenedThreadActions());
    // The floating menu is a viewport-level overlay, not an in-list dropdown —
    // the "can't scroll past it" clipping bug cannot recur.
    expect(menu.classList.contains("context-menu")).toBe(true);
    // And the right-click context menu agrees (the no-drift contract).
    const ctx = new Set(contextMenuActions());
    expect(kebabActions.every((a) => ctx.has(a))).toBe(true);
    state.cardMenu = null;
    state.contextMenu = null;
    document.querySelector("#threadContextMenu")?.remove();
  });

  it("clicking the kebab again toggles the floating menu closed", () => {
    renderSidebar();
    const btn = document.querySelector('.thread-card[data-session="s1"] .thread-card-kebab [data-action="open-thread-menu"]');
    btn.click();
    expect(document.querySelector("#threadContextMenu")).not.toBeNull();
    btn.click();
    expect(document.querySelector("#threadContextMenu")).toBeNull();
  });

  it("the kebab button is keyboard-reachable and describes its actions", () => {
    renderSidebar();
    const card = document.querySelector('.thread-card[data-session="s1"]');
    const btn = card.querySelector('.thread-card-kebab [data-action="open-thread-menu"]');
    expect(btn).not.toBeNull();
    expect(btn.getAttribute("aria-label")).toBe("More actions");
    expect(btn.getAttribute("aria-haspopup")).toBe("menu");
    expect(btn.title.startsWith("More — ")).toBe(true);
  });

  it("swarm-child and search-hit cards get the same kebab", () => {
    // Swarm children: a parent session with children renders child rows.
    state.sessions = [
      { session_id: "s1", title: "T", message_count: 1, parent_session_id: null },
      { session_id: "c1", title: "swarm child: specialist", message_count: 1, parent_session_id: "s1" },
    ];
    // Children default collapsed — open them so the kebab row is reachable.
    if (!state.swarmChildrenOpen) state.swarmChildrenOpen = new Set();
    state.swarmChildrenOpen.add("swarm:s1");
    renderSidebar();
    const child = document.querySelector('.thread-card--child[data-session="c1"]');
    expect(child).not.toBeNull();
    expect(child.querySelector('.thread-card-kebab [data-action="open-thread-menu"]')).not.toBeNull();
    // Message-search hits render the same card shape with the kebab.
    state.messageHits = [{ session_id: "h1", title: "Hit", snippet: "needle", role: "user" }];
    state.search = "needle";
    state.messageSearchQuery = "needle";
    renderSidebar();
    const hit = document.querySelector('.thread-card[data-session="h1"]');
    expect(hit).not.toBeNull();
    expect(hit.querySelector('.thread-card-kebab [data-action="open-thread-menu"]')).not.toBeNull();
    state.messageHits = [];
    state.search = "";
    state.messageSearchQuery = "";
    state.cardMenu = null;
  });
});

// CSS regression pin: the kebab dropdown must stack ABOVE the canvas viewport
// host (inline z-index 90/91+ from positionCanvasHost) and the ≤880px
// inspector overlay (z-index 80) — a menu that opens under an opaque pane
// reads as a dead "…" button. Modals (9999) stay
// above the menu.
describe("overflow menu stacking", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8").replace(/\r\n/g, "\n");

  it("documents the full-screen compare stage above modal overlays", () => {
    const stage = css.match(/\n\.compare-stage \{([^}]*)\}/)?.[1];
    const tier = Number(stage?.match(/z-index:\s*(\d+)/)?.[1]);
    expect(tier).toBeGreaterThan(9999);
    expect(css.split("*/", 1)[0]).toContain(`${tier} Full-screen compare stage`);
  });

  it("stacks .overflow-menu above the canvas viewport host and inspector overlay", () => {
    const rule = css.match(/\n\.overflow-menu \{([^}]*)\}/);
    expect(rule, ".overflow-menu rule exists").not.toBeNull();
    const z = Number((rule[1].match(/z-index:\s*(\d+)/) || [])[1]);
    expect(z).toBeGreaterThan(90);
    expect(z).toBeLessThan(9999);
  });

  // (UI/UX audit, L1): the approval floater gates agent work — a
  // pending approval hidden under any overlay reads as an agent stuck
  // forever. At ≤880px the inspector pane is a fixed overlay at z-80
  // spanning min(420px, 92vw) from the right, and the composer-centered
  // floater (z-50) landed underneath it: invisible and unclickable. It must
  // clear every overlay AND menu tier (the kebab sits at 120) while staying
  // below modals.
  describe("approval floater stacking", () => {
    for (const [selector, reason] of [
      [".approval-floater-stack", "the stack positions the cards"],
      [".approval-floater", "the standalone card rule"],
    ]) {
      it(`stacks ${selector} above overlays and menus (${reason})`, () => {
        const rule = css.match(new RegExp(`\\n${selector.replace(/[-.]/g, "\\$&")} \\{([^}]*)\\}`));
        expect(rule, `${selector} rule exists`).not.toBeNull();
        const z = Number((rule[1].match(/z-index:\s*(\d+)/) || [])[1]);
        expect(z).toBeGreaterThan(120);
        expect(z).toBeLessThan(9999);
      });
    }
  });

  // (UI/UX audit, L6): the Advanced composer footer carries ~10
  // controls; flex doesn't wrap by default, so at a narrow center pane (the
  // 1120px minimum window with both dock columns open leaves ~400px) the
  // mid-run buttons clipped off the right edge — Queue/Steer/Stop unreachable
  // exactly when a run was live.
  it("wraps the composer footer instead of clipping its action cluster", () => {
    const rule = css.match(/\n\.composer-footer \{ flex-wrap: wrap; \}/);
    expect(rule, ".composer-footer must declare flex-wrap: wrap").not.toBeNull();
  });

  // (UI/UX audit, L5): every keyboard-focusable custom widget
  // ([data-action] + tabindex="0", activated by the Enter/Space handler in
  // actions.js) must show a visible focus indicator — the pivot-drill row,
  // swarm child head, and thread-card fork already did; the spark bars,
  // explorer rows, and scorecard copy blocks were silent focus sinks.
  describe("custom widget focus indicators", () => {
    for (const selector of [
      ".spark-bar:focus-visible",
      ".explorer-row:focus-visible",
      ".task-result.is-expandable .task-result-copy:focus-visible",
    ]) {
      it(`styles ${selector}`, () => {
        const pattern = new RegExp(`\\n${selector.replace(/[.:[\]()]/g, "\\$&").replace(/\s+/g, "\\s+")}\\s*{[^}]*outline`);
        expect(css.match(pattern), `${selector} must carry an outline`).not.toBeNull();
      });
    }
  });
});

// (UI/UX audit, L5 — hover-disclosure lens): controls dimmed to
// opacity 0/0.4 until their row is hovered stay in the tab order, so each
// needs a :focus-within/:focus-visible companion or a keyboard user tabs to
// an invisible control. The three disclosure families are pinned; the
// display-toggle hover trap (a :hover rule that sets display/visibility,
// removing the control from the tab order until hovered) must not appear.
describe("hover-disclosure keyboard paths", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8").replace(/\r\n/g, "\n");

  it("keeps the thread-card kebab lit on keyboard focus", () => {
    expect(css.match(/\n\.thread-card-kebab:focus-within \.icon \{[^}]*opacity: 1;[^}]*\}/),
      ".thread-card-kebab:focus-within .icon must restore opacity").not.toBeNull();
  });

  it("keeps provider-group actions lit on keyboard focus", () => {
    expect(css.match(/\n\.provider-group-head:focus-within \.provider-group-actions \{[^}]*opacity: 1;[^}]*\}/),
      ".provider-group-head:focus-within companion must exist").not.toBeNull();
  });

  it("keeps the message edit button visible on focus-visible", () => {
    expect(css.match(/\n\.message:hover \.message-edit-btn, \.message-edit-btn:focus-visible \{ opacity: 1; \}/),
      "message-edit-btn focus-visible companion must exist").not.toBeNull();
  });

  it("keeps the bubble copy glyph reachable on hover, keyboard focus, and touch", () => {
    // The glyph answers the operator's "I have to drag-select a bubble" — it
    // is useless if it only appears under a mouse, so all three states are
    // pinned: the bubble hover, the keyboard focus ring, the acknowledged
    // state (which must stay visible while the check is showing), and the
    // touch override for inputs that can never hover.
    expect(css.match(/\n\.message:hover \.message-copy-btn, \.message-copy-btn:focus-visible, \.message-copy-btn\.copied \{ opacity: 1; \}/),
      "message-copy-btn hover/focus/copied companion must exist").not.toBeNull();
    expect(css.match(/@media \(hover: none\) \{\n  \.message-copy-btn \{ opacity: 1; \}/),
      "message-copy-btn touch override must exist").not.toBeNull();
  });

  it("no :hover rule toggles display or visibility (the tab-order trap)", () => {
    const offenders = [...css.matchAll(/[^{}]*:hover[^{}]*\{[^{}]*\}/g)]
      .filter((m) => /\b(?:display|visibility)\s*:(?!| none)/.test(m[0].replace(/:hover/g, "")))
      .filter((m) => /[{;]\s*(display|visibility)\s*:/.test(m[0]));
    expect(offenders.map((m) => m[0].slice(0, 80))).toEqual([]);
  });
});

// (UI/UX audit, L5): the two focus-visible rules that lacked pins —
// the pivot drill rows and the swarm child-expansion head — plus the global
// Enter/Space activation path in actions.js that gives every
// role="button" tabindex="0" widget native-button keyboard parity.
describe("role=button widget keyboard parity", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8").replace(/\r\n/g, "\n");
  const actions = readFileSync(join(__dirname, "../actions.js"), "utf8");

  it("keeps the pivot-drill row focus outline", () => {
    expect(css.match(/\n\.explorer-table tr\[data-action="pivot-drill"\]:focus-visible \{[^}]*outline/)).not.toBeNull();
  });

  it("keeps the swarm child-expansion head focus outline", () => {
    expect(css.match(/\n\.swarm-child-head\[role="button"\]:focus-visible \{[^}]*outline/)).not.toBeNull();
  });

  it("synthesizes click activation on Enter/Space for tabindex-0 data-action targets", () => {
    expect(actions).toMatch(/if \(\(event\.key === "Enter" \|\| event\.key === " "\)[^}]*target\.closest\("\[data-action\]"\)[^}]*target\.click\(\)/s);
  });
});

// Stylesheet token hygiene. Every hex literal outside the token
// definitions must sit in a sanctioned context:
//   - the light-theme block (redefining palette tokens)
//   - a var(--token, #fallback)
//   - a syntax-highlighting or ANSI 16-color palette (fixed semantics)
// - the white-on-accent / white-surface pairing (contrast-verified)
// A hex anywhere else bypasses the theme system and breaks light/dark
// Contrast guarantees. There is deliberately NO allowlist: a
// component-local palette is the exact thing this guard exists to catch, and
// the mode pills take their color from .composer-mode-option.is-active.
describe("stylesheet token hygiene", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8").replace(/\r\n/g, "\n");

  it("no unsanctioned hex literal appears in a component context", () => {
    const rootm = css.match(/:root\s*\{[^}]*\}/);
    const rootStart = rootm ? css.indexOf(rootm[0]) : 0;
    const rootEnd = rootStart + (rootm ? rootm[0].length : 0);
    const themeStarts = [...css.matchAll(/\[data-theme="light"\]/g)].map((m) => m.index);
    const themeStart = Math.max(-1, ...themeStarts);

    const offenders = [];
    // Scan a comment-stripped copy: contrast-ratio documentation comments
    // Cite hex values that never render. Offsets preserved by
    // replacing comments with same-length spaces.
    const scan = css.replace(/\/\*[\s\S]*?\*\//g, (m) => " ".repeat(m.length));
    for (const m of scan.matchAll(/#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})\b/g)) {
      const at = m.index;
      if (at >= rootStart && at < rootEnd) continue;          // token definitions
      const lineStart = scan.lastIndexOf("\n", at) + 1;
      const line = scan.slice(lineStart, scan.indexOf("\n", at));
      if (/^\s*--[a-z0-9-]+:/.test(line)) continue;            // token definition (any palette block)
      if (/var\(--[a-z-]+,\s*#/.test(line)) continue;          // token fallback
      if (/\.ansi-(?:fg|bg)-/.test(line)) continue;             // ANSI palette: fixed 16-color semantics
      if (/color:\s*#fff(?:fff)?(?:\s*!important)?;/.test(line)) continue; // white-on-accent: constant pairing
      if (/^\.hljs-/.test(line)) continue;                      // syntax-highlighting palette rules
      if (/background:\s*#fff;/.test(line)) continue;           // white surface (canvas document frame)
      if (at > themeStart) continue;                            // light-theme block
      offenders.push(m[0] + " :: " + line.trim().slice(0, 90));
    }
    expect(offenders).toEqual([]);
  });
});

// Markdown body surface contracts. Inline model images must be
// width-constrained (a 4000px image cannot blow out the transcript), links
// must be visually distinguishable (underlined accent), and GFM task-list
// checkboxes render disabled (no false affordance in a read-only transcript).
describe("markdown body surface contracts", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8").replace(/\r\n/g, "\n");

  it("constrains markdown images to the pane width", () => {
    const rule = css.match(/\.markdown-body img \{([^}]*)\}/);
    expect(rule, ".markdown-body img rule exists").not.toBeNull();
    expect(rule[1]).toMatch(/max-width:\s*100%/);
  });

  it("keeps markdown links underlined and accent-colored", () => {
    const rule = css.match(/\.markdown-body a \{([^}]*)\}/);
    expect(rule, ".markdown-body a rule exists").not.toBeNull();
    expect(rule[1]).toMatch(/text-decoration:\s*underline/);
    expect(rule[1]).toMatch(/var\(--accent-bright\)/);
  });
});

// Custom-property resolution census — a var(-x) whose token is
// defined nowhere renders as "invalid at computed-value time" (the property
// falls back to its initial value) with zero build-time or review signal:
// transparent backgrounds, square corners, inherited-instead-of-dim text.
// Seven such declarations shipped that way (F-UI-72). Every var() reference
// in styles.css must resolve against a definition, or be on this allowlist:
//   - runtime-injected: set on the element (or :root) from JS before the
//     rule can paint — inline style="--score: 87" patterns and the
//     drag-resize setProperty widths/heights;
// - fallback-sanctioned: an undefined token whose every
//     reference carries a local fallback value.
describe("custom-property resolution census", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");

  const RUNTIME_INJECTED = new Set([
    // element-level inline injections (style="--x: ..." in render templates)
    "progress", "prompt-pct", "ring-pct", "score", "slash-row", "skill-hue", "specialist-hue", "h", "w", "s",
    // drag-resize injections (setProperty on :root / panes)
    "sidebar-w", "inspector-w", "terminal-h",
    // measured-geometry injection: the run-status card's top offset (the chat
    // header's bottom edge), written by src/run-banner-offset.js each render
    "run-banner-top",
    // The custom accent family. applyAccent derives these from the operator's
    // picked hex and stamps them as INLINE properties on <html>, which the
    // [data-accent="custom"] block then binds to the shared token names — so
    // nothing in the sheet defines them. Read from the generator's own exported
    // list rather than restating it, so a token added there cannot go missing
    // here and read as an undefined reference.
    ...CUSTOM_ACCENT_VAR_NAMES.map((name) => name.replace(/^--/, "")),
  ]);
  const FALLBACK_SANCTIONED = new Set([
    // Font stacks only: a missing family definition degrades to generic family
    // names, so it can never paint the wrong hue. A color token with a local
    // fallback is NOT sanctioned — the fallback is a hardcoded color that wins
    // whenever the token is dropped or renamed.
    "mono", "mono-font",
  ]);

  it("every var(--x) reference resolves to a definition or the documented allowlist", () => {
    const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8").replace(/\r\n/g, "\n");
    const defs = new Set(
      [...css.matchAll(/^\s*--([a-z0-9-]+):/gm)].map((m) => m[1]),
    );
    const offenders = [];
    for (const m of css.matchAll(/var\(--([a-z0-9-]+)(\s*,[^)]*)?\)/g)) {
      const name = m[1];
      if (defs.has(name)) continue;
      if (RUNTIME_INJECTED.has(name)) continue;
      if (FALLBACK_SANCTIONED.has(name)) {
        if (!(m[2] && m[2].trim())) offenders.push(`var(--${name}) without fallback`);
        continue;
      }
      offenders.push(`var(--${name}) is undefined and not allowlisted`);
    }
    expect(offenders).toEqual([]);
  });
});

// The inverse direction of the census. A custom property
// defined in styles.css but never read — by a var() in the stylesheet, or by
// production JS (inline style attributes / setProperty templates) — is dead
// weight that must be maintained in every theme block forever while
// Animating nothing. Removed the eight stragglers this census
// caught (two full theme-block rows each: --button-grad-bot, --message-side-bg,
// --gold-glow, --space-14, --radius-lg, --icon-sm/md/lg).
describe("custom-property liveness census", () => {
  const { readdirSync, statSync, readFileSync } = require("node:fs");
  const { join } = require("node:path");

  it("every custom property defined in styles.css is referenced somewhere", () => {
    const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8").replace(/\r\n/g, "\n");
    const clean = css.replace(/\/\*[\s\S]*?\*\//g, "");
    const defs = new Set(
      [...clean.matchAll(/(--[a-z0-9-]+)\s*:/g)].map((m) => m[1]),
    );
    const cssUses = new Set(
      [...clean.matchAll(/var\(\s*(--[a-z0-9-]+)/g)].map((m) => m[1]),
    );
    // Production JS may consume tokens via inline styles or setProperty — a
    // substring hit on the token name anywhere in non-test JS counts.
    const jsNames = new Set();
    const walk = (dir) => {
      if (isVendoredDir(dir)) return; // vendored
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js") && !entry.endsWith(".bench.js"))
          jsNames.add(readFileSync(full, "utf8"));
      }
    };
    walk(join(import.meta.dirname, ".."));
    const jsCorpus = [...jsNames].join("\n");
    const dead = [...defs].filter((name) => !cssUses.has(name) && !jsCorpus.includes(name));
    expect(dead, `custom properties defined but never referenced: ${dead.join(", ")}`).toEqual([]);
  });
});

// Button-type census. A <button> without type= defaults to
// type="submit" — harmless while it sits outside a <form>, but a silent
// submit hazard the moment markup moves, and the only two such buttons in
// the app (toast action / dismiss) relied on that accident of placement.
// Every emitted <button> in non-test source must declare its type.
describe("button-type census", () => {
  const { readdirSync, statSync, readFileSync } = require("node:fs");
  const { join } = require("node:path");

  it("every emitted <button> carries an explicit type attribute", () => {
    const files = [];
    const walk = (dir) => {
      if (isVendoredDir(dir)) return; // vendored
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) files.push(full);
      }
    };
    walk(join(import.meta.dirname, ".."));
    const offenders = [];
    for (const path of files) {
      // Strip JS line comments so prose mentioning "<button>" doesn't read
      // as an emission; the (?<!:) guard leaves https:// hrefs intact.
      const src = readFileSync(path, "utf8").replace(/(?<!:)\/\/[^\n]*/g, "");
      const rel = relFromSrc(path);
      for (const m of src.matchAll(/<button\b([^>]*)>/g)) {
        if (!/\btype=/.test(m[1])) offenders.push(`${rel}: <button${m[1].slice(0, 60)}>`);
      }
    }
    expect(offenders).toEqual([]);
  });
});

// External-link contract census. Every target="_blank" link —
// static template or markdown-generated — must carry rel="noopener
// noreferrer": noopener blocks the opener attack, noreferrer additionally
// suppresses the referrer (and implies noopener for older engines). The
// Family rule was set by sanitizeMarkdownHtml; the static
// template links shipped split between rel="noopener" and rel="noreferrer".
// Comment-stripped with the:// protocol guard per the convention.
describe("external-link contract census", () => {
  const { readdirSync, statSync, readFileSync } = require("node:fs");
  const { join } = require("node:path");

  it("every target=\"_blank\" link carries rel=\"noopener noreferrer\"", () => {
    const files = [];
    const walk = (dir) => {
      if (isVendoredDir(dir)) return; // vendored
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) files.push(full);
      }
    };
    walk(join(import.meta.dirname, ".."));
    const offenders = [];
    for (const path of files) {
      const src = readFileSync(path, "utf8").replace(/(?<!:)\/\/[^\n]*/g, "");
      const rel = relFromSrc(path);
      // one <a …> tag, attributes may span lines up to the closing >
      for (const m of src.matchAll(/<a\b([^>]*)>/g)) {
        if (!/target="_blank"/.test(m[1])) continue;
        if (!/rel="noopener noreferrer"/.test(m[1])) {
          offenders.push(`${rel}: <a${m[1].replace(/\s+/g, " ").slice(0, 70)}>`);
        }
      }
    }
    expect(offenders).toEqual([]);
  });
});

// ClassList-hook census — the dynamic sibling of the
// template class census. classList.add/toggle/remove names are state hooks:
// one with no stylesheet reference is usually a typo'd hook that toggles
// nothing (a silent no-op), or dead state machinery. All 10 current names
// resolve to stylesheet selectors.
describe("classList-hook census", () => {
  const { readdirSync, statSync, readFileSync } = require("node:fs");
  const { join } = require("node:path");

  it("every classList-managed class name is referenced by the stylesheet", () => {
    const files = [];
    const walk = (dir) => {
      if (isVendoredDir(dir)) return; // vendored
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) files.push(full);
      }
    };
    walk(join(import.meta.dirname, ".."));
    const css = readFileSync(join(import.meta.dirname, "..", "styles.css"), "utf8").replace(/\r\n/g, "\n")
      .replace(/\/\*[\s\S]*?\*\//g, "");
    const cssTokens = new Set([...css.matchAll(/\.([a-zA-Z][\w-]*)/g)].map((m) => m[1]));
    const offenders = [];
    for (const path of files) {
      const src = readFileSync(path, "utf8").replace(/(?<!:)\/\/[^\n]*/g, "");
      const rel = relFromSrc(path);
      for (const m of src.matchAll(/classList\.(?:add|toggle|remove)\(\s*["']([a-zA-Z][\w-]*)["']/g)) {
        if (!cssTokens.has(m[1])) offenders.push(`${rel}: ${m[1]}`);
      }
    }
    expect(offenders).toEqual([]);
  });
});

// Single-source escape contract. HTML escaping has exactly one
// definition — state/format.js's `esc` — and every render path (templates,
// the morphdom pipeline, renderMarkdown's sanitizer) is expected to route
// through it or a sanctioned builder. A local re-implementation drifts
// silently (a subtly weaker escaping rule replicating across files is how
// XSS-adjacent defects start). Verified all 21 direct innerHTML/
// insertAdjacentHTML sites ride trusted pipelines; this pin keeps the
// escape primitive itself from forking.
describe("single-source escape contract", () => {
  const { readdirSync, statSync, readFileSync } = require("node:fs");
  const { join } = require("node:path");

  it("esc is defined exactly once, in state/format.js", () => {
    const files = [];
    const walk = (dir) => {
      if (isVendoredDir(dir)) return; // vendored
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) files.push(full);
      }
    };
    walk(join(import.meta.dirname, ".."));
    const defs = [];
    for (const path of files) {
      const src = readFileSync(path, "utf8").replace(/(?<!:)\/\/[^\n]*/g, "");
      for (const m of src.matchAll(/(?:function esc\s*\(|const esc\s*=|let esc\s*=)/g)) {
        defs.push(relFromSrc(path));
      }
    }
    expect(defs).toEqual(["state/format.js"]);
  });
});
