// Tests for the composer control surface (render/composer.js +
// actions/composer.js): the model picker's grouped popover, the thinking
// picker's per-provider-shape adaptation, and the permission pill's
// approval-policy writes (which must never touch sandbox_mode — Full Access
// stays the composed, consented state).

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse, invokeMock } from "../test/_harness.js";
import { modelPicker, thinkingPicker, permissionPill, attachButton, voiceButton, endpointGroups, composerOverflowPill } from "./composer.js";
import { clicks } from "../actions/composer.js";
import { setPickerAuto } from "../state.js";

function lastInvokeArgs() {
  return invokeMock.mock.calls[invokeMock.mock.calls.length - 1];
}

beforeEach(() => {
  invokeMock.mockReset();
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.agentsMode = {};
  state.pickerAuto = {};
  state.providerConfig = { providers: [], connections: [] };
  state.discoveredByConnection = {};
  state.reasoningOverrides = {};
  state.approvalPolicies = {};
  state.fullAccess = {};
  state.toasts = [];
  localStorage.removeItem("oxagent.lastAgent");
});

describe("modelPicker", () => {
  it("renders profiles then the trailing Default item, with no Auto row", () => {
    state.providerConfig.providers = [
      { agent_id: "a", display_name: "A", role: "big" },
      { agent_id: "b", display_name: "B", role: "small" },
    ];
    const node = parse(modelPicker("s1"));
    // Auto routing is armed by `/auto-pick-model-for-turn`, not by the picker.
    expect(node.querySelector('[data-action="composer-select-auto"]')).toBeNull();
    const items = [...node.querySelectorAll('[data-action="composer-select-agent"]')];
    expect(items.map((item) => item.dataset.agent)).toEqual(["a", "b", ""]);
    expect(items[items.length - 1].textContent).toContain("Default");
    // The unpinned chip names the model the gateway will run (the first
    // profile, with no pin and no configured default) — the selected ROW
    // stays Default, so the two never disagree.
    expect(node.querySelector(".model-picker-name").textContent).toBe("A");
    expect(items[items.length - 1].textContent).toContain("Default — A");
  });

  it("marks worker profiles with a quiet badge — the role is not a picker control", () => {
    state.providerConfig.providers = [
      { agent_id: "a", display_name: "A", role: "big" },
      { agent_id: "b", display_name: "B", role: "small" },
    ];
    const node = parse(modelPicker("s1"));
    const row = (id) => node
      .querySelector(`[data-action="composer-select-agent"][data-agent="${id}"]`)
      .closest(".composer-menu-row");
    // The Big/Small toggle left the picker: role assignment lives in the
    // Workers screen, and the picker only reports eligibility.
    expect(row("a").querySelector(".brain-toggle")).toBeNull();
    expect(row("b").querySelector(".brain-toggle")).toBeNull();
    expect(row("a").querySelector(".composer-menu-badge")).toBeNull();
    expect(row("b").querySelector(".composer-menu-badge").textContent).toBe("worker");
  });

  it("names each model's per-run turn ceiling on its row — the limit is knowable at pick time", () => {
    // A run that stops on the turn limit tells the operator AFTER the fact,
    // and the banner's only affordance is Continue. The number belongs on the
    // row where the model is chosen, so "will this stop again?" is answerable
    // Before it happens. Named the limit "Run length (turns)"; the
    // picker uses the same word.
    state.providerConfig.providers = [
      { agent_id: "a", display_name: "A", role: "big", max_iterations: 1234 },
      { agent_id: "b", display_name: "B", role: "small", max_iterations: 60 },
    ];
    const node = parse(modelPicker("s1"));
    const row = (id) => node
      .querySelector(`[data-action="composer-select-agent"][data-agent="${id}"]`)
      .closest(".composer-menu-row");
    const badges = (id) => [...row(id).querySelectorAll(".composer-menu-badge")].map((b) => b.textContent);
    expect(badges("a")).toContain("1234 turns");
    expect(badges("b")).toEqual(["worker", "60 turns"]);
    // A profile with no explicit ceiling carries no badge — the picker's job is
    // to report what the profile states, not to invent a number.
    state.providerConfig.providers.push({ agent_id: "c", display_name: "C", role: "big" });
    const withNone = parse(modelPicker("s1"));
    const noneRow = withNone
      .querySelector('[data-action="composer-select-agent"][data-agent="c"]')
      .closest(".composer-menu-row");
    expect(noneRow.querySelector(".composer-menu-badge")).toBeNull();
    // A zero ceiling is the "no turn limit" opt-out, and it must READ as one:
    // no badge there would make "unlimited" indistinguishable from "never
    // configured".
    state.providerConfig.providers.push({ agent_id: "d", display_name: "D", role: "big", max_iterations: 0 });
    const withZero = parse(modelPicker("s1"));
    const zeroRow = withZero
      .querySelector('[data-action="composer-select-agent"][data-agent="d"]')
      .closest(".composer-menu-row");
    expect(zeroRow.textContent).toContain("no limit");
  });

  it("offers a connection's detected models as one-click pins", () => {
    // A model detected on a connection but never saved as a profile must be
    // pickable in the composer as `<connection>::<model>` — same
    // composer-select-agent action, so the delegated handler pins it unchanged.
    state.providerConfig = {
      connections: [{ id: "local-llm", display_name: "Local LLM", base_url: "http://127.0.0.1:1234/v1" }],
      providers: [{ agent_id: "saved", display_name: "Saved", role: "big" }],
    };
    state.discoveredByConnection = { "local-llm": ["qwen3-8b", "llama-3"] };
    const node = parse(modelPicker("s1"));
    const pins = [...node.querySelectorAll('[data-action="composer-select-agent"]')]
      .filter((row) => row.dataset.agent.includes("::"))
      .map((row) => row.dataset.agent);
    expect(pins).toEqual(["local-llm::qwen3-8b", "local-llm::llama-3"]);
    // The saved profile is still offered, and the group label says the pins
    // came from detection.
    expect(node.querySelector('[data-agent="saved"]')).not.toBeNull();
    expect(node.textContent).toContain("detected");
  });

  it("does not offer a pin for a connection deleted since its discovery", () => {
    // A deleted connection's pin would fail to resolve, so the composer
    // lists no dead row.
    state.providerConfig = { connections: [], providers: [{ agent_id: "saved", display_name: "Saved", role: "big" }] };
    state.discoveredByConnection = { "ghost": ["qwen"] };
    const node = parse(modelPicker("s1"));
    expect(node.querySelector('[data-agent="ghost::qwen"]')).toBeNull();
  });

  it("names the pinned model's turn ceiling in the summary title", () => {
    state.providerConfig.providers = [
      { agent_id: "a", display_name: "A", role: "big", max_iterations: 1234 },
    ];
    state.sessions = [{ session_id: "s1", title: "Test", agent_id: "a" }];
    const node = parse(modelPicker("s1"));
    const title = node.querySelector(".model-picker > summary").getAttribute("title");
    expect(title).toContain("1234 turns");
  });

  it("bounds the label and carries the full profile name on the hover title", () => {
    // The label is the one unbounded string in the composer footer: a long
    // profile display name must ellipsize (CSS max-width on the summary) with
    // the full text recoverable by hover — otherwise it widens the footer
    // until the row wraps and strands Send (visual-audit F-VIS-8).
    const long = "Local default — a deliberately very long profile display name";
    state.providerConfig.providers = [{ agent_id: "a", display_name: long, role: "big" }];
    state.sessions = [{ session_id: "s1", title: "Test", agent_id: "a" }];
    const node = parse(modelPicker("s1"));
    const summary = node.querySelector(".model-picker > summary");
    const name = summary.querySelector(".model-picker-name");
    expect(name.textContent).toBe(long);
    expect(summary.getAttribute("title")).toContain(long);
    // The popover row carries the same guard: an ellipsizing name span, the
    // badge outside it (a long name must not clip "default"), and the full
    // name on the row's hover title.
    const item = node.querySelector('[data-action="composer-select-agent"][data-agent="a"]');
    expect(item.querySelector(".composer-menu-item-name").textContent).toBe(long);
    expect(item.getAttribute("title")).toContain(long);
  });

  it("labels an unnamed profile by its model and marks the pinned role on the summary", () => {
    // The runtime labels an unnamed profile from its model alone, so the row
    // reads "deepseek-v4.1-flash" — the role rides the mark, never the name.
    state.providerConfig.providers = [{ agent_id: "a", display_name: "deepseek-v4.1-flash", role: "small" }];
    state.sessions = [{ session_id: "s1", title: "Test", agent_id: "a" }];
    const node = parse(modelPicker("s1"));
    const item = node.querySelector('[data-action="composer-select-agent"][data-agent="a"]');
    expect(item.querySelector(".composer-menu-item-name").textContent).toBe("deepseek-v4.1-flash");
    // The summary states the worker role too: that the pinned model is
    // delegation-eligible has to be readable without opening the popover.
    const summary = node.querySelector(".model-picker > summary");
    expect(summary.querySelector(".brain-mark").classList.contains("is-small")).toBe(true);
    expect(summary.getAttribute("title")).toContain("worker");
    expect(summary.getAttribute("aria-label")).toContain("worker");
  });

  it("routes out of the picker to connections & models, and does so last", () => {
    // The picker lists CONFIGURED profiles and nothing else, so it is a dead
    // end: an operator whose model is not yet a profile has no way onward from
    // here. A trailing item carries them to the one surface that can create
    // connections and models. It reuses the app-wide `providers` action, so it
    // opens the identical modal every other entry point opens.
    state.providerConfig = {
      connections: [],
      providers: [{ agent_id: "a", display_name: "A", base_url: "http://localhost:1234/v1" }],
    };
    state.sessions = [{ session_id: "s1", title: "Test", agent_id: "a" }];
    const node = parse(modelPicker("s1"));
    const route = node.querySelector('.composer-menu-popover [data-action="providers"]');
    expect(route).not.toBeNull();
    expect(route.textContent).toMatch(/connections\s*&\s*models/i);
    // Trailing: after every pickable row, including the Default row, so a
    // selection is never shadowed by an exit link.
    const rows = [...node.querySelectorAll(".composer-menu-list [data-action]")];
    expect(rows[rows.length - 1].dataset.action).toBe("providers");
    // It is an exit, not a choice: it must not masquerade as a model option.
    expect(route.getAttribute("role")).toBeNull();
    expect(node.querySelectorAll('.composer-menu-list [data-action="composer-select-agent"]').length).toBe(2);
  });

  it("groups profiles under endpoint labels when several endpoints exist", () => {
    state.providerConfig = {
      connections: [{ id: "deepseek", display_name: "DeepSeek" }],
      providers: [
        { agent_id: "ds-flash", display_name: "DS Flash", connection: "deepseek", role: "big" },
        { agent_id: "local", display_name: "LM", base_url: "http://localhost:1234/v1", role: "big" },
      ],
    };
    const groups = endpointGroups();
    expect(groups.map((g) => g.endpoint)).toEqual(["DeepSeek", "localhost:1234"]);
    const node = parse(modelPicker("s1"));
    expect(node.querySelectorAll(".composer-menu-group-label")).toHaveLength(2);
    expect(node.querySelector(".composer-menu-filter")).not.toBeNull();
  });

  it("marks the session pin as current — and Default when unpinned", () => {
    state.providerConfig.providers = [
      { agent_id: "a", display_name: "A" },
      { agent_id: "b", display_name: "B" },
    ];
    state.sessions = [{ session_id: "s1", title: "Test", agent_id: "b" }];
    const node = parse(modelPicker("s1"));
    const current = node.querySelector('[data-action="composer-select-agent"].is-selected');
    expect(current.dataset.agent).toBe("b");
    expect(current.querySelector(".composer-menu-check")).not.toBeNull();
    // Unpinned: the Default row carries the check — the effective-agent
    // fallback must not masquerade as a selection.
    state.sessions = [{ session_id: "s1", title: "Test" }];
    const unpinned = parse(modelPicker("s1"));
    const defaultItem = unpinned.querySelector('[data-action="composer-select-agent"][data-agent=""]');
    expect(defaultItem.classList.contains("is-selected")).toBe(true);
  });

  it("carries data-disabled without a session (the picker renders disabled)", () => {
    state.selectedSessionId = null;
    const node = parse(modelPicker(null));
    expect(node.querySelector(".model-picker").dataset.disabled).toBe("true");
    // The role=button summary announces its disabled state to AT instead of
    // rendering as an enabled control that silently does nothing.
    expect(node.querySelector(".model-picker > summary").getAttribute("aria-disabled")).toBe("true");
  });
});

describe("thinkingPicker — shape follows the profile's resolved control", () => {
  const profile = (control, levels) => ({
    agent_id: "p1",
    display_name: "P1",
    thinking_control: control,
    thinking_levels: levels,
  });

  it("renders a discoverable stub for a none-shaped profile and hides with nothing resolvable", () => {
    state.providerConfig.providers = [profile("none")];
    localStorage.setItem("oxagent.lastAgent", "p1");
    // The stub names the escape hatch instead of vanishing — a silent absence
    // reads as a missing feature, and the pin lives in Settings.
    const node = parse(thinkingPicker("s1"));
    expect(node.querySelector(".thinking-picker.is-unavailable")).not.toBeNull();
    expect(node.textContent).toContain("Thinking style");
    expect(node.querySelectorAll('[data-action="set-reasoning-effort"]')).toHaveLength(0);
    // No providers at all → nothing resolvable to point the picker at.
    state.providerConfig.providers = [];
    expect(thinkingPicker("s1")).toBe("");
  });

  it("effort shape renders the payload's level list — Off/Low/Medium/High plus Minimal under an Advanced divider", () => {
    state.providerConfig.providers = [profile("effort", ["off", "minimal", "low", "medium", "high"])];
    localStorage.setItem("oxagent.lastAgent", "p1");
    const node = parse(thinkingPicker("s1"));
    const values = [...node.querySelectorAll('[data-action="set-reasoning-effort"]')].map((el) => el.dataset.value);
    expect(values).toEqual(["off", "low", "medium", "high", "minimal"]);
    // Minimal sits under its own Advanced divider.
    const advanced = node.querySelector(".composer-menu-group-label");
    expect(advanced.textContent).toBe("Advanced");
    expect(advanced.nextElementSibling.textContent).toContain("Minimal");
  });

  it("a GLM-5.3 profile offers exactly Low/High/Max — no Off (the API cannot disable reasoning), no Minimal divider", () => {
    state.providerConfig.providers = [profile("effort", ["low", "high", "max"])];
    localStorage.setItem("oxagent.lastAgent", "p1");
    const node = parse(thinkingPicker("s1"));
    const values = [...node.querySelectorAll('[data-action="set-reasoning-effort"]')].map((el) => el.dataset.value);
    expect(values).toEqual(["low", "high", "max"]);
    const labels = [...node.querySelectorAll('[data-action="set-reasoning-effort"] .composer-menu-name')].map((el) => el.textContent);
    expect(labels).toEqual(["Low", "High", "Max"]);
    expect(node.querySelector(".composer-menu-group-label")).toBeNull();
  });

  it("a DeepSeek-shaped profile offers Off/Low/High/Max — no medium or minimal rows", () => {
    state.providerConfig.providers = [profile("effort", ["off", "low", "high", "max"])];
    localStorage.setItem("oxagent.lastAgent", "p1");
    const node = parse(thinkingPicker("s1"));
    const values = [...node.querySelectorAll('[data-action="set-reasoning-effort"]')].map((el) => el.dataset.value);
    expect(values).toEqual(["off", "low", "high", "max"]);
  });

  it("shows Low for a retained Off pin after switching to a Responses model without Off", () => {
    state.providerConfig.providers = [{
      ...profile("effort", ["low", "medium", "high", "max"]),
      thinking_style: "responses_effort",
    }];
    localStorage.setItem("oxagent.lastAgent", "p1");
    state.reasoningOverrides.s1 = { value: "off", default: null };
    const node = parse(thinkingPicker("s1"));
    expect(node.querySelector("summary").textContent).toContain("Low");
    expect(node.querySelector('[data-value="low"][aria-checked="true"]')).not.toBeNull();
    expect(node.textContent).toContain("Off is unavailable");
  });

  it("the summary names the max tier — an override at max reads Max, never Unset", () => {
    state.providerConfig.providers = [profile("effort", ["low", "high", "max"])];
    localStorage.setItem("oxagent.lastAgent", "p1");
    state.reasoningOverrides["s1"] = { value: "max", default: null };
    const node = parse(thinkingPicker("s1"));
    expect(node.querySelector(".thinking-picker summary").textContent).toContain("Max");
    const checked = node.querySelector('[data-value="max"][aria-checked="true"]');
    expect(checked).not.toBeNull();
  });

  it("toggle shape collapses to Off/On — On writes medium, which renders back as On", () => {
    state.providerConfig.providers = [profile("toggle")];
    localStorage.setItem("oxagent.lastAgent", "p1");
    const node = parse(thinkingPicker("s1"));
    const values = [...node.querySelectorAll('[data-action="set-reasoning-effort"]')].map((el) => el.dataset.value);
    expect(values).toEqual(["off", "medium"]);
    const labels = [...node.querySelectorAll('[data-action="set-reasoning-effort"] .composer-menu-name')].map((el) => el.textContent);
    expect(labels).toEqual(["Off", "On"]);
  });

  it("model_pair shape shows Off/On plus the sibling-model caption", () => {
    state.providerConfig.providers = [profile("model_pair")];
    localStorage.setItem("oxagent.lastAgent", "p1");
    const node = parse(thinkingPicker("s1"));
    expect(node.textContent).toContain("deepseek-reasoner");
    expect(node.textContent).toContain("deepseek-chat");
  });

  it("the source line distinguishes profile default from override and offers Reset", () => {
    state.providerConfig.providers = [profile("effort")];
    localStorage.setItem("oxagent.lastAgent", "p1");
    // No override → the profile default (PR-A payload field) is the source.
    state.providerConfig.providers[0].reasoning_effort = "high";
    let node = parse(thinkingPicker("s1"));
    expect(node.textContent).toContain("default: High");
    expect(node.querySelector('[data-action="reset-reasoning-effort"]')).toBeNull();
    // Overridden → the override wins and Reset appears.
    state.reasoningOverrides["s1"] = { value: "low", default: null };
    node = parse(thinkingPicker("s1"));
    expect(node.textContent).toContain("overridden");
    expect(node.querySelector('[data-action="reset-reasoning-effort"]')).not.toBeNull();
  });

  it("names the endpoint's own level when nothing is pinned — Max on a GLM-5.3 profile, never a vague word", () => {
    state.providerConfig.providers = [profile("effort", ["low", "high", "max"])];
    state.providerConfig.providers[0].thinking_default = "max";
    localStorage.setItem("oxagent.lastAgent", "p1");
    // Nothing configured anywhere, so the request carries no thinking key and
    // the endpoint's own default runs. The chip names that level and checks its
    // row, rather than standing in for it with a word.
    const node = parse(thinkingPicker("s1"));
    const summary = node.querySelector(".thinking-picker summary");
    expect(summary.textContent).toContain("Max");
    expect(summary.textContent).not.toContain("Auto");
    expect(summary.title).toContain("endpoint's own default");
    expect(node.querySelector('[data-value="max"][aria-checked="true"]')).not.toBeNull();
    expect(node.textContent).toContain("endpoint default: Max");
  });

  it("names a known DeepSeek-style default as High, and a toggle default as On", () => {
    state.providerConfig.providers = [profile("effort", ["off", "low", "high", "max"])];
    state.providerConfig.providers[0].thinking_default = "high";
    localStorage.setItem("oxagent.lastAgent", "p1");
    let node = parse(thinkingPicker("s1"));
    expect(node.querySelector(".thinking-picker summary").textContent).toContain("High");

    state.providerConfig.providers = [profile("toggle")];
    state.providerConfig.providers[0].thinking_default = "medium";
    node = parse(thinkingPicker("s1"));
    expect(node.querySelector(".thinking-picker summary").textContent).toContain("On");
    expect(node.querySelector('[data-value="medium"][aria-checked="true"]')).not.toBeNull();
  });

  it("names the model, not a level, when the endpoint publishes no default", () => {
    state.providerConfig.providers = [profile("effort", ["off", "minimal", "low", "medium", "high"])];
    localStorage.setItem("oxagent.lastAgent", "p1");
    // Per-model defaults (OpenAI-style, OpenRouter) are the harness's blind
    // spot, so the chip says who decides instead of claiming a level — and
    // still checks no row, because no level is in force.
    const node = parse(thinkingPicker("s1"));
    const summary = node.querySelector(".thinking-picker summary");
    expect(summary.textContent).toContain("Model's own");
    expect(summary.textContent).not.toContain("Auto");
    expect(summary.title).toContain("publishes no default");
    expect(node.textContent).toContain("endpoint default: the model's own");
    expect(node.querySelectorAll('[aria-checked="true"]')).toHaveLength(0);
  });

  it("an override still wins over the endpoint default, and Reset returns to it", () => {
    state.providerConfig.providers = [profile("effort", ["low", "high", "max"])];
    state.providerConfig.providers[0].thinking_default = "max";
    localStorage.setItem("oxagent.lastAgent", "p1");
    state.reasoningOverrides["s1"] = { value: "low", default: null };
    const node = parse(thinkingPicker("s1"));
    expect(node.querySelector(".thinking-picker summary").textContent).toContain("Low");
    expect(node.textContent).toContain("overridden");
    expect(node.querySelector('[data-action="reset-reasoning-effort"]')).not.toBeNull();
  });

  it("set-reasoning-effort PATCHes the level optimistically and mirrors the response", async () => {
    state.reasoningOverrides["s1"] = { value: null, default: "off" };
    invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", reasoning_effort: "high", previous: null }));
    await clicks["set-reasoning-effort"]({ target: { dataset: { value: "high" } } });
    const [, args] = lastInvokeArgs();
    expect(String(args.path)).toContain("/reasoning-effort");
    expect(JSON.parse(args.body)).toEqual({ reasoning_effort: "high" });
    expect(state.reasoningOverrides["s1"].value).toBe("high");
  });

  it("reset-reasoning-effort PATCHes null so the profile default applies again", async () => {
    state.reasoningOverrides["s1"] = { value: "low", default: null };
    invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", reasoning_effort: null }));
    await clicks["reset-reasoning-effort"]();
    const [, args] = lastInvokeArgs();
    expect(JSON.parse(args.body)).toEqual({ reasoning_effort: null });
    expect(state.reasoningOverrides["s1"].value).toBeNull();
  });

  it("reverts the mirror and toasts when the PATCH fails", async () => {
    state.reasoningOverrides["s1"] = { value: null, default: "off" };
    invokeMock.mockRejectedValue(new Error("boom"));
    await clicks["set-reasoning-effort"]({ target: { dataset: { value: "high" } } });
    expect(state.reasoningOverrides["s1"].value).toBeNull();
    expect(state.toasts.length).toBeGreaterThan(0);
  });

  it("composer-select-agent mirrors the remapped pin the switch response carries", async () => {
    // The gateway re-expresses the session pin on the freshly selected
    // profile's dialect (high capping a max-less ladder → max) and returns it;
    // the mirror picks it up so the picker reads seamlessly.
    state.reasoningOverrides["s1"] = { value: "high", default: null };
    invokeMock.mockResolvedValue(
      JSON.stringify({
        session_id: "s1",
        selected_agent: "zai::glm-5.3-flash",
        reasoning_effort: "max",
        updated: true,
      }),
    );
    await clicks["composer-select-agent"]({ target: { dataset: { agent: "zai::glm-5.3-flash" } } });
    expect(state.reasoningOverrides["s1"].value).toBe("max");
  });

  it("a switch response without a pin key leaves the mirror for hydration", async () => {
    // An older gateway omits reasoning_effort; the mirror must not guess.
    state.reasoningOverrides["s1"] = { value: "high", default: null };
    invokeMock.mockResolvedValue(
      JSON.stringify({ session_id: "s1", selected_agent: "a", updated: true }),
    );
    await clicks["composer-select-agent"]({ target: { dataset: { agent: "a" } } });
    expect(state.reasoningOverrides["s1"].value).toBe("high");
  });
});

describe("permissionPill", () => {
  it("renders Ask/Workspace/YOLO items plus the Full Access… consent entry", () => {
    state.approvalPolicies["s1"] = { value: null, default: "prompt" };
    const node = parse(permissionPill("s1"));
    const policies = [...node.querySelectorAll('[data-action="set-approval-policy-pill"]')].map((el) => el.dataset.policy);
    expect(policies).toEqual(["prompt", "workspace", "unattended"]);
    // Full Access… rides the EXISTING consent-modal action — it never writes.
    expect(node.querySelector('[data-action="full-access"]')).not.toBeNull();
    expect(node.querySelector('.perm-pill [data-action="set-approval-policy-pill"][data-policy="full-access"]')).toBeNull();
  });

  it("labels the pill with the effective policy and marks it selected", () => {
    state.approvalPolicies["s1"] = { value: "workspace", default: "prompt" };
    const node = parse(permissionPill("s1"));
    const summary = node.querySelector(".perm-pill > summary");
    // Icon-only summary: the aria-label carries the rung, the shield's ink
    // class carries it at a glance, and no label span widens the footer.
    expect(summary.getAttribute("aria-label")).toBe("Permissions: Workspace");
    expect(summary.querySelector(".perm-shield.is-workspace")).not.toBeNull();
    expect(summary.querySelector(".perm-pill-label")).toBeNull();
    const selected = node.querySelector('[data-action="set-approval-policy-pill"].is-selected');
    expect(selected.dataset.policy).toBe("workspace");
  });

  it("carries data-disabled + aria-disabled without a session", () => {
    state.selectedSessionId = null;
    const node = parse(permissionPill(null));
    expect(node.querySelector(".perm-pill").dataset.disabled).toBe("true");
    expect(node.querySelector(".perm-pill > summary").getAttribute("aria-disabled")).toBe("true");
  });

  it("set-approval-policy-pill writes ONLY approval_policy — never sandbox_mode", async () => {
    state.approvalPolicies["s1"] = { value: null, default: "prompt" };
    invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", approval_policy: "unattended" }));
    await clicks["set-approval-policy-pill"]({ target: { dataset: { policy: "unattended" } } });
    const writes = invokeMock.mock.calls
      .filter(([, args]) => args.method === "PATCH")
      .map(([, args]) => String(args.path));
    expect(writes).toHaveLength(1);
    expect(writes[0]).toContain("/approval-policy");
    // Reads may fetch the composed pair, but sandbox_mode is never WRITTEN here.
    expect(state.approvalPolicies["s1"].value).toBe("unattended");
  });

  it("ignores a bogus policy value", async () => {
    await clicks["set-approval-policy-pill"]({ target: { dataset: { policy: "full-access" } } });
    expect(invokeMock).not.toHaveBeenCalled();
  });
});

describe("attachButton", () => {
  it("keeps the attach-files action and its aria-label as an icon button", () => {
    const node = parse(attachButton({ inputDisabled: false }));
    const btn = node.querySelector('[data-action="attach-files"]');
    expect(btn.getAttribute("aria-label")).toBe("Attach files");
    expect(btn.disabled).toBe(false);
    expect(parse(attachButton({ inputDisabled: true })).querySelector("button").disabled).toBe(true);
  });
});

describe("voiceButton", () => {
  it("keeps the voice-toggle action, an honest label, and the inputDisabled gate", () => {
    const btn = parse(voiceButton({ inputDisabled: false })).querySelector("button");
    expect(btn.dataset.action).toBe("voice-toggle");
    expect(btn.getAttribute("aria-label")).toContain("voice dictation");
    expect(btn.getAttribute("aria-pressed")).toBe("false");
    expect(btn.disabled).toBe(false);
    expect(parse(voiceButton({ inputDisabled: true })).querySelector("button").disabled).toBe(true);
  });

  it("renders nothing in the browser build — no mic without a capture shell", () => {
    const desktop = state.webMode;
    try {
      state.webMode = true;
      expect(voiceButton({ inputDisabled: false })).toBe("");
    } finally {
      state.webMode = desktop;
    }
  });
});

describe("composerOverflowPill — the ⋯ popover", () => {
  it("carries drafts, the temperature slider, and the posture line", () => {
    state.loopPostures = { s1: { value: "trusted", default: "balanced" } };
    state.temperatureOverrides = { s1: { value: null, default: 0 } };
    const node = parse(composerOverflowPill("s1"));
    expect(node.querySelector('[data-action="prompt-drafts"]')).not.toBeNull();
    expect(node.querySelector('[data-action="set-temperature-pill"]')).not.toBeNull();
    const posture = node.querySelector(".composer-overflow-posture");
    expect(posture.textContent).toContain("Trusted");
    expect(posture.textContent).toContain("won't second-guess completion");
  });

  it("names a default-effective posture and renders nothing without a session", () => {
    state.loopPostures = { s1: { value: null, default: "balanced" } };
    const node = parse(composerOverflowPill("s1"));
    expect(node.querySelector(".composer-overflow-posture").textContent).toContain("Balanced");
    state.selectedSessionId = null;
    expect(composerOverflowPill(null)).toBe("");
    state.selectedSessionId = "s1";
  });
});

describe("picker Auto arm persistence", () => {
  // One-shot means THIS sitting: the arm is in-memory only. It used to write
  // through to localStorage (and migrate from composerMode "auto"), so an
  // armed thread re-routed sends across app restarts, days after the
  // operator picked a model — the exact failure a one-shot flag exists to
  // prevent.
  it("arming is in-memory only — never persisted to localStorage", () => {
    setPickerAuto(true, "s1");
    expect(state.pickerAuto.s1).toBe(true);
    expect(localStorage.getItem("oxagent.pickerAuto")).toBeNull();
    setPickerAuto(false, "s1");
    expect(state.pickerAuto.s1).toBeUndefined();
    expect(localStorage.getItem("oxagent.pickerAuto")).toBeNull();
  });
});

describe("modelPicker — archived models", () => {
  // A model the upstream retired (a free tier withdrawn, a slug dropped from the
  // catalog) is archived rather than deleted: it stops being OFFERED while its
  // runs, logs, and artifacts keep resolving. The picker is the offer surface,
  // so these are its two rules.
  const live = { agent_id: "live", display_name: "Live", role: "big", base_url: "http://localhost:1234/v1" };
  const retired = { agent_id: "retired", display_name: "Retired", role: "big", archived: true, base_url: "https://openrouter.ai/api/v1" };

  it("does not offer an archived profile", () => {
    state.providerConfig.providers = [live, retired];
    const node = parse(modelPicker("s1"));
    expect(node.querySelector('[data-agent="live"]')).not.toBeNull();
    expect(node.querySelector('[data-agent="retired"]')).toBeNull();
  });

  it("drops a provider group whose every model is archived", () => {
    state.providerConfig.providers = [live, retired];
    const node = parse(modelPicker("s1"));
    expect(node.textContent).not.toContain("openrouter");
    expect(node.textContent).toContain("localhost");
  });

  it("keeps the thread's own archived pin visible, wearing the badge", () => {
    // Archiving hides a model from offers, never from a thread already running
    // on it: the operator has to be able to see what is answering, and move off
    // it, without the row vanishing out from under the selection.
    state.providerConfig.providers = [live, retired];
    state.sessions = [{ session_id: "s1", title: "Test", agent_id: "retired" }];
    const node = parse(modelPicker("s1"));
    const row = node.querySelector('[data-action="composer-select-agent"][data-agent="retired"]');
    expect(row).not.toBeNull();
    expect(row.getAttribute("aria-selected")).toBe("true");
    expect(row.textContent).toContain("archived");
  });
});
