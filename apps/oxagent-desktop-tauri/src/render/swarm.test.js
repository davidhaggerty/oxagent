// Tests for the Grug Swarm render surface (render/swarm.js). Covers the
// Agents pill (the delegation control replacing the old segmented row), the
// swarm launch bar, the live wave-progress banner (child cards, status pills,
// wave grouping), the post-completion summary card, and the specialist-name
// parser. Pure HTML-string builders over the live state singleton; queried
// via the harness `parse` helper.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, parse, invokeMock } from "../test/_harness.js";

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.agentsMode = {};
  state.swarmLaunchArmed = {}; state.pickerAuto = {}; state.grugRosters = {};
  state.swarm = null;
  state.swarmConfig = null;
  state.swarmWorkerCounts = {};
  state.swarmWorkerRosters = {};
  state.swarmWorkerReasoning = {};
  state.swarmCrews = null;
  state.swarmCrewsError = null;
  state.swarmLoadedCrew = {};
  state.workspaceGit = null;
  state.todos = [];
  state.sessions = [];
  state.providerConfig = { providers: [] };
});

describe("swarmHint", () => {
  const readyProviders = () => {
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "worker", model: "worker", role: "small" },
    ];
  };

  it("binds the modal's worker input to the gateway max_workers once loaded", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.swarmWorkerCounts = { s1: 4 };
    state.swarmConfig = { max_workers: 12, default_workers: 4 };
    swarmSettingsModal();
    // The input's max bound reflects the server's real ceiling, not the
    // hardcoded fallback (the launch bar's stepper collapsed into the modal).
    const input = document.querySelector('input[name="worker_count"]');
    expect(input?.getAttribute("max")).toBe("12");
    const ceiling = document.querySelector('[data-form="swarm-ceiling"] [name="max_workers"]');
    expect([ceiling.min, ceiling.value, ceiling.max]).toEqual(["4", "12", "2048"]);
  });

  it("falls back to the built-in 64 bound before the settings load", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.swarmWorkerCounts = { s1: 4 };
    state.swarmConfig = null;
    swarmSettingsModal();
    const input = document.querySelector('input[name="worker_count"]');
    expect(input?.getAttribute("max")).toBe("64");
  });

  it("binds the modal's wave-budget input to the gateway max_waves", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.swarmConfig = { max_waves: 12 };
    swarmSettingsModal();
    const input = document.querySelector('input[name="swarm_max_waves"]');
    expect(input?.getAttribute("value")).toBe("12");
    // The default before the settings load is the raised 64, not the old 4.
    state.swarmConfig = null;
    swarmSettingsModal();
    expect(document.querySelector('input[name="swarm_max_waves"]')?.getAttribute("value"))
      .toBe("64");
  });

  it("summarizes the configured planner and worker roster", async () => {
    const { swarmHint } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", display_name: "OpenRouter planner", model: "deepseek-v4", role: "big", max_iterations: 15 },
      { agent_id: "worker", display_name: "Local worker", model: "qwen-4b", role: "small" },
    ];
    const node = parse(swarmHint("s1"));
    // The collapsed bar shows the picked planner inline; the worker roster is
    // a count ("1 of 2 profiles"), with names behind Configure workers….
    expect(node.textContent).toContain("OpenRouter planner");
    expect(node.textContent).toContain("deepseek-v4");
    expect(node.textContent).toContain("1 of 2 profiles");
    expect(node.textContent).toContain("Enter a goal above to launch");
    expect(node.querySelector('[data-action="swarm-settings"]').textContent).toContain("Launch options");
  });

  it("warns with a Configure workers link when no model profile exists", async () => {
    // Readiness is profile-driven: with no live profile there is nothing to
    // plan or work — configured in Providers, surfaced through the Workers screen.
    const { swarmHint, swarmReadiness } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.providerConfig.providers = [];
    const node = parse(swarmHint("s1"));
    expect(swarmReadiness().workersReady).toBe(false);
    expect(swarmReadiness().ready).toBe(false);
    expect(node.textContent).toMatch(/needs at least one model profile/i);
    expect(node.querySelector('[data-action="swarm-settings"]')).not.toBeNull();
  });

  it("treats a lone Small-marked profile as both planner and worker", async () => {
    // Role is a preference hint, not a gate: one Small-marked profile can
    // lead the swarm and work as its own child (a fresh context).
    const { swarmHint, swarmReadiness } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "worker" }];
    state.providerConfig.providers = [
      { agent_id: "worker", model: "worker", role: "small", max_iterations: 15 },
    ];
    const readiness = swarmReadiness();
    expect(readiness.planner?.agent_id).toBe("worker");
    expect(readiness.workers.length).toBe(1);
    expect(readiness.ready).toBe(true);
    const node = parse(swarmHint("s1"));
    expect(node.querySelector(".swarm-hint--ready")).not.toBeNull();
  });

  it("links to provider configuration when the picked planner's iteration budget is under 2", async () => {
    // The picked model's own budget cannot plan + integrate: the bar names
    // the budget, not a role.
    const { swarmHint, swarmReadiness } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "big" }];
    state.providerConfig.providers = [
      { agent_id: "worker", model: "worker", role: "small", max_iterations: 15 },
      { agent_id: "big", model: "big", role: "big", max_iterations: 1 },
    ];
    const node = parse(swarmHint("s1"));
    expect(swarmReadiness().iterationsReady).toBe(false);
    expect(swarmReadiness().ready).toBe(false);
    expect(node.querySelector('[data-action="providers"]')).not.toBeNull();
    expect(node.textContent).toMatch(/at least 2 iterations/i);
  });

  it("treats a planner with no turn limit (0) as ready to launch", async () => {
    // Providers' "Run length" documents 0 as "no turn limit", so a planner
    // carrying it can plan, spawn a wave, and integrate; reading it as a zero
    // budget disables Save/launch for every unbounded profile.
    const { swarmReadiness } = await import("./swarm.js");
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "worker", model: "worker", role: "small", max_iterations: 15 },
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 0 },
    ];
    const readiness = swarmReadiness();
    expect(readiness.planner.agent_id).toBe("planner");
    expect(readiness.iterationsReady).toBe(true);
    expect(readiness.ready).toBe(true);
  });

  it("offers Initialize Git when the workspace lacks a repository", async () => {
    // Swarm worktrees branch from git HEAD — a workspace the arming probe
    // confirmed to be a plain folder blocks the launch. The hint carries the
    // same fix the CLI's `sessions git-bootstrap` provides.
    const { swarmHint, swarmReadiness } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "worker", model: "worker", role: "small" },
    ];
    state.workspaceGit = { sessionId: "s1", isRepo: false, checked: true };
    const node = parse(swarmHint("s1"));
    expect(swarmReadiness().ready).toBe(false);
    expect(node.querySelector('[data-action="git-bootstrap"]')).not.toBeNull();
    expect(node.textContent).toMatch(/isn't a Git repository/i);
  });

  it("shows the ready bar once the workspace is a repository", async () => {
    const { swarmHint, swarmReadiness } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "worker", model: "worker", role: "small" },
    ];
    state.workspaceGit = { sessionId: "s1", isRepo: true, checked: true };
    const node = parse(swarmHint("s1"));
    expect(swarmReadiness().ready).toBe(true);
    expect(node.querySelector('[data-action="git-bootstrap"]')).toBeNull();
    expect(node.textContent).toMatch(/Enter a goal above to launch/i);
  });

  it("treats an unprobed workspace as ready — the hint waits for the probe", async () => {
    const { swarmHint, swarmReadiness } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "worker", model: "worker", role: "small" },
    ];
    state.workspaceGit = null;
    expect(swarmReadiness().ready).toBe(true);
    expect(parse(swarmHint("s1")).querySelector('[data-action="git-bootstrap"]')).toBeNull();
  });

  it("explains when the Big Brain iteration budget is too small", async () => {
    const { swarmHint, swarmReadiness } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 1 },
      { agent_id: "worker", model: "worker", role: "small" },
    ];
    const node = parse(swarmHint("s1"));
    expect(swarmReadiness().ready).toBe(false);
    expect(node.textContent).toMatch(/at least 2 iterations/i);
  });

  it("collapses the launch controls behind Launch options…", async () => {
    // The launch bar is a status line, not a control panel: the armed knobs
    // (worker count, approval mode) render as a text summary and the only
    // controls are Launch options and Cancel — the stepper and the inline mode
    // select live in the modal (the simplification audit's launch-bar
    // collapse).
    const { swarmHint } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "worker", model: "worker", role: "small" },
    ];
    state.workspaceGit = { sessionId: "s1", isRepo: true, checked: true };
    const node = parse(swarmHint("s1"));
    const configure = node.querySelector('[data-action="swarm-settings"]');
    expect(configure).not.toBeNull();
    expect(configure.textContent).toContain("Launch options…");
    // The arm is dismissible from the bar itself — one click back to a normal
    // Send.
    expect(node.querySelector('[data-action="disarm-swarm-launch"]')).not.toBeNull();
    expect(node.querySelector(".swarm-stepper-value")).toBeNull();
    expect(node.querySelector('[data-action="swarm-approval-policy"]')).toBeNull();
    expect(node.textContent).toContain("4 workers");
    expect(node.textContent).toContain("Workspace mode");
  });

  it("lets a Small-marked picked profile lead without a nudge", async () => {
    // Any picked model leads — no Big-Brain swap and no advisory line.
    const { swarmHint, swarmReadiness } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "worker" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "worker", model: "worker", role: "small", max_iterations: 15 },
    ];
    state.workspaceGit = { sessionId: "s1", isRepo: true, checked: true };
    expect(swarmReadiness().planner?.agent_id).toBe("worker");
    const node = parse(swarmHint("s1"));
    expect(node.textContent).not.toContain("marked as a worker");
    expect(node.querySelector(".swarm-hint--ready")).not.toBeNull();
  });

  it("swaps the status line to a state-true one once a goal is typed", async () => {
    // The composer doubles as the goal box: with a draft set, "Enter a goal
    // above to launch." is a stale instruction beside the "Launch swarm"
    // button — the line must reflect the current state.
    const { swarmHint } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "worker", model: "worker", role: "small" },
    ];
    state.workspaceGit = { sessionId: "s1", isRepo: true, checked: true };
    state.drafts = { s1: "Refactor the gateway" };
    expect(parse(swarmHint("s1")).textContent).toContain("Goal set — press Launch swarm.");
    expect(parse(swarmHint("s1")).textContent).not.toContain("Enter a goal above to launch");
    state.drafts = { s1: "   " };
    expect(parse(swarmHint("s1")).textContent).toContain("Enter a goal above to launch.");
  });
});

describe("agentsPill", () => {
  const armProviders = () => {
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "flash", model: "flash", role: "small" },
    ];
  };

  it("renders the two Grug states with Off selected by default", async () => {
    const { agentsPill } = await import("./swarm.js");
    armProviders();
    const node = parse(agentsPill("s1"));
    const items = [...node.querySelectorAll('[data-action="set-agents-mode"]')];
    expect(items.map((item) => item.dataset.value)).toEqual(["off", "on"]);
    // Menuitemradio grammar: exactly one radio, the current mode, checked.
    expect(items.map((item) => item.getAttribute("role"))).toEqual(["menuitemradio", "menuitemradio"]);
    expect(items.map((item) => item.getAttribute("aria-checked"))).toEqual(["true", "false"]);
    expect(items[0].classList.contains("is-selected")).toBe(true);
    expect(node.querySelector("summary")?.getAttribute("aria-label")).toBe("Grug swarm: Grug swarm off");
    // Off is the calm default: icon-only summary, no label span.
    expect(node.querySelector(".perm-pill-label")).toBeNull();
    // The roster is in the popover, and the tuning/permission door sits under
    // the Advanced heading rather than in the main list.
    expect(node.querySelector(".composer-menu-list--models")).not.toBeNull();
    const configure = node.querySelector('[data-action="swarm-settings"]');
    expect(configure.textContent).toContain("Workers & permissions…");
    // The deliberate launch is a quick action, not a mode.
    expect(node.querySelector('[data-action="arm-swarm-launch"]')).not.toBeNull();
  });

  it("derives On from the server delegation surface — no stored mode needed", async () => {
    const { agentsPill } = await import("./swarm.js");
    armProviders();
    state.grugRosters = { s1: { surface: "on", roster: null } };
    const node = parse(agentsPill("s1"));
    expect(node.querySelector("summary")?.getAttribute("aria-label")).toBe("Grug swarm: Grug swarm on");
    const selected = node.querySelector('[data-action="set-agents-mode"].is-selected');
    expect(selected?.dataset.value).toBe("on");
    // Armed states name themselves in the footer.
    expect(node.querySelector(".perm-pill-label")?.textContent).toBe("Grug swarm on");
  });

  it("renders On (not a launch mode) when the store says on", async () => {
    const { agentsPill } = await import("./swarm.js");
    armProviders();
    state.agentsMode = { s1: "on" };
    const node = parse(agentsPill("s1"));
    expect(node.querySelector("summary")?.getAttribute("aria-label")).toBe("Grug swarm: Grug swarm on");
    expect(node.querySelector('[data-action="set-agents-mode"][data-value="on"]').classList.contains("is-selected")).toBe(true);
  });

  it("reports worker readiness in the popover and the summary title", async () => {
    const { agentsPill } = await import("./swarm.js");
    armProviders();
    let node = parse(agentsPill("s1"));
    expect(node.querySelector(".subagents-readiness")?.textContent).toBe("1 worker ready");
    expect(node.querySelector("summary")?.getAttribute("title")).toContain("1 worker ready");
    // No smalls at all: the roster cascade still delegates — every configured
    // profile self-delegates in a fresh context.
    state.providerConfig.providers = [{ agent_id: "planner", model: "planner", role: "big", max_iterations: 15 }];
    node = parse(agentsPill("s1"));
    expect(node.querySelector(".subagents-readiness")?.textContent).toContain("1 model ready (self-delegation)");
  });

  it("renders the subagent-model checklist with any profile pickable", async () => {
    const { agentsPill } = await import("./swarm.js");
    armProviders();
    // A Big-marked profile in the stored roster is a legitimate pick: an
    // explicit session pick outranks the role taxonomy.
    state.grugRosters = { s1: { surface: "on", roster: { workers: ["planner"] } } };
    const node = parse(agentsPill("s1"));
    const rows = [...node.querySelectorAll('[data-action="toggle-subagent-model"]')];
    expect(rows.map((row) => row.dataset.value).sort()).toEqual(["flash", "planner"]);
    const checked = rows.filter((row) => row.checked).map((row) => row.dataset.value);
    expect(checked).toEqual(["planner"]);
    // The readiness line names the picks, not the smalls census.
    expect(node.querySelector(".subagents-readiness")?.textContent).toBe("1 picked subagent model");
  });

  it("never offers archived profiles as subagent models", async () => {
    const { agentsPill } = await import("./swarm.js");
    armProviders();
    state.providerConfig.providers.push({
      agent_id: "beam-free",
      model: "beam",
      role: "small",
      archived: true,
    });
    // A stored roster naming the archived pick drops it: checked state comes
    // from the surviving picks only.
    state.grugRosters = { s1: { surface: "on", roster: { workers: ["beam-free"] } } };
    const node = parse(agentsPill("s1"));
    const rows = [...node.querySelectorAll('[data-action="toggle-subagent-model"]')];
    expect(rows.map((row) => row.dataset.value).sort()).toEqual(["flash", "planner"]);
    expect(node.querySelector(".subagents-readiness")?.textContent).toBe("1 worker ready");
  });

  it("orders the picks first, keeps every name readable, and grips only the picks", async () => {
    const { agentsPill } = await import("./swarm.js");
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "flash", display_name: "Flash Lite", model: "z-ai/glm-5.3-air", role: "small" },
      { agent_id: "glm", display_name: "GLM Big", model: "glm-5.3", role: "small" },
    ];
    // The stored roster IS the rotation order, so the picks render in it —
    // ahead of the alphabetical tail, which has no order of its own.
    state.grugRosters = { s1: { surface: "on", roster: { workers: ["glm", "flash"] } } };
    const node = parse(agentsPill("s1"));
    const rows = [...node.querySelectorAll("[data-subagent-row]")];
    expect(rows.map((row) => row.dataset.value)).toEqual(["glm", "flash", "planner"]);
    expect([...node.querySelectorAll("[data-subagent-drag]")].map((grip) => grip.dataset.value))
      .toEqual(["glm", "flash"]);
    // Every clamped string still carries its full text on hover: the row is
    // one line by contract, so the title is what makes the name readable.
    const flash = rows[1];
    expect(flash.querySelector(".composer-menu-name").getAttribute("title")).toBe("Flash Lite");
    expect(flash.querySelector(".composer-menu-model").getAttribute("title")).toBe("z-ai/glm-5.3-air");
    expect(flash.querySelector("label").getAttribute("title")).toBe("Flash Lite — z-ai/glm-5.3-air");
    expect(flash.querySelector("input").getAttribute("aria-label")).toBe("Unpin Flash Lite from this thread");
    // The pin is stated in words, not left for the checkmark to imply.
    expect(flash.querySelector(".subagent-pin-chip")?.textContent).toBe("pinned");
    const planner = rows[2];
    expect(planner.querySelector("input").getAttribute("aria-label")).toBe("Pin planner to this thread");
    expect(planner.querySelector(".subagent-pin-chip")).toBeNull();
    // The tail sits behind its own heading; the reorder hint names the picks.
    expect(node.querySelector(".composer-menu-heading--sub").textContent).toContain("Available — pin to add");
    expect(node.querySelector(".composer-menu-hint").textContent).toBe("drag to sort");
  });

  it("renders nothing without a session (the planModeToggle contract)", async () => {
    const { agentsPill } = await import("./swarm.js");
    armProviders();
    state.selectedSessionId = null;
    expect(agentsPill(null)).toBe("");
  });
});

describe("swarmBanner — live run", () => {
  it("starts with compact child-focused status and keeps activity collapsed", async () => {
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "launching", goal: "build the thing", waves: {}, seq: 0, startedAt: Date.now() };
    const node = parse(swarmBanner());
    expect(node.querySelector(".swarm-banner")).not.toBeNull();
    expect(node.querySelector(".swarm-planning")).toBeNull();
    expect(node.querySelector('[data-action="toggle-swarm-activity"]').getAttribute("aria-expanded")).toBe("false");
    // The banner tracks children only — the Big Brain's thinking streams in
    // the transcript bubble, so the pre-wave summary is child-focused.
    expect(node.textContent).toMatch(/preparing children/i);
    expect(node.textContent).not.toMatch(/Big Brain/i);
    expect(node.querySelector(".swarm-wave")).toBeNull();
  });

  it("discloses the FULL goal on hover past the 120-char truncation", async () => {
    // The banner was the last holdout of the truncation-disclosure family: a
    // long goal rendered "…" with no title, so its full text was unreachable.
    const { swarmBanner } = await import("./swarm.js");
    const full = "inspect the repo, map the retry paths, then implement a bounded retry loop with jittered backoff and tests for all three layers before lunch";
    expect(full.length).toBeGreaterThan(120);
    state.swarm = { sessionId: "s1", status: "running", goal: full, waves: {}, seq: 0, startedAt: Date.now() };
    const node = parse(swarmBanner());
    const goalText = node.querySelector(".swarm-banner-goal-text");
    expect(goalText.textContent.endsWith("…")).toBe(true);
    expect(goalText.textContent.length).toBeLessThan(full.length);
    // The hover disclosure carries the unreachable tail verbatim.
    expect(goalText.getAttribute("title")).toBe(full);
    // The visible text is the truncation, not the whole goal.
    expect(goalText.textContent).not.toBe(full);
  });

  it("keeps the banner compact with the activity window open — the depth moved to the window (§6)", async () => {
    const { swarmBanner, swarmActivityOpen } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "launching", goal: "build the thing", waves: {}, seq: 0, startedAt: Date.now() };
    state.floatWindows.swarm.open = true;
    const node = parse(swarmBanner());
    // The banner never grows: no inline planning row, waves, or board, even
    // with the window open — the toggle just reflects the window state.
    expect(node.querySelector(".swarm-planning")).toBeNull();
    expect(node.querySelector(".swarm-waves")).toBeNull();
    expect(node.querySelector(".swarm-board")).toBeNull();
    expect(node.querySelector('[data-action="toggle-swarm-activity"]').getAttribute("aria-expanded")).toBe("true");
    expect(swarmActivityOpen()).toBe(true);
    state.floatWindows.swarm.open = false;
  });

  it("flags waiting approvals in the collapsed banner meta (R27)", async () => {
    // A prompt-policy child parked at its workspace_patch gate must be
    // visible from the collapsed banner — otherwise "blocked on the
    // operator" reads as "slow work".
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = {
      sessionId: "s1", status: "running", goal: "build the thing", seq: 0, startedAt: Date.now(),
      waves: {
        "1": {
          waveIndex: 1, size: 2,
          children: [
            { childIndex: 1, specialist: "grug", taskPreview: "write note", phase: "started", childSessionId: "c1", pendingApproval: { approvalId: "a1", toolName: "workspace_patch", preview: "create note.txt", childSessionId: "c1" } },
            { childIndex: 2, specialist: "grug", taskPreview: "other", phase: "started", childSessionId: "c2" },
          ],
        },
      },
    };
    const node = parse(swarmBanner());
    const chip = node.querySelector(".swarm-approval-wait");
    expect(chip).not.toBeNull();
    expect(chip.textContent).toMatch(/1 approval waiting/);
    // No pending approvals → no chip.
    state.swarm.waves["1"].children[0].pendingApproval = null;
    const plain = parse(swarmBanner());
    expect(plain.querySelector(".swarm-approval-wait")).toBeNull();
  });

  it("keeps the parent todo plan OUT of the banner — it lives in the header strip", async () => {
    // Surface division: the banner tracks children only. The Big Brain's plan
    // renders in the Progress HUD (effectiveTodos falls back to
    // state.swarm.todos) — verified in progress-window.test.js.
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = {
      sessionId: "s1", status: "launching", goal: "build the thing", waves: {}, seq: 0,
      todos: [
        { title: "Inspect the workspace", status: "done" },
        { title: "Implement the vertical slice", status: "in_progress", note: "waiting on the model" },
      ],
      startedAt: Date.now(),
    };
    const node = parse(swarmBanner());
    expect(node.querySelector(".swarm-plan")).toBeNull();
    expect(node.textContent).not.toMatch(/Inspect the workspace/);
    expect(node.querySelector(".swarm-planning")).toBeNull();
  });

  it("renders child tool rows as expandable evidence rows sharing the chat renderer", async () => {
    // Streaming-order plan follow-up: child cards get the same <details> tool
    // rows as the chat live bubble — failed rows open by default with the
    // error line + output preview + raw arguments, succeeded rows collapsed.
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1", status: "running", goal: "g", seq: 0, startedAt: Date.now(),
      waves: {
        "1": {
          waveIndex: 1, size: 1,
          children: [{
            childIndex: 1, specialist: "implementer", taskPreview: "fix it",
            phase: "started", childSessionId: "c1",
            activeTool: { toolCallId: "t0", name: "grep", summary: "searching" },
            toolTimeline: [
              { toolCallId: "t1", name: "process_exec", summary: "ran tests", success: true, durationMs: 1200 },
              {
                toolCallId: "t2", name: "process_exec", summary: "ran tests", success: false, durationMs: 300,
                error: "exit status 101: 1 test failed",
                outputPreview: "failures: retry_loop::tests::bounded",
                argumentsJson: JSON.stringify({ command: "cargo test" }),
              },
            ],
          }],
        },
      },
    };
    const node = parse(swarmWindowBody());
    const failed = node.querySelector(".swarm-child .tool-call--failed");
    expect(failed).not.toBeNull();
    // Contract update: failed rows stay collapsed — the error rides
    // the summary affordance; the evidence body remains one click away.
    expect(failed.hasAttribute("open")).toBe(false);
    expect(failed.querySelector(".tc-fail-word").textContent).toBe("error");
    expect(failed.querySelector(".tc-fail-copy").getAttribute("data-error")).toContain("exit status 101");
    expect(failed.querySelector(".tc-error-line").textContent).toContain("exit status 101");
    expect(failed.querySelector(".tc-output").textContent).toContain("retry_loop::tests::bounded");
    expect(failed.querySelector(".tc-args").textContent).toContain("cargo test");
    // Succeeded rows default collapsed with the shared verb+target summary.
    const rows = node.querySelectorAll(".swarm-child .tool-call");
    expect(rows).toHaveLength(3);
    const succeeded = rows[1];
    expect(succeeded.classList.contains("tool-call--failed")).toBe(false);
    expect(succeeded.hasAttribute("open")).toBe(false);
    expect(succeeded.querySelector(".tc-verb").textContent).toContain("ran command");
    // The running call renders as a spinner row (no done duration).
    const running = rows[0];
    expect(running.querySelector(".loading-spinner")).not.toBeNull();
    expect(running.hasAttribute("open")).toBe(false);
  });

  it("renders child cards grouped by wave", async () => {
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1",
      status: "running",
      goal: "g",
      waves: {
        "1": {
          waveIndex: 1,
          size: 2,
          children: [
            { childIndex: 1, specialist: "researcher", taskPreview: "find the bug", phase: "completed" },
            { childIndex: 2, specialist: "implementer", taskPreview: "write the fix", phase: "started" },
          ],
        },
      },
      seq: 3,
      activityExpanded: true,
      startedAt: Date.now(),
    };
    const node = parse(swarmWindowBody());
    const waves = node.querySelectorAll(".swarm-wave");
    expect(waves).toHaveLength(1);
    expect(waves[0].querySelector(".swarm-wave-label").textContent).toMatch(/Wave 1/);
    const children = node.querySelectorAll(".swarm-child");
    expect(children).toHaveLength(2);
    // Completed child gets the good variant + ✓.
    expect(children[0].classList.contains("swarm-child--completed")).toBe(true);
    expect(children[0].querySelector(".swarm-child-specialist").textContent).toBe("researcher");
    // Started child stays on the accent variant.
    expect(children[1].classList.contains("swarm-child--started")).toBe(true);
  });

  it("renders the failed child with the bad variant", async () => {
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1", status: "running", goal: "g", seq: 1, startedAt: Date.now(),
      activityExpanded: true,
      waves: { "1": { waveIndex: 1, size: 1, children: [{ childIndex: 1, specialist: "x", taskPreview: "y", phase: "failed" }] } },
    };
    const node = parse(swarmWindowBody());
    const child = node.querySelector(".swarm-child");
    expect(child.classList.contains("swarm-child--failed")).toBe(true);
  });

  it("returns empty when there is no swarm state for the active session", async () => {
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = null;
    expect(swarmBanner()).toBe("");
  });
});

describe("swarmBanner — terminal summary", () => {
  it("renders the completed summary card with totals and a dismiss button", async () => {
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "g", seq: 5,
      waves: { "1": { waveIndex: 1, size: 2, children: [{ childIndex: 1, specialist: "a", taskPreview: "x", phase: "completed" }, { childIndex: 2, specialist: "b", taskPreview: "y", phase: "completed" }] } },
      startedAt: 1000, completedAt: 46000, tokensUsed: 2400, durationMs: 45000,
    };
    const node = parse(swarmBanner());
    expect(node.querySelector(".swarm-summary")).not.toBeNull();
    expect(node.querySelector('[data-action="dismiss-swarm"]')).not.toBeNull();
    expect(node.textContent).toMatch(/Swarm completed/i);
    expect(node.textContent).toMatch(/2 children/);
    expect(node.textContent).toMatch(/2.4k tokens/);
    // The summary's exit turns the toggle off through the Grug-mode action.
    const exit = node.querySelector('[data-action="set-agents-mode"][data-value="off"]');
    expect(exit).not.toBeNull();
    expect(exit.textContent).toBe("Turn Grug swarm off");
  });

  it("states the goal it was asked to do, with the full text on hover", async () => {
    // After the banner is dismissed the goal is unreachable anywhere else
    // (never a transcript message), so the summary must state it.
    const { swarmBanner } = await import("./swarm.js");
    const full = "inspect the repo, map the retry paths, then implement a bounded retry loop with jittered backoff and tests for all three layers before lunch";
    expect(full.length).toBeGreaterThan(120);
    state.swarm = {
      sessionId: "s1", status: "completed", goal: full, seq: 5,
      waves: {}, startedAt: 1000, completedAt: 46000, tokensUsed: 2400, durationMs: 45000,
    };
    const node = parse(swarmBanner());
    const goalLine = node.querySelector(".swarm-summary-goal");
    expect(goalLine).not.toBeNull();
    // Truncated on screen…
    expect(goalLine.textContent.endsWith("…")).toBe(true);
    expect(goalLine.textContent.length).toBeLessThan(full.length);
    // …with the full goal in the hover title (the #561 pattern).
    expect(goalLine.getAttribute("title")).toBe(full);
  });

  it("shows the goal verbatim when it fits, and omits the line when unknown", async () => {
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = {
      sessionId: "s1", status: "cancelled", goal: "build the thing", seq: 5,
      waves: {}, startedAt: 1000, completedAt: 46000, tokensUsed: 0, durationMs: 1000,
    };
    const node = parse(swarmBanner());
    const goalLine = node.querySelector(".swarm-summary-goal");
    expect(goalLine.textContent).toBe("build the thing");
    expect(goalLine.getAttribute("title")).toBe("build the thing");

    state.swarm = { sessionId: "s1", status: "completed", goal: "", seq: 5, waves: {}, startedAt: 0, completedAt: 100, durationMs: 100 };
    expect(parse(swarmBanner()).querySelector(".swarm-summary-goal")).toBeNull();
  });

  it("renders the failed summary with the error line", async () => {
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = {
      sessionId: "s1", status: "failed", goal: "g", seq: 5, error: "the model timed out",
      waves: {}, startedAt: 0, completedAt: 100, durationMs: 100,
    };
    const node = parse(swarmBanner());
    expect(node.querySelector(".swarm-summary")).not.toBeNull();
    expect(node.textContent).toMatch(/Swarm failed/i);
    expect(node.querySelector(".swarm-summary-error").textContent).toMatch(/model timed out/);
    expect(node.querySelector('[data-action="retry-swarm"]')).not.toBeNull();
    const exit = node.querySelector('[data-action="set-agents-mode"][data-value="off"]');
    expect(exit).not.toBeNull();
    expect(exit.textContent).toBe("Turn Grug swarm off");
  });

  it("labels interrupted and timed-out summaries without claiming success", async () => {
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = {
      sessionId: "s1", status: "interrupted", goal: "g", seq: 5,
      error: "Gateway restarted while the run was active",
      waves: {}, startedAt: 0, completedAt: 100, durationMs: 100,
    };
    const interrupted = parse(swarmBanner());
    expect(interrupted.querySelector(".swarm-summary").getAttribute("data-swarm-status")).toBe("interrupted");
    expect(interrupted.textContent).toMatch(/Swarm interrupted/i);
    expect(interrupted.textContent).not.toMatch(/Swarm completed/i);
    state.swarm = {
      sessionId: "s1", status: "timed_out", goal: "g", seq: 5,
      waves: {}, startedAt: 0, completedAt: 100, durationMs: 100,
    };
    const timedOut = parse(swarmBanner());
    expect(timedOut.querySelector(".swarm-summary").getAttribute("data-swarm-status")).toBe("timed_out");
    expect(timedOut.textContent).toMatch(/Swarm timed out/i);
    expect(timedOut.textContent).not.toMatch(/Swarm completed/i);
  });

  it("discloses failed children in the completed summary head", async () => {
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "g", seq: 5,
      waves: { "1": { waveIndex: 1, size: 2, children: [
        { childIndex: 1, specialist: "a", taskPreview: "x", phase: "completed" },
        { childIndex: 2, specialist: "b", taskPreview: "y", phase: "failed" },
      ] } },
      startedAt: 1000, completedAt: 46000, tokensUsed: 2400, durationMs: 45000,
    };
    const node = parse(swarmBanner());
    expect(node.textContent).toMatch(/Swarm completed/i);
    // The collapsed default head must not read as a clean completion — the
    // meta folds in the failed count and the dot shifts to warn.
    expect(node.querySelector(".swarm-summary-meta").textContent).toContain("· 1 failed");
    expect(node.querySelector(".swarm-status-dot").classList.contains("swarm-status-dot--warn")).toBe(true);
    expect(node.querySelector(".swarm-status-dot").classList.contains("swarm-status-dot--completed")).toBe(false);
  });

  it("keeps the good dot and no failure line for a clean completion", async () => {
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "g", seq: 5,
      waves: { "1": { waveIndex: 1, size: 1, children: [
        { childIndex: 1, specialist: "a", taskPreview: "x", phase: "completed" },
      ] } },
      startedAt: 1000, completedAt: 46000, tokensUsed: 2400, durationMs: 45000,
    };
    const node = parse(swarmBanner());
    expect(node.querySelector(".swarm-summary-meta").textContent).not.toContain("failed");
    expect(node.querySelector(".swarm-status-dot").classList.contains("swarm-status-dot--completed")).toBe(true);
    expect(node.querySelector(".swarm-status-dot").classList.contains("swarm-status-dot--warn")).toBe(false);
  });

  it("renders the token rollup line on the terminal banner (3-up plan 3b)", async () => {
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "g", seq: 5, waves: {},
      startedAt: 1000, completedAt: 46000, durationMs: 45000,
      tokenRollup: {
        planner_tokens: 60000, child_tokens: 150000,
        per_wave_child_tokens: { "1": 150000 },
        cache_hit_rate_bps: 9100,
      },
    };
    const node = parse(swarmBanner());
    const meta = node.querySelector(".swarm-summary-meta").textContent;
    // One line: total tokens + the measured rate.
    expect(meta).toContain("210k tok · 91% cache");
  });

  it("renders cache n/a when the rollup has no coverage (3-up plan 3b)", async () => {
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "g", seq: 5, waves: {},
      startedAt: 1000, completedAt: 46000, durationMs: 45000,
      tokenRollup: {
        planner_tokens: 60000, child_tokens: 150000,
        per_wave_child_tokens: {}, cache_hit_rate_bps: null,
      },
    };
    const node = parse(swarmBanner());
    const meta = node.querySelector(".swarm-summary-meta").textContent;
    expect(meta).toContain("210k tok · cache n/a");
    expect(meta).not.toContain("0%");
  });

  it("omits the rollup line for runs that finished without one", async () => {
    const { swarmBanner } = await import("./swarm.js");
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "g", seq: 5, waves: {},
      startedAt: 1000, completedAt: 46000, tokensUsed: 2400, durationMs: 45000,
    };
    const node = parse(swarmBanner());
    const meta = node.querySelector(".swarm-summary-meta").textContent;
    expect(meta).not.toContain("tok ·");
    expect(meta).not.toContain("cache");
  });

  it("renders an Open-thread link on each completed child with a child session id", async () => {
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    const childId = "11111111-2222-3333-4444-555555555555";
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "g", seq: 5,
      activityExpanded: true,
      waves: { "1": { waveIndex: 1, size: 1, children: [{ childIndex: 1, specialist: "researcher", taskPreview: "x", phase: "completed", childSessionId: childId }] } },
      startedAt: 0, completedAt: 100,
    };
    const node = parse(swarmWindowBody());
    // The consolidated roster is the wave grid — there is no separate child list.
    expect(node.querySelector(".swarm-child-list")).toBeNull();
    // Each card carries an Open-thread link resolved from the event's child id.
    const openLink = node.querySelector(`.swarm-child-open[data-session="${childId}"]`);
    expect(openLink).not.toBeNull();
    expect(openLink.dataset.action).toBe("select-session");
  });

  it("omits the Open-thread link when the child has no valid session id", async () => {
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "g", seq: 5,
      activityExpanded: true,
      waves: { "1": { waveIndex: 1, size: 1, children: [{ childIndex: 1, specialist: "researcher", taskPreview: "x", phase: "completed" }] } },
      startedAt: 0, completedAt: 100,
    };
    const node = parse(swarmWindowBody());
    expect(node.querySelector(".swarm-child-open")).toBeNull();
  });
});

describe("child card expand", () => {
  it("marks completed/failed children expandable and renders the expand panel when open", async () => {
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "g", seq: 2,
      activityExpanded: true,
      waves: { "1": { waveIndex: 1, size: 2, children: [
        { childIndex: 1, specialist: "researcher", taskPreview: "done", phase: "completed" },
        { childIndex: 2, specialist: "audit", taskPreview: "boom", phase: "failed" },
      ] } },
      // Child 1 expanded with a loaded receipt; child 2 collapsed.
      expanded: { "1:1": { loading: false, error: null, receipt: { final_response: "found 3 issues", total_tokens: 500, total_tool_calls: 4, duration_ms: 12000, model: "qwen2.5" } } },
      startedAt: 0, completedAt: 100,
    };
    const node = parse(swarmWindowBody());
    const cards = node.querySelectorAll(".swarm-child");
    expect(cards).toHaveLength(2);
    // Both terminal cards are expandable; the started-only card in other tests
    // would not carry this class.
    expect(cards[0].classList.contains("swarm-child--expandable")).toBe(true);
    expect(cards[1].classList.contains("swarm-child--expandable")).toBe(true);
    // The expanded child carries [open] and shows the receipt output + meta.
    expect(cards[0].hasAttribute("open")).toBe(true);
    expect(cards[0].querySelector(".swarm-child-output").textContent).toMatch(/found 3 issues/);
    expect(cards[0].querySelector(".swarm-child-meta").textContent).toMatch(/500 tokens/);
    // The collapsed child has no expand panel.
    expect(cards[1].querySelector(".swarm-child-expand")).toBeNull();
    // The expand click target (the head, not the wrapping card) carries wave +
    // child indices for the state layer. It's a dedicated element so the action
    // buttons (Review, Open thread) are siblings, not nested buttons.
    const head = cards[0].querySelector(".swarm-child-head");
    expect(head.dataset.action).toBe("toggle-expand-child");
    expect(head.dataset.wave).toBe("1");
    expect(head.dataset.child).toBe("1");
  });

  it("does not nest action buttons inside the role=button head (invalid HTML)", async () => {
    // The toggle trigger is on .swarm-child-head; Review/Open-thread buttons
    // must be siblings in .swarm-child-extra, not descendants of the head —
    // nesting <button> inside role="button" is invalid HTML.
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "g", seq: 2,
      activityExpanded: true, swarmRunId: "run-1",
      waves: { "1": { waveIndex: 1, size: 1, children: [
        { childIndex: 1, specialist: "x", taskPreview: "y", phase: "completed", childSessionId: "11111111-1111-1111-1111-111111111111", integrationState: "pending_review" },
      ] } },
      expanded: {}, startedAt: 0, completedAt: 100,
    };
    const node = parse(swarmWindowBody());
    const card = node.querySelector(".swarm-child");
    const head = card.querySelector(".swarm-child-head");
    // The action buttons live outside the head.
    expect(head.querySelector('[data-action="review-artifact"]')).toBeNull();
    expect(head.querySelector('[data-action="select-session"]')).toBeNull();
    // They live in the extra sibling container on the card.
    const extra = card.querySelector(".swarm-child-extra");
    expect(extra.querySelector('[data-action="review-artifact"]')).not.toBeNull();
    expect(extra.querySelector('[data-action="select-session"]')).not.toBeNull();
  });

  it("a no_changes child has no Review button and says so (R30)", async () => {
    // A denied write (or read-only/clean-worktree child) captured nothing:
    // the card must not advertise an artifact review — the honest state
    // renders inline instead.
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "g", seq: 2,
      activityExpanded: true, swarmRunId: "run-1",
      waves: { "1": { waveIndex: 1, size: 1, children: [
        { childIndex: 1, specialist: "x", taskPreview: "y", phase: "completed", childSessionId: "11111111-1111-1111-1111-111111111111", integrationState: "no_changes" },
      ] } },
      expanded: {}, startedAt: 0, completedAt: 100,
    };
    const node = parse(swarmWindowBody());
    const card = node.querySelector(".swarm-child");
    expect(card.querySelector('[data-action="review-artifact"]')).toBeNull();
    expect(card.querySelector(".swarm-child-nochanges")?.textContent).toMatch(/no changes/i);

    // A captured sibling keeps its Review affordance.
    state.swarm.waves["1"].children[0].integrationState = "pending_review";
    const reviewNode = parse(swarmWindowBody());
    expect(reviewNode.querySelector(".swarm-child").querySelector('[data-action="review-artifact"]')).not.toBeNull();
    expect(reviewNode.querySelector(".swarm-child-nochanges")).toBeNull();
  });

  it("a failed max-iterations child with a captured artifact still offers Review", async () => {
    // The orchestrator now captures a capped-out child's dirty worktree, so
    // its card reads failed but carries pending_review work — the Review
    // affordance must key off the integration state, not the phase (the
    // reviewed wave stranded 6.5M tokens of authored work behind a
    // "failed · no changes" card).
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "g", seq: 2,
      activityExpanded: true, swarmRunId: "run-1",
      waves: { "1": { waveIndex: 1, size: 1, children: [
        { childIndex: 1, specialist: "x", taskPreview: "y", phase: "failed", childSessionId: "11111111-1111-1111-1111-111111111111", integrationState: "pending_review" },
      ] } },
      expanded: {}, startedAt: 0, completedAt: 100,
    };
    const node = parse(swarmWindowBody());
    const card = node.querySelector(".swarm-child");
    expect(card.querySelector('[data-action="review-artifact"]')).not.toBeNull();
  });

  it("shows a loading state while the receipt is fetching", async () => {
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1", status: "running", goal: "g", seq: 1,
      activityExpanded: true,
      waves: { "1": { waveIndex: 1, size: 1, children: [{ childIndex: 1, specialist: "x", taskPreview: "y", phase: "completed" }] } },
      expanded: { "1:1": { loading: true, error: null, receipt: null } },
      startedAt: 0,
    };
    const node = parse(swarmWindowBody());
    expect(node.querySelector(".swarm-child-expand").textContent).toMatch(/Loading child output/);
  });

  it("shows an error message when the receipt fetch failed", async () => {
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1", status: "running", goal: "g", seq: 1,
      activityExpanded: true,
      waves: { "1": { waveIndex: 1, size: 1, children: [{ childIndex: 1, specialist: "x", taskPreview: "y", phase: "completed" }] } },
      expanded: { "1:1": { loading: false, error: "No receipt recorded for this child", receipt: null } },
      startedAt: 0,
    };
    const node = parse(swarmWindowBody());
    expect(node.querySelector(".swarm-child-expand--error").textContent).toMatch(/No receipt recorded/);
  });
});

describe("swarmEmptyNudge", () => {
  it("pitches delegation with a Turn Grug on link when the thread is off", async () => {
    const { swarmEmptyNudge } = await import("./swarm.js");
    state.history = [];
    state.agentsMode = {};
    state.swarmLaunchArmed = {}; state.grugRosters = {};
    state.swarm = null;
    localStorage.removeItem("oxagent.swarmNudgeDismissed");
    const node = parse(swarmEmptyNudge());
    expect(node.querySelector(".swarm-nudge")).not.toBeNull();
    expect(node.textContent).toMatch(/Working on something big\? Turn Grug swarm on/);
    const link = node.querySelector('[data-action="set-agents-mode"]');
    expect(link.dataset.value).toBe("on");
    expect(link.textContent).toBe("Turn Grug swarm on");
  });

  it("is hidden once dismissed (persisted)", async () => {
    const { swarmEmptyNudge } = await import("./swarm.js");
    state.history = [];
    localStorage.setItem("oxagent.swarmNudgeDismissed", "true");
    expect(swarmEmptyNudge()).toBe("");
  });

  it("is hidden when swarm is already armed or messages exist", async () => {
    const { swarmEmptyNudge } = await import("./swarm.js");
    localStorage.removeItem("oxagent.swarmNudgeDismissed");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    expect(swarmEmptyNudge()).toBe("");
    state.agentsMode = {};
    state.swarmLaunchArmed = {}; state.grugRosters = {};
    state.history = [{ role: "user", content: "hi" }];
    expect(swarmEmptyNudge()).toBe("");
  });
});

describe("childExpandBody", () => {
  it("shows the final response when the child completed with text", async () => {
    const { childExpandBody } = await import("./swarm.js");
    const html = childExpandBody({
      loading: false,
      error: null,
      receipt: { final_response: "All done. Created scraper_rest_api.py." },
    });
    expect(html).toContain("scraper_rest_api.py");
    expect(html).not.toContain("No text output recorded");
    expect(html).not.toContain("--error");
  });

  it("surfaces the receipt error when there is no final response", async () => {
    // Mirrors the deepseek-v4-flash parse failure: final_response is null but
    // the flight receipt carries the real error. Previously this rendered the
    // unhelpful "No text output recorded."
    const { childExpandBody } = await import("./swarm.js");
    const html = childExpandBody({
      loading: false,
      error: null,
      receipt: {
        final_response: null,
        error: "LLM error: Failed to parse tool arguments: expected `,` or `}`",
      },
    });
    expect(html).toContain("Failed to parse tool arguments");
    expect(html).toContain("swarm-child-output--error");
    expect(html).not.toContain("No text output recorded");
  });

  it("falls back to the empty placeholder only when neither response nor error exist", async () => {
    const { childExpandBody } = await import("./swarm.js");
    const html = childExpandBody({
      loading: false,
      error: null,
      receipt: { final_response: null, error: null },
    });
    expect(html).toContain("No text output recorded");
  });

  it("shows the entry-level error (load failure) before the receipt", async () => {
    const { childExpandBody } = await import("./swarm.js");
    const html = childExpandBody({
      loading: false,
      error: "Failed to load receipt",
      receipt: null,
    });
    expect(html).toContain("Failed to load receipt");
    expect(html).toContain("swarm-child-expand--error");
  });

  it("offers an inline Retry on a failed receipt, like the scorecard", async () => {
    // A transient gateway failure dead-ended before (only collapse+re-expand
    // could retry). Mirror retry-receipt: the error branch now carries a Retry
    // button keyed to the same wave/child so the fetch re-runs in place.
    const { childExpandBody } = await import("./swarm.js");
    const html = childExpandBody({ loading: false, error: "boom", receipt: null }, "1", 1);
    expect(html).toContain('data-action="retry-child-receipt"');
    expect(html).toContain('data-wave="1"');
    expect(html).toContain('data-child="1"');
    // Without a card context (no wave/child), no button is rendered.
    const bare = childExpandBody({ loading: false, error: "boom", receipt: null });
    expect(bare).not.toContain("retry-child-receipt");
  });

  it("stacks the loaded meta above the output in a column, not beside it", async () => {
    // Regression: the loaded expand used a flex ROW, which put the meta line to
    // the LEFT of the output, squeezing the markdown. The loaded case must be a
    // column so meta sits above the body.
    const { childExpandBody } = await import("./swarm.js");
    const html = childExpandBody({ loading: false, error: null, receipt: { final_response: "done", total_tokens: 10 } }, "1", 1);
    expect(html).toContain("swarm-child-expand--loaded");
    const div = document.createElement("div");
    div.innerHTML = html;
    const meta = div.querySelector(".swarm-child-meta");
    const output = div.querySelector(".swarm-child-output");
    // The meta p precedes the output div as siblings; the loaded class drives
    // the CSS column direction.
    expect(meta.nextElementSibling).toBe(output);
  });
});

describe("arm-swarm-launch — arms one launch and lazily loads its settings", () => {
  const arm = () => {
    const button = document.createElement("button");
    button.dataset.value = "on";
    return { target: button };
  };

  it("requests the gateway swarm settings so the worker-count bound reflects reality", async () => {
    invokeMock.mockReset();
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.path === "/api/v1/swarm-settings") {
        return Promise.resolve({ status: 200, body: JSON.stringify({ max_workers: 12 }) });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    state.selectedSessionId = "s1";
    const { clicks } = await import("../actions/swarm.js");
    clicks["arm-swarm-launch"](arm());
    expect(state.swarmLaunchArmed.s1).toBe(true);
    await vi.waitFor(() => expect(state.swarmConfig?.max_workers).toBe(12));
  });

  it("keeps the fallback when the settings fetch fails", async () => {
    invokeMock.mockReset();
    invokeMock.mockRejectedValue(new Error("gateway down"));
    state.selectedSessionId = "s1";
    state.swarmConfig = null;
    const { clicks } = await import("../actions/swarm.js");
    clicks["arm-swarm-launch"](arm());
    // The refresh swallows the error; the stepper keeps its 64 default.
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(state.swarmConfig).toBeNull();
    expect(state.swarmLaunchArmed.s1).toBe(true);
  });
});

describe("swarmSettingsModal", () => {
  const readyProviders = () => {
    state.selectedSessionId = "s1";
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", display_name: "Planner", model: "deepseek-v4", role: "big", max_iterations: 15 },
      { agent_id: "worker", display_name: "Worker", model: "qwen-4b", role: "small" },
    ];
    state.swarmWorkerCounts = { s1: 4 };
    state.swarmConfig = { max_workers: 12 };
    state.swarmApprovalPolicies = { s1: "workspace" };
  };

  it("renders the Workers screen with the planner strip and a Save button when ready", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    swarmSettingsModal();
    const form = document.querySelector('#modalContent [data-form="swarm-settings"]');
    expect(form).toBeTruthy();
    const clock = document.querySelector('[data-form="swarm-child-clock"] [name="child_wall_clock_minutes"]');
    expect(clock.value).toBe("60");
    // The planner is the thread's picked model, stated once in the readiness
    // strip — the old Bigs table and planner stars are gone.
    const strip = form.querySelector(".roster-strip");
    expect(strip.textContent).toContain("Ready — Planner: Planner · deepseek-v4 — the thread's picked model.");
    expect(strip.textContent).toContain("2 workers");
    expect(form.querySelector(".roster-star")).toBeNull();
    // The workers checklist keeps the per-profile rows (name + model).
    expect(form.textContent).toContain("Workers — receive delegated tasks");
    expect(form.textContent).toContain("Worker");
    expect(form.textContent).toContain("qwen-4b");
    // Role is switchable from the swarm area: one brain toggle per live profile.
    const toggles = [...form.querySelectorAll('[data-action="toggle-agent-role"]')];
    expect(toggles.map((toggle) => toggle.dataset.agent).sort()).toEqual(["planner", "worker"]);
    const save = form.querySelector('button[type="submit"]');
    expect(save.disabled).toBe(false);
    expect(save.textContent).toBe("Save");
  });

  it("keeps Save disabled and names the Configure providers link when no profile exists", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    state.selectedSessionId = "s1";
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [];
    state.swarmWorkerCounts = {};
    state.swarmConfig = null;
    state.swarmApprovalPolicies = {};
    swarmSettingsModal();
    const form = document.querySelector('#modalContent [data-form="swarm-settings"]');
    const save = form.querySelector('button[type="submit"]');
    expect(save.disabled).toBe(true);
    expect(form.querySelector('[data-action="providers"]')).not.toBeNull();
    expect(form.querySelector(".roster-strip").textContent).toMatch(/Swarm needs at least one model profile/);
  });

  it("binds the worker input to the current worker count + max", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    swarmSettingsModal();
    const form = document.querySelector('#modalContent [data-form="swarm-settings"]');
    const input = form.querySelector('[name="worker_count"]');
    expect(Number(input.value)).toBe(4);
    expect(Number(input.max)).toBe(12);
  });

  it("shows an explicit single worker as 1 and accepts 1 in the form", async () => {
    // The gateway accepts worker_count: 1 (the single-child swarm) — the form
    // must neither floor the display to 2 nor block 1 via input min.
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.swarmWorkerCounts = { s1: 1 };
    swarmSettingsModal();
    const form = document.querySelector('#modalContent [data-form="swarm-settings"]');
    const input = form.querySelector('[name="worker_count"]');
    expect(Number(input.value)).toBe(1);
    expect(Number(input.min)).toBe(1);
  });

  it("preselects the current approval policy", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.swarmApprovalPolicies = { s1: "unattended" };
    swarmSettingsModal();
    const form = document.querySelector('#modalContent [data-form="swarm-settings"]');
    const selected = form.querySelector('[name="approval_policy"] option[selected]');
    // The "unattended" option carries the selected attribute.
    expect(selected?.value).toBe("unattended");
  });

  it("keeps Save enabled when only git blocks — the note explains, Save saves knobs", async () => {
    // The modal persists LOCAL launch knobs (worker slots, policy), so a
    // missing workspace repo must not disable Save with a misleading
    // "Configure roles to launch" label — the readiness note names git, and
    // the composer hint carries the Initialize Git… action.
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.workspaceGit = { sessionId: "s1", isRepo: false, checked: true };
    swarmSettingsModal();
    const form = document.querySelector('#modalContent [data-form="swarm-settings"]');
    const save = form.querySelector('button[type="submit"]');
    expect(save.disabled).toBe(false);
    expect(save.textContent).toBe("Save");
    expect(form.textContent).toMatch(/isn't a Git repository/i);
  });

  it("lists every live profile as a worker and pre-checks the default Small crew", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.providerConfig.providers.push({ agent_id: "worker2", display_name: "Worker 2", model: "qwen-8b", role: "small" });
    state.swarmWorkerRosters = {};
    swarmSettingsModal();
    const form = document.querySelector('#modalContent [data-form="swarm-settings"]');
    const boxes = [...form.querySelectorAll('input[name="swarm-worker"]')];
    // Any role can work; the Small mark seeds the default crew.
    expect(boxes.map((box) => box.value)).toEqual(["planner", "worker", "worker2"]);
    expect(boxes.filter((box) => box.checked).map((box) => box.value)).toEqual(["worker", "worker2"]);
  });

  it("pre-checks only the stored roster, so excluded Small Brains stay out of the swarm", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.providerConfig.providers.push({ agent_id: "worker2", display_name: "Worker 2", model: "qwen-8b", role: "small" });
    state.swarmWorkerRosters = { s1: ["worker2"] };
    swarmSettingsModal();
    const form = document.querySelector('#modalContent [data-form="swarm-settings"]');
    const checked = [...form.querySelectorAll('input[name="swarm-worker"]:checked')].map((box) => box.value);
    expect(checked).toEqual(["worker2"]);
  });

  it("drops stored roster entries whose profiles no longer exist", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    // Stale selection pointing at a profile that was removed + one that
    // remains — the effective roster keeps only the known profile.
    state.swarmWorkerRosters = { s1: ["worker", "ghost"] };
    swarmSettingsModal();
    const form = document.querySelector('#modalContent [data-form="swarm-settings"]');
    const boxes = [...form.querySelectorAll('input[name="swarm-worker"]')];
    expect(boxes.length).toBe(2);
    expect(boxes.filter((box) => box.checked).map((box) => box.value)).toEqual(["worker"]);
  });
});

describe("swarmReadiness — planner fallback", () => {
  it("carries the renamed worker-shaped readiness keys (rolesReady is gone)", async () => {
    // A Big is NOT required any more: readiness is workers + the planner's
    // iteration budget + git. The old `rolesReady` (Big AND Small) name is
    // gone, so nothing can silently reintroduce a Big requirement.
    const { swarmReadiness } = await import("./swarm.js");
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "deepseek-v4", role: "big", max_iterations: 15 },
      { agent_id: "worker", model: "qwen-4b", role: "small" },
    ];
    const readiness = swarmReadiness();
    expect(Object.keys(readiness).sort()).toEqual(
      ["gitReady", "iterationsReady", "planner", "ready", "workers", "workersReady"],
    );
    expect(readiness.workersReady).toBe(true);
    expect(readiness).not.toHaveProperty("rolesReady");
    // Any live profile can lead: a lone Small-marked profile is a ready
    // planner (with no turn cap, 0 reads as no limit) and worker at once.
    state.providerConfig.providers = [{ agent_id: "worker", model: "qwen-4b", role: "small" }];
    state.sessions = [{ session_id: "s1", agent_id: "worker" }];
    const workerOnly = swarmReadiness();
    expect(workerOnly.planner?.agent_id).toBe("worker");
    expect(workerOnly.workersReady).toBe(true);
    expect(workerOnly.iterationsReady).toBe(true);
    expect(workerOnly.ready).toBe(true);
  });

  it("uses a picked Small-marked model as the planner with no nudge", async () => {
    // The session's picked profile leads regardless of role — the old Big
    // Brain fallback and its advisory line are gone.
    const { swarmReadiness, swarmHint } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "flash" }];
    state.providerConfig.providers = [
      { agent_id: "flash", display_name: "Flash chat model", model: "deepseek-flash", role: "small" },
      { agent_id: "planner", display_name: "Planner", model: "deepseek-v4", role: "big", max_iterations: 15 },
    ];
    const readiness = swarmReadiness();
    expect(readiness.planner?.agent_id).toBe("flash");
    expect(readiness.workersReady).toBe(true);
    expect(readiness).not.toHaveProperty("plannerIsWorker");
    const node = parse(swarmHint("s1"));
    expect(node.textContent).toContain("Flash chat model");
    expect(node.textContent).not.toContain("marked as a worker");
  });

  it("resolves the default planner when no profile is pinned to the thread", async () => {
    // The bar's planner line follows the same resolution the gateway launch
    // runs: session pin → configured default → first profile.
    const { swarmReadiness } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1" }];
    localStorage.removeItem("oxagent.lastAgent");
    state.providerConfig.providers = [
      { agent_id: "planner", display_name: "Planner", model: "deepseek-v4", role: "big", is_default: true, max_iterations: 15 },
      { agent_id: "worker", display_name: "Worker", model: "qwen-4b", role: "small" },
    ];
    const readiness = swarmReadiness();
    expect(readiness.planner?.agent_id).toBe("planner");
    expect(readiness.ready).toBe(true);
  });

  it("shows the curated roster count in the launch bar when workers are excluded", async () => {
    const { swarmHint } = await import("./swarm.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "deepseek-v4", role: "big", max_iterations: 15 },
      { agent_id: "worker", display_name: "Worker", model: "qwen-4b", role: "small" },
      { agent_id: "worker2", display_name: "Worker 2", model: "qwen-8b", role: "small" },
    ];
    state.swarmWorkerRosters = { s1: ["worker2"] };
    const node = parse(swarmHint("s1"));
    expect(node.textContent).toContain("1 of 3 profiles");
    state.swarmWorkerRosters = {};
    const nodeAll = parse(swarmHint("s1"));
    expect(nodeAll.textContent).toContain("2 of 3 profiles");
  });
});

describe("swarmBanner — child approval card carries the full patch", () => {
  it("renders the Will-write block with operation content for file-write approvals", async () => {
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1",
      status: "running",
      goal: "g",
      seq: 2,
      activityExpanded: true,
      startedAt: Date.now(),
      waves: {
        "1": {
          waveIndex: 1,
          size: 1,
          children: [
            {
              childIndex: 1,
              specialist: "researcher",
              taskPreview: "t",
              phase: "started",
              childSessionId: "123e4567-e89b-12d3-a456-426614174000",
              pendingApproval: {
                approvalId: "appr1",
                toolCallId: "tc1",
                toolName: "workspace_patch",
                preview: "create hello.txt",
                childSessionId: "123e4567-e89b-12d3-a456-426614174000",
                argumentsJson: JSON.stringify({
                  operations: [{ op: "create", path: "hello.txt", content: "hello world" }],
                }),
              },
            },
          ],
        },
      },
    };
    const node = parse(swarmWindowBody());
    const approval = node.querySelector(".swarm-child-approval");
    expect(approval).not.toBeNull();
    // One-line preview stays; the full content block is now rendered too.
    expect(approval.textContent).toContain("create hello.txt");
    expect(approval.querySelector(".approval-floater-args")).not.toBeNull();
    expect(approval.textContent).toContain("Will write:");
    expect(approval.textContent).toContain("create hello.txt");
    expect(approval.textContent).toContain("hello world");
    // Approve/Deny still resolve against the child session.
    expect(approval.querySelector('[data-action="resolve-child-approval"][data-approved="true"]').dataset.session).toBe("123e4567-e89b-12d3-a456-426614174000");
  });

  it("keeps the one-line card when the payload has no arguments", async () => {
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1",
      status: "running",
      goal: "g",
      seq: 2,
      activityExpanded: true,
      startedAt: Date.now(),
      waves: {
        "1": {
          waveIndex: 1,
          size: 1,
          children: [
            {
              childIndex: 1,
              specialist: "researcher",
              taskPreview: "t",
              phase: "started",
              childSessionId: "child-abc",
              pendingApproval: { approvalId: "appr1", toolCallId: "tc1", toolName: "process_exec", preview: "cargo test", childSessionId: "child-abc" },
            },
          ],
        },
      },
    };
    const node = parse(swarmWindowBody());
    const approval = node.querySelector(".swarm-child-approval");
    expect(approval).not.toBeNull();
    expect(approval.querySelector(".approval-floater-args")).toBeNull();
    expect(approval.textContent).toContain("cargo test");
  });
});

describe("swarmBanner — wave channel board (operator read surface)", () => {
  const liveExpanded = (board) => ({
    sessionId: "s1", status: "running", goal: "build the thing", seq: 0,
    startedAt: Date.now(), activityExpanded: true,
    waves: { "1": { waveIndex: 1, size: 1, children: [{ childIndex: 1, specialist: "grug", taskPreview: "t", phase: "started", childSessionId: "c1" }] } },
    board,
  });

  it("renders sibling notes and steers with attribution in the activity window", async () => {
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = liveExpanded([
      { wave: 0, notes: [
        { seq: 1, author: "worker-1", at: "2026-08-25T10:00:00Z", message: "claiming src/foo.rs" },
        { seq: 2, author: "operator (steer)", at: "2026-08-25T10:01:00Z", message: "use bar instead" },
      ] },
    ]);
    const node = parse(swarmWindowBody());
    const board = node.querySelector(".swarm-board");
    expect(board).not.toBeNull();
    expect(board.getAttribute("aria-label")).toBe("Wave channel");
    const notes = board.querySelectorAll(".swarm-board-note");
    expect(notes).toHaveLength(2);
    expect(notes[0].querySelector(".swarm-board-author").textContent).toBe("worker-1");
    expect(notes[0].querySelector(".swarm-board-msg").textContent).toBe("claiming src/foo.rs");
    // The operator's steer note carries the steer tint so it stands out.
    expect(notes[1].classList.contains("swarm-board-note--steer")).toBe(true);
    // Single live wave: no grouping label chrome.
    expect(node.querySelector(".swarm-board-wave-label")).toBeNull();
  });

  it("keeps the wave channel trail in the activity window (#758 consumer)", async () => {
    // Post-run the board data is the durable trail, not a live board: the
    // section stays rendered (the closed-loop coordination story survives
    // completion) and the header marks it as history.
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      ...liveExpanded([
        { wave: 0, notes: [
          { seq: 1, author: "worker-1", at: "2026-08-25T10:00:00Z", message: "claiming src/foo.rs" },
        ] },
      ]),
      status: "completed",
      boardHistorical: true,
    };
    const node = parse(swarmWindowBody());
    const board = node.querySelector(".swarm-board");
    expect(board).not.toBeNull();
    expect(board.querySelector(".swarm-board-head span").textContent).toContain("trail");
    expect(board.querySelectorAll(".swarm-board-note")).toHaveLength(1);
  });

  it("labels waves when more than one board is live", async () => {
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = liveExpanded([
      { wave: 1, notes: [{ seq: 1, author: "worker-1", at: "2026-08-25T10:00:00Z", message: "note a" }] },
      { wave: 2, notes: [{ seq: 1, author: "worker-2", at: "2026-08-25T10:00:30Z", message: "note b" }] },
    ]);
    const node = parse(swarmWindowBody());
    // Wire values are the waves' TRUE run indexes (1-based, matching the
    // durable trail keys); the label renders them verbatim.
    const labels = [...node.querySelectorAll(".swarm-board-wave-label")].map((el) => el.textContent);
    expect(labels).toEqual(["Wave 1", "Wave 2"]);
  });

  it("shows the empty-state hint for a registered board with no notes, and nothing before a board exists", async () => {
    const { swarmBanner } = await import("./swarm.js");
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = liveExpanded([{ wave: 1, notes: [] }]);
    let node = parse(swarmWindowBody());
    expect(node.querySelector(".swarm-board-empty")).not.toBeNull();
    expect(node.querySelector(".swarm-board-empty").textContent).toContain("your notes land here");
    // No board data (planning, or before the first poll lands): no section.
    state.swarm = liveExpanded(undefined);
    node = parse(swarmWindowBody());
    expect(node.querySelector(".swarm-board")).toBeNull();
  });

  it("renders the operator note composer while the run is live, never on the trail", async () => {
    const { swarmWindowBody } = await import("./swarm-window.js");
    // Live run: the composer rides the board block — the lightweight mid-wave
    // control (no transcript append, no planner turn).
    state.swarm = liveExpanded([{ wave: 1, notes: [{ seq: 1, author: "worker-1", at: null, message: "n" }] }]);
    let node = parse(swarmWindowBody());
    expect(node.querySelector(".swarm-board-composer")).not.toBeNull();
    expect(node.querySelector('[data-action="post-wave-note"]')).not.toBeNull();
    // Terminal run (the durable trail): read-only — nothing to steer.
    state.swarm = { ...liveExpanded([{ wave: 1, notes: [{ seq: 1, author: "worker-1", at: null, message: "n" }] }]), status: "completed" };
    node = parse(swarmWindowBody());
    expect(node.querySelector(".swarm-board-composer")).toBeNull();
  });

  it("chips each child card with its wave-channel post count", async () => {
    const { wavesBlock } = await import("./swarm.js");
    // Author labels are the orchestrator's `worker <index> (<specialist>)`.
    const s = liveExpanded([
      { wave: 1, notes: [
        { seq: 1, author: "worker 1 (grug)", at: null, message: "claiming src/a.rs" },
        { seq: 2, author: "worker 2 (grug)", at: null, message: "claiming src/b.rs" },
        { seq: 3, author: "worker 1 (grug)", at: null, message: "contract: load()" },
      ] },
    ]);
    s.waves = {
      "1": { waveIndex: 1, size: 2, children: [
        { childIndex: 1, specialist: "grug", taskPreview: "t", phase: "started", childSessionId: "c1" },
        { childIndex: 2, specialist: "grug", taskPreview: "t", phase: "started", childSessionId: "c2" },
      ] },
    };
    const node = parse(wavesBlock(s));
    const chips = [...node.querySelectorAll(".swarm-child-notes")].map((el) => el.textContent);
    expect(chips).toEqual(["2 notes", "1 note"]);
  });
});

describe("swarm child launch dials", () => {
  const readyProviders = () => {
    state.selectedSessionId = "s1";
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", display_name: "Planner", model: "deepseek-v4", role: "big", max_iterations: 15 },
      { agent_id: "worker", display_name: "Worker", model: "qwen-4b", role: "small" },
    ];
    state.swarmWorkerCounts = { s1: 4 };
    state.swarmConfig = { max_workers: 12 };
    state.swarmApprovalPolicies = { s1: "workspace" };
    state.swarmChildSandbox = {};
    state.swarmApplyPolicy = {};
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.drafts = { s1: "" };
  };

  it("settings modal renders the child sandbox + apply policy selects with current values", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.swarmChildSandbox = { s1: "full-access" };
    state.swarmApplyPolicy = { s1: "manual" };
    swarmSettingsModal();
    const form = document.querySelector('#modalContent [data-form="swarm-settings"]');
    const sandbox = form.querySelector('[name="child_sandbox"]');
    expect(sandbox).toBeTruthy();
    expect(sandbox.value).toBe("full-access");
    expect(form.textContent).toContain("Requires approval mode YOLO");
    const apply = form.querySelector('[name="apply_policy"]');
    expect(apply).toBeTruthy();
    expect(apply.value).toBe("manual");
    expect(form.textContent).toContain("integrate them by hand");
  });

  it("settings modal defaults to inherit-sandbox / agent-applies", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    swarmSettingsModal();
    const form = document.querySelector('#modalContent [data-form="swarm-settings"]');
    expect(form.querySelector('[name="child_sandbox"]').value).toBe("");
    expect(form.querySelector('[name="apply_policy"]').value).toBe("agent");
    expect(form.textContent).not.toContain("FULL ACCESS");
  });

  it("launch bar shows the red full-access note only when armed, and the apply=manual tag", async () => {
    const { swarmHint } = await import("./swarm.js");
    readyProviders();

    let hint = swarmHint("s1");
    expect(hint).not.toContain("FULL ACCESS CHILDREN");
    expect(hint).not.toContain("apply=manual");

    state.swarmChildSandbox = { s1: "full-access" };
    state.swarmApplyPolicy = { s1: "manual" };
    hint = swarmHint("s1");
    expect(hint).toContain("FULL ACCESS CHILDREN");
    expect(hint).toContain("no sandbox, no per-action approvals");
    expect(hint).toContain('data-action="swarm-settings"');
    expect(hint).toContain("apply=manual");
  });
});

describe("Swarm Settings: per-worker thinking selects + Crews fieldset", () => {
  const readyProviders = () => {
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "effort-worker", model: "m1", role: "small", thinking_control: "effort" },
      { agent_id: "toggle-worker", model: "m2", role: "small", thinking_control: "toggle" },
      { agent_id: "plain-worker", model: "m3", role: "small", thinking_control: "none" },
    ];
  };

  it("renders a thinking select per worker, shaped by the profile's control", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    swarmSettingsModal();
    const effortSelect = document.querySelector('select[data-worker="effort-worker"]');
    expect(effortSelect).not.toBeNull();
    // No thinking_levels on the fixture → the six storage levels: the level
    // list (Max included) plus Minimal under the Advanced optgroup.
    expect([...effortSelect.querySelectorAll("option")].map((o) => o.value))
      .toEqual(["", "off", "low", "medium", "high", "max", "minimal"]);
    expect(effortSelect.querySelector("optgroup[label='Advanced']")).not.toBeNull();
    // A profile carrying its wire-accepted levels renders exactly those —
    // a GLM-5.3 worker is dialable to Max and gets no Advanced optgroup.
    state.providerConfig.providers[1].thinking_levels = ["low", "high", "max"];
    swarmSettingsModal();
    const glmSelect = document.querySelector('select[data-worker="effort-worker"]');
    expect([...glmSelect.querySelectorAll("option")].map((o) => o.value))
      .toEqual(["", "low", "high", "max"]);
    expect(glmSelect.querySelector("optgroup[label='Advanced']")).toBeNull();
    // Toggle shape collapses to Profile default / Off / On ("On" = medium).
    const toggleSelect = document.querySelector('select[data-worker="toggle-worker"]');
    expect([...toggleSelect.querySelectorAll("option")].map((o) => [o.value, o.textContent]))
      .toEqual([["", "Profile default"], ["off", "Off"], ["medium", "On"]]);
    // A "none" profile hides the select — nothing is emitted to a provider
    // that cannot think.
    expect(document.querySelector('select[data-worker="plain-worker"]')).toBeNull();
  });

  it("marks the stored level selected and defaults to Profile default", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.swarmWorkerReasoning = { s1: { "effort-worker": "high" } };
    swarmSettingsModal();
    // Asserted via the selected attribute: happy-dom's HTML parser does not
    // reflect a parsed `selected` marker into select.value (browsers do), so
    // the attribute is the honest check of what the builder emitted.
    const effort = document.querySelector('select[data-worker="effort-worker"]');
    expect(effort.querySelector('option[value="high"]').hasAttribute("selected")).toBe(true);
    expect(effort.querySelector('option[value="off"]').hasAttribute("selected")).toBe(false);
    const toggle = document.querySelector('select[data-worker="toggle-worker"]');
    // No stored level → no option is marked selected; the select falls
    // through to its first option (Profile default) natively.
    expect([...toggle.querySelectorAll("option")].some((o) => o.hasAttribute("selected"))).toBe(false);
  });

  it("renders saved Crews as loadable chips with worker counts", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.swarmCrews = [
      { id: "c1", name: "Research crew", payload: { workers: ["a", "b"], child_sandbox: null } },
      { id: "c2", name: "YOLO crew", payload: { workers: ["a"], child_sandbox: "full-access" } },
    ];
    swarmSettingsModal();
    const chip = document.querySelector('[data-action="crew-load"][data-crew-id="c1"]');
    expect(chip?.textContent).toContain("Research crew");
    expect(chip?.textContent).toContain("2 workers");
    // An armed full-access crew says so on the chip — the red state must be
    // visible before the operator loads it.
    const dangerChip = document.querySelector('[data-action="crew-load"][data-crew-id="c2"]');
    expect(dangerChip?.textContent).toContain("full-access");
    expect(document.querySelector('[data-action="crew-delete"][data-crew-id="c1"]')).not.toBeNull();
    expect(document.querySelector('input[name="crew_name"]')).not.toBeNull();
    expect(document.querySelector('[data-action="crew-save"]')).not.toBeNull();
  });

  it("says so honestly when Crews failed to load or are still loading", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.swarmCrews = [];
    swarmSettingsModal();
    expect(document.body.textContent).toContain("No Crews saved yet");
    state.swarmCrews = null;
    state.swarmCrewsError = "gateway 503";
    swarmSettingsModal();
    expect(document.body.textContent).toContain("Couldn't load Crews: gateway 503");
  });
});

describe("swarmHint Crew picker", () => {
  const readyProviders = () => {
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "worker", model: "worker", role: "small" },
    ];
  };

  it("renders the compact Crew picker from the saved list", async () => {
    const { swarmHint } = await import("./swarm.js");
    readyProviders();
    state.drafts = { s1: "goal" };
    state.swarmCrews = [{ id: "c1", name: "Research crew", payload: {} }];
    const node = parse(swarmHint("s1"));
    const picker = node.querySelector('select[data-action="crew-picker"]');
    expect(picker).not.toBeNull();
    expect(picker.textContent).toContain("Research crew");
    expect(picker.querySelector("option").textContent).toBe("Crews…");
  });

  it("labels the picker with the last-loaded Crew and hides it without Crews", async () => {
    const { swarmHint } = await import("./swarm.js");
    readyProviders();
    state.drafts = { s1: "goal" };
    state.swarmCrews = [{ id: "c1", name: "Research crew", payload: {} }];
    state.swarmLoadedCrew = { s1: "Research crew" };
    let node = parse(swarmHint("s1"));
    expect(node.querySelector('select[data-action="crew-picker"]').querySelector("option").textContent)
      .toBe("Crew: Research crew");
    // No saved Crews → no dead dropdown.
    state.swarmCrews = [];
    node = parse(swarmHint("s1"));
    expect(node.querySelector('select[data-action="crew-picker"]')).toBeNull();
  });
});

describe("Workers modal readiness", () => {
  const readyProviders = () => {
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", display_name: "Big planner", model: "glm-4.6", role: "big", max_iterations: 15 },
      { agent_id: "kimi", display_name: "Kimi big", model: "kimi-k2", role: "big", max_iterations: 10 },
      { agent_id: "flash", display_name: "Flash", model: "glm-4.5-air", role: "small", thinking_control: "effort" },
      { agent_id: "coder", display_name: "Coder", model: "qwen3-coder", role: "small", thinking_control: "effort" },
    ];
  };

  it("shows the planner line and the worker count on the readiness strip", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.grugRosters = { s1: { surface: "on", roster: null } };
    swarmSettingsModal();
    const strip = document.querySelector(".roster-strip");
    expect(strip?.textContent).toContain("Ready — Planner: Big planner · glm-4.6 — the thread's picked model.");
    expect(strip?.textContent).toContain("4 workers");
    // The Bigs table and its planner stars are gone — the planner is the
    // thread's picked model, configured in the composer.
    expect(document.querySelector(".roster-star")).toBeNull();
    expect(document.querySelectorAll(".roster-chip").length).toBe(0);
  });

  it("uses a Small-marked picked model as planner with no nudge on the strip", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.sessions = [{ session_id: "s1", agent_id: "flash" }];
    swarmSettingsModal();
    const strip = document.querySelector(".roster-strip");
    expect(strip.classList.contains("roster-strip--ok")).toBe(true);
    expect(strip.textContent).toContain("Planner: Flash · glm-4.5-air");
    expect(strip.textContent).not.toContain("worker-marked");
  });

  it("drives the workers checkboxes from the server roster mirror", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    readyProviders();
    state.grugRosters = {
      s1: { surface: "auto", roster: { workers: ["flash"], worker_reasoning: { flash: "high" } } },
    };
    swarmSettingsModal();
    const boxes = [...document.querySelectorAll('input[name="swarm-worker"]')];
    const checked = boxes.filter((box) => box.checked).map((box) => box.value);
    expect(checked).toEqual(["flash"]);
    // happy-dom's select.value doesn't resolve the selected attribute here —
    // assert the attribute itself.
    const selected = [...document.querySelectorAll('select[data-worker="flash"] option')]
      .find((option) => option.hasAttribute("selected"));
    expect(selected?.value).toBe("high");
    // The eligibility summary line reads from the narrowed roster.
    expect(document.body.textContent).toContain("1 of 4 eligible");
    expect(document.body.textContent).toContain("1 thinking override");
  });

  it("warns on the readiness strip when no model profile is configured", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    state.providerConfig.providers = [];
    swarmSettingsModal();
    const strip = document.querySelector(".roster-strip--warn");
    expect(strip?.textContent).toContain("Swarm needs at least one model profile");
    expect(strip?.textContent).toContain("Configure providers");
  });

  it("blocks on the planner iteration budget with its own warning line", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 1 },
      { agent_id: "worker", model: "worker", role: "small" },
    ];
    swarmSettingsModal();
    const strip = document.querySelector(".roster-strip--warn");
    expect(strip?.textContent).toContain("The planner needs at least 2 iterations");
    const save = document.querySelector('[data-form="swarm-settings"] button[type="submit"]');
    expect(save.disabled).toBe(true);
  });
});

describe("Workers modal types stanza", () => {
  it("groups the server-provided types into Explore-class and General-class with the boundary copy", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "worker", model: "worker", role: "small" },
    ];
    state.grugRosters = {
      s1: {
        surface: "auto",
        roster: null,
        types: [
          { name: "explore", description: "read-only investigation", access: "read_only" },
          { name: "general", description: "any self-contained task", access: null },
          { name: "scout-fast", description: "workspace definition", access: "read_only" },
        ],
      },
    };
    swarmSettingsModal();
    const body = document.body.textContent;
    expect(body).toContain("Explore-class");
    expect(body).toContain("General-class");
    expect(body).toContain("read your real working tree");
    expect(body).toContain("scout-fast");
    const readChips = document.querySelectorAll(".roster-chip--read");
    const writeChips = document.querySelectorAll(".roster-chip--write");
    expect(readChips.length).toBe(2);
    expect(writeChips.length).toBe(1);
  });

  it("shows the no-types fallback when the server lists none", async () => {
    const { swarmSettingsModal } = await import("./swarm.js");
    state.providerConfig.providers = [
      { agent_id: "planner", model: "planner", role: "big", max_iterations: 15 },
      { agent_id: "worker", model: "worker", role: "small" },
    ];
    state.grugRosters = { s1: { surface: "auto", roster: null, types: [] } };
    swarmSettingsModal();
    expect(document.body.textContent).toContain("No agent types defined");
  });
});

describe("Per-child stop (P3)", () => {
  it("renders Stop on live children with a server-issued session id, not on finished ones", async () => {
    const { swarmWindowBody } = await import("./swarm-window.js");
    state.swarm = {
      sessionId: "s1",
      status: "running",
      goal: "g",
      swarmRunId: "run-1",
      waves: {
        "1": {
          waveIndex: 1,
          size: 2,
          children: [
            { childIndex: 1, specialist: "flash", phase: "running", childSessionId: "11111111-1111-4111-8111-111111111111" },
            { childIndex: 2, specialist: "coder", phase: "completed", childSessionId: "22222222-2222-4222-8222-222222222222" },
          ],
        },
      },
      seq: 3,
      activityExpanded: true,
      startedAt: Date.now(),
    };
    const node = parse(swarmWindowBody());
    const stops = [...node.querySelectorAll('[data-action="stop-child"]')];
    expect(stops).toHaveLength(1);
    expect(stops[0].dataset.session).toBe("11111111-1111-4111-8111-111111111111");
  });
});
