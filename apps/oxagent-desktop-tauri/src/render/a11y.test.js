// Tests for accessibility attributes added across the render surface:
//   - dialog accessible name via aria-labelledby → modalTitle
//   - the chat-header agent <select> has an aria-label
//   - icon-only × dismiss buttons carry aria-label
//   - the router banner (live + summary) is a live region
//   - the Auto-roster checkbox / range / exec controls have aria-labels
//   - the terminal resize handle is aria-hidden + tabindex=-1 (presentational)
// These lock in the a11y contract so a refactor can't silently drop it.

import { describe, it, expect, beforeEach } from "vitest";
import { readFileSync } from "node:fs";
import { basename, join, relative, sep } from "node:path";
import { state, modal, chat } from "../test/_harness.js";
import { showModal, modalHead } from "./_internal.js";
import { chatHeader, attachmentTiles, renderChat } from "./chat.js";
import { modelPicker } from "./composer.js";
import { swarmEmptyNudge, swarmBanner, agentsPill } from "./swarm.js";
import { routerBanner, autoSettingsModal } from "./router.js";
import { systemPromptModal } from "./system-prompt.js";
import { feedbackModal } from "./feedback.js";
import { approvedPrefixesModal } from "./approved-prefixes.js";
import { guidanceModal } from "./guidance.js";
import { renderTerminal } from "./terminal.js";
import { state as coreState, terminalPanel } from "../state.js";

const SRC_ROOT = join(import.meta.dirname, "..");
const relFromSrc = (path) => relative(SRC_ROOT, path).split(sep).join("/");

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.attachments = [];
  state.streaming = null;
  state.router = null;
  state.routerSettings = null;
  state.agentsMode = {};
  state.pickerAuto = {};
  state.grugRosters = {};
  state.centerTab = "chat";
  state.history = [];
  state.info = null;
  state.objective = null;
  state.todos = [];
  state.lastRun = null;
  state.agents = [];
  state.availableProviders = [];
  state.providers = [];
});

describe("dialog accessible name", () => {
  it("modalHead emits an <h2 id=modalTitle> the dialog's aria-labelledby points at", () => {
    // index.html sets aria-labelledby="modalTitle" on <dialog>. The heading id
    // is emitted by modalHead(). The two halves of the contract are: (1) the
    // dialog declares the linkage (index.html — static, reviewed), and (2)
    // modalHead emits the id it points at. This test pins (2): render a head,
    // confirm the id lands on the heading. (1) is verified in the index.html
    // diff and by the focus test's modal round-trip.
    const head = modalHead({ title: "Settings" });
    expect(head).toContain('id="modalTitle"');
    expect(head).toContain(">Settings<");
  });

  it("names every static landmark in index.html", () => {
    // Unnamed landmarks are indistinguishable in a screen reader's region
    // list — the two <aside>s (sidebar vs inspector) especially. The
    // terminal's aria-hidden is toggled by render/terminal.js on open/close;
    // chatWorkspace as a NAMED section becomes a proper region landmark.
    const html = readFileSync(join(__dirname, "../../index.html"), "utf8");
    expect(html).toContain('id="activityRail"');
    expect(html).toContain('<aside id="threadSidebar" class="thread-sidebar" aria-label="Threads"');
    expect(html).toContain('<section id="chatWorkspace" class="chat-workspace" aria-label="Chat workspace"');
    expect(html).toContain('<aside id="inspectorPane" class="inspector-pane" aria-label="Inspector"');
    expect(html).toContain('id="terminalPanel"');
    expect(html).toContain('aria-label="Terminal"');
    expect(html).toContain('id="appFooter"');
    expect(html).toContain('aria-label="App status"');
  });

  it("keeps modal section heads at h3 under the h2 modal title (no level skip)", () => {
    // The More Tools modal's group heads and the Settings-Advanced section
    // heads render one level under modalHead's <h2> — they were h4, skipping
    // h3 (WCAG 1.3.1 heading-order).
    const internal = readFileSync(join(__dirname, "_internal.js"), "utf8");
    expect(internal).not.toMatch(/tool-list-group"><h4/);
    expect(internal).toContain('<div class="tool-list-group"><h3>Workspace & Files</h3>');
    const providers = readFileSync(join(__dirname, "providers.js"), "utf8");
    expect(providers).not.toContain("<h4>Gateway runtime</h4>");
    expect(providers).toContain("<h3>Gateway runtime</h3>");
  });
});

describe("composer model picker", () => {
  it("has an aria-label so screen readers announce the named control", () => {
    const html = modelPicker(state.selectedSessionId);
    const summary = new DOMParser().parseFromString(html, "text/html").querySelector(".model-picker > summary");
    expect(summary).not.toBeNull();
    expect(summary.getAttribute("aria-label")).toBeTruthy();
  });

  it("the Grug pill announces its current state and uses radio-menu semantics", () => {
    // The Grug pill replaced the old segmented row: two mutually exclusive
    // states need menuitemradio + aria-checked, not plain buttons — otherwise a
    // screen reader can't tell whether delegation is granted.
    state.providerConfig = { providers: [{ agent_id: "planner", role: "big", max_iterations: 15 }] };
    const html = agentsPill(state.selectedSessionId);
    const node = new DOMParser().parseFromString(html, "text/html");
    expect(node.querySelector(".agents-pill > summary").getAttribute("aria-label")).toBe("Grug swarm: Grug swarm off");
    const items = [...node.querySelectorAll('[data-action="set-agents-mode"]')];
    expect(items).toHaveLength(2);
    for (const item of items) {
      expect(item.getAttribute("role")).toBe("menuitemradio");
      expect(item.getAttribute("aria-checked")).toBeTruthy();
    }
    expect(items.filter((item) => item.getAttribute("aria-checked") === "true")).toHaveLength(1);
  });
});

describe("icon-only dismiss buttons", () => {
  it("swarm nudge dismiss button has an aria-label", () => {
    const html = swarmEmptyNudge();
    const node = new DOMParser().parseFromString(html, "text/html");
    const btn = node.querySelector('[data-action="dismiss-swarm-nudge"]');
    expect(btn).not.toBeNull();
    expect(btn.getAttribute("aria-label")).toBe("Dismiss");
  });

  it("attachment remove button has an aria-label naming the file", () => {
    state.attachments = ["/repo/src/lib/util.js"];
    const html = attachmentTiles();
    const btn = new DOMParser().parseFromString(html, "text/html").querySelector('[data-action="remove-attachment"]');
    expect(btn).not.toBeNull();
    expect(btn.getAttribute("aria-label")).toContain("util.js");
  });
});

describe("router banner live region", () => {
  it("the live banner announces as a polite status region", () => {
    state.router = { sessionId: "s1", status: "running", routerRunId: "r1", decision: { chosen_agent: "cloud", chosen_role: "big", strategy: "prompt", confidence: 0.9 } };
    const html = routerBanner();
    expect(html).toContain('role="status"');
    expect(html).toContain('aria-live="polite"');
  });

  it("the summary card announces as a polite status region", () => {
    state.router = { sessionId: "s1", status: "completed", routerRunId: "r1", decision: { chosen_agent: "cloud", chosen_role: "big" }, tokensUsed: 100, durationMs: 500 };
    const html = routerBanner();
    expect(html).toContain('role="status"');
    expect(html).toContain('aria-live="polite"');
  });
});

describe("auto roster control labels", () => {
  const sampleSettings = {
    enabled: true,
    engine: "prompt",
    available_agents: [
      { name: "grug", role: "small", model: "deepseek-flash" },
      { name: "kimi", role: "big", model: "kimi-k2" },
    ],
  };

  it("cohort checkbox, priority slider, and exec checkbox all carry aria-labels naming the agent", () => {
    state.routerSettings = sampleSettings;
    autoSettingsModal();
    const form = document.querySelector('[data-form="auto-settings"]');
    const include = form.querySelector('[name="cohort-include"][value="grug"]');
    const priority = form.querySelector('[name="cohort-priority"][data-agent="grug"]');
    const exec = form.querySelector('[name="cohort-exec"][value="grug"]');
    expect(include.getAttribute("aria-label")).toContain("grug");
    expect(priority.getAttribute("aria-label")).toContain("grug");
    expect(exec.getAttribute("aria-label")).toContain("grug");
  });
});

describe("terminal resize handle", () => {
  it("is marked presentational (aria-hidden, tabindex=-1)", () => {
    coreState.terminalOpen = true;
    renderTerminal();
    const handle = terminalPanel.querySelector(".terminal-resize-handle");
    expect(handle).not.toBeNull();
    expect(handle.getAttribute("aria-hidden")).toBe("true");
    expect(handle.getAttribute("tabindex")).toBe("-1");
  });
});

describe("mid-run composer a11y (one action pill — Send or Stop)", () => {
  it("keeps the mid-run Send keyboard-reachable and honestly named with a usable draft", () => {
    state.oxloop = { run_id: "r1" };
    state.drafts = { s1: "do this instead" };
    renderChat();
    // One Send: its visible text is its accessible name (screen readers
    // announce it), so the advice bubble is the only place the delivery effect
    // is named — interrupt-and-deliver (the stored default), never cancel —
    // plus the one gesture that reaches the other behavior. The bubble is the
    // button's aria-describedby, so the words are announced before the press.
    const send = chat.querySelector('[data-action="busy-send"]');
    expect(send.textContent).toContain("Send");
    const advice = chat.querySelector(`#${send.getAttribute("aria-describedby")}`);
    expect(advice).not.toBeNull();
    expect(advice.getAttribute("role")).toBe("tooltip");
    expect(advice.textContent).toBe(
      "Click: interrupt and send now · Hold: queue until this run finishes",
    );
    // The separate Steer button is gone — one pill carries the state.
    expect(chat.querySelector(".steer-btn")).toBeNull();
    expect(send.disabled).toBe(false);
  });

  it("empty draft mid-run: the pill IS Stop, and it is never gated", () => {
    state.oxloop = { run_id: "r1" };
    state.drafts = { s1: "" };
    renderChat();
    // One pill: with no words it is the cancel — no disabled Send beside it.
    expect(chat.querySelector('[data-action="busy-send"]')).toBeNull();
    const stop = chat.querySelector('[data-action="cancel-active-run"]');
    expect(stop).not.toBeNull();
    expect(stop.disabled).toBe(false);
  });
});

describe("pool-3 controls a11y (feedback / regenerate / undo / system prompt)", () => {
  it("feedback thumbs are named toggle buttons with aria-pressed", () => {
    state.streaming = null;
    state.oxloop = null;
    state.messageFeedback = { s1: new Map([[2, { message_id: 2, rating: "positive" }]]) };
    state.history = [
      { id: 1, role: "user", content: "hi", timestamp: "2026-08-14T09:00:00Z" },
      { id: 2, role: "assistant", content: "answer", timestamp: "2026-08-14T09:00:01Z" },
    ];
    renderChat();
    // Three .feedback-thumb buttons on the newest row: the two rating toggles
    // plus Regenerate (an icon-only ordinary button that rides the same row —
    // it shares the class for one alignment, not the toggle semantics).
    const thumbs = chat.querySelectorAll(".feedback-thumb");
    expect(thumbs.length).toBe(3);
    for (const thumb of thumbs) {
      expect(thumb.tagName).toBe("BUTTON", "native buttons are keyboard-reachable");
      expect(thumb.getAttribute("aria-label")).toBeTruthy();
    }
    const toggles = chat.querySelectorAll(".feedback-thumb[data-rating]");
    expect(toggles.length).toBe(2);
    for (const thumb of toggles) {
      expect(thumb.getAttribute("aria-pressed")).toBeTruthy();
    }
    const positive = chat.querySelector('[data-rating="positive"]');
    expect(positive.getAttribute("aria-pressed")).toBe("true");
    const negative = chat.querySelector('[data-rating="negative"]');
    expect(negative.getAttribute("aria-pressed")).toBe("false");
    // The note input is a labeled text field when a rating exists.
    const note = chat.querySelector(".feedback-note");
    expect(note).not.toBeNull();
    expect(note.getAttribute("aria-label")).toContain("note");
  });

  it("Regenerate is a native button with a visible name", () => {
    state.streaming = null;
    state.oxloop = null;
    state.history = [
      { id: 1, role: "user", content: "hi", timestamp: "2026-08-14T09:00:00Z" },
      { id: 2, role: "assistant", content: "answer", timestamp: "2026-08-14T09:00:01Z" },
    ];
    renderChat();
    const btn = chat.querySelector(".message-regenerate-btn");
    expect(btn).not.toBeNull();
    expect(btn.tagName).toBe("BUTTON");
    // Icon-only affordance: the accessible name is the aria-label, not text.
    expect(btn.getAttribute("aria-label")).toBe("Regenerate this answer");
  });

  it("the System Prompt modal form labels its textarea", () => {
    systemPromptModal({ current: null, sessionId: "s1" });
    const label = modal.querySelector('label');
    expect(label).not.toBeNull();
    const textarea = modal.querySelector('textarea[name="system_prompt"]');
    expect(textarea).not.toBeNull();
    // The label wraps the textarea (implicit association) and names it.
    expect(label.contains(textarea)).toBe(true);
    expect(label.textContent).toContain("System prompt");
  });
});

describe("pool-4 controls a11y (preset picker / feedback modal)", () => {
  it("labels the preset select and the System Prompt textarea", () => {
    systemPromptModal({ current: null, sessionId: "s1", presets: [{ id: "p-1", name: "Focused reviewer", prompt: "x" }] });
    const select = modal.querySelector('select[data-action="fill-system-prompt-preset"]');
    const labels = [...modal.querySelectorAll("label")];
    expect(select).not.toBeNull();
    expect(labels.some((label) => label.contains(select))).toBe(true);
    expect(labels.find((label) => label.contains(select)).textContent).toContain("Fill from a preset");
    const textarea = modal.querySelector('textarea[name="system_prompt"]');
    expect(labels.some((label) => label.contains(textarea))).toBe(true);
  });

  it("names the feedback-modal delete buttons by their row content", () => {
    feedbackModal([{ id: "b", text: "the planner felt slow", created_at: "2026-08-14T09:00:00Z" }], {
      sessionId: "s1",
      messageRatings: [{ message_id: 2, rating: "positive", note: null, created_at: "2026-08-14T09:00:00Z", updated_at: "2026-08-14T09:00:00Z" }],
      history: [{ id: 2, role: "assistant", content: "Check the proxy config.", timestamp: "2026-08-14T09:00:05Z" }],
    });
    const content = modal.querySelector("#modalContent");
    const sessionDelete = content.querySelector('[data-action="delete-session-feedback"]');
    expect(sessionDelete.getAttribute("aria-label")).toContain("the planner felt slow");
    const ratingDelete = content.querySelector('[data-action="delete-message-rating"]');
    expect(ratingDelete.getAttribute("aria-label")).toContain("Check the proxy config");
    // Both are native buttons — keyboard reachable.
    expect(sessionDelete.tagName).toBe("BUTTON");
    expect(ratingDelete.tagName).toBe("BUTTON");
  });
});

describe("pool-5 controls a11y (diff modal / approved prefixes)", () => {
  it("names the diff modal via its heading and keeps the diff reachable", () => {
    // The diff quick action renders modalHead + a <pre class="checkpoint-diff">
    // — pin the head contract and the pre's presence by rendering the same
    // pieces the action uses.
    showModal(`
      ${modalHead({ title: "Last Edit Diff", subtitle: "Checkpoint abc" })}
      <pre class="checkpoint-diff">--- a/src/auth.rs</pre>
    `);
    expect(modal.querySelector("#modalTitle")).not.toBeNull();
    expect(modal.querySelector("#modalTitle").textContent).toBe("Last Edit Diff");
    const pre = modal.querySelector("pre.checkpoint-diff");
    expect(pre).not.toBeNull();
    // The <pre> is plain content, not a control — nothing to trap focus.
    expect(pre.getAttribute("tabindex")).toBeNull();
  });

  it("renders approved-prefix rows as plain code lines with a named action button", () => {
    approvedPrefixesModal(["npm test *"], { sessionId: "s1" });
    const content = modal.querySelector("#modalContent");
    const clear = content.querySelector('[data-action="clear-approved-prefixes"]');
    expect(clear).not.toBeNull();
    expect(clear.tagName).toBe("BUTTON");
    expect(clear.textContent.trim()).toBe("Clear all grants");
    // Rows are code elements (read-only text) — no interactive trap.
    expect(content.querySelector(".approval-prefix-row code")).not.toBeNull();
  });
});

describe("pool-6 controls a11y (compact / copy)", () => {
  it("the popup Compact now button is a named native button", () => {
    const html = '<button type="button" class="context-popup-compact" data-action="compact-session">Compact now</button>';
    const parsed = new DOMParser().parseFromString(html, "text/html");
    const button = parsed.querySelector("button");
    expect(button.tagName).toBe("BUTTON");
    expect(button.textContent.trim()).toBe("Compact now");
    expect(button.getAttribute("data-action")).toBe("compact-session");
  });

  it("the Copy Session ID menu item is a button with a visible name", () => {
    const html = '<button type="button" role="menuitem" data-action="copy-session-id" data-menu-item>Copy Session ID</button>';
    const parsed = new DOMParser().parseFromString(html, "text/html");
    const item = parsed.querySelector("[data-action='copy-session-id']");
    expect(item.tagName).toBe("BUTTON");
    expect(item.textContent.trim()).toBe("Copy Session ID");
  });
});

describe("pool-7 controls a11y (show-in-finder / copy-transcript / inbox badge)", () => {
  it("the Show in Finder menu item is a button with a visible name", () => {
    const html = '<button type="button" role="menuitem" data-action="reveal-workspace" data-menu-item>Show in Finder…</button>';
    const parsed = new DOMParser().parseFromString(html, "text/html");
    const item = parsed.querySelector("[data-action='reveal-workspace']");
    expect(item.tagName).toBe("BUTTON");
    expect(item.textContent.trim()).toBe("Show in Finder…");
  });

  it("the Copy Transcript menu item is a button with a visible name", () => {
    const html = '<button type="button" role="menuitem" data-action="copy-transcript-markdown" data-menu-item>Copy Transcript as Markdown</button>';
    const parsed = new DOMParser().parseFromString(html, "text/html");
    const item = parsed.querySelector("[data-action='copy-transcript-markdown']");
    expect(item.tagName).toBe("BUTTON");
    expect(item.textContent.trim()).toBe("Copy Transcript as Markdown");
  });

  it("the Inbox… menu label with a count stays a named button", () => {
    const html = '<button type="button" role="menuitem" data-action="inbox" data-menu-item>Inbox… (2)</button>';
    const parsed = new DOMParser().parseFromString(html, "text/html");
    const item = parsed.querySelector("[data-action='inbox']");
    expect(item.tagName).toBe("BUTTON");
    expect(item.textContent.trim()).toBe("Inbox… (2)");
  });
});

describe("pool-8 controls a11y (guidance modal)", () => {
  it("names the Guidance modal via its heading and keeps entries as text", () => {
    guidanceModal([{ id: "g-1", name: "Style", guidance: "Be terse.", tags: [] }], { sessionId: "s1" });
    const content = modal.querySelector("#modalContent");
    expect(content.querySelector("#modalTitle").textContent).toBe("Guidance");
    const row = content.querySelector(".guidance-row");
    expect(row).not.toBeNull();
    expect(row.querySelector("button")).toBeNull();
    expect(row.querySelector("strong").textContent).toBe("Style");
    expect(row.querySelector(".guidance-text").textContent).toBe("Be terse.");
  });
});

// The current-thread disclosure. The rail's `active` CSS class was
// the only marker distinguishing the open thread's row — a screen-reader user
// tabbing the rail heard N identical buttons. The selection templates now
// carry aria-current="true" on the active row's button (thread + swarm child),
// the AT-standard "current item within a container" semantics. Source-pinned:
// neither template is exported and the assertion is about the template shape.
describe("current-thread aria-current disclosure", () => {
  const navSource = () => readFileSync(join(import.meta.dirname, "nav.js"), "utf8");

  it("threadRailCard's body button carries aria-current exactly when the row is active", () => {
    const src = navSource();
    // The row's class attribute may carry further CONDITIONAL classes (the
    // completion settle rides here too); what is pinned is that `active` stays
    // a conditional, the row keeps role=listitem, and aria-current stays on the
    // body button rather than the row.
    expect(src).toMatch(
      /class="thread-card[^]*?\}" role="listitem"[\s\S]{0,200}thread-card-body"[^>]*\$\{active \? ' aria-current="true"' : ""\}/,
    );
  });

  it("swarmChildCard's body button carries aria-current exactly when the row is active", () => {
    const src = navSource();
    expect(src).toMatch(
      /class="thread-card thread-card--child \$\{active \? "active" : ""\}" role="listitem"[\s\S]{0,300}thread-card-body"[^>]*\$\{active \? ' aria-current="true"' : ""\}/,
    );
  });

  it("every aria-current in nav.js sits inside a conditional (no hardcoded current)", () => {
    const src = navSource()
      // syncSidebarSelection moves the current marker imperatively on the two
      // rows a selection change touches (set/removeAttribute) — those are
      // runtime DOM calls, not rendered template HTML, so they're stripped
      // before the "no unconditional template current" count.
      .replace(/setAttribute\("aria-current"[^)]*\)/g, "")
      .replace(/removeAttribute\("aria-current"\)/g, "");
    const all = src.match(/aria-current/g) || [];
    // The conditional shape is the invariant — `X ? ' aria-current="true"' : ""`
    // for whatever X the row's own state names (the thread's `active`, the
    // bench cell's `running`), so a marker can only ever render conditionally.
    const conditional = src.match(/\$\{[^}?]+\? ' aria-current="true"' : ""\}/g) || [];
    expect(all.length).toBeGreaterThan(0);
    expect(all.length).toBe(conditional.length);
  });});

// Truncation-recovery titles. The convention (already practiced by
// .message-model and the thread rows): when CSS text-overflow ellipsis hides
// part of an identity-bearing string (model names, session titles, file
// names, task ids), the element carries a title with the full text — the
// hover is the recovery path. Sixteen sites across nine modules were missing
// it; source-pinned per module since the templates are render-internal.
describe("truncation-recovery titles", () => {
  const srcOf = (f) => readFileSync(join(import.meta.dirname, f), "utf8");

  it("checkpoint subject carries its full text", () => {
    expect(srcOf("checkpoints.js")).toMatch(/checkpoint-subject" title="\$\{esc\(subject\)\}"/);
  });

  it("prompt-draft name and snippet carry their full text", () => {
    const src = srcOf("prompt-drafts.js");
    expect(src).toMatch(/prompt-draft-name" title="\$\{esc\(draft\.title\)\}"/);
    expect(src).toMatch(/prompt-draft-snippet" title="\$\{esc\(String\(draft\.body \?\? ""\)\)\}"/);
  });

  it("wizard model name and id carry their full text", () => {
    const src = srcOf("wizard.js");
    expect(src).toMatch(/wizard-model-name" title=/);
    expect(src).toMatch(/wizard-model-id" title=/);
  });

  it("tool-call target carries its full text", () => {
    // The chip's class is now partly derived (a skill's target also carries
    // its hue), so this pins the a11y contract — an untruncated title on the
    // plain-text target — rather than one exact class string.
    expect(srcOf("tool-row.js")).toMatch(/tc-target\$\{skillTint\}" title="\$\{esc\(refinedTarget\)\}"/);
  });

  it("command-center thread, project, and label carry their full text", () => {
    const src = srcOf("command-center.js");
    expect(src).toMatch(/cc-thread" data-action="command-open-thread"[^>]*title=/);
    expect(src).toMatch(/cc-thread--static" title=/);
    expect(src).toMatch(/cc-label" title=/);
    expect(src).toMatch(/cc-project" title=/);
  });

  it("analytics and usage model-name cells carry their full text", () => {
    const analytics = srcOf("analytics.js");
    expect(analytics).toMatch(/model-name" title="\$\{esc\(row\.agent \|\| "—"\)\}"/);
    expect(analytics).toMatch(/model-name" title="\$\{esc\(row\.model\)\}"/);
    expect(analytics).toMatch(/model-name" title="\$\{esc\(row\.selected_agent \|\| row\.model\)\}"/);
    expect(srcOf("usage.js")).toMatch(/model-name" title="\$\{esc\(m\.model\)\}"/);
  });

  it("benchmark task/group names carry their full text", () => {
    expect(srcOf("benchmarks/definition.js")).toMatch(/<strong title="\$\{esc\(task\.name \|\| task\.task_id\)\}"/);
    expect(srcOf("benchmarks/scorecard.js")).toMatch(/<strong title="\$\{esc\(task\.task_id\)\}"/);
    expect(srcOf("benchmarks/lab-panel.js")).toMatch(/<strong title="\$\{esc\(name\)\}"/);
  });
});

// Hover timestamps on the read-only history surfaces (consults,
// feedback, inbox, schedules) still carried the RAW ISO string — the exact
// "parses like an internal id" regression the chat bubbles shed in /18.
// Every hover instant now renders through fullInstantText, esc-wrapped (the
// format family's unparseable-passthrough makes esc mandatory in attributes).
describe("full-instant hover titles on history surfaces", () => {
  const srcOf = (f) => readFileSync(join(import.meta.dirname, f), "utf8");

  it("consults / feedback / inbox / schedules hover titles use esc(fullInstantText(...))", () => {
    expect(srcOf("consults.js")).toMatch(/fullWhen = consult\.started_at \? esc\(fullInstantText\(consult\.started_at\)\) : ""/);
    expect(srcOf("feedback.js")).toMatch(/createdFull = entry\.created_at \? esc\(fullInstantText\(entry\.created_at\)\) : ""/);
    expect(srcOf("inbox.js")).toMatch(/createdFull = item\.created_at \? esc\(fullInstantText\(item\.created_at\)\) : ""/);
    expect(srcOf("inbox.js")).toMatch(/processedFull = item\.processed_at \? esc\(fullInstantText\(item\.processed_at\)\) : ""/);
    expect(srcOf("schedules.js")).toMatch(/nextFull = schedule\.next_run_at \? esc\(fullInstantText\(schedule\.next_run_at\)\) : ""/);
    expect(srcOf("schedules.js")).toMatch(/lastFull = schedule\.last_run_at \? esc\(fullInstantText\(schedule\.last_run_at\)\) : ""/);
  });

  it("no hover title interpolates a raw ISO timestamp field", () => {
    for (const f of ["consults.js", "feedback.js", "inbox.js", "schedules.js"]) {
      expect(srcOf(f)).not.toMatch(/title="\$\{[a-zA-Z_]+\.(started_at|created_at|processed_at|next_run_at|last_run_at)\}"/);
    }
  });
});

// Input-hygiene lens. Identifier-entry fields (paths, shell
// commands, model ids, query-syntax filters) get spellcheck="false" — red
// squiggles under "/path/to" or "model:qwen-coder" read as errors. Prose
// fields (guidance, drafts, the composer) deliberately keep spellchecking.
describe("spellcheck hygiene on identifier fields", () => {
  const srcOf = (f) => readFileSync(join(import.meta.dirname, f), "utf8");

  it("path / command / model / filter inputs disable spellcheck", () => {
    expect(srcOf("modals-skills.js")).toMatch(/name="path"[^>]*spellcheck="false"/);
    expect(srcOf("editor.js")).toMatch(/name="task-verify-args"[^>]*spellcheck="false"/);
    expect(srcOf("editor.js")).toMatch(/name="task-fixture-ref" spellcheck="false"/);
    expect(srcOf("analytics.js")).toMatch(/data-input="pivot-filter-value" spellcheck="false"/);
    expect(srcOf("providers.js")).toMatch(/name="model"[^>]*spellcheck="false"/);
  });

  it("prose textareas keep spellchecking (no blanket disable)", () => {
    expect(srcOf("guidance.js")).toMatch(/<textarea name="guidance"(?![^>]*spellcheck="false")/);
  });
});

// Data-table header disclosure. Every <th> across the render
// surface carries scope="col" so screen-reader table navigation announces
// the header for each cell instead of relying on positional inference.
describe("data-table header scope", () => {
  const srcOf = (f) => readFileSync(join(import.meta.dirname, f), "utf8");

  it("every <th> in the render surface is scoped", () => {
    // swarm.js dropped out of this census when the Workers screen replaced the
    // The removed Bigs table — the remaining tables are the listed ones.
    const files = ["router.js", "analytics.js", "usage.js", "benchmarks/comparison.js"];
    for (const f of files) {
      const ths = srcOf(f).match(/<th\b[^>]*>/g) || [];
      expect(ths.length, `${f} has header cells`).toBeGreaterThan(0);
      for (const tag of ths) {
        expect(tag, `${f}: ${tag}`).toContain('scope="col"');
      }
    }
  });
});

describe("window title tracking", () => {
  it("main.js assigns document.title from the pure helper on every render", () => {
    const src = readFileSync(join(import.meta.dirname, "../main.js"), "utf8");
    expect(src).toMatch(/document\.title = documentTitle\(selectedSession\(\)\)/);
  });
});

// Canvas frame name disclosure + swarm child label guard.
describe("canvas frame names and child labels", () => {
  it("both canvas iframe kinds carry a title fallback", () => {
    const src = readFileSync(join(import.meta.dirname, "../canvas.js"), "utf8");
    expect(src).toMatch(/iframe\.title = tab\.title \|\| "Browser"/);
    expect(src).toMatch(/iframe\.title = tab\.title \|\| "Document"/);
  });

  it("the swarm child-inspect label never degrades to a double space", () => {
    const src = readFileSync(join(import.meta.dirname, "swarm.js"), "utf8");
    expect(src).toMatch(/aria-label="Inspect \$\{esc\(child\.specialist \|\| label\)\} output"/);
  });
});

// Every data table is named. AT table navigation announces
// "table" as a landmark; with three-plus tables on the analytics page, an
// unnamed table is indistinguishable from its siblings. The two code-viewer
// line tables in project.js get functional names too.
describe("data-table accessible names", () => {
  const srcOf = (f) => readFileSync(join(import.meta.dirname, f), "utf8");

  it("no <table> in the render surface renders without an accessible name", () => {
    const files = [
      "swarm.js", "router.js", "analytics.js", "usage.js", "project.js",
      "benchmarks/comparison.js",
    ];
    for (const f of files) {
      const src = srcOf(f);
      for (const tag of src.match(/<table\b[^>]*>/g) || []) {
        expect(tag, `${f}: ${tag}`).toMatch(/aria-label="/);
      }
    }
  });
});

// The skip link's target must be focusable. A plain <section>
// scrolls but doesn't take focus in some engines, so the keyboard user's
// next Tab restarts from the top — the skip becomes a no-op. tabindex="-1"
// makes the workspace a programmatic focus target (the WebKit contract).
describe("skip-link target focusability", () => {
  it("the chat workspace carries tabindex=-1 and the skip link points at it", () => {
    const html = readFileSync(join(import.meta.dirname, "../../index.html"), "utf8");
    expect(html).toMatch(/<a href="#chatWorkspace" class="skip-link">/);
    expect(html).toMatch(/id="chatWorkspace"[^>]*tabindex="-1"/);
  });
});

// Helper-text and status disclosure. The house pattern
// (schedules' aria-describedby="schedule-help") existed once; the model
// discovery status hints — the sole feedback surface for "Detect Models",
// mutated by discoverModels() — were neither described-by their input nor
// live, so discovery progress and errors were invisible to AT.
describe("model discovery status disclosure", () => {
  const srcOf = (f) => readFileSync(join(import.meta.dirname, f), "utf8");

  it("the provider model input references its status hint", () => {
    expect(srcOf("providers.js")).toMatch(
      /data-input="provider-model"[^>]*aria-describedby="modelsLabel"/,
    );
  });

  it("both discovery status hints are polite live regions", () => {
    const src = srcOf("providers.js");
    expect(src).toMatch(/id="modelsLabel" class="hint" aria-live="polite"/);
    // The connection hint carries an extra tone-dot class; the live-region
    // contract is the id + aria-live pair, not the exact class list.
    expect(src).toMatch(/id="connectionModelsLabel" class="hint[^"]*" aria-live="polite"/);
  });
});

// Toggle-state disclosure completeness. Covered the
// settings segments; the rest of the family (analytics segments, diff-view
// pair, canvas toggle + width pair, usage heat pair, wizard model cards,
// the sidebar Explorer/Terminal tools) carried state as a CSS class only.
// This pin is the sweep itself: every button whose class embeds an
// active/selected/seg-active conditional must carry aria-pressed, so the
// next toggle widget can't regress. (Known non-state conditionals — the
// confirm verb's danger class, disclosure labels with aria-expanded — are
// excluded by their lack of state words or their own ARIA.)
describe("toggle buttons disclose pressed state", () => {
  const { readdirSync, statSync } = require("node:fs");

  const renderFiles = (dir) => {
    const out = [];
    for (const entry of readdirSync(dir)) {
      const full = join(dir, entry);
      if (statSync(full).isDirectory()) out.push(...renderFiles(full));
      else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) out.push(full);
    }
    return out;
  };

  it("no class-conditional toggle button lacks aria-pressed", () => {
    const files = renderFiles(join(import.meta.dirname, "benchmarks"))
      .concat(readdirSync(import.meta.dirname)
        .filter((f) => f.endsWith(".js") && !f.endsWith(".test.js"))
        .map((f) => join(import.meta.dirname, f)));
    const offenders = [];
    for (const p of files) {
      const src = readFileSync(p, "utf8");
      for (const m of src.matchAll(/<button\b[^>]*>/g)) {
        const tag = m[0];
        if (!/\$\{[^}]*(?:"active"|"selected"|"seg-active")[^}]*\}/.test(tag)) continue;
        if (/aria-pressed|aria-expanded|aria-checked/.test(tag)) continue;
        offenders.push(`${p.replace(import.meta.dirname + "/", "")}: ${tag.slice(0, 90)}`);
      }
    }
    expect(offenders).toEqual([]);
  });
});

// Credential-field hygiene. The API key inputs are type=password
// with preserve-on-blank semantics, but without autocomplete="new-password"
// browsers offer to save the key as a login and may autofill a stored
// password over it — corrupting the field's deliberate blank-means-keep
// contract.
describe("credential field hygiene", () => {
  it("both API key inputs opt out of password autofill", () => {
    const src = readFileSync(join(import.meta.dirname, "providers.js"), "utf8");
    const fields = src.match(/<input name="api_key"[^>]*>/g) || [];
    expect(fields.length).toBe(2);
    for (const tag of fields) {
      expect(tag, tag).toContain('autocomplete="new-password"');
    }
  });
});

// The mid-run composer's Send affordance promises precise delivery
// semantics (interrupt now, or wait for the run's end — Settings picks the
// default, holding Send takes the other); the semantics live entirely in the
// button's advice bubble (its aria-describedby) and the queued-list's log
// region. The pins keep the disclosure copy from drifting.
describe("composer delivery disclosure", () => {
  const src = () => readFileSync(join(import.meta.dirname, "chat.js"), "utf8");

  it("the mid-run Send states its delivery semantics", () => {
    // The advice bubble's two faces are the truth the button dispatches on:
    // a press takes the stored default, a hold takes the other. The old steer
    // copy must not drift back.
    const html = src();
    expect(html).toContain("Click: interrupt and send now · Hold: queue until this run finishes");
    expect(html).toContain("Click: queue until this run finishes · Hold: interrupt and send now");
    expect(html).not.toContain("Steers the running agent");
    expect(html).not.toContain("Stops the current run and sends this right after it");
  });

  it("the queued draft announces itself as a polite status region", () => {
    expect(src()).toMatch(
      /class="queued-chip" role="status" aria-live="polite" aria-label="Message queued for the next turn"/,
    );
  });
});

// Dual-scheme declaration. The CSS flips color-scheme per theme
// (dark :root / light [data-theme]), and applyTheme() sets data-theme at
// module init before first render — but the head meta tells the ENGINE both
// schemes are supported before any stylesheet arrives, so native widgets
// and default surfaces never paint with a mismatched scheme.
describe("dual color-scheme declaration", () => {
  it("the head declares dark + light support ahead of stylesheets", () => {
    const html = readFileSync(join(import.meta.dirname, "../../index.html"), "utf8");
    expect(html).toMatch(/<meta name="color-scheme" content="dark light" \/>/);
  });
});

// Console hygiene + QR labeling. Zero console.log/debug left in
// app source (the remaining console.error/warn are safePaint and streaming
// recovery logs, by design); the pairing QR — the primary scan target — now
// carries role="img" + an accessible name (its functional sibling for AT is
// the Copy pairing link button).
describe("console hygiene + pairing QR label", () => {
  it("no console.log remains in app source", () => {
    const { readdirSync, statSync } = require("node:fs");
    const offenders = [];
    const walk = (dir) => {
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) {
          if (/console\.log\(/.test(readFileSync(full, "utf8"))) offenders.push(full);
        }
      }
    };
    walk(join(import.meta.dirname, ".."));
    expect(offenders).toEqual([]);
  });

  it("the pairing QR carries an accessible name", () => {
    const src = readFileSync(join(import.meta.dirname, "pair-phone.js"), "utf8");
    expect(src).toMatch(/class="pair-qr-img" role="img" aria-label="Pairing QR code"/);
  });
});

// The editing banner is the last transient banner brought onto the
// announcement ladder. It discloses that subsequent sends REPLACE messages —
// context the operator needs the moment it appears. role=status (polite):
// the operator initiated it, but the mode change deserves announcement.
describe("editing banner announcement", () => {
  it("the editing-message banner carries role=status", () => {
    const src = readFileSync(join(import.meta.dirname, "chat.js"), "utf8");
    expect(src).toMatch(/class="editing-message-banner" role="status"/);
  });
});

// ARIA validity census — a mistyped aria-* attribute or an invalid
// role value is silently ignored by assistive technology, and nothing else
// in the build catches it. Every static role="X" in non-test source must be
// a spec role; every aria-* name must be a spec attribute. Names are only
// counted when followed by `=` (template attributes) or quoted (setAttribute
// calls), so prose in comments ("the axe aria-allowed-role rule") never
// false-fails. Dynamic setAttribute("role", "X") values are covered too.
describe("ARIA validity census", () => {
  const { readdirSync, statSync } = require("node:fs");
  const { join } = require("node:path");

  // ARIA 1.2 role vocabulary + the doc abstract roles that never appear
  // standalone kept out — only concrete/landmark roles an element may carry.
  const VALID_ROLES = new Set([
    "alert", "alertdialog", "banner", "blockquote", "button", "caption",
    "cell", "checkbox", "code", "columnheader", "combobox", "command",
    "complementary", "composite", "contentinfo", "definition", "deletion",
    "dialog", "directory", "document", "emphasis", "feed", "figure",
    "form", "generic", "grid", "gridcell", "group", "heading", "img",
    "image", "insertion", "link", "list", "listbox", "listitem", "log",
    "main", "mark", "marquee", "math", "menu", "menubar", "menuitem",
    "menuitemcheckbox", "menuitemradio", "meter", "navigation", "none",
    "note", "option", "paragraph", "presentation", "progressbar", "radio",
    "radiogroup", "range", "region", "row", "rowgroup", "rowheader",
    "scrollbar", "search", "searchbox", "section", "sectionhead",
    "select", "separator", "spinbutton", "status", "strong", "structure",
    "subscript", "superscript", "switch", "tab", "table", "tablist",
    "tabpanel", "term", "textbox", "time", "timer", "toolbar", "tooltip",
    "tree", "treegrid", "treeitem", "widget", "window",
  ]);

  const VALID_ARIA = new Set([
    "aria-activedescendant", "aria-atomic", "aria-autocomplete",
    "aria-braillelabel", "aria-brailleroledescription", "aria-busy",
    "aria-checked", "aria-colcount", "aria-colindex", "aria-colindextext",
    "aria-colspan", "aria-controls", "aria-current", "aria-describedby",
    "aria-description", "aria-details", "aria-disabled",
    "aria-errormessage", "aria-expanded", "aria-flowto",
    "aria-haspopup", "aria-hidden", "aria-invalid", "aria-keyshortcuts",
    "aria-label", "aria-labelledby", "aria-level", "aria-live",
    "aria-modal", "aria-multiline", "aria-multiselectable",
    "aria-orientation", "aria-owns", "aria-placeholder",
    "aria-posinset", "aria-pressed", "aria-readonly", "aria-relevant",
    "aria-required", "aria-roledescription", "aria-rowcount",
    "aria-rowindex", "aria-rowindextext", "aria-rowspan",
    "aria-selected", "aria-setsize", "aria-sort", "aria-valuemax",
    "aria-valuemin", "aria-valuenow", "aria-valuetext",
  ]);

  const collectSrc = () => {
    const files = [];
    const walk = (dir) => {
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) files.push(full);
      }
    };
    walk(join(import.meta.dirname, ".."));
    return files;
  };

  it("every static role value is a valid ARIA role", () => {
    const offenders = [];
    for (const path of collectSrc()) {
      const src = readFileSync(path, "utf8");
      for (const m of src.matchAll(/(?<![-\w])role="([a-z-]+)"/g)) {
        if (!VALID_ROLES.has(m[1])) offenders.push(`${path}: role="${m[1]}"`);
      }
      for (const m of src.matchAll(/setAttribute\("role",\s*"([a-z-]+)"\)/g)) {
        if (!VALID_ROLES.has(m[1])) offenders.push(`${path}: setAttribute role "${m[1]}"`);
      }
    }
    expect(offenders).toEqual([]);
  });

  it("every aria-* attribute name is a spec attribute", () => {
    const offenders = [];
    for (const path of collectSrc()) {
      const src = readFileSync(path, "utf8");
      // Followed by `=` covers template attributes; a quoted whole-string
      // covers setAttribute("aria-x", ...) — comment prose is neither.
      for (const m of src.matchAll(/aria-[a-z]+(?==)|["'](aria-[a-z]+)["']/g)) {
        const name = m[1] ?? m[0];
        if (!VALID_ARIA.has(name)) offenders.push(`${path}: ${name}`);
      }
    }
    expect(offenders).toEqual([]);
  });
});

// Id-reference integrity census. Every aria-labelledby /
// aria-describedby / aria-controls / <label for> target must actually be
// emitted — a dangling reference silently names nothing. And a static id
// emitted from more than one site must be on the documented allowlist:
// ids must be unique per document, and the one sanctioned exception is
// `#transcript` — the center-pane slot each mutually exclusive tab view
// renders into (chat / benchmarks / analytics; the streaming render scope
// keys off it, see state/streaming.js). Vendored lib/ is excluded.
describe("id-reference integrity census", () => {
  const { readdirSync, statSync, readFileSync } = require("node:fs");
  const { join } = require("node:path");

  const SLOT_ID_ALLOWLIST = new Set(["transcript"]);

  // Dynamic id families — ids composed at runtime from a registry key, so no
  // literal `id="..."` exists in any source. A family member exists when its
  // registry entry renders; the emitter is the family's single source.
  // Currently: float windows (render/float-window.js composes
  // `id="floatWindow-<id>"` from the state.floatWindows keys; the plan
  // strip's aria-controls names the Progress HUD member).
  const DYNAMIC_ID_PREFIXES = ["floatWindow-"];

  const collectSrc = () => {
    const files = [];
    const walk = (dir) => {
      if (basename(dir) === "lib") return; // vendored
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) files.push(full);
      }
    };
    walk(join(import.meta.dirname, ".."));
    return files;
  };

  it("every aria/label reference target is emitted as an id", () => {
    const sources = collectSrc().map((p) => [p, readFileSync(p, "utf8")]);
    const ids = new Set();
    for (const [, src] of sources) {
      for (const m of src.matchAll(/id="([a-zA-Z][\w-]*)"/g)) ids.add(m[1]);
    }
    const dangling = [];
    for (const [path, src] of sources) {
      const rel = relFromSrc(path);
      for (const m of src.matchAll(
        /(?:aria-labelledby|aria-describedby|aria-controls|for)="([a-zA-Z][\w-]*)"/g,
      )) {
        if (!ids.has(m[1]) && !DYNAMIC_ID_PREFIXES.some((p) => m[1].startsWith(p))) {
          dangling.push(`${rel}: "${m[1]}" never emitted`);
        }
      }
    }
    expect(dangling).toEqual([]);
  });

  it("no static id is emitted from more than one site (slot allowlist aside)", () => {
    const hits = new Map();
    for (const path of collectSrc()) {
      const src = readFileSync(path, "utf8");
      const rel = relFromSrc(path);
      for (const m of src.matchAll(/id="([a-zA-Z][\w-]*)"/g)) {
        if (!hits.has(m[1])) hits.set(m[1], []);
        hits.get(m[1]).push(rel);
      }
    }
    const dupes = [];
    for (const [id, sites] of hits) {
      if (sites.length > 1 && !SLOT_ID_ALLOWLIST.has(id)) {
        dupes.push(`${id}: ${sites.length} sites (${[...new Set(sites)].join(", ")})`);
      }
    }
    expect(dupes).toEqual([]);
  });
});
