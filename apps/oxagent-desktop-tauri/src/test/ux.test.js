// Residual chat-rendering UX tests. The former 1266-line ux.test.js was split
// by domain: shell/sidebar/footer/modal/overlay tests → actions/shell.test.js;
// benchmark run-card context-menu tests → actions/benchmark-runs.test.js;
// benchmark editor + wizard tests → actions/benchmark-authoring.test.js;
// benchmark panel/scorecard/definition render tests → render/benchmarks/*.test.js.
// What remains here are the chat-transcript layout + chat-header tests, which
// don't map to a single action or benchmark module.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state, chat, parse, invokeMock } from "./_harness.js";
import { chatHeader, chatTitleTooltip, workspaceChip, renderChat } from "../render.js";
import { modelPicker, endpointGroups } from "../render/composer.js";
import { handleTranscriptScroll, transcriptPin } from "../render/chat.js";
import { threadMenuItems, flattenMenuItems } from "../render/_internal.js";
import { clicks } from "../actions/sessions.js";
import { activeRunActivity } from "../render/run-activity.js";
import { applyContextPressure, contextFrame, resetContextStoreForTest, seedContextFrame, compactionState, noteCompactionStarted } from "../state/context-usage.js";

describe("chatHeader — one model control, thread nav lives in the rail", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "My Thread", message_count: 3 }];
    state.selectedSessionId = "s1";
    state.fleet = { agents: [{ agent_id: "gpt-4o", display_name: "GPT-4o", healthy: true }] };
    state.providerConfig = { providers: [] };
    localStorage.removeItem("oxagent.lastAgent");
    state.info = { model: "gpt-4o" };
    state.sendingSessionId = null;
    state.menuOpen = false;
  });

  it("the header carries no model control — the picker lives in the composer — and no provider strip", () => {
    const node = parse(chatHeader(state.sessions[0]));
    expect(node.querySelectorAll('select[data-action="select-agent"]')).toHaveLength(0);
    expect(node.querySelector(".model-picker")).toBeNull();
    expect(node.querySelector(".provider-cards")).toBeNull();
    expect(node.querySelector(".provider-slot")).toBeNull();
    expect(node.querySelector('button[data-action="activate-provider"]')).toBeNull();
  });

  it("the composer renders exactly one model picker with a filter input and grouped profiles", () => {
    state.providerConfig = { providers: [
      { agent_id: "openrouter-test", display_name: "DS V4 Flash", model: "deepseek-v4-flash", role: "big" },
      { agent_id: "ds-v4-pro", display_name: "DS V4 Pro", model: "deepseek-v4-pro", role: "big" },
    ] };
    const node = parse(modelPicker(state.selectedSessionId));
    expect(node.querySelectorAll(".model-picker")).toHaveLength(1);
    expect(node.querySelector(".composer-menu-filter")).not.toBeNull();
    // Freshly saved providers render even when fleet health still has the
    // startup roster — Provider Settings is the live source of truth.
    const items = [...node.querySelectorAll('[data-action="composer-select-agent"]')];
    expect(items.map((item) => item.dataset.agent)).toEqual(["openrouter-test", "ds-v4-pro", ""]);
  });

  it("the picker stays disabled until a thread exists (the gateway pins agents on sessions)", () => {
    state.providerConfig = { providers: [
      { agent_id: "openrouter-test", display_name: "DS V4 Flash", model: "deepseek-v4-flash", role: "big" },
    ] };
    const saved = state.selectedSessionId;
    state.selectedSessionId = null;
    const node = parse(modelPicker(null));
    expect(node.querySelector(".model-picker").dataset.disabled).toBe("true");
    state.selectedSessionId = saved;
  });

  it("resolves the picker from the session's EXPLICIT pin, never the last-used fallback", () => {
    // The picker's SELECTION is exactly "what this thread is pinned to": a
    // concrete pin shows, and an unpinned thread's Default row stays selected
    // so the gateway's own resolution is never claimed as a pick. The
    // last-used provider is NOT a pin. The chip LABEL answers "which brain
    // will run", so it reads the gateway's chain (pin → configured default →
    // first) and skips last-used entirely: the send carries only the pin,
    // and localStorage is invisible to the server — a last-used pick from
    // ANOTHER thread must never rename this thread's chip.
    state.providerConfig = { providers: [
      { agent_id: "openrouter-test", display_name: "DS V4 Flash", role: "big" },
      { agent_id: "ds-v4-pro", display_name: "DS V4 Pro", role: "big" },
    ] };
    localStorage.setItem("oxagent.lastAgent", "ds-v4-pro");
    let node = parse(modelPicker(state.selectedSessionId));
    expect(node.querySelector(".model-picker-name").textContent).toBe("DS V4 Flash");
    // The hover title says the gateway is resolving, so a concrete name never
    // reads as a pin the operator never made.
    expect(node.querySelector(".model-picker summary").title).toContain("not pinned");
    expect(node.querySelector('[data-action="composer-select-agent"].is-selected').dataset.agent).toBe("");
    expect(node.querySelector('[data-action="composer-select-agent"][data-agent="ds-v4-pro"]').getAttribute("aria-selected")).toBe("false");
    // A pinned thread selects that profile's row instead, and the title stops
    // claiming the gateway is choosing.
    state.sessions = [{ session_id: "s1", title: "My Thread", agent_id: "ds-v4-pro" }];
    node = parse(modelPicker(state.selectedSessionId));
    expect(node.querySelector(".model-picker-name").textContent).toBe("DS V4 Pro");
    expect(node.querySelector(".model-picker summary").title).not.toContain("not pinned");
    expect(node.querySelector('[data-action="composer-select-agent"].is-selected').dataset.agent).toBe("ds-v4-pro");
    // The trailing Default row is always the un-pin item.
    const items = [...node.querySelectorAll('[data-action="composer-select-agent"]')];
    expect(items[items.length - 1].dataset.agent).toBe("");
    state.sessions = [{ session_id: "s1", title: "My Thread", message_count: 3 }];
  });

  it("names the CONFIGURED default even when last-used points elsewhere", () => {
    // The resolution chain is the gateway's own: pin → configured default →
    // first. A last-used pick from another thread must not outrank the
    // configured default: an unpinned send carries no agent, and the server
    // resolves its default — the chip has to name THAT model.
    state.providerConfig = { providers: [
      { agent_id: "ds-v4-pro", display_name: "DS V4 Pro", role: "big", is_default: true },
      { agent_id: "openrouter-test", display_name: "DS V4 Flash", role: "big" },
    ] };
    localStorage.setItem("oxagent.lastAgent", "openrouter-test");
    const node = parse(modelPicker(state.selectedSessionId));
    expect(node.querySelector(".model-picker-name").textContent).toBe("DS V4 Pro");
    expect(node.querySelector('[data-action="composer-select-agent"].is-selected').dataset.agent).toBe("");
  });

  it("still reads Default when no profile resolves at all", () => {
    state.providerConfig = { providers: [] };
    localStorage.removeItem("oxagent.lastAgent");
    const node = parse(modelPicker(state.selectedSessionId));
    expect(node.querySelector(".model-picker-name").textContent).toBe("Default");
  });

  it("groups the model picker by what each group IS — a connection or a one-off", () => {
    state.providerConfig = {
      connections: [{ id: "deepseek", display_name: "DeepSeek", base_url: "https://api.deepseek.com/v1" }],
      providers: [
        { agent_id: "ds-flash", display_name: "DS Flash", connection: "deepseek", base_url: "https://api.deepseek.com/v1", role: "big" },
        { agent_id: "ds-pro", display_name: "DS Pro", connection: "deepseek", base_url: "https://api.deepseek.com/v1", role: "big" },
        { agent_id: "local-mesh", display_name: "LM Studio", base_url: "http://localhost:1234/v1", role: "big" },
      ],
    };
    const groups = endpointGroups();
    // A connection-backed group names the connection; a keyless one names its
    // host. The KIND is what the label has to say too: the providers surface
    // Settled on "connection" and "one-off model", and the picker
    // was the surface that never adopted either word — so a name sat beside a
    // host and the operator could not tell a reusable connection from a
    // keyless local model.
    expect(groups.map((g) => g.endpoint)).toEqual(["DeepSeek", "localhost:1234"]);
    expect(groups.map((g) => g.kind)).toEqual(["connection", "one-off"]);
    expect(groups[0].profiles.map((p) => p.agent_id)).toEqual(["ds-flash", "ds-pro"]);
    const node = parse(modelPicker(state.selectedSessionId));
    // Each group renders as a collapsible per-provider sub-menu: a <details>
    // whose summary names the endpoint, badges the KIND, and folds its rows.
    // Sections ship open — collapsing is the operator's move, kept across
    // re-renders by the data-details-key intent book.
    const sections = [...node.querySelectorAll("details.composer-menu-provider")];
    expect(sections.map((s) => s.querySelector(".composer-menu-group-name").textContent)).toEqual(["DeepSeek", "localhost:1234"]);
    expect(sections.map((s) => s.querySelector(".composer-menu-badge").textContent)).toEqual(["connection", "one-off"]);
    expect(sections.every((s) => s.open)).toBe(true);
    expect(sections.every((s) => s.dataset.detailsKey.startsWith("model-group:"))).toBe(true);
    // The un-pin item stays a plain trailing row — never a model.
    const items = [...node.querySelectorAll('[data-action="composer-select-agent"]')];
    expect(items[items.length - 1].textContent).toContain("Default");
  });

  it("a lone provider still gets its collapsible sub-menu — sub-menus are the surface now", () => {
    // The old single-endpoint flat list predates per-provider sub-menus: a
    // lone provider folds behind one header like every other group, so a
    // long model list minimizes the same way on every setup.
    state.providerConfig = { providers: [
      { agent_id: "a", display_name: "A", base_url: "http://localhost:1234/v1" },
      { agent_id: "b", display_name: "B", base_url: "http://localhost:1234/v1" },
    ] };
    const node = parse(modelPicker(state.selectedSessionId));
    const sections = [...node.querySelectorAll("details.composer-menu-provider")];
    expect(sections).toHaveLength(1);
    expect(sections[0].querySelector(".composer-menu-group-name").textContent).toBe("localhost:1234");
    const items = [...sections[0].querySelectorAll('[data-action="composer-select-agent"]')];
    expect(items.map((item) => item.dataset.agent)).toEqual(["a", "b"]);
  });

  it("pins favorites to the top of the picker, in pin order, as a view over what exists", () => {
    state.providerConfig = {
      connections: [{ id: "deepseek", display_name: "DeepSeek", base_url: "https://api.deepseek.com/v1" }],
      providers: [
        { agent_id: "ds-flash", display_name: "DS Flash", connection: "deepseek", base_url: "https://api.deepseek.com/v1", role: "big" },
        { agent_id: "ds-pro", display_name: "DS Pro", connection: "deepseek", base_url: "https://api.deepseek.com/v1", role: "big" },
      ],
    };
    state.discoveredByConnection = { deepseek: ["deepseek-chat"] };
    localStorage.setItem("oxagent.modelFavorites", JSON.stringify(["deepseek::deepseek-chat", "ds-pro", "vanished-id"]));
    const node = parse(modelPicker(state.selectedSessionId));
    const favorites = node.querySelector(".composer-menu-group--favorites");
    expect(favorites).not.toBeNull();
    // The section sits at the very top of the list, above the provider
    // sections; rows render in favorites order, and an id whose profile or
    // connection is gone (vanished-id) leaves the section silently — no dead
    // row.
    expect(node.querySelector(".composer-menu-list").firstElementChild).toBe(favorites);
    const pinned = [...favorites.querySelectorAll('[data-action="composer-select-agent"]')];
    expect(pinned.map((item) => item.dataset.agent)).toEqual(["deepseek::deepseek-chat", "ds-pro"]);
    // Pin-to-top copies: the rows keep living in their provider sections.
    expect(node.querySelector("details.composer-menu-provider [data-agent='ds-pro']")).not.toBeNull();
    localStorage.removeItem("oxagent.modelFavorites");
    state.discoveredByConnection = {};
  });

  it("every model row carries a favorite pin; the toggle writes the list and renders", async () => {
    state.providerConfig = { providers: [
      { agent_id: "ds-pro", display_name: "DS Pro", role: "big" },
    ] };
    const node = parse(modelPicker(state.selectedSessionId));
    const pin = node.querySelector('button[data-action="composer-toggle-favorite"][data-agent="ds-pro"]');
    expect(pin).not.toBeNull();
    expect(pin.getAttribute("aria-pressed")).toBe("false");
    // The Default / Manage rows are not models — no pin button.
    expect(node.querySelectorAll('[data-action="composer-toggle-favorite"]')).toHaveLength(1);

    const { clicks } = await import("../actions/composer.js");
    const { modelFavoriteIds } = await import("../state.js");
    const { setRenderCallback } = await import("../state/render-scheduling.js");
    let rendered = false;
    setRenderCallback(() => { rendered = true; });
    try {
      clicks["composer-toggle-favorite"]({ target: pin });
    } finally {
      setRenderCallback(null);
    }
    expect(modelFavoriteIds()).toEqual(["ds-pro"]);
    expect(rendered).toBe(true);
    const reparsed = parse(modelPicker(state.selectedSessionId));
    expect(reparsed.querySelector(".composer-menu-group--favorites [data-agent='ds-pro']")).not.toBeNull();
    expect(reparsed.querySelector('[data-action="composer-toggle-favorite"][data-agent="ds-pro"]').getAttribute("aria-pressed")).toBe("true");
    localStorage.removeItem("oxagent.modelFavorites");
  });

  it("offers 'Connect a model provider…' in the header when nothing is configured", () => {
    // A brand-new install renders a lone Auto select that cannot route —
    // the affordance names the real first step and opens Providers.
    state.providerConfig = { providers: [] };
    state.fleet = { agents: [] };
    const node = parse(chatHeader(state.sessions[0]));
    const connect = node.querySelector('button[data-action="providers"]');
    expect(connect).not.toBeNull();
    expect(connect.textContent).toBe("Connect a model provider…");
    // A configured provider removes the affordance.
    state.providerConfig = { providers: [{ agent_id: "a", display_name: "A" }] };
    const node2 = parse(chatHeader(state.sessions[0]));
    expect(node2.querySelector('button[data-action="providers"]')).toBeNull();
  });

  it("names the picker 'Model for this session' and drops the Thread dropdown (rail owns threads)", () => {
    const picker = parse(modelPicker(state.selectedSessionId));
    expect(picker.querySelector(".model-picker > summary").getAttribute("aria-label")).toMatch(/^Model for this session:/);
    // Thread management moved to the docked nav rail — no dropdown in the header.
    const node = parse(chatHeader(state.sessions[0]));
    expect(node.querySelectorAll('select[data-action="select-session-dropdown"]')).toHaveLength(0);
    // No inline "New Thread" button either; the rail owns creation.
    expect(node.querySelector('button[data-action="create-session"]')).toBeNull();
  });

  it("keeps Workspace off the header — the sidebar row menus own per-thread actions", () => {
    const node = parse(chatHeader(state.sessions[0]));
    // No inline workspace button in the header row, and no ⋯ trigger:
    // workspace/session-settings/full-access render in the sidebar row menus
    // (right-click / card kebab — the shared threadMenuItems).
    expect(node.querySelector(".agent-row [data-action='workspace']")).toBeNull();
    expect(node.querySelector(".chat-controls [data-menu]")).toBeNull();
    expect(node.querySelector("[data-action='workspace']")).toBeNull();
  });

  it("links a swarm child chat back to its parent session", () => {
    const child = { ...state.sessions[0], parent_session_id: "parent-swarm" };
    const node = parse(chatHeader(child));
    const back = node.querySelector('[data-action="select-session"]');
    expect(back.textContent).toMatch(/Back to parent swarm/);
    expect(back.dataset.session).toBe("parent-swarm");
  });

  // Regression: pollSessionTitle rebuilt .meta by hand and reintroduced the
  // model/agent line that the old chatMeta was deliberately rewritten to drop.
  // The meta row is gone (title tooltip + workspace chip now), and the
  // tooltip — the last surface a hand-rolled rebuild could touch — must never
  // carry the model id or "Agent <title>" either; those live in the dropdown.
  it("chatTitleTooltip omits the model id and 'Agent' label", () => {
    state.history = [];
    state.fleet = { agents: [{ agent_id: "gpt-4o", display_name: "GPT-4o", model: "gpt-4o", healthy: true, is_default: true }] };
    const tooltip = chatTitleTooltip(state.sessions[0]);
    expect(tooltip).toContain("3 messages");
    expect(tooltip).not.toMatch(/gpt-4o/i);
    expect(tooltip).not.toMatch(/Agent/);
  });

  it("the title tooltip carries the full localized instant", () => {
    const now = new Date();
    const updated = new Date(now);
    updated.setHours(9, 5, 0, 0);
    state.sessions = [{ session_id: "s1", title: "T", message_count: 1, updated_at: updated.toISOString() }];
    state.history = [];
    const tooltip = chatTitleTooltip(state.sessions[0]);
    expect(tooltip).toMatch(/Updated .*9:05|Updated .*09:05/);
    expect(tooltip).toMatch(/2026/);
    // The tooltip leads with the thread title it belongs to.
    expect(tooltip.startsWith("T · ")).toBe(true);
  });
});

describe("contextMeter — hides noise, shows real pressure", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.selectedSessionId = "s1";
    state.providerConfig = { providers: [] };
    state.info = { model: "gpt-4o" };
    state.streaming = null;
    resetContextStoreForTest();
  });

  it("renders nothing when there is no pressure data", () => {
    const node = parse(chatHeader(state.sessions[0]));
    expect(node.querySelector(".context-meter")).toBeNull();
  });

  it("renders nothing when the budget is zero (run-start noise)", () => {
    // The first context_pressure activity can arrive with zeros before the real
    // budget is known. Rendering that as "0 / 0 tokens" is noise — hide it.
    applyContextPressure("s1", { pressure: 0, tokens: 0, budget: 0 });
    const node = parse(chatHeader(state.sessions[0]));
    expect(node.querySelector(".context-meter")).toBeNull();
  });

  it("renders once a real budget is known", () => {
    applyContextPressure("s1", { pressure: 0.25, tokens: 5000, budget: 32000 });
    const node = parse(chatHeader(state.sessions[0]));
    const meter = node.querySelector(".context-meter");
    expect(meter).not.toBeNull();
    // The meter is the context ring: a circular gauge with an 11px percent
    // label; the used/window token numbers live in the hover title.
    expect(meter.title).toContain("5k");
    expect(meter.title).toContain("32k");
    expect(meter.querySelector(".context-ring-label").textContent).toContain("16%");
    // No window in the payload → the budget is the denominator; the ring
    // fills by the share of it.
    expect(meter.querySelector(".context-ring").style.getPropertyValue("--ring-pct")).toBe("16");
  });

  it("fills against the full window when the payload carries one, budget in the title", () => {
    // Window-first: a 1M model at the default 50% threshold fills against
    // the WINDOW — the 500k compaction budget is the internal trigger, not
    // the limit — and the hover title names the trigger point.
    applyContextPressure("s1", { pressure: 0.25, tokens: 8000, budget: 16000, window: 1_000_000 });
    const node = parse(chatHeader(state.sessions[0]));
    const meter = node.querySelector(".context-meter");
    expect(meter.querySelector(".context-ring").style.getPropertyValue("--ring-pct")).toBe("1");
    expect(meter.title).toContain("compacts at 16k");
    // The amber/red thresholds stay keyed on the compaction pressure.
    expect(meter.className).not.toContain("is-high");
  });

  it("keeps the last known window when a later frame omits it", () => {
    // The run-start zero frame carries no window; dropping the known one here
    // would move the denominator to the budget and make the ring jump.
    applyContextPressure("s1", { pressure: 0.25, tokens: 8000, budget: 16000, window: 1_000_000 });
    applyContextPressure("s1", { pressure: 0.5, tokens: 9000, budget: 16000, window: null });
    const node = parse(chatHeader(state.sessions[0]));
    expect(node.querySelector(".context-ring").style.getPropertyValue("--ring-pct")).toBe("1");
  });

  it("does not render a background run's pressure on a different thread", () => {
    // A run on session A keeps streaming in the background after switching to
    // B; without a session-id guard, A's pressure bar (and its amber/red
    // warning state) would leak onto B's header.
    applyContextPressure("other-session", { pressure: 0.9, tokens: 28000, budget: 32000 });
    const node = parse(chatHeader(state.sessions[0]));
    expect(node.querySelector(".context-meter")).toBeNull();
  });
});

describe("streaming → persisted handoff — final text never vanishes", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.selectedSessionId = "s1";
    state.centerTab = "chat";
    state.viewMode = "chat";
    state.providerConfig = { providers: [] };
    state.info = { model: "gpt-4o" };
    state.streaming = null;
    state.history = [];
    state.error = null;
    state.messageQueue = {};
    state.attachments = [];
    state.menuOpen = false;
  });

  it("keeps the streaming bubble visible through the terminal done window", () => {
    // Regression: run_completed flips status to "done", after which isStreaming()
    // is false. Before this fix the live bubble vanished immediately and the
    // assistant text disappeared until loadSession landed the persisted message.
    state.streaming = {
      sessionId: "s1", status: "done", content: "final answer",
      parsedContent: "<p>final answer</p>", reasoning: "", toolTimeline: [],
    };
    renderChat();
    const list = chat.querySelector(".message-list");
    expect(list).not.toBeNull();
    // The streaming bubble still renders the final text.
    expect(list.textContent).toContain("final answer");
    expect(list.querySelector(".message.streaming")).not.toBeNull();
  });

  it("keeps the streaming bubble visible through the stopped (cancelled) window", () => {
    state.streaming = {
      sessionId: "s1", status: "stopped", content: "partial reply",
      parsedContent: "<p>partial reply</p>", reasoning: "", toolTimeline: [],
    };
    renderChat();
    expect(chat.querySelector(".message-list").textContent).toContain("partial reply");
  });

  it("renders the per-run usage line with totals + cache rate", () => {
    // The line carries the run cost + the cache hit rate
    // (Σ cached ÷ Σ prompt).
    state.streaming = {
      sessionId: "s1", status: "done", content: "final answer",
      parsedContent: "<p>final answer</p>", reasoning: "", toolTimeline: [],
      usage: { prompt: 3200, completion: 800, total: 4000, cached: 2400, writes: 800, reasoning: 200 },
    };
    renderChat();
    const line = chat.querySelector(".streaming-usage");
    expect(line).not.toBeNull();
    expect(line.textContent).toContain("4k tokens");
    expect(line.textContent).toContain("cache 75%");
    // The full breakdown rides in the hover title.
    expect(line.getAttribute("title")).toContain("prompt 3.2k");
    expect(line.getAttribute("title")).toContain("completion 800");
    expect(line.getAttribute("title")).toContain("reasoning 200");
  });

  it("omits the cache segment when the provider reported no breakdown", () => {
    state.streaming = {
      sessionId: "s1", status: "done", content: "x",
      parsedContent: "<p>x</p>", reasoning: "", toolTimeline: [],
      usage: { prompt: 500, completion: 100, total: 600, cached: 0, writes: 0, reasoning: 0 },
    };
    renderChat();
    const line = chat.querySelector(".streaming-usage");
    expect(line).not.toBeNull();
    expect(line.textContent).toContain("600 tokens");
    expect(line.textContent).not.toContain("cache");
  });

  it("renders no usage line when no usage frame arrived", () => {
    state.streaming = {
      sessionId: "s1", status: "done", content: "x",
      parsedContent: "<p>x</p>", reasoning: "", toolTimeline: [],
    };
    renderChat();
    expect(chat.querySelector(".streaming-usage")).toBeNull();
  });

  it("yields the live bubble once the persisted message lands (no doubling)", () => {
    // finalizeStream snapshots history length; once history grows past it the
    // persisted message has landed and the bubble should hide so the text
    // doesn't render twice.
    state.history = [{ role: "user", content: "q", timestamp: "2026-08-04T00:00:00Z" }];
    state.streaming = {
      sessionId: "s1", status: "done", content: "final answer",
      parsedContent: "<p>final answer</p>", reasoning: "", toolTimeline: [],
      finalizing: true, finalHistoryLength: 1,
    };
    // History grew to include the persisted assistant message → bubble yields.
    state.history.push({ role: "assistant", content: "final answer", reasoning_content: "", timestamp: "2026-08-04T00:00:01Z" });
    renderChat();
    const list = chat.querySelector(".message-list");
    // The persisted message renders exactly once; no live streaming bubble.
    expect(list.querySelectorAll(".message")).toHaveLength(2);
    expect(list.querySelector(".message.streaming")).toBeNull();
  });

  it("does not render the live bubble for a different session", () => {
    state.streaming = {
      sessionId: "other-session", status: "done", content: "x",
      parsedContent: "<p>x</p>", reasoning: "", toolTimeline: [],
    };
    renderChat();
    expect(chat.querySelector(".message.streaming")).toBeNull();
  });

  it("renders all completed tool calls in the live bubble (no handoff jump)", () => {
    // Regression: the live timeline must not slice(-5), silently dropping earlier
    // tool calls. When run_completed lands and the persisted message swaps in
    // (which renders ALL tool cells), the bubble jumps from 5 cells back to the
    // full list — earlier cells the user watched collapse suddenly reappear.
    // Every completed call renders (they're collapsed <details>, so the cost
    // is one summary line each).
    const tools = Array.from({ length: 8 }, (_, i) => ({
      toolCallId: `c${i}`,
      name: "read",
      summary: `Reading file ${i}`,
      success: true,
      durationMs: 10,
    }));
    state.streaming = {
      sessionId: "s1", status: "executing", content: "",
      parsedContent: "", reasoning: "", toolTimeline: tools, activeTool: null,
    };
    renderChat();
    const cells = chat.querySelectorAll(".message.streaming .tool-call");
    // All 8 render live — none are dropped by a slice.
    expect(cells).toHaveLength(8);
  });
});

describe("reasoning trace — unified collapsible", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.selectedSessionId = "s1";
    state.centerTab = "chat";
    state.viewMode = "chat";
    state.providerConfig = { providers: [] };
    state.info = { model: "gpt-4o" };
    state.streaming = null;
    state.history = [];
    state.error = null;
    state.messageQueue = {};
    state.attachments = [];
    state.menuOpen = false;
  });

  it("renders a persisted reasoning trace as a closed disclosure with grey text", () => {
    state.history = [{
      role: "assistant", content: "Here is the answer.", model: "x",
      reasoning_content: "I considered two approaches…",
      timestamp: "2026-08-04T00:00:00Z",
    }];
    renderChat();
    const trace = chat.querySelector(".reasoning-trace");
    expect(trace).not.toBeNull();
    // Closed by default, labeled with the "thought" summary
    // (char-count fallback for rows without a measured duration).
    expect(trace.hasAttribute("open")).toBe(false);
    expect(trace.querySelector("summary").textContent).toMatch(/thought/i);
  });

  it("renders the live streaming reasoning in the same unified class", () => {
    state.streaming = {
      sessionId: "s1", status: "streaming", content: "answer",
      parsedContent: "<p>answer</p>", toolTimeline: [],
      reasoning: "thinking through this…",
      parsedReasoning: "<p>thinking through this…</p>",
    };
    renderChat();
    const trace = chat.querySelector(".reasoning-trace");
    expect(trace).not.toBeNull();
    // Same class as persisted — the handoff is visually seamless.
    expect(trace.querySelector("summary").textContent).toMatch(/thinking|reasoning/i);
    // Markdown-rendered (not escaped plain text): the body carries the
    // markdown-body class and the parsed HTML.
    const body = trace.querySelector(".reasoning-body");
    expect(body).not.toBeNull();
    expect(body.classList.contains("markdown-body")).toBe(true);
  });

  it("markdown-renders reasoning (inline code + bold), not escaped plain text", () => {
    // Regression: reasoning renders via renderMarkdown() — `code` and **bold**
    // must not show as raw escaped text.
    state.history = [{
      role: "assistant", content: "The answer.", model: "x",
      reasoning_content: "Checking `config.toml` for **timeout** settings.",
      timestamp: "2026-08-04T00:00:00Z",
    }];
    renderChat();
    const body = chat.querySelector(".reasoning-trace .reasoning-body");
    expect(body).not.toBeNull();
    expect(body.innerHTML).toContain("<code>config.toml</code>");
    expect(body.innerHTML).toContain("<strong>timeout</strong>");
  });

  it("renders persisted assistant tables with the same responsive surface", () => {
    state.history = [{
      role: "assistant",
      content: [
        "| Profile | Best fit |",
        "| --- | --- |",
        "| Fast | Tight edit loops |",
      ].join("\n"),
      model: "x",
      timestamp: "2026-08-04T00:00:00Z",
    }];
    renderChat();

    const table = chat.querySelector(
      ".message-content.markdown-body .markdown-table-scroll table",
    );
    expect(table).not.toBeNull();
    expect(table.querySelectorAll("thead th")).toHaveLength(2);
    expect(table.textContent).toContain("Tight edit loops");
  });

  it("omits the trace when there is no reasoning text", () => {
    state.history = [{
      role: "assistant", content: "answer",
      reasoning_content: "",
      timestamp: "2026-08-04T00:00:00Z",
    }];
    renderChat();
    expect(chat.querySelector(".reasoning-trace")).toBeNull();
  });
});

describe("composer hint — does not advertise a dead shortcut", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.selectedSessionId = "s1";
    state.providerConfig = { providers: [] };
    state.info = { model: "gpt-4o" };
    state.streaming = null;
    state.sendingSessionId = null;
    state.menuOpen = false;
    state.attachments = [];
    state.history = [];
    state.drafts = {};
  });

  it("advertises no shortcuts at all — the hint line is gone (dead-shortcut regression)", () => {
    // Regression: the hint line advertised "@ attach" but no keydown/input
    // listener handled "@", so the shortcut was dead. The whole hint line is
    // gone now — tooltips own the semantics, so no dead shortcut can be
    // advertised again.
    renderChat();
    expect(document.querySelector("#chatWorkspace .composer-footer .hint")).toBeNull();
    expect(document.querySelector("#chatWorkspace .composer-hint")).toBeNull();
    const footer = document.querySelector("#chatWorkspace .composer-footer");
    expect(footer.textContent).not.toMatch(/@ attach/);
    expect(footer.textContent).not.toMatch(/enter send/);
  });
});

describe("chatHeader — autonomy pickers live in Session Settings, not the header", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "T", project_root: "/repo" }];
    state.selectedSessionId = "s1";
    state.info = { workspace: "/repo", model: "gpt-4o" };
    state.fleet = { agents: [{ agent_id: "gpt-4o", display_name: "GPT-4o", healthy: true }] };
    state.providerConfig = { providers: [] };
    state.sendingSessionId = null;
    state.menuOpen = false;
  });

  it("does not render the policy or sandbox picker in the header", () => {
    const node = parse(chatHeader(state.sessions[0]));
    // The header is decluttered: pickers moved to the Session Settings modal.
    expect(node.querySelector(".policy-picker")).toBeNull();
    expect(node.querySelector(".sandbox-picker")).toBeNull();
    expect(node.querySelector('[data-action="set-session-policy"]')).toBeNull();
    expect(node.querySelector('[data-action="set-session-sandbox"]')).toBeNull();
  });

  it("keeps the header clean — Compact lives in the thread menus, not the header", () => {
    const node = parse(chatHeader(state.sessions[0]));
    // Compact lives in the thread menu (threadMenuItems); the header controls
    // carry only the side-panel toggle.
    expect(node.querySelector('[data-action="compact-session"]')).toBeNull();
    const controls = [...node.querySelectorAll(".chat-controls button")].map((b) => b.dataset.action);
    expect(controls).toEqual(["toggle-side-panel"]);
  });
});

describe("first-run + rail headings", () => {
  it("the welcome empty state carries the connect CTA when nothing is configured", () => {
    state.providerConfig = { providers: [] };
    state.fleet = { agents: [] };
    state.sessions = [{ session_id: "s1", title: "My Thread", message_count: 0 }];
    state.selectedSessionId = "s1";
    state.history = [];
    state.historyLoading = false;
    renderChat();
    const empty = chat.querySelector(".empty-transcript");
    expect(empty).not.toBeNull();
    const cta = empty.querySelector('button[data-action="providers"]');
    expect(cta).not.toBeNull();
    expect(cta.textContent).toBe("Connect a model provider…");
  });

  it("no CTA once a provider exists", () => {
    state.providerConfig = { providers: [{ agent_id: "a", display_name: "A" }] };
    state.fleet = { agents: [] };
    state.history = [];
    state.historyLoading = false;
    renderChat();
    const empty = chat.querySelector(".empty-transcript");
    expect(empty).not.toBeNull();
    expect(empty.querySelector('button[data-action="providers"]')).toBeNull();
  });
});


describe("compact conversation — menu item + action run gate", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "T", project_root: "/repo" }];
    state.selectedSessionId = "s1";
    state.streaming = null;
    state.sendingSessionId = null;
    state.oxloop = null;
    state.swarm = null;
    state.router = null;
    invokeMock.mockReset();
    invokeMock.mockResolvedValue("{}");
  });

  it("offers Compact Conversation on the active session at the single interface level", () => {
    // Unconditional now: the interface-level split is gone, so the
    // context-janitor op renders for every level. Still gated on the ACTIVE
    // session — the menu is reachable from any row's kebab.
    state.uiLevel = "simple";
    const items = flattenMenuItems(threadMenuItems("s1"));
    expect(items.some((i) => i.action === "compact-session")).toBe(true);
    state.uiLevel = "advanced";
    expect(flattenMenuItems(threadMenuItems("s1")).some((i) => i.action === "compact-session")).toBe(true);
    // No ellipsis: compaction fires directly with a live
    // toast — the ellipsis belongs to the confirm-gated sentence buttons
    // (Clear Conversation…, Purge now…, Clear…).
    expect(items.some((i) => i.label === "Compact Conversation")).toBe(true);
    // A non-active thread (e.g. the kebab on another row) does not get it.
    expect(flattenMenuItems(threadMenuItems("s2")).some((i) => i.action === "compact-session")).toBe(false);
    state.uiLevel = "simple";
  });

  it("offers Export Thread… in the thread menu for every session", () => {
    // Session export applies to any thread —
    // archived or not — so it must not be gated on the active session. Since
    // The menu carries ONE transfer entry; the raw export actions
    // live in the drill-down modal.
    expect(flattenMenuItems(threadMenuItems("s1")).some((i) => i.action === "open-export-modal")).toBe(true);
    expect(flattenMenuItems(threadMenuItems("s2")).some((i) => i.action === "open-export-modal")).toBe(true);
    expect(flattenMenuItems(threadMenuItems("s1")).some((i) => i.label === "Export Thread…")).toBe(true);
  });

  it("compacts through the gateway's one compact endpoint, then re-reads the totals", async () => {
    // One path to compaction: this menu item, the board's row, and the Context
    // window all POST the same route, and that route runs the same
    // runtime::compact_session the typed `/compact` reaches — so the entry
    // points cannot compact differently. The read that follows is what keeps
    // the badge honest once the command lands.
    resetContextStoreForTest();
    seedContextFrame("s1", { tokens: 180_000, budget: 210_000, window: 262_000, pressure: 0.857, compressed: false });
    state.drafts.s1 = "half a thought";
    state.attachments = ["/tmp/note.txt"];
    state.toasts = [];
    const posts = [];
    invokeMock.mockImplementation((cmd, opts) => {
      const path = opts?.path ?? "";
      if (cmd === "gateway_request" && path.endsWith("/compact")) posts.push(opts);
      const body = path.includes("/sessions/s1/context")
        ? { context: { total_estimated_tokens: 137000, projected_total_tokens: 137000, budget_tokens: 210000, context_window_tokens: 262000, estimated_tokens_source: "provider_anchored" } }
        : path.endsWith("/compact")
          ? { receipt: "Compacted: ~180,000 → ~137,000" }
          : {};
      return Promise.resolve({ status: 200, body: JSON.stringify(body) });
    });

    const click = clicks["compact-session"]({ sessionId: "s1" });
    // The click is acknowledged before a frame of the round trip comes back:
    // the store's in-flight claim is what every surface reads for the spinner.
    expect(compactionState("s1").in_flight).toBe(true);
    // keepComposer: the click posted its own request — the operator's
    // half-typed draft and staged attachment are not part of it.
    expect(state.drafts.s1).toBe("half a thought");
    expect(state.attachments).toEqual(["/tmp/note.txt"]);
    await click;

    expect(posts).toHaveLength(1);
    expect(posts[0].method).toBe("POST");
    // The authoritative read landed the drop on the shared frame, on the
    // geometry the session already had — the window never got re-resolved to
    // the budget.
    expect(contextFrame("s1").tokens).toBe(137000);
    expect(contextFrame("s1").window).toBe(262000);
    expect(contextFrame("s1").budget).toBe(210_000);
    expect(state.drafts.s1).toBe("half a thought");
    expect(state.attachments).toEqual(["/tmp/note.txt"]);
    // Settled: the claim is released, so the row's command is live again.
    expect(compactionState("s1").in_flight).toBe(false);
  });

  it("claims nothing of its own — the toast is the gateway's receipt text, verbatim", async () => {
    // Before/after tokens and the strategy ride back on the POST's own
    // receipt, which is the exact text of the durable row the compaction left
    // in the transcript: the click repeats the gateway's wording instead of
    // formatting the numbers itself, so it can never announce a saving the
    // command did not make.
    state.toasts = [];
    invokeMock.mockImplementation((cmd, opts) =>
      Promise.resolve({
        status: 200,
        body: JSON.stringify(String(opts?.path ?? "").endsWith("/compact") ? { receipt: "Compacted: ~13,118 → ~4,200" } : {}),
      }));
    await clicks["compact-session"]({ sessionId: "s1" });
    const receipts = state.toasts.filter((t) => /Compacted/.test(t.message || ""));
    expect(receipts).toHaveLength(1);
    expect(receipts[0].message).toBe("Compacted: ~13,118 → ~4,200");
  });

  it("compacts mid-run — freeing room never waits a live run out", async () => {
    // The gate is an in-flight COMPACTION, not a live run: the pin applies to
    // the thread's NEXT turn and the live turn keeps its already-built
    // context, so a client stream, a gateway run, a swarm, or a router pass
    // all leave the control live.
    const liveShapes = [
      { streaming: { status: "streaming", sessionId: "s1" } },
      { oxloop: { run_id: "r1" } },
      { swarm: { sessionId: "s1", status: "running" } },
      { router: { sessionId: "s1", status: "running" } },
    ];
    for (const shape of liveShapes) {
      Object.assign(state, { streaming: null, oxloop: null, swarm: null, router: null }, shape);
      resetContextStoreForTest();
      invokeMock.mockClear();
      invokeMock.mockImplementation((cmd, opts) =>
        Promise.resolve({
          status: 200,
          body: JSON.stringify(String(opts?.path ?? "").endsWith("/compact") ? { receipt: "Compacted." } : {}),
        }));
      await clicks["compact-session"]({ sessionId: "s1" });
      const posts = invokeMock.mock.calls.filter(
        (c) => c[0] === "gateway_request" && String(c[1]?.path ?? "").endsWith("/compact"),
      );
      expect(posts).toHaveLength(1);
    }
    Object.assign(state, { streaming: null, oxloop: null, swarm: null, router: null });
  });

  it("refuses a second compaction while one is in flight for the same session", async () => {
    // One compaction per SESSION: the second click is acknowledged and
    // dropped, so two clicks can never summarize one history twice.
    state.toasts = [];
    noteCompactionStarted("s1");
    await clicks["compact-session"]({ sessionId: "s1" });
    expect(invokeMock.mock.calls.filter((c) => c[0] === "gateway_request")).toHaveLength(0);
    expect(state.toasts.at(-1).message).toContain("already in flight");
  });
});

describe("chat scroll layout — composer stays pinned while messages scroll", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "Scroll Test", message_count: 0 }];
    state.selectedSessionId = "s1";
    state.centerTab = "chat";
    state.viewMode = "chat";
    state.error = null;
    state.info = { model: "gpt-4o" };
    state.fleet = { agents: [{ agent_id: "gpt-4o", display_name: "GPT-4o", healthy: true }] };
    state.providerConfig = { providers: [] };
    state.menuOpen = false;
    state.attachments = [];
    state.pendingMessage = null;
    state.sendingSessionId = null;
    state.streaming = null;
    state.messageQueue = {};
    state.editingMessageIndex = null;
    state.history = [];
  });

  it("keeps the composer in the DOM and makes the message list the scroll container", () => {
    state.history = Array.from({ length: 30 }, (_, i) => ({
      role: i % 2 === 0 ? "user" : "assistant",
      content: `Message ${i}`,
      timestamp: "2026-06-21T00:00:00Z",
    }));
    renderChat();
    const transcript = chat.querySelector("#transcript");
    const list = chat.querySelector(".message-list");
    const composer = chat.querySelector(".composer");
    expect(transcript).not.toBeNull();
    expect(list).not.toBeNull();
    expect(composer).not.toBeNull();
    expect(transcript.contains(list)).toBe(true);
    expect(transcript.classList.contains("transcript-chat")).toBe(true);
    // Composer must remain a sibling after the transcript so it stays pinned at
    // the bottom instead of being pushed off-screen by growing messages.
    const children = [...chat.children].map((el) => el.className);
    const transcriptIndex = children.findIndex((name) => name.includes("transcript"));
    const composerIndex = children.findIndex((name) => name.includes("composer"));
    expect(transcriptIndex).toBeGreaterThan(-1);
    expect(composerIndex).toBeGreaterThan(transcriptIndex);
  });

  it("scrolls inside the message list so the last reply can never slip off-screen", () => {
    // Regression guard for the off-screen-bottom bug. The fix is in CSS
    // (.message-list carries overflow:auto + min-height:0 and anchors via a
    // first-child margin, not min-height:100% + double justify-content).
    // happy-dom can't resolve cascaded CSS, so we assert the structural
    // contract the CSS keys off: the list is the transcript's single scroller
    // child, and the composer is a sibling after it (not inside the scroller).
    state.history = Array.from({ length: 30 }, (_, i) => ({
      role: i % 2 === 0 ? "user" : "assistant",
      content: `Message ${i}`,
      timestamp: "2026-06-21T00:00:00Z",
    }));
    renderChat();
    const transcript = chat.querySelector("#transcript");
    const list = chat.querySelector(".message-list");
    const composer = chat.querySelector(".composer");
    expect(transcript.contains(list)).toBe(true);
    expect(transcript.contains(composer)).toBe(false);
    expect(list.querySelector(".message")).not.toBeNull();
  });

  it("auto-scrolls the message list to the newest reply when near the bottom", () => {
    state.history = Array.from({ length: 10 }, (_, i) => ({
      role: i % 2 === 0 ? "user" : "assistant",
      content: `Message ${i}`,
      timestamp: "2026-06-21T00:00:00Z",
    }));
    const rafs = [];
    const originalRaf = global.requestAnimationFrame;
    global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
    try {
      renderChat();
      expect(rafs.length).toBe(1);
      const list = chat.querySelector(".message-list");
      // Simulate being near the bottom: scrollHeight=999, clientHeight=900
      // → distance from bottom = 99px < 120px threshold → auto-scroll fires.
      Object.defineProperty(list, "scrollHeight", { value: 999, configurable: true });
      Object.defineProperty(list, "clientHeight", { value: 900, configurable: true });
      rafs[0]();
      expect(list.scrollTop).toBe(999);
    } finally {
      global.requestAnimationFrame = originalRaf;
    }
  });

  it("does NOT auto-scroll when the user has scrolled away from the bottom", () => {
    state.history = Array.from({ length: 10 }, (_, i) => ({
      role: i % 2 === 0 ? "user" : "assistant",
      content: `Message ${i}`,
      timestamp: "2026-06-21T00:00:00Z",
    }));
    const rafs = [];
    const originalRaf = global.requestAnimationFrame;
    global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
    try {
      renderChat();
      const list = chat.querySelector(".message-list");
      // User scrolled up: scrollHeight=999, clientHeight=400, scrollTop=0
      // → distance from bottom = 599px > 120px. Genuine user motion arms the
      // intent latch (wheel/touch/scroll keys/scrollbar drag — here directly);
      // the scroll the gesture produced then releases the pin, so the next
      // render's autoscroll must not yank the view back down.
      Object.defineProperty(list, "scrollHeight", { value: 999, configurable: true });
      Object.defineProperty(list, "clientHeight", { value: 400, configurable: true });
      list.scrollTop = 0;
      transcriptPin.armIntent();
      expect(handleTranscriptScroll(list)).toBe("released");
      rafs[0]();
      // scrollTop should remain 0 (not yanked to 999).
      expect(list.scrollTop).toBe(0);
    } finally {
      global.requestAnimationFrame = originalRaf;
    }
  });

  it("KEEPS auto-scroll when a scroll fires with no user intent (layout shift)", () => {
    // The P0 fix: a bare scroll event — the browser's clamp on content
    // shrink, an image reflow — carries no wheel/touch/key evidence, so it
    // must HOLD the pin instead of killing autoscroll for the rest of a run
    // (the old release-on-any-scroll behavior read as "auto-scroll broken").
    state.history = Array.from({ length: 10 }, (_, i) => ({
      role: i % 2 === 0 ? "user" : "assistant",
      content: `Message ${i}`,
      timestamp: "2026-06-21T00:00:00Z",
    }));
    const rafs = [];
    const originalRaf = global.requestAnimationFrame;
    global.requestAnimationFrame = (cb) => { rafs.push(cb); return rafs.length; };
    try {
      transcriptPin.rePin("ux-test"); // fresh pin (module singleton across tests)
      transcriptPin.armIntent(0); // expire any intent latch leaked from the previous test
      renderChat();
      const list = chat.querySelector(".message-list");
      Object.defineProperty(list, "scrollHeight", { value: 999, configurable: true });
      Object.defineProperty(list, "clientHeight", { value: 400, configurable: true });
      list.scrollTop = 0;
      expect(handleTranscriptScroll(list)).toBe("held"); // no intent → pin holds
      rafs[0]();
      expect(list.scrollTop).toBe(999); // still follows the tail
    } finally {
      global.requestAnimationFrame = originalRaf;
    }
  });

  it("shows a loading skeleton (not the empty state) while history is loading", () => {
    state.history = [];
    state.historyLoading = true;
    renderChat();
    const skeleton = chat.querySelector(".transcript-skeleton");
    expect(skeleton).not.toBeNull();
    // The welcome empty state must not flash before history lands.
    expect(chat.querySelector(".empty-transcript")).toBeNull();
  });

  it("shows the empty state once history has loaded and is empty", () => {
    state.history = [];
    state.historyLoading = false;
    renderChat();
    expect(chat.querySelector(".transcript-skeleton")).toBeNull();
    expect(chat.querySelector(".empty-transcript")).not.toBeNull();
  });

  it("tells the user to send a message when a thread IS selected", () => {
    state.history = [];
    state.historyLoading = false;
    renderChat();
    const text = chat.querySelector(".empty-transcript").textContent;
    expect(text).toContain("Send a message to start this conversation");
    // Don't contradict the user — they just picked/created a thread.
    expect(text).not.toContain("Select a thread or create");
  });

  it("tells the user to pick a thread when no session is selected but threads exist", () => {
    state.selectedSessionId = null;
    state.sessions = [{ session_id: "s-existing", title: "An existing thread" }];
    state.history = [];
    state.historyLoading = false;
    renderChat();
    const text = chat.querySelector(".empty-transcript").textContent;
    expect(text).toContain("Select a thread or create a new one");
  });

  // A brand-new profile has no thread to select, so the old sentence sent a
  // first-run operator looking for a control that does not exist while the
  // composer below was the only way in.
  it("points a first-run operator at the composer when the rail is empty", () => {
    state.selectedSessionId = null;
    state.sessions = [];
    state.history = [];
    state.historyLoading = false;
    renderChat();
    const text = chat.querySelector(".empty-transcript").textContent;
    expect(text).toContain("Type below to start your first thread");
    expect(text).not.toContain("Select a thread");
  });
});

describe("chat composer — edit, queue, and steer affordances", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "Thread", message_count: 2 }];
    state.selectedSessionId = "s1";
    state.centerTab = "chat";
    state.viewMode = "chat";
    state.error = null;
    state.info = { model: "gpt-4o" };
    state.fleet = { agents: [{ agent_id: "gpt-4o", display_name: "GPT-4o", healthy: true }] };
    state.providerConfig = { providers: [] };
    state.agentsMode = { s1: "solo" };
    state.swarm = null;
    state.router = null;
    state.oxloop = null;
    state.attachments = [];
    state.drafts = { s1: "" };
    state.pendingMessage = null;
    state.sendingSessionId = null;
    state.streaming = null;
    state.messageQueue = {};
    state.editingMessageIndex = null;
    state.historyLoading = false;
    state.history = [
      { role: "user", content: "Original request", timestamp: "2026-06-21T00:00:00Z" },
      { role: "assistant", content: "Original answer", timestamp: "2026-06-21T00:00:01Z" },
    ];
  });

  it("renders Edit & resend on an idle user turn", () => {
    renderChat();
    const button = chat.querySelector('[data-action="edit-message"]');
    expect(button).not.toBeNull();
    expect(button.dataset.messageIndex).toBe("0");
    expect(button.textContent).toContain("Edit");
  });

  it("hides Edit & resend during a gateway-driven run; the empty-box pill is Stop", () => {
    // Regression: state.oxloop IS the active run object (assigned from the
    // /oxloop endpoint's active_run), so the gatewayRunActive check must be on
    // state.oxloop directly — not state.oxloop.active_run (which is always
    // undefined). The composer stays LIVE during a gateway run; with no words
    // in the box the one pill is Stop.
    state.oxloop = { run_id: "r1", status: "running" };
    renderChat();
    expect(chat.querySelector('[data-action="edit-message"]')).toBeNull();
    expect(chat.querySelector('textarea[data-input="draft"]').disabled).toBe(false);
    expect(chat.querySelector('[data-action="busy-send"]')).toBeNull();
    expect(chat.querySelector('[data-action="steer-active-run"]')).toBeNull();
    const stopBtn = chat.querySelector('[data-action="cancel-active-run"]');
    expect(stopBtn).not.toBeNull();
    expect(stopBtn.textContent).toMatch(/stop/i);
  });

  it("keeps the composer enabled during a stream; words make the pill the interrupt Send", () => {
    state.drafts.s1 = "Follow up";
    // The queued draft IS the box content — the chip only names the state.
    state.messageQueue.s1 = [{ id: "q1", message: "Follow up", attachments: [], kind: "queued" }];
    state.sendingSessionId = "s1";
    state.streaming = { sessionId: "s1", status: "streaming", content: "" };
    renderChat();
    expect(chat.querySelector('textarea[data-input="draft"]').disabled).toBe(false);
    // Words in the box mid-run: the one pill is the interrupt Send — no raw
    // submit, no Stop sibling, no second send-shaped button to pick between.
    expect(chat.querySelector('button[type="submit"]')).toBeNull();
    expect(chat.querySelector('[data-action="busy-send"]')).not.toBeNull();
    expect(chat.querySelector('[data-action="steer-message"]')).toBeNull();
    expect(chat.querySelector('[data-action="stop-stream"]')).toBeNull();
    expect(chat.querySelector('[data-action="interrupt-active-run"]')).toBeNull();
    const chip = chat.querySelector(".queued-chip");
    expect(chip.textContent).toContain("Queued — runs next turn");
    expect(chat.querySelector('textarea[data-input="draft"]').value).toBe("Follow up");
  });

  it("enables Send with only attachments (no caption), matching the submit handler", () => {
    // chat clients universally allow "send this screenshot with no caption",
    // and the submit handler accepts it — but the Send gate only looked at the
    // draft, so the button stayed dead with no explanation.
    state.attachments = ["/ws/shot.png"];
    renderChat();
    const send = chat.querySelector('button[type="submit"]');
    expect(send).not.toBeNull();
    expect(send.disabled).toBe(false);
  });

  it("still disables Send with an empty draft and no attachments or swarm goal", () => {
    renderChat();
    expect(chat.querySelector('button[type="submit"]').disabled).toBe(true);
  });

  it("replaces an edited turn at its original transcript position while resending", () => {
    state.history = [
      { role: "user", content: "Original request", timestamp: "2026-06-21T00:00:00Z" },
      { role: "assistant", content: "Original answer", timestamp: "2026-06-21T00:00:01Z" },
      { role: "user", content: "Later request", timestamp: "2026-06-21T00:00:02Z" },
    ];
    state.streaming = {
      sessionId: "s1",
      status: "streaming",
      content: "Replacement answer",
      editMessageIndex: 0,
      editedMessage: { role: "user", content: "Edited request", attachments: [] },
    };
    renderChat();
    const users = [...chat.querySelectorAll(".message.user .message-content")];
    expect(users).toHaveLength(1);
    expect(users[0].textContent).toBe("Edited request");
    expect(chat.textContent).not.toContain("Original request");
    expect(chat.textContent).not.toContain("Original answer");
    expect(chat.textContent).not.toContain("Later request");
    expect(chat.textContent).toContain("Replacement answer");
  });

  it("names the edited message in the banner", () => {
    state.editingMessageIndex = 0;
    state.drafts.s1 = "Original request";
    renderChat();
    const banner = chat.querySelector(".editing-message-banner span");
    expect(banner.textContent).toContain('Editing: "Original request"');
    expect(banner.textContent).toContain("resend to replace it");
    // The full text rides in the title for long drafts.
    expect(banner.getAttribute("title")).toBe("Original request");
  });

  it("labels attachment-only edits without an empty quote", () => {
    state.editingMessageIndex = 0;
    state.history = [
      { role: "user", content: "", attachments: [{ path: "/repo/a.png" }], timestamp: "2026-06-21T00:00:00Z" },
    ];
    renderChat();
    const banner = chat.querySelector(".editing-message-banner span");
    expect(banner.textContent).toContain("(attachment-only message)");
  });

  it("the error banner's dismiss button has an accessible name", () => {
    state.error = "boom";
    renderChat();
    const dismiss = chat.querySelector('[data-action="dismiss-error"]');
    expect(dismiss).not.toBeNull();
    expect(dismiss.getAttribute("aria-label")).toBe("Dismiss");
    // The banner announces itself as an alert.
    expect(dismiss.closest(".error-banner").getAttribute("role")).toBe("alert");
  });
});

describe("swarm composer — empty goals stay actionable", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "Swarm", message_count: 0, agent_id: "planner" }];
    state.selectedSessionId = "s1";
    state.centerTab = "chat";
    state.viewMode = "chat";
    state.info = { model: "planner" };
    state.fleet = { agents: [{ agent_id: "planner", display_name: "Planner", healthy: true }] };
    state.providerConfig = { providers: [
      { agent_id: "planner", display_name: "Big Planner", model: "planner-model", role: "big", max_iterations: 15 },
      { agent_id: "worker", display_name: "Small Worker", model: "worker-model", role: "small", max_iterations: 15 },
    ] };
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true }; state.pickerAuto = {};
    state.swarm = null;
    state.drafts = { s1: "" };
    state.attachments = [];
    state.pendingMessage = null;
    state.sendingSessionId = null;
    state.streaming = null;
    state.messageQueue = {};
    state.editingMessageIndex = null;
    state.history = [];
    state.error = null;
  });

  it("disables Launch swarm on an empty goal and explains why", () => {
    renderChat();
    const button = chat.querySelector('[data-form="send-message"] button[type="submit"]');
    expect(button.disabled).toBe(true);
    expect(button.textContent).toBe("Launch swarm");
    expect(button.title).toMatch(/Enter a swarm goal/i);
    // The armed state is visible before the click: composer chrome + the goal
    // placeholder that names what a send will do.
    expect(chat.querySelector(".composer.composer--swarm")).not.toBeNull();
    expect(chat.querySelector('textarea[data-input="draft"]').getAttribute("placeholder"))
      .toBe("Swarm goal — the picked model plans, worker children execute");
  });

  it("enables Launch swarm once a goal is entered", () => {
    state.drafts = { s1: "decompose this task" };
    renderChat();
    const button = chat.querySelector('[data-form="send-message"] button[type="submit"]');
    expect(button.disabled).toBe(false);
  });
});

describe("approval banner — non-modal OxLoop command prompt", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "Approval Thread", message_count: 0 }];
    state.selectedSessionId = "s1";
    state.centerTab = "chat";
    state.viewMode = "chat";
    state.error = null;
    state.info = { model: "gpt-4o" };
    state.fleet = { agents: [{ agent_id: "gpt-4o", display_name: "GPT-4o", healthy: true }] };
    state.providerConfig = { providers: [] };
    state.menuOpen = false;
    state.attachments = [];
    state.pendingMessage = null;
    state.sendingSessionId = null;
    state.history = [];
    state.oxloop = null;
  });

  it("renders no floater when there is no pending approval", () => {
    state.streaming = { pendingApproval: null };
    renderChat();
    expect(chat.querySelector(".approval-floater")).toBeNull();
  });

  it("renders a floater with Approve/Deny buttons when a command is pending", () => {
    // The floater reads state.streaming.pendingApproval (the field the
    // approval_requested SSE activity populates).
    state.streaming = {
      sessionId: "s1",
      pendingApproval: {
        approvalId: "ap1",
        toolCallId: "tc1",
        toolName: "process_exec",
        preview: "rm -rf /tmp/test",
      },
    };
    renderChat();
    const floater = chat.querySelector(".approval-floater");
    expect(floater).not.toBeNull();
    const approve = floater.querySelector('button[data-action="resolve-oxloop"][data-approved="true"]');
    const deny = floater.querySelector('button[data-action="resolve-oxloop"][data-approved="false"]');
    expect(approve).not.toBeNull();
    expect(deny).not.toBeNull();
    expect(approve.dataset.approval).toBe("ap1");
    expect(deny.dataset.approval).toBe("ap1");
    // The command preview is shown.
    expect(floater.textContent).toContain("rm -rf /tmp/test");
    // The tool name is shown.
    expect(floater.textContent).toContain("process_exec");
    // role="alert" announces once; no aria-live (which would re-announce on
    // every streaming-token re-render of the composer subtree).
    expect(floater.getAttribute("role")).toBe("alert");
    expect(floater.hasAttribute("aria-live")).toBe(false);
    // Emphasis ladder: Approve is the single primary —
    // the broader "Always allow" grant reads secondary, Deny is ghost. Two
    // solid primaries once sat side by side on this safety-critical card.
    const always = floater.querySelector('button[data-action="resolve-oxloop"][data-always="true"]');
    expect(always).not.toBeNull();
    expect(approve.classList.contains("primary")).toBe(true);
    expect(always.classList.contains("primary")).toBe(false);
    expect(always.textContent).toBe("Allow in this thread");
    expect(floater.querySelector('[data-action="save-approval-prefix"]')).toBeNull();
    expect(deny.classList.contains("ghost")).toBe(true);
  });

  it("offers to save an ordinary approval prefix, but not an audited one", () => {
    for (const [reason, eligible] of [
      ["process_exec requested command execution", true],
      ["process_exec requested command execution. Audit warning: grants network access", false],
    ]) {
      state.streaming = {
        sessionId: "s1",
        pendingApproval: { approvalId: reason, toolName: "process_exec", preview: "cargo test", reason },
      };
      renderChat();
      expect(Boolean(chat.querySelector('[data-action="save-approval-prefix"][data-prefix="cargo test"]'))).toBe(eligible);
    }
  });
});

describe("question approval — an answer surface, not approve/deny", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "Approval Thread", message_count: 0 }];
    state.selectedSessionId = "s1";
    state.centerTab = "chat";
    state.viewMode = "chat";
    state.error = null;
    state.info = { model: "gpt-4o" };
    state.fleet = { agents: [{ agent_id: "gpt-4o", display_name: "GPT-4o", healthy: true }] };
    state.providerConfig = { providers: [] };
    state.menuOpen = false;
    state.attachments = [];
    state.pendingMessage = null;
    state.sendingSessionId = null;
    state.history = [];
    state.oxloop = null;
  });

  const questionApproval = {
    approvalId: "q1",
    toolCallId: "tc1",
    toolName: "question",
    preview: "Which database?",
    reason: "Which database should the service use?\n  1. PostgreSQL\n  2. SQLite",
  };

  it("renders the full question, option buttons, and a free-text answer input", () => {
    state.streaming = { sessionId: "s1", pendingApproval: questionApproval };
    renderChat();
    const floater = chat.querySelector(".approval-floater--question");
    expect(floater).not.toBeNull();
    // The full question text renders from `reason`, not the ≤120-char preview.
    expect(floater.textContent).toContain("Which database should the service use?");
    // One-click option buttons parsed from the numbered list.
    const options = [...floater.querySelectorAll("button[data-answer]")];
    expect(options.map((b) => b.dataset.answer)).toEqual(["PostgreSQL", "SQLite"]);
    expect(options.map((b) => b.textContent.trim())).toEqual(["PostgreSQL", "SQLite"]);
    expect(options.every((b) => b.dataset.approved === "true" && b.dataset.approval === "q1")).toBe(true);
    // Free-text input for anything outside the options.
    const input = floater.querySelector("[data-question-answer]");
    expect(input).not.toBeNull();
    expect(input.getAttribute("aria-label")).toContain("answer");
    // No raw JSON blob and no generic "wants to run" framing.
    expect(floater.textContent).not.toContain("wants to run");
    expect(floater.textContent).not.toContain('"question"');
  });

  it("labels the verbs for answering: Send answer / Decline", () => {
    state.streaming = { sessionId: "s1", pendingApproval: questionApproval };
    renderChat();
    const floater = chat.querySelector(".approval-floater--question");
    const buttons = [...floater.querySelectorAll('button[data-action="resolve-oxloop"]')];
    const labels = buttons.map((b) => b.textContent.trim());
    expect(labels).toContain("Send answer");
    expect(labels).toContain("Decline");
    expect(labels).not.toContain("Approve");
    expect(labels).not.toContain("Deny");
  });

  it("falls back to the preview line when no reason arrived (older gateways)", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApproval: { ...questionApproval, reason: undefined },
    };
    renderChat();
    const floater = chat.querySelector(".approval-floater--question");
    expect(floater.textContent).toContain("Which database?");
    // No options without the numbered tail; the free-text input remains.
    expect(floater.querySelectorAll("button[data-answer]")).toHaveLength(0);
    expect(floater.querySelector("[data-question-answer]")).not.toBeNull();
  });

  it("renders command approvals exactly as before (no answer surface)", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApproval: { approvalId: "ap1", toolCallId: "tc1", toolName: "process_exec", preview: "npm test" },
    };
    renderChat();
    const floater = chat.querySelector(".approval-floater");
    expect(floater.classList.contains("approval-floater--question")).toBe(false);
    expect(floater.querySelector("[data-question-answer]")).toBeNull();
    expect(floater.querySelector('button[data-answer]')).toBeNull();
  });

  // Structured options (arguments_json): labels + descriptions + multi_select
  // ride the approval payload, so the floater renders description cards
  // without parsing the numbered text preview.
  const structuredQuestion = {
    approvalId: "qs1",
    toolCallId: "tc1",
    toolName: "question",
    preview: "Where should this run?",
    reason: "Where should this run?\n  1. bare metal\n  2. Docker",
    argumentsJson: JSON.stringify({
      question: "Where should this run?",
      options: [
        { label: "bare metal", description: null },
        { label: "Docker", description: "containers on this host" },
      ],
      multi_select: false,
    }),
  };

  it("renders descriptions under labels from the structured payload", () => {
    state.streaming = { sessionId: "s1", pendingApproval: structuredQuestion };
    renderChat();
    const floater = chat.querySelector(".approval-floater--question");
    // Single-select keeps one-click resolve buttons carrying the label.
    const options = [...floater.querySelectorAll('button[data-action="resolve-oxloop"][data-answer]')];
    expect(options.map((b) => b.dataset.answer)).toEqual(["bare metal", "Docker"]);
    // The description renders as a subline; no raw JSON leaks.
    expect(floater.textContent).toContain("containers on this host");
    expect(floater.querySelectorAll(".approval-question-option-desc")).toHaveLength(1);
    expect(floater.textContent).not.toContain("multi_select");
    // The question comes from the structured payload.
    expect(floater.textContent).toContain("Where should this run?");
  });

  it("multi-select renders toggles that fill the answer input, resolved by Send answer", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApproval: {
        ...structuredQuestion,
        argumentsJson: JSON.stringify({
          question: "Which suites should run?",
          options: [
            { label: "unit" },
            { label: "integration", description: "hits real services" },
          ],
          multi_select: true,
        }),
      },
    };
    renderChat();
    const floater = chat.querySelector(".approval-floater--question");
    // Toggles, not one-click answers.
    expect(floater.querySelectorAll("button[data-answer]")).toHaveLength(0);
    const toggles = [...floater.querySelectorAll('button[data-action="toggle-question-option"]')];
    expect(toggles.map((b) => b.dataset.optionLabel)).toEqual(["unit", "integration"]);

    // Toggle both picks: pressed states flip and the joined labels land in
    // the card's answer input — the exact input resolve-oxloop reads.
    for (const button of toggles) {
      clicks["toggle-question-option"]({ target: button });
    }
    expect(toggles.every((b) => b.getAttribute("aria-pressed") === "true")).toBe(true);
    const input = floater.querySelector("[data-question-answer]");
    expect(input.value).toBe("unit, integration");

    // Untoggling one removes just that pick.
    clicks["toggle-question-option"]({ target: toggles[0] });
    expect(toggles[0].getAttribute("aria-pressed")).toBe("false");
    expect(input.value).toBe("integration");

    // "Send answer" resolves through the normal path with the input's text —
    // a multi-pick answer rides resolved_by like typed text, no new wire.
    const sendAnswer = [...floater.querySelectorAll('button[data-action="resolve-oxloop"]')]
      .find((b) => b.textContent.trim() === "Send answer");
    expect(sendAnswer).not.toBeUndefined();
    expect(sendAnswer.dataset.answer).toBeUndefined();
  });

  it("falls back to text-parsed options when arguments_json is absent", () => {
    state.streaming = {
      sessionId: "s1",
      pendingApproval: { ...structuredQuestion, argumentsJson: undefined },
    };
    renderChat();
    const floater = chat.querySelector(".approval-floater--question");
    const options = [...floater.querySelectorAll("button[data-answer]")];
    expect(options.map((b) => b.dataset.answer)).toEqual(["bare metal", "Docker"]);
    // No descriptions without the structured payload.
    expect(floater.querySelectorAll(".approval-question-option-desc")).toHaveLength(0);
  });
});

describe("question approval — the answer survives every re-render", () => {
  // The operator-filed bug: with the floater up, a typed answer and a
  // multi-select pick kept getting erased, so the card was unusable at typing
  // speed. Both lived in live DOM state morphdom re-imposed on every patch that
  // reached them — the answer input's empty template `value` and the toggles'
  // template `aria-pressed="false"` — and a run parked on a question keeps
  // painting the chat pane: the next card of a question batch arrives, a
  // mid-run history reload lands, a sibling card is answered. The operator's
  // own answer is the one thing the template must not own, so the card's
  // controls carry a live-state key and patch() leaves them alone.
  // A multi-select question card. The id is per-test: a control's live state
  // now survives across tests' renders on purpose, so a fresh id is what makes
  // each case start from a card nobody has answered yet.
  let approvalSeq = 0;
  let approval;

  const questionApproval = (approvalId) => ({
    approvalId,
    toolCallId: `tc-${approvalId}`,
    toolName: "question",
    preview: "Which suites should run?",
    reason: "Which suites should run?",
    argumentsJson: JSON.stringify({
      question: "Which suites should run?",
      options: [{ label: "unit" }, { label: "integration" }],
      multi_select: true,
    }),
  });

  // The two paints that were wiping the answer while the question waited, each
  // of which really changes the chat pane's markup.
  function batchGrows() {
    const next = questionApproval(`${approval.approvalId}-next`);
    state.streaming.pendingApprovals = [approval, next];
    state.streaming.pendingApproval = next;
    renderChat();
  }

  function historyReload() {
    state.history = [{ role: "assistant", content: "checking the suites" }];
    renderChat();
  }

  // patch() skips an identical render, so a "repaint" that changes no markup
  // would leave these tests green for the wrong reason. Every repaint asserts
  // it really re-diffed the pane.
  function repaint(fn) {
    const before = chat.innerHTML;
    fn();
    expect(chat.innerHTML).not.toBe(before);
  }

  // A batch's cards are answered one at a time. Pick an option on the SECOND
  // card, edit its reflected answer, then answer the first: the resolve clears
  // its card optimistically and re-renders, which would otherwise rewrite
  // every card below the answered one.
  function answerFirstCardOfTheBatch() {
    batchGrows();
    const cards = [...chat.querySelectorAll(".approval-floater")];
    // Pick an option, then edit the reflected answer — the card's own flow.
    clicks["toggle-question-option"]({ target: cards[1].querySelector('[data-action="toggle-question-option"]') });
    const second = cards[1].querySelector("[data-question-answer]");
    type(second, "unit on its own is fine");
    repaint(() => {
      clicks["resolve-oxloop"]({ target: cards[0].querySelector('button[data-action="resolve-oxloop"]') });
    });
  }

  function type(input, value) {
    input.value = value;
    input.dispatchEvent(new Event("input", { bubbles: true }));
  }

  beforeEach(() => {
    approvalSeq += 1;
    approval = questionApproval(`qm${approvalSeq}`);
    state.sessions = [{ session_id: "s1", title: "Approval Thread", message_count: 0 }];
    state.selectedSessionId = "s1";
    state.centerTab = "chat";
    state.viewMode = "chat";
    state.error = null;
    state.info = { model: "gpt-4o" };
    state.fleet = { agents: [{ agent_id: "gpt-4o", display_name: "GPT-4o", healthy: true }] };
    state.providerConfig = { providers: [] };
    state.menuOpen = false;
    state.attachments = [];
    state.pendingMessage = null;
    state.sendingSessionId = null;
    state.history = [];
    state.oxloop = null;
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      events: [],
      activeTool: { toolCallId: approval.toolCallId, name: "question", argumentsJson: "{}" },
      pendingApprovals: [approval],
      pendingApproval: approval,
    };
  });

  // These cases leave a LIVE run in state.streaming (a run parked on a
  // question); the composer reads that as busy, so the next block would
  // inherit it. Everything else this describe touches is reset per test.
  afterEach(() => {
    state.streaming = null;
  });

  for (const [label, paint] of [
    ["the next card of the batch", batchGrows],
    ["a mid-run history reload", historyReload],
  ]) {
    it(`keeps typed answer text across ${label}`, () => {
      renderChat();
      const input = chat.querySelector("[data-question-answer]");
      type(input, "run the fast ones");
      repaint(paint);
      // Same node, same text — the operator is mid-sentence.
      expect(chat.querySelector("[data-question-answer]")).toBe(input);
      expect(input.value).toBe("run the fast ones");
    });

    it(`keeps multi-select picks across ${label}`, () => {
      renderChat();
      const toggles = [...chat.querySelectorAll('button[data-action="toggle-question-option"]')];
      clicks["toggle-question-option"]({ target: toggles[1] });
      expect(toggles[1].getAttribute("aria-pressed")).toBe("true");
      repaint(paint);
      const after = [...chat.querySelectorAll('button[data-action="toggle-question-option"]')];
      expect(after[1].getAttribute("aria-pressed")).toBe("true");
      expect(after[0].getAttribute("aria-pressed")).toBe("false");
      // The pick is still what "Send answer" would send.
      expect(chat.querySelector("[data-question-answer]").value).toBe("integration");
    });
  }

  it("keeps the pending card's answer when a sibling card of the batch is answered", () => {
    answerFirstCardOfTheBatch();
    const cards = [...chat.querySelectorAll(".approval-floater")];
    expect(cards).toHaveLength(1);
    expect(cards[0].querySelector("[data-question-answer]").value).toBe("unit on its own is fine");
    // And the pick that card was holding is still pressed.
    expect(
      cards[0].querySelector('[data-action="toggle-question-option"]').getAttribute("aria-pressed"),
    ).toBe("true");
  });

  it("sends the surviving text as the answer, not the empty template", () => {
    renderChat();
    type(chat.querySelector("[data-question-answer]"), "docker compose, then CI");
    repaint(historyReload);
    const send = [...chat.querySelectorAll('button[data-action="resolve-oxloop"]')]
      .find((b) => b.textContent.trim() === "Send answer");
    const card = send.closest(".approval-floater");
    expect(card.querySelector("[data-question-answer]").value.trim()).toBe("docker compose, then CI");
  });

  it("keeps the caret in the answer while unrelated paints land", () => {
    renderChat();
    const input = chat.querySelector("[data-question-answer]");
    type(input, "run the fast ones");
    input.focus();
    input.setSelectionRange(4, 4);
    repaint(batchGrows);
    expect(chat.querySelector("[data-question-answer]")).toBe(input);
    expect(document.activeElement).toBe(input);
  });

  it("drops a stale answer when a different approval takes the card's place", () => {
    // Approval hygiene: a resolved card's answer must not follow a new
    // question into the reused node.
    renderChat();
    type(chat.querySelector("[data-question-answer]"), "the first answer");
    state.streaming.pendingApprovals = [questionApproval(`${approval.approvalId}-other`)];
    state.streaming.pendingApproval = state.streaming.pendingApprovals[0];
    renderChat();
    expect(chat.querySelector("[data-question-answer]").value).toBe("");
  });
});

describe("workspaceChip — the thread's workspace is visible on the chat surface", () => {
  // The seeded empty-workspace incident: a fresh thread silently got an
  // auto-created empty folder and the chat surface showed no workspace at
  // all. The chip (agent row) names the folder, with the full path on hover,
  // and marks auto-created ones so an operator can tell "folder nobody
  // chose" from a bound project.
  it("names an explicitly bound project folder with the full path on hover", () => {
    const html = workspaceChip({ message_count: 0, project_root: "/Users/me/Developer/notes_app" });
    expect(html).toContain("workspace-signal");
    expect(html).toContain("notes_app");
    expect(html).toContain('title="/Users/me/Developer/notes_app"');
    expect(html).not.toContain("· auto");
  });

  it("marks a gateway auto-created workspace folder as auto", () => {
    state.info = { workspace: "/Users/me/.oxagent/workspaces" };
    const html = workspaceChip({
      message_count: 0,
      project_root: "/Users/me/.oxagent/workspaces/new_thread_2119-55f3cae35e95c7cb",
    });
    expect(html).toContain("workspace-signal--auto");
    expect(html).toContain("· auto");
    expect(html).toContain("auto-created for this thread");
    delete state.info;
  });

  it("shows no workspace chip when the session has no project root", () => {
    const html = workspaceChip({ message_count: 3 });
    expect(html).not.toContain("workspace-signal");
  });

  it("renders inside the header's agent row", () => {
    state.sessions = [{ session_id: "s1", title: "T", message_count: 1, project_root: "/repo" }];
    state.selectedSessionId = "s1";
    const node = parse(chatHeader(state.sessions[0]));
    const agentRow = node.querySelector(".agent-row");
    expect(agentRow).not.toBeNull();
    expect(agentRow.querySelector(".workspace-signal")).not.toBeNull();
  });
});

describe("confirm dialogs name their verb", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");

  it("every confirmModal call in actions/ carries an explicit confirmLabel", () => {
    const actionsDir = join(import.meta.dirname, "../actions");
    const files = [
      "shell.js", "sessions.js", "swarm.js", "benchmark-runs.js", "skills.js",
      "_internal.js", "benchmark-authoring.js", "router.js", "project.js", "providers.js",
    ].map((f) => join(actionsDir, f));
    let calls = 0;
    let labeled = 0;
    for (const p of files) {
      const src = readFileSync(p, "utf8");
      calls += (src.match(/confirmModal\(\{/g) || []).length;
      labeled += (src.match(/confirmLabel:/g) || []).length;
    }
    expect(calls).toBeGreaterThanOrEqual(28);
    expect(labeled).toBe(calls);
  });
});

// Clipboard failure disclosure. Clipboard.writeText REJECTS on
// permission denial or an unfocused document — a bare try/catch never sees
// it, so the copy fails silently. All clipboard actions must route both
// promise branches through a toast (the copy-pairing-link precedent); the
// code-block copy awaits and toasts on failure.
describe("clipboard failure disclosure", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");

  it("no clipboard writeText call is fire-and-forget in actions/", () => {
    const actionsDir = join(import.meta.dirname, "../actions");
    const offenders = [];
    const files = ["sessions.js", "shell.js", "swarm.js", "project.js", "providers.js"];
    for (const f of files) {
      const src = readFileSync(join(actionsDir, f), "utf8");
      for (const m of src.matchAll(/navigator\.clipboard[?.]*\.?writeText\([^;]*\);/g)) {
        const call = m[0];
        if (!call.includes(".then") && !call.includes("await")) offenders.push(`${f}: ${call.slice(0, 70)}`);
      }
    }
    expect(offenders).toEqual([]);
  });

});

// Data-action wiring graph. Every static data-action rendered by
// src/render must reach a handler — either a registered named handler in
// actions/ or one of the change/pointer-delegated actions handled inline in
// actions.js (selects and the terminal resize handle). A name that drifts
// out of sync renders a dead button; this pin fails at build time instead.
describe("data-action wiring graph", () => {
  const { readFileSync, readdirSync, statSync } = require("node:fs");
  const { join } = require("node:path");

  // Wired outside the named-handler registry: <select>/change delegation and
  // the pointer-based terminal resize handle (documented in actions.js).
  const CHANGE_WIRED = new Set([
    "auto-engine-change", "provider-preset", "select-agent",
    "swarm-apply-policy", "swarm-approval-policy", "swarm-child-sandbox",
    "swarm-worker-thinking", "crew-picker",
    "terminal-resize",
  ]);

  it("every statically rendered data-action has a registered handler", () => {
    const renderDir = join(import.meta.dirname, "../render");
    const renderFiles = [];
    const walk = (dir) => {
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) renderFiles.push(full);
      }
    };
    walk(renderDir);

    const actionsDir = join(import.meta.dirname, "../actions");
    const actionFiles = readdirSync(actionsDir)
      .filter((f) => f.endsWith(".js") && !f.endsWith(".test.js"))
      .map((f) => join(actionsDir, f));
    actionFiles.push(join(import.meta.dirname, "../actions.js"));

    const handlers = new Set();
    for (const p of actionFiles) {
      const src = readFileSync(p, "utf8");
      for (const m of src.matchAll(/"([a-z0-9-]+)"\s*\(/g)) handlers.add(m[1]);
    }

    const dead = [];
    for (const p of renderFiles) {
      const src = readFileSync(p, "utf8");
      for (const m of src.matchAll(/data-action="([a-z0-9-]+)"/g)) {
        const name = m[1];
        if (!handlers.has(name) && !CHANGE_WIRED.has(name)) {
          dead.push(`${p.replace(renderDir, "render")}: ${name}`);
        }
      }
    }
    expect(dead).toEqual([]);
  });
});

// Data-form submit wiring graph — the sibling of the
// click sweep. Every data-form rendered by src/render must reach a submit
// handler: either a key in the merged `submits` object (quoted or shorthand
// method keys, matched by the handler-definition regex below) or the inline
// special case (the generic confirm form pops its stashed callback in the
// dispatcher). A name that drifts renders a form whose submit does nothing.
describe("data-form submit wiring graph", () => {
  const { readFileSync, readdirSync, statSync } = require("node:fs");
  const { join } = require("node:path");

  it("every statically rendered data-form has a submit handler", () => {
    const renderDir = join(import.meta.dirname, "../render");
    const renderFiles = [];
    const walk = (dir) => {
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) renderFiles.push(full);
      }
    };
    walk(renderDir);

    const actionsDir = join(import.meta.dirname, "../actions");
    const actionFiles = readdirSync(actionsDir)
      .filter((f) => f.endsWith(".js") && !f.endsWith(".test.js"))
      .map((f) => join(actionsDir, f));
    actionFiles.push(join(import.meta.dirname, "../actions.js"));

    const handlers = new Set(["confirm"]); // dispatcher special case
    for (const p of actionFiles) {
      const src = readFileSync(p, "utf8");
      // quoted keys: "name"({ data }) — shorthand keys: name({ data })
      for (const m of src.matchAll(/^ {2}(?:async )?(?:"([a-z0-9-]+)"|([a-z0-9-]+))\(/gm)) {
        handlers.add(m[1] || m[2]);
      }
    }

    const orphanForms = [];
    for (const p of renderFiles) {
      const src = readFileSync(p, "utf8");
      for (const m of src.matchAll(/data-form="([a-z0-9-]+)"/g)) {
        if (!handlers.has(m[1])) orphanForms.push(`${p.replace(renderDir, "render")}: ${m[1]}`);
      }
    }
    expect(orphanForms).toEqual([]);
  });
});

// The one sanctioned native window.confirm. The editor's
// closeModalGuarded uses the native dialog DELIBERATELY — an in-app
// confirmModal would overwrite modalContent and destroy the editor form's
// live DOM (in-progress input values) before the user decides, which is the
// exact data-loss path the guard exists to prevent. A well-meaning refactor
// to confirmModal would reintroduce that loss; this pin makes the exception
// explicit and guarded.
describe("sanctioned native dialog exception", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");

  it("closeModalGuarded still uses the DOM-safe native confirm", () => {
    const src = readFileSync(join(import.meta.dirname, "../actions/_internal.js"), "utf8");
    expect(src).toMatch(/window\.confirm\("This benchmark has unsaved changes\. Discard the whole suite\?"\)/);
  });

  it("no other native alert/confirm/prompt creeps in", () => {
    const { readdirSync: ls } = require("node:fs");
    const actionsDir = join(import.meta.dirname, "../actions");
    const files = [
      ...ls(actionsDir).filter((f) => f.endsWith(".js") && !f.endsWith(".test.js")).map((f) => join(actionsDir, f)),
      join(import.meta.dirname, "../actions.js"),
    ];
    const offenders = [];
    for (const p of files) {
      const src = readFileSync(p, "utf8");
      for (const m of src.matchAll(/(?<![.\w])(?:window\.)?(?:alert|prompt)\(/g)) {
        offenders.push(`${p}: ${m[0]}`);
      }
    }
    expect(offenders).toEqual([]);
  });
});

// Toast TTL tiering + Escape peel order.
//
// toastTtl: failure messages need longer to read (5s), actionable toasts
// linger longest (6s), success/info vanish quickly (3s) — a tiered TTL, not
// one flat cadence.
//
// Escape peel: the handler peels topmost-first — composer listboxes handle
// their own Esc, then the modal early-returns (native dialog + dirty guard
// own it), a focused filter clears itself before any overlay peels, and card
// menus close before the gear menu, restoring focus to the trigger each time.
describe("toast TTL tiering + Escape peel order", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const internal = () => readFileSync(join(import.meta.dirname, "../render/_internal.js"), "utf8");
  const actions = () => readFileSync(join(import.meta.dirname, "../actions.js"), "utf8");

  it("menu peel restores focus to the trigger", () => {
    const src = actions();
    expect(src).toMatch(/restoreOverflowMenuFocus\(closingTrigger\)/);
  });
});

// Keyboard binding integrity. The global listener registers
// exactly three modifier bindings (K search, N new thread, B nav rail — all
// gated on !modal.open), bare 1-4 for tab order, ? and / for the cheatsheet,
// and Esc for the layer peel. The cheatsheet lists the same set with the
// platform-appropriate glyph. A duplicate binding would shadow silently; a
// cheatsheet row without a listener would be a dead promise.
describe("keyboard binding integrity", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");

  it("registers exactly the three modifier bindings, all modal-gated", () => {
    const src = readFileSync(join(import.meta.dirname, "../actions.js"), "utf8");
    for (const key of ["k", "n", "b"]) {
      expect(src).toMatch(
        new RegExp(`mod && event\\.key\\.toLowerCase\\(\\) === "${key}" && !modal\\.open`),
      );
    }
  });

  it("the cheatsheet lists the bindings with the platform modifier", () => {
    const src = readFileSync(join(import.meta.dirname, "../render/modals-skills.js"), "utf8");
    expect(src).toMatch(/isMac \? "⌘" : "Ctrl"/);
    for (const row of ["Focus thread search", "New Thread", "Toggle nav rail"]) {
      expect(src).toContain(row);
    }
  });
});

// Context-kind wiring contract. Every data-context literal rendered
// must be either a kind dispatched in contextMenuItems (a `kind === "…"`
// branch) or a documented walk-up anchor (feedback strips with no items of
// their own — R34 climbs to the message ancestor). A new kind rendered
// without a branch renders a menu that silently does nothing.
describe("context-kind wiring", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");

  it("every rendered data-context is dispatched or a sanctioned walk-up anchor", () => {
    const { readdirSync, statSync } = require("node:fs");
    const renderDir = join(import.meta.dirname, "../render");
    let rendered = new Set();
    const walk = (dir) => {
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) {
          const src = readFileSync(full, "utf8");
          for (const m of src.matchAll(/data-context="([a-z-]+)"/g)) rendered.add(m[1]);
        }
      }
    };
    walk(renderDir);

    const actionsSrc = readFileSync(join(import.meta.dirname, "../actions.js"), "utf8");
    const dispatched = new Set(
      [...actionsSrc.matchAll(/kind === "([a-z-]+)"/g)].map((m) => m[1]),
    );
    // Walk-up anchors: no items of their own by design (R34 climbs to message).
    const anchors = new Set(["message-feedback", "message-rating", "session-feedback"]);

    const dead = [...rendered].filter((k) => !dispatched.has(k) && !anchors.has(k));
    expect(dead).toEqual([]);
  });
});

// The "esc to interrupt" hint is a promise — after overlays peel,
// Esc must reach a run-interrupt for every run mode (client stream, gateway
// oxloop background run, swarm, router), and must NOT fire from an editable
// field (the composer stays editable mid-stream for queued follow-ups; an
// JS-selector resolution census — the consumer-side sibling of the
// Class census. A querySelector('.foo') whose name appears nowhere
// in any template, index.html, or runtime mount (createElement + .id) is a
// silent null deref. Deliberately conservative: a name resolves if it
// appears ANYWHERE in non-test source or index.html (substring, not token
// match), so compound classes, conditional class strings, dynamic mounts,
// and selector-embedded names all count. The pin therefore only flags true
// typos — which is exactly the class of failure (silent null) worth a gate.
describe("JS-selector resolution census", () => {
  const { readdirSync, statSync, readFileSync } = require("node:fs");
  const { join } = require("node:path");

  it("every static querySelector id/class name appears somewhere in the app source", () => {
    const files = [];
    const walk = (dir) => {
      if (/\/lib$/.test(dir)) return; // vendored
      for (const entry of readdirSync(dir)) {
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) walk(full);
        else if (entry.endsWith(".js") && !entry.endsWith(".test.js")) files.push(full);
      }
    };
    walk(join(import.meta.dirname, ".."));
    files.push(join(import.meta.dirname, "../../index.html"));
    // The resolution corpus strips every querySelector argument occurrence —
    // otherwise a queried-but-unresolvable name "resolves" via its own
    // Selector string (planted-probe lesson).
    const corpus = files
      .map((p) => readFileSync(p, "utf8"))
      .join("\n")
      .replace(/(?<!:)\/\/[^\n]*/g, "")
      .replace(/querySelector(?:All)?\(\s*`?["'][#.][\w-]+["']/g, "");
    const offenders = [];
    for (const path of files) {
      if (!path.endsWith(".js")) continue;
      const src = readFileSync(path, "utf8").replace(/(?<!:)\/\/[^\n]*/g, "");
      const rel = path.split("/src/")[1] ?? path;
      for (const m of src.matchAll(/querySelector(?:All)?\(\s*`?["']([#.][\w-]+)["']/g)) {
        const name = m[1].slice(1);
        if (!corpus.includes(name)) offenders.push(`${rel}: ${m[1]}`);
      }
    }
    expect(offenders).toEqual([]);
  });
});

describe("the queued draft lives in the composer", () => {
  beforeEach(() => {
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.selectedSessionId = "s1";
    state.drafts = { s1: "Lost question" };
    state.attachments = ["/ws/a.png"];
    state.sendingSessionId = "s1";
    state.streaming = { sessionId: "s1", status: "streaming", content: "" };
    state.messageQueue = { s1: [] };
    localStorage.removeItem("oxagent.drafts");
  });

  it("queuing replaces the queued draft instead of appending a second copy", async () => {
    // The queued words stay in the composer, so a second queue would be a
    // second copy of text the operator can already see and edit.
    const { queueMessage } = await import("../state/streaming.js");
    expect(queueMessage("Lost question", ["/ws/a.png"], "queued")).toBeTruthy();
    expect(queueMessage("replaced question", [], "queued")).toBeTruthy();
    expect(state.messageQueue.s1).toHaveLength(1);
    expect(state.messageQueue.s1[0].message).toBe("replaced question");
  });

  it("keeps the words in the composer — queuing does not empty the box", async () => {
    const { queueMessage } = await import("../state/streaming.js");
    queueMessage("Lost question", ["/ws/a.png"], "queued");
    expect(state.drafts.s1).toBe("Lost question");
    expect(state.attachments).toEqual(["/ws/a.png"]);
  });

  it("unqueueing drops the armed state; the words stay in the box", async () => {
    const { queueMessage } = await import("../state/streaming.js");
    queueMessage("Lost question", [], "queued");
    clicks["unqueue-draft"]();
    expect(state.messageQueue.s1).toEqual([]);
    expect(state.drafts.s1).toBe("Lost question");
  });

  it("typing edits the queued message — the box is the truth", async () => {
    const { queueMessage, syncQueuedDraft } = await import("../state/streaming.js");
    queueMessage("Lost question", [], "queued");
    state.drafts.s1 = "edited question";
    syncQueuedDraft();
    expect(state.messageQueue.s1[0].message).toBe("edited question");
  });

  it("emptying the box disarms the queue", async () => {
    const { queueMessage, syncQueuedDraft } = await import("../state/streaming.js");
    queueMessage("Lost question", [], "queued");
    state.drafts.s1 = "";
    state.attachments = [];
    syncQueuedDraft();
    expect(state.messageQueue.s1).toEqual([]);
  });
});
