// Tests for the benchmark-editor round-trip preservation (F11).
//
// The regression this covers: the editor only rendered four scoring rules
// and no task description, and the save paths composed their payload purely
// from form fields — so opening a definition that carries `expected_tools`
// construct gates (harness-abilities) or `expected_tool_line` relay checks
// and saving it silently stripped those rules, gutting the suite's construct
// measurement. Every preserved field now rides a visible control (the
// description input, the Advanced block) or data-attribute carriage (the
// attachment rows' full JSON, the stored timestamps), so an author can see
// and correct everything an edit round-trips.

import { describe, it, expect } from "vitest";

const { taskToEditorSeed, definitionToEditorSeed, mergeScoringRules, KNOWN_SCORING_RULE_KEYS, benchmarkTaskField, preservedTaskFields } =
  await import("../render/editor.js");

describe("taskToEditorSeed preservation", () => {
  it("carries unrendered scoring rules as extras", () => {
    const seed = taskToEditorSeed({
      name: "delegate",
      prompt: "Delegate the modules.",
      scoring_rules: {
        expected_output: "PARALLEL_MODULES_OK",
        expected_tools: ["swarm_spawn", "swarm_apply"],
        expected_tool_line: { tool: "router_probe", prefix: "ROUTING:" },
      },
    });
    expect(seed.scoring_rule).toBe("expected_output");
    expect(seed.extra_scoring_rules).toEqual({
      expected_tools: ["swarm_spawn", "swarm_apply"],
      expected_tool_line: { tool: "router_probe", prefix: "ROUTING:" },
    });
  });

  it("preserves every rule the dropdown did not select", () => {
    // The dropdown holds one rule; the rest of the task's rules ride along in
    // the preserved extras, named in the verifier block. A task's rules must
    // survive the round-trip: every rule the dropdown did not select is
    // preserved, so a task graded by two rules keeps both.
    const seed = taskToEditorSeed({
      name: "t",
      prompt: "p",
      scoring_rules: {
        expected_contains: "READY",
        expected_output: "OK",
        requires_verification: true,
        requires_changed_file: true,
        expected_tools: ["router_probe"],
      },
    });
    expect(seed.scoring_rule).toBe("expected_contains");
    expect(Object.keys(seed.extra_scoring_rules)).toEqual([
      "expected_output",
      "requires_verification",
      "requires_changed_file",
      "expected_tools",
    ]);
    expect(KNOWN_SCORING_RULE_KEYS).toContain("expected_contains");
    expect(KNOWN_SCORING_RULE_KEYS).toContain("expected_output");
    expect(KNOWN_SCORING_RULE_KEYS).toContain("requires_verification");
    expect(KNOWN_SCORING_RULE_KEYS).toContain("requires_changed_file");
  });

  it("carries description, protected_paths, and network_policy instead of dropping them", () => {
    const seed = taskToEditorSeed({
      name: "t",
      prompt: "p",
      description: "Delegation construct gate.",
      protected_paths: [".git", "vendor"],
      network_policy: { enabled: true },
    });
    expect(seed.description).toBe("Delegation construct gate.");
    expect(seed.protected_paths).toEqual([".git", "vendor"]);
    expect(seed.network_policy).toEqual({ enabled: true });
  });

  it("fills defaults for a task without preserved fields", () => {
    const seed = taskToEditorSeed({ name: "t", prompt: "p" });
    expect(seed.extra_scoring_rules).toEqual({});
    expect(seed.protected_paths).toEqual([".git"]);
    expect(seed.network_policy).toEqual({ enabled: false });
    expect(seed.description).toBe("");
  });

  it("carries the stored timestamps the PUT contract requires (F15)", () => {
    const seed = taskToEditorSeed({
      name: "t",
      prompt: "p",
      created_at: "2026-09-05T00:00:00Z",
      updated_at: "2026-09-05T01:00:00Z",
    });
    expect(seed.created_at).toBe("2026-09-05T00:00:00Z");
    expect(seed.updated_at).toBe("2026-09-05T01:00:00Z");
    const definition = definitionToEditorSeed({
      name: "n",
      benchmark_id: "b",
      created_at: "2026-09-05T00:00:00Z",
      updated_at: "2026-09-05T01:00:00Z",
      tasks: [],
    });
    expect(definition.created_at).toBe("2026-09-05T00:00:00Z");
    expect(definition.updated_at).toBe("2026-09-05T01:00:00Z");
  });

  it("handles a missing task without throwing", () => {
    expect(taskToEditorSeed(null)).toEqual({});
  });

  // F18: three serde-defaulted BenchmarkTask fields. Dropping them meant an
  // edit-in-place PUT (or a duplicate POST) silently cleared a harness task's
  // broker wiring, a vision task's images, and its tools-on-image-turns flag.
  it("carries harness_features, attachments, and allow_tools_on_image_turns (F18)", () => {
    const seed = taskToEditorSeed({
      name: "relay",
      prompt: "p",
      harness_features: ["router_probe"],
      attachments: [{ kind: "image", name: "chart.png", path: "images/chart.png", mime_type: "image/png" }],
      allow_tools_on_image_turns: true,
    });
    expect(seed.harness_features).toEqual(["router_probe"]);
    expect(seed.attachments).toEqual([
      { kind: "image", name: "chart.png", path: "images/chart.png", mime_type: "image/png" },
    ]);
    expect(seed.allow_tools_on_image_turns).toBe(true);
  });

  it("fills defaults for the harness/vision fields (F18)", () => {
    const seed = taskToEditorSeed({ name: "t", prompt: "p" });
    expect(seed.harness_features).toEqual([]);
    expect(seed.attachments).toEqual([]);
    expect(seed.allow_tools_on_image_turns).toBe(false);
  });
});

const FULL_TASK = {
  name: "relay",
  prompt: "p",
  description: "Construct gate.",
  extra_scoring_rules: { expected_tools: ["swarm_spawn"] },
  protected_paths: [".git", "tests"],
  additional_write_roots: ["/tmp/oxagent-scratch"],
  network_policy: { enabled: true },
  harness_features: ["swarm"],
  attachments: [{ kind: "image", name: "chart.png", path: "images/chart.png", mime_type: "image/png" }],
  allow_tools_on_image_turns: true,
  created_at: "2026-09-05T00:00:00Z",
  updated_at: "2026-09-05T01:00:00Z",
};

function renderTask(task) {
  const host = document.createElement("div");
  host.innerHTML = benchmarkTaskField(0, task);
  return host;
}

describe("benchmarkTaskField visible preservation fields", () => {
  it("renders zero hidden inputs — every preserved field has a visible home", () => {
    const host = renderTask(FULL_TASK);
    expect(host.querySelectorAll('input[type="hidden"]')).toHaveLength(0);
  });

  it("renders every preserved field as a visible control or data-carried row", () => {
    const host = renderTask(FULL_TASK);
    const value = (name) => host.querySelector(`[name="${name}"]`)?.value;
    expect(value("task-description")).toBe("Construct gate.");
    expect(value("task-extra-rules")).toBe(JSON.stringify({ expected_tools: ["swarm_spawn"] }, null, 2));
    expect(value("task-protected-paths")).toBe(".git, tests");
    expect(value("task-additional-write-roots")).toBe("/tmp/oxagent-scratch");
    expect(host.querySelector('[name="task-network-enabled"]').checked).toBe(true);
    expect(value("task-harness-features")).toBe("swarm");
    expect(host.querySelector('[name="task-allow-tools-on-image-turns"]').checked).toBe(true);
    const row = host.querySelector("[data-attachment]");
    expect(JSON.parse(row.dataset.attachment)).toEqual(FULL_TASK.attachments[0]);
    const el = host.querySelector(".benchmark-task");
    expect(el.dataset.createdAt).toBe("2026-09-05T00:00:00Z");
    expect(el.dataset.updatedAt).toBe("2026-09-05T01:00:00Z");
  });

  it("round-trips a rendered task back through preservedTaskFields without loss", () => {
    const host = renderTask(FULL_TASK);
    expect(preservedTaskFields(host.querySelector(".benchmark-task"))).toEqual({
      description: "Construct gate.",
      extra_scoring_rules: { expected_tools: ["swarm_spawn"] },
      protected_paths: [".git", "tests"],
      additional_write_roots: ["/tmp/oxagent-scratch"],
      network_policy: { enabled: true },
      created_at: "2026-09-05T00:00:00Z",
      updated_at: "2026-09-05T01:00:00Z",
      harness_features: ["swarm"],
      attachments: FULL_TASK.attachments,
      allow_tools_on_image_turns: true,
    });
  });

  it("keeps a default task's defaults through render → read-back", () => {
    const host = renderTask({ name: "t", prompt: "p" });
    expect(preservedTaskFields(host.querySelector(".benchmark-task"))).toEqual({
      description: "",
      extra_scoring_rules: {},
      protected_paths: [".git"],
      additional_write_roots: [],
      network_policy: { enabled: false },
      created_at: "",
      updated_at: "",
      harness_features: [],
      attachments: [],
      allow_tools_on_image_turns: false,
    });
  });
});

describe("preservedTaskFields", () => {
  it("falls back to defaults on malformed JSON, cleared lists, and missing controls", () => {
    const host = renderTask(FULL_TASK);
    host.querySelector('[name="task-extra-rules"]').value = "{not json";
    host.querySelector('[name="task-protected-paths"]').value = "  ";
    host.querySelector('[name="task-harness-features"]').value = "";
    host.querySelector(".benchmark-task").removeAttribute("data-created-at");
    expect(preservedTaskFields(host.querySelector(".benchmark-task"))).toEqual({
      description: "Construct gate.",
      extra_scoring_rules: {},
      // Clearing the protected set falls back to .git rather than an empty list.
      protected_paths: [".git"],
      additional_write_roots: ["/tmp/oxagent-scratch"],
      network_policy: { enabled: true },
      created_at: "",
      updated_at: "2026-09-05T01:00:00Z",
      harness_features: [],
      attachments: FULL_TASK.attachments,
      allow_tools_on_image_turns: true,
    });
  });

  it("drops attachment rows whose JSON no longer parses", () => {
    const host = renderTask(FULL_TASK);
    host.querySelector("[data-attachment]").dataset.attachment = "{not json";
    expect(preservedTaskFields(host.querySelector(".benchmark-task")).attachments).toEqual([]);
  });
});

describe("mergeScoringRules", () => {
  it("preserves extras alongside the form payload", () => {
    const merged = mergeScoringRules(
      { expected_tools: ["swarm_spawn"] },
      { expected_output: "OK" },
    );
    expect(merged).toEqual({ expected_output: "OK", expected_tools: ["swarm_spawn"] });
  });

  it("lets the form payload win when the author switches rules", () => {
    const merged = mergeScoringRules(
      { expected_contains: "STALE" },
      { expected_output: "NEW" },
    );
    expect(merged).toEqual({ expected_contains: "STALE", expected_output: "NEW" });
  });

  it("drops a dropdown rule the author cleared while extras survive", () => {
    const merged = mergeScoringRules(
      { expected_tools: ["consult"] },
      {},
    );
    expect(merged).toEqual({ expected_tools: ["consult"] });
  });
});

describe("definition cell fan-out", () => {
  it("seeds the editor field from the stored definition", () => {
    const seed = definitionToEditorSeed({
      benchmark_id: "b1",
      name: "B",
      tasks: [],
      cell_concurrency: 3,
    });
    expect(seed.cell_concurrency).toBe(3);
  });

  it("seeds blank when the definition holds no opinion", () => {
    // Blank is the "inherit the gateway setting" state — not 1, which would
    // pin the definition to sequential execution forever.
    const seed = definitionToEditorSeed({ benchmark_id: "b1", name: "B", tasks: [] });
    expect(seed.cell_concurrency).toBe("");
  });
});
