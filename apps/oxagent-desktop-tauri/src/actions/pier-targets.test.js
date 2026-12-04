// External-target editor handlers (`actions/pier-targets.js`).
//
// A pier target is config, so these handlers are the whole point of the
// surface: the wizard's "New / edit targets…" opens a form, a save POSTs/PUTs
// the target (the gateway validates it, writes config.toml, and swaps the
// generation), and the roster the wizard renders next is the server's answer —
// never the form's guess.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, modal, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { runWizardModal, closeModal, pierTargetModal } from "../render.js";

const HARNESS = {
  enabled: true,
  configured: true,
  project: "/pier",
  dataset: "/harbor",
  datasets: {},
  runs_dir: "/runs",
  api_key_ref: "file:openrouter",
  api_key_env: "OPENROUTER_API_KEY",
  prune_images: true,
};

const OXAGENT_TARGET = {
  name: "oxagent",
  id: "pier:oxagent",
  model: "deepseek/deepseek-v4.1-flash",
  args: ["-m", "deepseek/deepseek-v4.1-flash", "--ak", "reasoning_effort=high"],
  env: {},
  reasoning_effort: "high",
};

const NEW_TARGET = {
  name: "deepseek-flash",
  id: "pier:deepseek-flash",
  model: "deepseek-flash",
  args: ["-m", "deepseek-flash", "--ak", "temperature=0.0"],
  env: {},
  reasoning_effort: null,
};

const roster = (targets) => ({ harness: HARNESS, targets, count: targets.length, config_path: "/tmp/config.toml" });

/// The proxy answers `{ status, body }` (api.js gatewayText) — a bare object
/// reads as a failed request, so every mocked response carries the envelope.
const ok = (payload) => ({ status: 200, body: JSON.stringify(payload) });
const fail = (status, message) => ({ status, body: JSON.stringify({ error: message }) });

/// Route the mocked gateway by path + method so one test can drive a whole
/// edit → save → re-render loop without stubbing call order.
function mockGateway(handlers) {
  invokeMock.mockImplementation(async (command, args) => {
    if (command !== "gateway_request") return ok({});
    const key = `${args.method || "GET"} ${args.path}`;
    const handler = handlers[key];
    if (!handler) return ok({ targets: [] });
    return typeof handler === "function" ? handler(args) : ok(handler);
  });
}

const callsTo = (method, path) =>
  invokeMock.mock.calls.filter(([command, args]) => command === "gateway_request" && (args.method || "GET") === method && args.path === path);

beforeEach(() => {
  if (modal.open) closeModal();
  invokeMock.mockReset();
  state.providerConfig = { connections: [], providers: [] };
  state.fleet = { agents: [] };
  state.runWizardBenchmarkId = "deep-swe";
  state.runWizardAgents = [];
  state.pierTargets = null;
  state.benchmarkTargets = [{ id: "pier:oxagent", model: "deepseek/deepseek-v4.1-flash", provider_type: "external", role: "pier" }];
  state.benchmarkResults = {
    benchmarks: [
      {
        benchmark_id: "deep-swe",
        name: "DeepSWE",
        tasks: [{ task_id: "t1", fixture_kind: "external" }],
      },
    ],
  };
});

describe("external-target editor", () => {
  it("adds a target from the wizard and posts exactly what the harness will run", async () => {
    mockGateway({
      "GET /api/v1/benchmarks/pier-targets": roster([OXAGENT_TARGET]),
      "POST /api/v1/benchmarks/pier-targets": roster([OXAGENT_TARGET, NEW_TARGET]),
      "GET /api/v1/benchmarks/targets": { targets: [] },
    });
    runWizardModal("deep-swe");
    document.querySelector('[data-action="new-pier-target"]').click();
    await vi.waitFor(() => expect(document.querySelector('[data-form="pier-target"]')).not.toBeNull());

    const form = document.querySelector('[data-form="pier-target"]');
    expect(form.dataset.editing).toBe("");
    form.querySelector('[name="name"]').value = "deepseek-flash";
    form.querySelector('[name="model"]').value = "deepseek-flash";
    // One argument per line — the textarea is the harness's argv, verbatim.
    form.querySelector('[name="args"]').value = "-m\ndeepseek-flash\n--ak\ntemperature=0.0";
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));

    await vi.waitFor(() => expect(callsTo("POST", "/api/v1/benchmarks/pier-targets")).toHaveLength(1));
    const [, post] = callsTo("POST", "/api/v1/benchmarks/pier-targets")[0];
    expect(JSON.parse(post.body)).toEqual({
      name: "deepseek-flash",
      model: "deepseek-flash",
      args: ["-m", "deepseek-flash", "--ak", "temperature=0.0"],
    });
    // The saved roster is the server's answer, and the editor re-renders from it.
    await vi.waitFor(() => expect(state.pierTargets?.targets.map((target) => target.name)).toEqual(["oxagent", "deepseek-flash"]));
    await vi.waitFor(() => expect(document.body.textContent).toContain("pier:deepseek-flash"));
  });

  it("edits an existing target in place and PUTs to its own path", async () => {
    mockGateway({
      "GET /api/v1/benchmarks/pier-targets": roster([OXAGENT_TARGET]),
      "PUT /api/v1/benchmarks/pier-targets/oxagent": roster([{ ...OXAGENT_TARGET, model: "deepseek-flash" }]),
      "GET /api/v1/benchmarks/targets": { targets: [] },
    });
    state.pierTargets = roster([OXAGENT_TARGET]);
    pierTargetModal();

    document.querySelector('[data-action="edit-pier-target"][data-name="oxagent"]').click();
    await vi.waitFor(() => expect(document.querySelector('[data-form="pier-target"]').dataset.editing).toBe("oxagent"));

    const form = document.querySelector('[data-form="pier-target"]');
    expect(form.querySelector('[name="name"]').value).toBe("oxagent");
    expect(form.querySelector('[name="args"]').value).toBe(OXAGENT_TARGET.args.join("\n"));
    form.querySelector('[name="model"]').value = "deepseek-flash";
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));

    await vi.waitFor(() => expect(callsTo("PUT", "/api/v1/benchmarks/pier-targets/oxagent")).toHaveLength(1));
    const [, put] = callsTo("PUT", "/api/v1/benchmarks/pier-targets/oxagent")[0];
    expect(JSON.parse(put.body)).toEqual({
      name: "oxagent",
      model: "deepseek-flash",
      args: OXAGENT_TARGET.args,
    });
  });

  it("seeds a new target from a working one instead of an invented template", () => {
    state.pierTargets = roster([OXAGENT_TARGET]);
    pierTargetModal();

    const select = document.querySelector('[data-action="pier-copy-from"]');
    expect(select).not.toBeNull();
    select.value = "oxagent";
    select.dispatchEvent(new Event("change", { bubbles: true }));

    const form = document.querySelector('[data-form="pier-target"]');
    expect(form.querySelector('[name="args"]').value).toBe(OXAGENT_TARGET.args.join("\n"));
    expect(form.querySelector('[name="model"]').value).toBe("deepseek/deepseek-v4.1-flash");
    // The name stays blank: a copy seeds the runnable part, never the identity.
    expect(form.querySelector('[name="name"]').value).toBe("");
  });

  it("surfaces a rejected save in place instead of closing the form", async () => {
    mockGateway({
      "GET /api/v1/benchmarks/pier-targets": roster([OXAGENT_TARGET]),
      "POST /api/v1/benchmarks/pier-targets": fail(
        409,
        "benchmark.pier.targets 'oxagent' already exists — edit it, or pick another name",
      ),
      "GET /api/v1/benchmarks/targets": { targets: [] },
    });
    state.pierTargets = roster([OXAGENT_TARGET]);
    pierTargetModal();

    const form = document.querySelector('[data-form="pier-target"]');
    form.querySelector('[name="name"]').value = "oxagent";
    form.querySelector('[name="model"]').value = "m";
    form.querySelector('[name="args"]').value = "-m\nm";
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));

    await vi.waitFor(() => expect(callsTo("POST", "/api/v1/benchmarks/pier-targets")).toHaveLength(1));
    // The form survives the failure — the operator's typing is not lost to a
    // server-side rejection they can fix by renaming.
    await vi.waitFor(() => expect(document.querySelector('[data-form="pier-target"]')).not.toBeNull());
    expect(document.querySelector('[data-form="pier-target"] [name="name"]').value).toBe("oxagent");
  });

  it("deletes a target through the confirm and re-renders the roster", async () => {
    mockGateway({
      "GET /api/v1/benchmarks/pier-targets": roster([OXAGENT_TARGET]),
      "DELETE /api/v1/benchmarks/pier-targets/oxagent": roster([{ ...OXAGENT_TARGET, name: "other", id: "pier:other" }]),
      "GET /api/v1/benchmarks/targets": { targets: [] },
    });
    state.pierTargets = roster([OXAGENT_TARGET, { ...OXAGENT_TARGET, name: "other", id: "pier:other" }]);
    pierTargetModal();

    document.querySelector('[data-action="delete-pier-target"][data-name="oxagent"]').click();
    // Destructive deletes go through the shared confirm, not a direct call.
    const confirm = document.querySelector('[data-form="confirm"] button[type="submit"]');
    expect(confirm).not.toBeNull();
    confirm.click();

    await vi.waitFor(() => expect(callsTo("DELETE", "/api/v1/benchmarks/pier-targets/oxagent")).toHaveLength(1));
    await vi.waitFor(() => expect(state.pierTargets?.targets.map((target) => target.name)).toEqual(["other"]));
  });
});
