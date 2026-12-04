// Tests for the Brain Router (Auto mode) render surface (render/router.js):
// the live decision banner/summary card, the Auto settings modal, and the
// decision-history modal. The composer-side Auto affordances live in the
// model picker (render/composer.js) — see composer.test.js. Pure HTML-string
// asserts over `state` via the harness DOM parser.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, parse, invokeMock } from "../test/_harness.js";
import { routerBanner, autoSettingsModal, engineDescription, routerHistoryModal } from "./router.js";

beforeEach(() => {
  localStorage.clear();
  state.selectedSessionId = "s1";
  state.router = null;
  state.routerSettings = null;
  state.agentsMode = {};
  state.pickerAuto = {};
});

describe("routerBanner", () => {
  it("returns empty when there is no router state for the active session", () => {
    expect(routerBanner()).toBe("");
  });

  it("shows the thinking badge + Routing status while launching", () => {
    state.router = { sessionId: "s1", status: "launching", routerRunId: "r1", decision: null };
    const html = routerBanner();
    expect(html).toContain("router-badge--thinking");
    expect(html).toContain("Routing");
    // The thinking-dots row must be three empty spans (the animated dots), with
    // "Routing" as a sibling label — NOT "Routing" as the dots element's text
    // content (which the CSS treats as the dots row, producing no visible label).
    const node = parse(html);
    const dots = node.querySelector(".thinking-dots");
    expect(dots).not.toBeNull();
    expect(dots.children).toHaveLength(3);
    expect(dots.textContent.trim()).toBe("");
    expect(node.querySelector(".router-badge--thinking")?.textContent).toContain("Routing");
  });

  it("renders the decision badge once the decision lands", () => {
    state.router = {
      sessionId: "s1",
      status: "running",
      routerRunId: "r1",
      decision: {
        chosen_agent: "cloud",
        chosen_role: "big",
        strategy: "prompt",
        confidence: 0.92,
        rationale: "coding task",
        router_tokens: 15,
        router_latency_ms: 120,
      },
    };
    const html = routerBanner();
    expect(html).toContain("→ cloud");
    expect(html).toContain("Big Brain");
    expect(html).toContain("Router model");
    expect(html).toContain("92%");
    expect(html).toContain("coding task");
    expect(html).toContain("Running");
  });

  it("labels the small-brain role on a small-brain decision", () => {
    state.router = {
      sessionId: "s1",
      status: "running",
      routerRunId: "r1",
      decision: { chosen_agent: "grug", chosen_role: "small", strategy: "deterministic", confidence: 0.6, rationale: "quick", router_tokens: null, router_latency_ms: 1 },
    };
    const html = routerBanner();
    expect(html).toContain("→ grug");
    expect(html).toContain("Small Brain");
    expect(html).toContain("Heuristic");
  });

  it("renders the summary card on completion with status + dismiss", () => {
    state.router = {
      sessionId: "s1",
      status: "completed",
      routerRunId: "r1",
      decision: { chosen_agent: "cloud", chosen_role: "big", strategy: "prompt", confidence: 0.9, rationale: "x", router_tokens: 5, router_latency_ms: 10 },
      tokensUsed: 200,
      durationMs: 1500,
      error: null,
    };
    const html = routerBanner();
    expect(html).toContain("Completed");
    expect(html).toContain("dismiss-router");
    // The decision-history surface rides the summary card (the #763 follow-up
    // consumer) — one click opens the per-session list.
    expect(html).toContain('data-action="router-history"');
    // No retry button on a successful completion.
    expect(html).not.toContain("retry-router");
  });

  it("renders a retry button on a failed run", () => {
    state.router = {
      sessionId: "s1",
      status: "failed",
      routerRunId: "r1",
      decision: { chosen_agent: "cloud", chosen_role: "big", strategy: "prompt", confidence: 0.9, rationale: "x", router_tokens: 5, router_latency_ms: 10 },
      tokensUsed: null,
      durationMs: 100,
      error: "provider down",
    };
    const html = routerBanner();
    expect(html).toContain("Failed");
    expect(html).toContain("provider down");
    expect(html).toContain("retry-router");
  });
});

describe("engineDescription", () => {
  it("returns a non-empty description for each known engine", () => {
    expect(engineDescription("prompt")).toMatch(/model/i);
    expect(engineDescription("deterministic")).toMatch(/keyword|rule/i);
    expect(engineDescription("classifier")).toMatch(/decision provider/i);
    // The complexity engine was removed — prompt + deterministic is the pair.
    expect(engineDescription("complexity")).toBe("");
  });
  it("returns empty string for unknown keys", () => {
    expect(engineDescription("nope")).toBe("");
  });
});

describe("autoSettingsModal", () => {
  const sampleSettings = {
    enabled: true,
    engine: "prompt",
    router_model: null,
    prefer_local: true,
    max_message_chars: 4000,
    cohort: { label: null, members: [] },
    available_agents: [
      { name: "grug", role: "small", model: "deepseek-flash", provider_type: "cloud" },
      { name: "kimi", role: "big", model: "kimi-k2", provider_type: "cloud" },
    ],
  };

  it("renders a loading state when settings are not loaded yet", () => {
    state.routerSettings = null;
    autoSettingsModal();
    // simpleModal writes into #modalContent; assert the loading placeholder.
    expect(document.getElementById("modalContent").textContent).toContain("Loading");
  });

  it("renders the engine select with the current engine selected", () => {
    state.routerSettings = { ...sampleSettings, engine: "deterministic" };
    autoSettingsModal();
    const form = document.querySelector('[data-form="auto-settings"]');
    expect(form).toBeTruthy();
    const select = form.querySelector('[name="engine"]');
    expect(select.value).toBe("deterministic");
    // The description under the select matches the engine.
    expect(form.querySelector("[data-auto-engine-desc]").textContent).toMatch(/keyword|rule/i);
  });

  it("renders one roster row per available agent and pre-checks all when cohort is empty", () => {
    state.routerSettings = sampleSettings;
    autoSettingsModal();
    const form = document.querySelector('[data-form="auto-settings"]');
    const rows = form.querySelectorAll(".auto-roster-row[data-agent]");
    expect(rows.length).toBe(2);
    const checks = form.querySelectorAll('[name="cohort-include"]');
    expect(Array.from(checks).every((c) => c.checked)).toBe(true);
  });

  it("pre-checks only cohort members when the cohort is non-empty", () => {
    state.routerSettings = {
      ...sampleSettings,
      cohort: {
        label: "team",
        members: [{ name: "grug", priority: 5, execution_only: false }],
      },
    };
    autoSettingsModal();
    const form = document.querySelector('[data-form="auto-settings"]');
    const grugBox = form.querySelector('[name="cohort-include"][value="grug"]');
    const kimiBox = form.querySelector('[name="cohort-include"][value="kimi"]');
    expect(grugBox.checked).toBe(true);
    expect(kimiBox.checked).toBe(false);
    // Priority slider reflects the member override.
    const grugPriority = form.querySelector('[name="cohort-priority"][data-agent="grug"]');
    expect(Number(grugPriority.value)).toBe(5);
  });

  it("shows the empty-roster message when no agents are configured", () => {
    state.routerSettings = { ...sampleSettings, available_agents: [] };
    autoSettingsModal();
    const form = document.querySelector('[data-form="auto-settings"]');
    expect(form.querySelector(".auto-roster-empty")).toBeTruthy();
  });

  it("lists all configured agents as router-model candidates, small brains first", () => {
    state.routerSettings = sampleSettings;
    autoSettingsModal();
    const form = document.querySelector('[data-form="auto-settings"]');
    const opts = Array.from(form.querySelector('[name="router_model"]').options).map((o) => o.value);
    // First option is the "Default" (empty value); small brain precedes big.
    expect(opts[0]).toBe("");
    expect(opts.indexOf("grug")).toBeLessThan(opts.indexOf("kimi"));
  });
});

describe("autoHint is gone — Auto routing is armed by the slash command", () => {
  it("no longer exports the Auto hint bar", async () => {
    const router = await import("./router.js");
    expect(router.autoHint).toBeUndefined();
  });

  it("retry-router re-arms the one-shot Auto flag before relaunching", async () => {
    // The retry path must route the relaunched turn too — arming happens
    // BEFORE launchRouter so a failed relaunch still leaves Auto armed for the
    // next send (pick-and-pin only takes over once a winner lands).
    invokeMock.mockReset();
    invokeMock.mockRejectedValue(new Error("gateway down"));
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.router = { sessionId: "s1", status: "failed", message: "fix the failing test", routerRunId: "r1" };
    const { clicks } = await import("../actions/router.js");
    clicks["retry-router"]();
    expect(state.pickerAuto.s1).toBe(true);
    await vi.waitFor(() => expect(state.router?.status).toBe("failed"));
    expect(state.pickerAuto.s1).toBe(true);
  });
});

describe("routerHistoryModal", () => {
  it("renders the decision list with the CLI's row wording and the honest empty state", () => {
    state.routerHistory = {
      sessionId: "s1",
      runs: [
        {
          router_run_id: "rr-2",
          message_excerpt: "fix the failing test",
          status: "failed",
          chosen_agent: "big-1",
          chosen_role: "big",
          strategy: "prompt",
          confidence: 0.87,
          rationale: "coding-heavy failure",
          error: "provider timeout",
        },
        {
          router_run_id: "rr-1",
          message_excerpt: "sort the list",
          status: "completed",
          chosen_agent: "small-2",
          chosen_role: "small",
          strategy: "deterministic",
          confidence: 0,
          rationale: "",
          error: null,
        },
      ],
    };
    routerHistoryModal("s1");
    const modal = document.getElementById("modal");
    expect(modal.textContent).toContain("Auto Decision History");
    const rows = modal.querySelectorAll(".router-history-row");
    expect(rows).toHaveLength(2);
    // Same wording as the CLI printer: status · agent (role) · strategy · % — rationale.
    expect(rows[0].textContent).toContain("failed");
    expect(rows[0].textContent).toContain("→ big-1");
    expect(rows[0].textContent).toContain("Big Brain");
    expect(rows[0].textContent).toContain("prompt · 87%");
    expect(rows[0].textContent).toContain("coding-heavy failure");
    expect(rows[0].textContent).toContain("provider timeout");
    expect(rows[1].textContent).toContain("completed");
    expect(rows[1].textContent).toContain("→ small-2");
    expect(rows[1].textContent).toContain("Small Brain");
    expect(rows[1].textContent).toContain("deterministic · 0%");
    // Excerpts ride under each decision.
    expect(modal.textContent).toContain("fix the failing test");

    // Empty session: honest no-runs line, not a blank list.
    state.routerHistory = { sessionId: "s1", runs: [] };
    routerHistoryModal("s1");
    const empty = document.getElementById("modal");
    expect(empty.textContent).toContain("No Auto runs routed on this session yet");
  });

  it("treats a stale/absent history slot as empty (never leaks another session's list)", () => {
    state.routerHistory = { sessionId: "other", runs: [{ router_run_id: "rr-x", status: "completed", chosen_agent: "a" }] };
    routerHistoryModal("s1");
    const modal = document.getElementById("modal");
    expect(modal.querySelectorAll(".router-history-row")).toHaveLength(0);
    expect(modal.textContent).toContain("No Auto runs routed");
    // Absent slot entirely: same honest empty state.
    state.routerHistory = null;
    routerHistoryModal("s1");
    expect(document.getElementById("modal").textContent).toContain("No Auto runs routed");
  });
});
