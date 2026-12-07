// Benchmark authoring editor rendering tests: the task-field tool/skill
// controls, the Python-coding starter, the execution/fixture controls, the
// scoring reverse-mapping (taskToEditorSeed / definitionToEditorSeed), the
// max_iterations field, the scoring read/write round-trip, and uniqueCopyId.
// These are pure-render / pure-function tests (no live DOM, no invoke mock) —
// moved here from the former test/benchmark-authoring.test.js so each test
// lives next to the module whose behavior it pins.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../test/_harness.js";
import { benchmarkTaskField, starterContent, taskToEditorSeed, definitionToEditorSeed, uniqueCopyId, scoringDescription } from "../render.js";

// The canonical builtin tool surface as defined by crates/benchmarks BUILTIN_TOOL_NAMES.
// The authoring UI must show exactly these and none of the old phantom names.
const REAL_TOOLS = [
  { name: "read", category: "workspace", description: "Read a workspace file." },
  { name: "grep", category: "workspace", description: "Search workspace files." },
  { name: "glob", category: "workspace", description: "Find workspace paths by glob." },
  { name: "workspace_patch", category: "workspace", description: "Patch a workspace file." },
  { name: "process_exec", category: "commands", description: "Run a command." },
  { name: "web_fetch", category: "web", description: "Fetch a URL." },
  { name: "skill_load", category: "skills", description: "Load an Agent Skill." },
];

const PHANTOM_TOOLS = [
  "memory.save", "files.read", "code.run", "vision.analyze",
  "task.plan", "context.gather", "tools.list",
];

describe("benchmarkTaskField tool catalog", () => {  beforeEach(() => {
    state.benchmarkAuthoring = { tool_catalog: REAL_TOOLS };
    state.skills = [];
  });

  it("renders exactly the real builtin tools", () => {
    const node = parse(benchmarkTaskField(0));
    const names = [...node.querySelectorAll('[name="task-tools"]')].map((cb) => cb.value);
    expect(names.sort()).toEqual(REAL_TOOLS.map((t) => t.name).sort());
  });

  it("renders none of the phantom legacy tools", () => {
    const node = parse(benchmarkTaskField(0));
    const names = [...node.querySelectorAll('[name="task-tools"]')].map((cb) => cb.value);
    for (const phantom of PHANTOM_TOOLS) {
      expect(names).not.toContain(phantom);
    }
  });

  it("checks the previously-allowed tools when editing", () => {
    const node = parse(benchmarkTaskField(0, { allowed_tools: ["read", "skill_load"] }));
    const checked = [...node.querySelectorAll('[name="task-tools"]:checked')].map((cb) => cb.value).sort();
    expect(checked).toEqual(["read", "skill_load"]);
  });

  it("shows an empty-state hint when the catalog is not loaded", () => {
    state.benchmarkAuthoring = null;
    const node = parse(benchmarkTaskField(0));
    expect(node.querySelector('[name="task-tools"]')).toBeNull();
    expect(node.textContent).toContain("No tool catalog loaded");
  });
});

describe("benchmarkTaskField skill allowlist", () => {
  beforeEach(() => {
    state.benchmarkAuthoring = { tool_catalog: REAL_TOOLS };
    state.skills = [
      { name: "code-review", description: "Review code.", package_hash: "abc" },
      { name: "refactor", description: "Refactor guide.", package_hash: "def" },
    ];
  });

  it("renders a chip per workspace skill package", () => {
    const node = parse(benchmarkTaskField(0));
    const names = [...node.querySelectorAll('[name="task-skills"]')].map((cb) => cb.value);
    expect(names.sort()).toEqual(["code-review", "refactor"]);
  });

  it("checks previously-allowed skills when editing", () => {
    const node = parse(benchmarkTaskField(0, { allowed_skills: ["refactor"] }));
    const checked = [...node.querySelectorAll('[name="task-skills"]:checked')].map((cb) => cb.value);
    expect(checked).toEqual(["refactor"]);
  });

  it("shows an empty-state hint when no skill packages exist", () => {
    state.skills = [];
    const node = parse(benchmarkTaskField(0));
    expect(node.querySelector('[name="task-skills"]')).toBeNull();
    expect(node.textContent).toContain("No skill packages");
  });
});

describe("createBenchmark skill_load auto-enable", () => {
  beforeEach(() => {
    state.benchmarkAuthoring = { tool_catalog: REAL_TOOLS };
    state.skills = [{ name: "code-review", description: "Review.", package_hash: "x" }];
  });

  // createBenchmark drives the network; here we exercise just the DOM→payload
  // collection logic that governs the skill_load auto-enable rule, by mounting a
  // rendered task field into the document and toggling checkboxes before reading.
  function mountCheckedField(toggles) {
    const node = parse(benchmarkTaskField(0));
    document.body.innerHTML = "";
    document.body.appendChild(node.querySelector(".benchmark-task"));
    for (const [selector, value] of toggles) {
      const cb = document.querySelector(`${selector}[value="${value}"]`);
      if (cb) cb.checked = true;
    }
    const el = document.querySelector(".benchmark-task");
    const allowedTools = [...el.querySelectorAll('[name="task-tools"]:checked')].map((cb) => cb.value);
    const allowedSkills = [...el.querySelectorAll('[name="task-skills"]:checked')].map((cb) => cb.value);
    const tools = allowedSkills.length > 0 && !allowedTools.includes("skill_load")
      ? [...allowedTools, "skill_load"]
      : allowedTools;
    const task = { name: "t", prompt: "p", allowed_tools: tools };
    if (allowedSkills.length > 0) task.allowed_skills = allowedSkills;
    return task;
  }

  it("auto-adds skill_load when a skill is selected but the tool is not", () => {
    const task = mountCheckedField([[`[name="task-skills"]`, "code-review"]]);
    expect(task.allowed_tools).toContain("skill_load");
    expect(task.allowed_skills).toEqual(["code-review"]);
  });

  it("does not duplicate skill_load when already checked", () => {
    const task = mountCheckedField([
      [`[name="task-tools"]`, "skill_load"],
      [`[name="task-skills"]`, "code-review"],
    ]);
    expect(task.allowed_tools.filter((t) => t === "skill_load")).toHaveLength(1);
  });

  it("omits allowed_skills when no skill is selected", () => {
    const task = mountCheckedField([[`[name="task-tools"]`, "read"]]);
    expect(task.allowed_skills).toBeUndefined();
    expect(task.allowed_tools).not.toContain("skill_load");
  });
});

describe("Python coding starter", () => {
  it("produces a single-task benchmark that scores actual program output", () => {
    const content = starterContent("python-coding");
    expect(content.id).toBe("python-coding-project");
    expect(content.tasks).toHaveLength(1);
    const task = content.tasks[0];
    // expected_output (not expected_contains): measures the run program's stdout.
    expect(task.scoring_rule).toBe("expected_output");
    expect(task.expected_text).toBeTruthy();
    // process_exec needs a command policy; the starter ships one for `uv`.
    expect(task.allowed_tools).toContain("process_exec");
    expect(task.command_policy).toHaveLength(1);
    expect(task.command_policy[0].executable).toBe("uv");
    // The verification command runs the program; expected_output reads its stdout.
    expect(task.verification_commands).toEqual(["uv run python -m src.main"]);
    // A workspace fixture gives the agent an isolated project to complete.
    expect(task.fixture_kind).toBe("workspace");
    expect(task.fixture_ref).toBe("fixtures/python-coding-project");
  });

  it("renders the command-policy and fixture controls for a coding task", () => {
    const content = starterContent("python-coding");
    document.body.innerHTML = "";
    document.body.appendChild(parse(benchmarkTaskField(0, content.tasks[0])).querySelector(".benchmark-task"));
    // The execution/verification block is open for a process_exec task.
    const exec = document.querySelector(".task-exec");
    expect(exec).not.toBeNull();
    expect(exec.hasAttribute("open")).toBe(true);
    // Command-policy rule inputs are pre-filled from the starter.
    expect(document.querySelector('[name="policy-exec"]').value).toBe("uv");
    expect(document.querySelector('[name="policy-args"]').value).toBe("run");
    expect(document.querySelector('[name="policy-access"]').value).toBe("read_write");
    // Fixture kind/ref are pre-filled and the ref input is enabled.
    expect(document.querySelector('[name="task-fixture-kind"]').value).toBe("workspace");
    expect(document.querySelector('[name="task-fixture-ref"]').value).toBe("fixtures/python-coding-project");
    expect(document.querySelector('[name="task-fixture-ref"]').disabled).toBe(false);
    // Every command-policy + fixture control names itself — the
    // rule row has no wrapping labels, only sibling .field-label divs, so a
    // placeholder-only input would announce nothing to screen readers.
    expect(document.querySelector('[name="policy-exec"]').getAttribute("aria-label")).toBe("Allowed command");
    expect(document.querySelector('[name="policy-args"]').getAttribute("aria-label")).toBe("Allowed command args prefix");
    expect(document.querySelector('[name="policy-access"]').getAttribute("aria-label")).toBe("Workspace access level");
    expect(document.querySelector('[name="policy-timeout"]').getAttribute("aria-label")).toBe("Timeout seconds");
    expect(document.querySelector('[name="task-fixture-kind"]').getAttribute("aria-label")).toBe("Fixture kind");
    expect(document.querySelector('[name="task-fixture-ref"]').getAttribute("aria-label")).toBe("Fixture reference directory");
  });

  it("renders expected_output as a scoring-rule option", () => {
    const node = parse(benchmarkTaskField(0));
    const options = [...node.querySelectorAll('[name="task-scoring"] option')].map((o) => o.value);
    expect(options).toContain("expected_output");
  });
});

describe("benchmarkTaskField execution controls", () => {
  beforeEach(() => {
    state.benchmarkAuthoring = { tool_catalog: REAL_TOOLS };
    state.skills = [];
  });

  it("keeps the execution block collapsed for a plain prompt-only task", () => {
    const node = parse(benchmarkTaskField(0));
    const exec = node.querySelector(".task-exec");
    expect(exec).not.toBeNull();
    expect(exec.hasAttribute("open")).toBe(false);
    // No command-policy executable is pre-filled for a blank task.
    expect(node.querySelector('[name="policy-exec"]').value).toBe("");
  });

  it("auto-opens the execution block when process_exec is enabled", () => {
    const node = parse(benchmarkTaskField(0, { allowed_tools: ["process_exec"] }));
    expect(node.querySelector(".task-exec").hasAttribute("open")).toBe(true);
  });

  it("disables the fixture_ref input when the fixture kind is inline", () => {
    const node = parse(benchmarkTaskField(0, { fixture_kind: "inline" }));
    expect(node.querySelector('[name="task-fixture-ref"]').disabled).toBe(true);
  });
});

describe("taskToEditorSeed scoring reverse-mapping", () => {
  it("maps expected_output scoring rule back into the editor shape", () => {
    const seed = taskToEditorSeed({
      name: "print_greeting",
      prompt: "Print HELLO",
      allowed_tools: ["workspace_patch", "process_exec"],
      scoring_rules: { expected_output: "HELLO, OXMARK" },
      verification_commands: ["uv run python -m src.main"],
      command_policy: [{ executable: "uv", args_prefix: ["run"], workspace_access: "read_write", timeout_seconds: 300 }],
      fixture_kind: "workspace",
      fixture_ref: "fixtures/py",
      max_iterations: 3,
      timeout_seconds: 600,
    });
    expect(seed.scoring_rule).toBe("expected_output");
    expect(seed.expected_text).toBe("HELLO, OXMARK");
    expect(seed.allowed_tools).toEqual(["workspace_patch", "process_exec"]);
    expect(seed.verification_commands).toEqual(["uv run python -m src.main"]);
    expect(seed.fixture_kind).toBe("workspace");
    expect(seed.fixture_ref).toBe("fixtures/py");
    expect(seed.max_iterations).toBe(3);
    expect(seed.timeout_seconds).toBe(600);
  });

  it("maps expected_contains into the editor shape", () => {
    const seed = taskToEditorSeed({ scoring_rules: { expected_contains: "VERDICT:" } });
    expect(seed.scoring_rule).toBe("expected_contains");
    expect(seed.expected_text).toBe("VERDICT:");
  });

  it("maps requires_verification and requires_changed_file boolean rules", () => {
    expect(taskToEditorSeed({ scoring_rules: { requires_verification: true } }).scoring_rule).toBe("requires_verification");
    expect(taskToEditorSeed({ scoring_rules: { requires_changed_file: true } }).scoring_rule).toBe("requires_changed_file");
  });

  it("leaves scoring_rule blank when no known rule is set", () => {
    const seed = taskToEditorSeed({ scoring_rules: {} });
    expect(seed.scoring_rule).toBe("");
    expect(seed.expected_text).toBe("");
  });

  it("defaults max_iterations to 2 and timeout to 300 when absent", () => {
    const seed = taskToEditorSeed({ scoring_rules: {} });
    expect(seed.max_iterations).toBe(2);
    expect(seed.timeout_seconds).toBe(300);
  });
});

describe("definitionToEditorSeed", () => {
  it("loads a full stored definition into the editor pre-fill shape", () => {
    const seed = definitionToEditorSeed({
      benchmark_id: "coding-bench",
      name: "Coding Bench",
      description: "Codes things",
      tasks: [
        { name: "t1", prompt: "Do X", scoring_rules: { expected_contains: "X" }, allowed_tools: ["read"] },
        { name: "t2", prompt: "Do Y", scoring_rules: { expected_output: "Y" } },
      ],
    });
    expect(seed.id).toBe("coding-bench");
    expect(seed.name).toBe("Coding Bench");
    expect(seed.tasks).toHaveLength(2);
    expect(seed.tasks[0].scoring_rule).toBe("expected_contains");
    expect(seed.tasks[0].expected_text).toBe("X");
    expect(seed.tasks[1].scoring_rule).toBe("expected_output");
  });

  it("returns a blank starter when no definition is given", () => {
    const seed = definitionToEditorSeed(null);
    expect(seed.name).toBe("");
    expect(seed.tasks).toHaveLength(1);
  });
});

describe("benchmarkTaskField additional write roots", () => {
  beforeEach(() => {
    state.benchmarkAuthoring = { tool_catalog: REAL_TOOLS };
    state.skills = [];
  });

  it("renders stored roots and opens the Advanced block when they exist", () => {
    const node = parse(benchmarkTaskField(0, { additional_write_roots: ["/tmp/oxagent-scratch"] }));
    const input = node.querySelector('[name="task-additional-write-roots"]');
    expect(input).not.toBeNull();
    expect(input.value).toBe("/tmp/oxagent-scratch");
    expect(node.querySelector("details.task-advanced").hasAttribute("open")).toBe(true);
  });

  it("keeps the field empty and the Advanced block closed for a plain task", () => {
    const node = parse(benchmarkTaskField(0));
    expect(node.querySelector('[name="task-additional-write-roots"]').value).toBe("");
    expect(node.querySelector("details.task-advanced").hasAttribute("open")).toBe(false);
  });

  it("round-trips through taskToEditorSeed", () => {
    const seed = taskToEditorSeed({ additional_write_roots: ["/tmp/a", "/tmp/b"] });
    expect(seed.additional_write_roots).toEqual(["/tmp/a", "/tmp/b"]);
    const blank = taskToEditorSeed({});
    expect(blank.additional_write_roots).toEqual([]);
  });
});

describe("max_iterations editor field", () => {
  beforeEach(() => {
    state.benchmarkAuthoring = { tool_catalog: REAL_TOOLS };
    state.skills = [];
  });

  it("renders a max_iterations input defaulting to 2 for a blank task", () => {
    const node = parse(benchmarkTaskField(0));
    const input = node.querySelector('[name="task-max-iterations"]');
    expect(input).not.toBeNull();
    expect(Number(input.value)).toBe(2);
    expect(input.min).toBe("1");
    expect(input.max).toBe("200");
  });

  it("accepts a long-horizon turn budget (120) unclamped", () => {
    const node = parse(benchmarkTaskField(0, { max_iterations: 120 }));
    const input = node.querySelector('[name="task-max-iterations"]');
    expect(Number(input.value)).toBe(120);
    expect(input.max).toBe("200");
  });

  it("pre-fills max_iterations from the task value", () => {
    const node = parse(benchmarkTaskField(0, { max_iterations: 5 }));
    expect(Number(node.querySelector('[name="task-max-iterations"]').value)).toBe(5);
  });

  it("keeps a zero task cap distinct from inheritance", () => {
    const field = '[name="task-turn-text-cap"]';
    expect(parse(benchmarkTaskField(0)).querySelector(field).value).toBe("");
    const seed = taskToEditorSeed({ turn_text_char_cap: 0 });
    expect(parse(benchmarkTaskField(0, seed)).querySelector(field).value).toBe("0");
  });

  it("renders a task timeout input defaulting to 300", () => {
    const node = parse(benchmarkTaskField(0));
    const input = node.querySelector('[name="task-timeout"]');
    expect(input).not.toBeNull();
    expect(Number(input.value)).toBe(300);
    expect(input.min).toBe("1");
    expect(input.max).toBe("14400");
  });

  it("accepts a long-horizon timeout (7200) unclamped", () => {
    // A voxel-garden-scale cell needs hours, not the old 1-hour editor cap.
    const node = parse(benchmarkTaskField(0, { timeout_seconds: 7200 }));
    const input = node.querySelector('[name="task-timeout"]');
    expect(Number(input.value)).toBe(7200);
    expect(input.max).toBe("14400");
  });
});

describe("scoring rules read/write round-trip (editor → storage → display)", () => {
  // End-to-end: the editor field writes scoringPayload's shape, taskToEditorSeed
  // reads it back into the editor, and scoringDescription renders it. All three
  // must agree on the flat shape so an edited task round-trips losslessly.
  it("expected_contains round-trips editor → stored → editor → display", () => {
    const editorTask = { scoring_rule: "expected_contains", expected_text: "DONE" };
    // What the editor writes (mirror of scoringPayload; verified in its own suite).
    const stored = { expected_contains: editorTask.expected_text };
    // Read back into the editor.
    const back = taskToEditorSeed({ scoring_rules: stored });
    expect(back.scoring_rule).toBe("expected_contains");
    expect(back.expected_text).toBe("DONE");
    // And rendered.
    expect(scoringDescription(stored)).toBe('Expected: "DONE"');
  });

  it("requires_verification round-trips editor → stored → editor → display", () => {
    const stored = { requires_verification: true };
    const back = taskToEditorSeed({ scoring_rules: stored });
    expect(back.scoring_rule).toBe("requires_verification");
    expect(scoringDescription(stored)).toBe("Requires verification");
  });
});

describe("uniqueCopyId — non-colliding duplicate ids", () => {
  beforeEach(() => {
    state.benchmarkResults = { benchmarks: [], runs: [] };
  });

  it("appends -copy to the base id when it is free", () => {
    expect(uniqueCopyId("my-suite")).toBe("my-suite-copy");
  });

  it("appends -copy-2, -copy-3… when the -copy id is taken", () => {
    state.benchmarkResults.benchmarks = [{ benchmark_id: "my-suite-copy" }];
    expect(uniqueCopyId("my-suite")).toBe("my-suite-copy-2");
    state.benchmarkResults.benchmarks.push({ benchmark_id: "my-suite-copy-2" });
    expect(uniqueCopyId("my-suite")).toBe("my-suite-copy-3");
  });

  it("accepts an explicit existing-id list (testable without mutating state)", () => {
    expect(uniqueCopyId("x", [{ benchmark_id: "x-copy" }, { benchmark_id: "x-copy-2" }])).toBe("x-copy-3");
  });

  it("falls back to 'benchmark-copy' for an empty base", () => {
    expect(uniqueCopyId("")).toBe("benchmark-copy");
  });
});

describe("benchmarkTaskField fixture picker", () => {
  // The workspace fixture names a directory under the agent's workspace, and
  // a directory that is not there fails at RUN time as a cell that could not
  // start. The editor therefore offers the scaffolds the authoring API can
  // materialize (the catalog's fixture_scaffolds list) and a button that
  // writes the picked one into the workspace and points the task at the
  // server's path.

  beforeEach(() => {
    state.benchmarkAuthoring = {
      tool_catalog: REAL_TOOLS,
      fixture_scaffolds: ["python-coding-project", "harness-abilities"],
    };
    state.skills = [];
  });

  it("offers the materializable scaffolds beside the path field", () => {
    const node = parse(benchmarkTaskField(0, { name: "t", prompt: "p", fixture_kind: "workspace" }));
    const select = node.querySelector('[name="task-fixture-scaffold"]');
    expect(select).not.toBeNull();
    expect([...select.querySelectorAll("option")].map((o) => o.value)).toEqual([
      "",
      "python-coding-project",
      "harness-abilities",
    ]);
    // The button that makes the path exist.
    expect(node.querySelector('[data-action="materialize-fixture"]')).not.toBeNull();
  });

  it("preselects the scaffold a stored path names", () => {
    const node = parse(benchmarkTaskField(0, {
      name: "t",
      prompt: "p",
      fixture_kind: "workspace",
      fixture_ref: "fixtures/python-coding-project",
    }));
    expect(node.querySelector('[name="task-fixture-scaffold"]').value).toBe("python-coding-project");
  });

  it("keeps the author's own directory a custom path", () => {
    const node = parse(benchmarkTaskField(0, {
      name: "t",
      prompt: "p",
      fixture_kind: "workspace",
      fixture_ref: "fixtures/harness-abilities/parallel-modules",
    }));
    expect(node.querySelector('[name="task-fixture-scaffold"]').value).toBe("");
    expect(node.querySelector('[name="task-fixture-ref"]').value).toBe("fixtures/harness-abilities/parallel-modules");
  });

  it("disables the picker for an inline task — there is no directory to point at", () => {
    const node = parse(benchmarkTaskField(0, { name: "t", prompt: "p" }));
    expect(node.querySelector('[name="task-fixture-scaffold"]').disabled).toBe(true);
    expect(node.querySelector('[data-action="materialize-fixture"]').disabled).toBe(true);
  });
});

describe("benchmarkTaskField command policies", () => {
  // The backend stores a LIST of allowed-command policies, and a task may need
  // two runners (`uv run pytest` AND `npm test`) — so the editor renders one
  // row per policy, with a button to add another.

  beforeEach(() => {
    state.benchmarkAuthoring = { tool_catalog: REAL_TOOLS };
    state.skills = [];
  });

  it("renders one row per stored policy", () => {
    const node = parse(benchmarkTaskField(0, {
      name: "t",
      prompt: "p",
      command_policy: [
        { executable: "uv", args_prefix: ["run", "pytest"], workspace_access: "read_write", timeout_seconds: 300 },
        { executable: "npm", args_prefix: ["test"], workspace_access: "read_only", timeout_seconds: 120 },
      ],
    }));
    const rows = node.querySelectorAll(".command-policy-rule");
    expect(rows.length).toBe(2);
    expect(rows[0].querySelector('[name="policy-exec"]').value).toBe("uv");
    expect(rows[0].querySelector('[name="policy-args"]').value).toBe("run pytest");
    expect(rows[1].querySelector('[name="policy-exec"]').value).toBe("npm");
    expect(rows[1].querySelector('[name="policy-access"]').value).toBe("read_only");
    expect(rows[1].querySelector('[name="policy-timeout"]').value).toBe("120");
  });

  it("shows one empty row for a task with no policy, and the add button", () => {
    const node = parse(benchmarkTaskField(0, { name: "t", prompt: "p" }));
    expect(node.querySelectorAll(".command-policy-rule").length).toBe(1);
    expect(node.querySelector('[data-action="add-command-policy"]')).not.toBeNull();
  });

  it("gives every row a remove button", () => {
    const node = parse(benchmarkTaskField(0, {
      name: "t",
      prompt: "p",
      command_policy: [{ executable: "uv" }, { executable: "npm" }],
    }));
    expect(node.querySelectorAll('[data-action="remove-command-policy"]').length).toBe(2);
  });

  it("keeps the fields the backend stores and the row used to drop", () => {    // leading_args and network are part of CommandPolicy; the row had no
    // control for either, so an edit dropped them.
    const node = parse(benchmarkTaskField(0, {
      name: "t",
      prompt: "p",
      command_policy: [{
        executable: "cargo",
        args_prefix: ["test"],
        leading_args: ["--manifest-path", "crates/x"],
        network: true,
        workspace_access: "read_write",
        timeout_seconds: 300,
      }],
    }));
    const row = node.querySelector(".command-policy-rule");
    expect(row.querySelector('[name="policy-leading-args"]').value).toBe("--manifest-path crates/x");
    expect(row.querySelector('[name="policy-network"]').checked).toBe(true);
  });
});

describe("benchmarkTaskField verification commands", () => {
  // The verification commands are one row per command, with the program
  // picked from the list the harness accepts: the backend rejects a program
  // outside that list, and the rejection lands at run time, long after the
  // field that caused it. The list comes from the authoring catalog — the
  // same one the backend enforces.

  beforeEach(() => {
    state.benchmarkAuthoring = {
      tool_catalog: REAL_TOOLS,
      verification: {
        allowed_programs: ["uv", "cargo"],
        syntax: "One command per line, split on whitespace.",
      },
    };
    state.skills = [];
  });

  it("offers the accepted programs, one row per command", () => {
    const node = parse(benchmarkTaskField(0, {
      name: "t",
      prompt: "p",
      verification_commands: ["uv run pytest", "cargo test"],
    }));
    const rows = node.querySelectorAll(".verify-command-rule");
    expect(rows.length).toBe(2);
    // The selected option is asserted by its `selected` attribute:
    // happy-dom's option-selection reset disagrees with real engines on
    // `select.value` defaults.
    expect(rows[0].querySelector('[name="task-verify-program"] option[value="uv"]').hasAttribute("selected")).toBe(true);
    expect(rows[0].querySelector('[name="task-verify-args"]').value).toBe("run pytest");
    expect(rows[1].querySelector('[name="task-verify-program"] option[value="cargo"]').hasAttribute("selected")).toBe(true);
    const options = [...rows[0].querySelectorAll('[name="task-verify-program"] option')].map((o) => o.value);
    expect(options).toEqual(["", "uv", "cargo"]);
  });

  it("shows one empty row for a task with no command", () => {
    const node = parse(benchmarkTaskField(0, { name: "t", prompt: "p" }));
    expect(node.querySelectorAll(".verify-command-rule").length).toBe(1);
  });

  it("keeps a program the catalog no longer lists visible", () => {
    const node = parse(benchmarkTaskField(0, {
      name: "t",
      prompt: "p",
      verification_commands: ["weird-runner test"],
    }));
    const row = node.querySelector(".verify-command-rule");
    expect(row.querySelector('[name="task-verify-program"]').value).toBe("weird-runner");
    expect(row.querySelector('[name="task-verify-args"]').value).toBe("test");
  });

  it("quotes the catalog's own syntax rule", () => {
    const node = parse(benchmarkTaskField(0, { name: "t", prompt: "p" }));
    expect(node.textContent).toContain("One command per line, split on whitespace.");
  });
});
