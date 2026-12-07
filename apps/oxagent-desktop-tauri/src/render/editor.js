// Benchmark authoring editor: the create/suite modal, per-task field rows, the
// live task-count updater, and the create (or save+run) submission.
//
// A `seed` selects the starter content loaded into the modal:
//   - "starter"      → the 3-task response-quality example (the old `example=true`).
//   - "python-coding" → a real, runnable Python coding project: process_exec +
//                       a uv command policy + requires_verification + workspace
//                       fixture. One click gives a benchmark that actually
//                       writes code and runs `uv run pytest` to score it.

import { state, esc } from "../state.js";
import { gateway, mutate, refreshAll } from "../api.js";
import { showModal, closeModal, showToast, modalHead } from "./_internal.js";
import { icon as svgIcon } from "../lib/icons.js";
import {
  RULE_VALUE_LABELS,
  VALUE_TYPE_HINTS,
  ruleValue,
  ruleValueType,
  scoringRuleOptions,
  seedRuleFromRules,
  seamRuleNames,
} from "./benchmarks/scoring-rules.js";

// Opens the benchmark editor. Three shapes, all backward-compatible:
//   benchmarkModal(example = false, seed = "")           → create mode (legacy)
//   benchmarkModal({ mode: "edit", definition })         → edit-in-place mode
//   benchmarkModal({ mode: "duplicate", definition })    → duplicate mode
// Edit-in-place pre-fills from a stored BenchmarkDefinition and saves in place
// (PUT) when the ID is unchanged, or creates a new suite (POST) when the ID
// was edited. Duplicate always seeds a fresh `-copy` ID and saves as a new
// suite — it's the path for locked (run) definitions, which the backend refuses
// to mutate. The mode + original id ride on the form's data attributes so the
// submit handler can branch without extra state.
export function benchmarkModal(example = false, seed = "") {
  const opts = (example && typeof example === "object" && !Array.isArray(example))
    ? example
    : null;
  const isEdit = opts?.mode === "edit" && opts?.definition;
  const isDuplicate = opts?.mode === "duplicate" && opts?.definition;
  let content = starterContent(seed || (example === true ? "starter" : ""));
  const originalId = (isEdit || isDuplicate) ? (opts.definition.benchmark_id || "") : "";
  if (isEdit) {
    content = definitionToEditorSeed(opts.definition);
  } else if (isDuplicate) {
    // Clone the definition's fields but force a fresh id so the save lands as a
    // new suite (POST) — the source stays immutable. A trailing `-copy` (or
    // `-copy-2`… if taken) keeps the id unique and discoverable.
    content = definitionToEditorSeed(opts.definition);
    content.id = uniqueCopyId(content.id || originalId);
    content.name = content.name ? `${content.name} (copy)` : "";
  }
  const eyebrow = isEdit ? "EDIT BENCHMARK" : isDuplicate ? "DUPLICATE BENCHMARK" : "NEW BENCHMARK";
  const title = isEdit ? "Edit Benchmark Suite" : isDuplicate ? "Duplicate Benchmark Suite" : "Create a Benchmark Suite";
  const subtitle = isEdit
    ? "Changes save in place when the ID is unchanged. Edit the ID to save as a new suite."
    : isDuplicate
      ? "Saved as a new suite so the original's run history is preserved."
      : "Define tasks that evaluate model capabilities. Each task is scored independently.";
  const saveLabel = isEdit ? "Save Changes" : "Save Draft";
  const { name, id, description, tasks } = content;
  const cellConcurrency = content.cell_concurrency ?? "";
  const editorMode = isEdit ? "edit" : isDuplicate ? "duplicate" : "create";
  // The loaded version is stashed on the form so the PUT body can send the
  // current version rather than a hardcoded 1. The server bumps from there and
  // returns the stored definition, so the client never echoes its own number.
  const originalVersion = (isEdit || isDuplicate) ? (opts.definition.version ?? 1) : 1;
  // The PUT contract requires the definition's timestamps (BenchmarkDefinition
  // has no serde defaults) — stash the stored ones so an edit-in-place save
  // can echo them instead of 422ing on deserialization (F15).
  const originalCreatedAt = (isEdit || isDuplicate) ? (opts.definition.created_at || "") : "";
  const originalUpdatedAt = (isEdit || isDuplicate) ? (opts.definition.updated_at || "") : "";
  // The loaded NAME rides the form too: "Save as New" appends "(copy)" to it
  // when the operator did not type a name of their own, so the copy is
  // tellable from the original in the lab panel.
  const originalName = (isEdit || isDuplicate) ? (opts.definition.name || "") : "";
  showModal(`
    ${modalHead({ title, subtitle, eyebrow })}
    <form class="form-stack benchmark-editor" data-form="benchmark" data-editor-mode="${editorMode}" data-original-id="${esc(originalId)}" data-original-name="${esc(originalName)}" data-original-version="${originalVersion}" data-original-created-at="${esc(originalCreatedAt)}" data-original-updated-at="${esc(originalUpdatedAt)}">
      <section class="editor-section">
        <div class="form-grid"><label>Name<input name="name" autofocus data-input="benchmark-name" value="${esc(name)}" placeholder="e.g. Repository maintenance" required></label><label>Benchmark ID<input name="id" data-input="benchmark-id" value="${esc(id)}" placeholder="e.g. repository-maintenance" required></label></div>
        <label>What does this evaluate?<textarea name="description" rows="2" placeholder="Describe the capability or behavior this benchmark measures.">${esc(description)}</textarea></label>
        <label>Cells in parallel <span class="hint">how many of this suite's task cells run at once</span><input name="cell_concurrency" type="number" min="1" max="4" step="1" value="${esc(cellConcurrency)}" placeholder="inherit"></label>
        <p class="auto-help">Blank inherits Settings → Advanced → Gateway runtime, and a launch can still override it for one run. Fan-out buys wall clock with CPU and provider contention, so duration and tokens/sec are not comparable across runs at different widths.</p>
      </section>
      <section class="editor-section benchmark-draft">
        <div class="draft-composer">
          <div class="draft-composer-head"><h3>Draft with AI</h3><p class="subtitle">Describe the suite in plain language — a draft lands in Tasks below for you to review and edit. Nothing is saved until you save.</p></div>
          <textarea name="draft-description" rows="2" spellcheck="true" placeholder="e.g. A 3-task Python coding suite: fix a failing test, add a small feature, refactor a module. Verify with uv run pytest."></textarea>
          <div class="draft-composer-row">
            <button type="button" class="primary" data-action="draft-benchmark">Draft suite</button>
            <span class="hint" data-draft-status></span>
          </div>
        </div>
      </section>
      <section class="editor-section">
        <div class="panel-title-row"><div><h3>Tasks</h3><p class="subtitle">Add tasks — each becomes an independently scored case.</p></div><button type="button" class="primary" data-action="add-benchmark-task">+ Add Task</button></div>
        <div class="benchmark-tasks">${tasks.map((task, index) => benchmarkTaskField(index, task)).join("")}</div>
        <p class="hint" id="benchmarkTaskCount"></p>
      </section>
      <div class="benchmark-actions"><button type="button" data-action="close-modal">Cancel</button><span></span>${isEdit ? `<button type="submit" name="submit_action" value="save-as-new">Save as New</button>` : ""}<button type="submit" name="submit_action" value="create">${saveLabel}</button><button class="primary" type="submit" name="submit_action" value="run" title="Save and immediately launch a run using Auto routing">${svgIcon("rocket")} Save & Run (Auto)</button></div>
    </form>`);
  updateBenchmarkTaskCount();
}

// Resolves a seed name into the { name, id, description, tasks } pre-fill. An
// unknown/empty seed yields a single blank task — the plain "New Benchmark"
// path. `python-coding` is the runnable coding-project template: each task
// carries process_exec + a uv command policy + expected_output + a workspace
// fixture, so the saved benchmark runs the completed program and scores its
// stdout instead of being prompt-only. Exported for direct unit testing.
export function starterContent(seed) {
  if (seed === "starter") {
    return {
      name: "Response quality starter",
      id: "response-quality-starter",
      description: "Evaluate instruction following, concise reasoning, and structured output.",
      tasks: [
        { name: "exact_ready", prompt: "Reply with exactly: READY", scoring_rule: "expected_contains", expected_text: "READY" },
        { name: "summarize", prompt: "Summarize the request in three concise bullets." },
        { name: "structured_json", prompt: "Return valid JSON with keys status and reason.", scoring_rule: "expected_contains", expected_text: "{" },
      ],
    };
  }
  if (seed === "python-coding") {
    return {
      name: "Python coding project",
      id: "python-coding-project",
      description: "Evaluate code generation: complete the program so it prints the required output. Success is measured by running the program and checking its stdout (expected_output), not by the agent's claim.",
      tasks: [
        {
          name: "print_greeting",
          // expected_output measures the program's actual stdout — the agent
          // must make main() print exactly this, not just say it would.
          prompt: "Complete src/main.py so the program prints exactly:\n\nHELLO, OXMARK\n\nThen verify by running `uv run python -m src.main`. The benchmark runs the same command and scores whether the program's output contains the required text.",
          allowed_tools: ["read", "grep", "glob", "workspace_patch", "process_exec"],
          scoring_rule: "expected_output",
          expected_text: "HELLO, OXMARK",
          verification_commands: ["uv run python -m src.main"],
          fixture_kind: "workspace",
          fixture_ref: "fixtures/python-coding-project",
          command_policy: [{ executable: "uv", args_prefix: ["run"], workspace_access: "read_write", timeout_seconds: 300 }],
          max_iterations: 2,
          timeout_seconds: 600,
        },
      ],
    };
  }
  return { name: "", id: "", description: "", tasks: [{}] };
}

// Reverse-maps a stored BenchmarkTask (the shape GET /api/v1/benchmarks returns
// and PUT accepts) into the editor's working shape. The divergence is scoring:
// the stored task carries `scoring_rules` as a JSON object, while the editor
// works with a `scoring_rule` name + an `expected_text` value. This is the
// single source of truth for "load a real definition into the editor," so edit
// mode pre-fills exactly what create mode emits (a clean round-trip).
//
// Fields not handled here (task_id, benchmark_id, ordinal, timestamps) are set
// by the backend when the definition is saved — the editor only edits the
// author-facing fields.
// Rule keys the scoring dropdown renders. Every other scoring_rules key —
// `expected_tool_line` relay-fidelity checks, `expected_values`,
// `max_tool_call_counts` — has no form control, so the editor preserves it
// verbatim through the round-trip instead of silently dropping it (F11). The
// catalog (GET /api/v1/benchmark-authoring → scoring_rule_presets) is the
// source of truth for which rules exist; these are the rules the form held
// before the catalog landed.
export const KNOWN_SCORING_RULE_KEYS = [
  "expected_contains",
  "expected_contains_all",
  "expected_contains_any",
  "expected_output",
  "requires_verification",
  "requires_changed_file",
];

// Grading descriptions: the SCORING_RULES catalog (GET
// /api/v1/benchmark-authoring → scoring_rule_presets) is the source of truth
// and wins when loaded; these fallbacks mirror its text for renders before
// the catalog lands (tests, first paint). A grading note that drifted from
// what scoring.rs grades is worse than none.
const GRADING_NOTE_FALLBACK = {
  "": "No automated grade — the run is marked for manual review.",
  expected_contains: "Pass only when the final response contains this text.",
  expected_contains_all: "Pass only when the final response contains ALL of the given substrings.",
  expected_contains_any:
    "Pass when the final response contains ANY of the given substrings — for answers with multiple equally-correct surface forms.",
  expected_output: "Run a verification command and pass when its stdout contains this text.",
  requires_verification: "Pass only when a verification record exists and has no failures.",
  requires_changed_file: "Pass only when a changed-file record exists.",
};

export function gradingNote(rule) {
  const presets = state.benchmarkAuthoring?.scoring_rule_presets || [];
  const entry = presets.find((preset) => (typeof preset === "string" ? preset : preset.id) === rule);
  return entry?.description || GRADING_NOTE_FALLBACK[rule] || "";
}

// The rules a task carries that the dropdown cannot show — the construct
// gates (`expected_tools`, `forbidden_tools`), the relay-fidelity check
// (`expected_tool_line`), the path gate (`required_changed_paths`), the
// budget gates. The editor preserves them verbatim through the round-trip,
// so the form must NAME them: a task graded by `expected_tools` must never
// read as "no automated grade".
export function otherScoringRules(task) {
  return Object.keys(task?.extra_scoring_rules || {});
}

// The grading note for a task: what the SELECTED rule grades, and the other
// rules that grade it too. A task whose only rules are the ones this form
// cannot show is still GRADED — claiming otherwise is a lie about the
// task's contract, and the author is the one who has to live with it.
export function gradingTruth(rule, otherRules = []) {
  const names = otherRules.filter(Boolean);
  if (!names.length) return gradingNote(rule);
  const list = names.join(", ");
  if (!rule) return `Graded by other rules: ${list} — set them in Advanced fields.`;
  return `${gradingNote(rule)} Also graded by: ${list} (see Advanced fields).`;
}

// What the verification commands do under the current grading mode — the
// coupling expected_output/requires_verification have with them.
export function verificationNote(rule) {
  if (rule === "expected_output") return "Graded: runs the program — the expected text is read from this command's stdout.";
  if (rule === "requires_verification") return "Graded: every command must exit 0 to pass.";
  return "Run and recorded, but not graded — switch to Requires verification.";
}

// The capabilities disclosure's summary line: what the task may use, in the
// author's words. The tool and skill chips live in a collapsed block, so this
// line is how the selection stays readable without opening it.
export function capabilitiesSummary(tools = 0, skills = 0) {
  if (!tools && !skills) return "None selected";
  const parts = [];
  if (tools) parts.push(`${tools} tool${tools === 1 ? "" : "s"}`);
  if (skills) parts.push(`${skills} skill${skills === 1 ? "" : "s"}`);
  return parts.join(" · ");
}

// Whether the rule's value is a line list rather than one string — the
// catalog's answer, falling back to the rules the form already knew.
export function isListScoringRule(rule) {
  return ruleValueType(rule, state.benchmarkAuthoring?.scoring_rule_presets || []) === "array";
}

// Merge preserved rule keys with the payload the form produced. Payload keys
// always win — switching the dropdown must drop the old rule — while
// preserved keys ride along untouched.
export function mergeScoringRules(preserved, payload) {
  return { ...(preserved || {}), ...(payload || {}) };
}

export function taskToEditorSeed(task) {
  if (!task) return {};
  const rules = task.scoring_rules || {};
  // The rule the dropdown shows: the first catalog rule the form can hold
  // that this task carries, with that rule's value in the control its shape
  // needs. The task's other rules ride along as the preserved extras, so a
  // task graded by two rules keeps both through the round-trip.
  const picked = seedRuleFromRules(rules, state.benchmarkAuthoring?.scoring_rule_presets || []);
  const extra_scoring_rules = Object.fromEntries(
    Object.entries(rules).filter(([key]) => key !== picked.rule),
  );
  return {
    name: task.name || "",
    prompt: task.prompt || "",
    allowed_tools: task.allowed_tools || [],
    allowed_skills: task.allowed_skills || [],
    scoring_rule: picked.rule,
    expected_text: picked.text,
    expected_number: picked.number,
    verification_commands: task.verification_commands || [],
    command_policy: task.command_policy || [],
    fixture_kind: task.fixture_kind || "inline",
    fixture_ref: task.fixture_ref || "",
    max_iterations: task.max_iterations ?? 2,
    turn_text_char_cap: task.turn_text_char_cap ?? null,
    timeout_seconds: task.timeout_seconds ?? 300,
    description: task.description || "",
    extra_scoring_rules,
    protected_paths: task.protected_paths || [".git"],
    // Scratch roots the scored cell's sandbox may write beyond its isolated
    // workspace. Empty keeps the cell workspace-only (the default).
    additional_write_roots: task.additional_write_roots || [],
    network_policy: task.network_policy || { enabled: false },
    // Harness/vision wiring the form has no control for (F18): dropped here,
    // an edit-in-place PUT silently cleared a harness task's brokers, a vision
    // task's images, and its tools-on-image-turns flag.
    harness_features: task.harness_features || [],
    attachments: task.attachments || [],
    allow_tools_on_image_turns: task.allow_tools_on_image_turns === true,
    // Required by the PUT contract (BenchmarkTask has no serde defaults) —
    // an edit-in-place save without them 422s before validation (F15).
    created_at: task.created_at || "",
    updated_at: task.updated_at || "",
  };
}

// Reads the per-task preserved fields back off a task element. Both save
// paths — the PUT body and the scaffold POST — consume this, so the
// preservation contract has exactly one reader. Every field rides a visible
// control (or a data-attachment row / data-* timestamp attribute): malformed
// JSON and cleared list fields fall back to the safe default rather than
// killing the save.
export function preservedTaskFields(el) {
  const parse = (name, fallback) => {
    const raw = el.querySelector(`[name="${name}"]`)?.value;
    if (!raw) return fallback;
    try {
      return JSON.parse(raw);
    } catch {
      return fallback;
    }
  };
  const csv = (name, fallback) => {
    const raw = el.querySelector(`[name="${name}"]`)?.value || "";
    const items = raw.split(",").map((s) => s.trim()).filter(Boolean);
    return items.length > 0 ? items : fallback;
  };
  // Attachments round-trip through their rendered rows: the row shows kind +
  // name, while the full MessageAttachment rides data-attachment. A row whose
  // JSON fails to parse is dropped rather than sent as garbage.
  const attachments = [...el.querySelectorAll("[data-attachment]")]
    .map((row) => {
      try {
        return JSON.parse(row.dataset.attachment);
      } catch {
        return null;
      }
    })
    .filter((att) => att !== null);
  return {
    description: el.querySelector('[name="task-description"]')?.value || "",
    extra_scoring_rules: parse("task-extra-rules", {}),
    // Clearing the field falls back to .git — an empty protected set silently
    // drops the one path every task is expected to keep read-only.
    protected_paths: csv("task-protected-paths", [".git"]),
    additional_write_roots: csv("task-additional-write-roots", []),
    network_policy: { enabled: Boolean(el.querySelector('[name="task-network-enabled"]')?.checked) },
    created_at: el.dataset.createdAt || "",
    updated_at: el.dataset.updatedAt || "",
    harness_features: csv("task-harness-features", []),
    attachments,
    allow_tools_on_image_turns: Boolean(el.querySelector('[name="task-allow-tools-on-image-turns"]')?.checked),
  };
}

// Loads a full stored BenchmarkDefinition into the editor's pre-fill shape:
// identity (name/id/description) + each task reverse-mapped via taskToEditorSeed.
// Used by edit mode to seed the modal from GET /api/v1/benchmarks/:id output.
export function definitionToEditorSeed(definition) {
  if (!definition) return starterContent("");
  return {
    name: definition.name || "",
    id: definition.benchmark_id || "",
    description: definition.description || "",
    // The definition's own cell fan-out; blank means "no opinion" — the run
    // inherits the gateway setting.
    cell_concurrency: definition.cell_concurrency ?? "",
    tasks: (definition.tasks || []).map(taskToEditorSeed),
    // Required by the PUT contract (BenchmarkDefinition has no serde
    // defaults) — echoed back on an edit-in-place save (F15).
    created_at: definition.created_at || "",
    updated_at: definition.updated_at || "",
  };
}

// Builds a non-colliding id for a duplicated suite: `<base>-copy`, or
// `<base>-copy-2`, `-copy-3`… when that id is already a loaded definition.
// Kept id-safe (lowercase, hyphens) so it validates server-side.
export function uniqueCopyId(baseId, existing = null) {
  const ids = new Set((existing ?? state.benchmarkResults?.benchmarks ?? []).map((b) => b.benchmark_id));
  const root = (baseId || "benchmark").trim();
  let candidate = `${root}-copy`;
  let n = 2;
  while (ids.has(candidate)) {
    candidate = `${root}-copy-${n}`;
    n += 1;
  }
  return candidate;
}

// One allowed-command policy row: the executable, its args prefix, the
// workspace access, and the timeout. The backend stores a LIST of these, so
// the editor renders one row per policy — and the add/remove actions build
// the same markup for the rows the author adds.
export function commandPolicyRow(policy = {}) {
  const access = policy.workspace_access || "read_write";
  const timeout = Number(policy.timeout_seconds) || 300;
  const args = Array.isArray(policy.args_prefix) ? policy.args_prefix.join(" ") : "";
  const leading = Array.isArray(policy.leading_args) ? policy.leading_args.join(" ") : "";
  return `<div class="command-policy-rule">
          <input name="policy-exec" value="${esc(policy.executable || "")}" placeholder="e.g. uv" aria-label="Allowed command">
          <input name="policy-args" value="${esc(args)}" placeholder="args prefix, e.g. run" aria-label="Allowed command args prefix">
          <input name="policy-leading-args" value="${esc(leading)}" placeholder="leading options, e.g. --manifest-path" aria-label="Allowed command options before the args prefix">
          <select name="policy-access" aria-label="Workspace access level">
            <option value="read_write" ${access === "read_write" ? "selected" : ""}>Read + write</option>
            <option value="read_only" ${access === "read_only" ? "selected" : ""}>Read only</option>
            <option value="none" ${access === "none" ? "selected" : ""}>No workspace</option>
          </select>
          <input name="policy-timeout" type="number" min="1" max="600" value="${esc(String(timeout))}" title="Timeout (seconds, 1–600)" aria-label="Timeout seconds">
          <label class="policy-network"><input type="checkbox" name="policy-network" ${policy.network === true ? "checked" : ""}> Network</label>
          <button type="button" class="icon danger" data-action="remove-command-policy" title="Remove this command" aria-label="Remove this command">${svgIcon("close")}</button>
        </div>`;
}

// One verification command: the program (picked from the list the harness
// accepts) and its arguments. The backend stores one command per entry,
// split on whitespace, with no shell metacharacters — so the form gives the
// program a picker instead of asking the author to type a runner the
// harness will reject.
export function verificationCommandRow(command = "", programs = []) {
  const parts = String(command || "").trim().split(/\s+/).filter(Boolean);
  const program = parts[0] || "";
  const args = parts.slice(1).join(" ");
  // The program starts EMPTY: a row that silently defaulted to a runner
  // would look like a command the author never wrote (and would save one).
  const listed = program && !programs.includes(program) ? [program, ...programs] : programs;
  const options = `<option value="" ${program ? "" : "selected"}>— pick a program —</option>`
    + listed
      .map((name) => `<option value="${esc(name)}" ${name === program ? "selected" : ""}>${esc(name)}</option>`)
      .join("");
  return `<div class="verify-command-rule">
          <select name="task-verify-program" aria-label="Verification program">${options}</select>
          <input name="task-verify-args" value="${esc(args)}" spellcheck="false" placeholder="arguments, e.g. run pytest" aria-label="Verification command arguments">
          <button type="button" class="icon danger" data-action="remove-verification-command" title="Remove this command" aria-label="Remove this command">${svgIcon("close")}</button>
        </div>`;
}

export function benchmarkTaskField(index, task = null) {
  const name = task?.name || "";
  const prompt = task?.prompt || "";
  const allowedTools = task?.allowed_tools || [];
  const allowedSkills = task?.allowed_skills || [];
  const scoringRule = task?.scoring_rule || "";
  const expectedText = task?.expected_text || "";
  const expectedNumber = task?.expected_number ?? "";
  // The dropdown serves the catalog: every rule whose value the form can
  // hold, each carrying the shape its value takes (the option's
  // data-value-type is what the change handler shows a control for). The
  // catalog comes from the backend (GET /api/v1/benchmark-authoring), so the
  // dropdown cannot drift from what scoring.rs grades with.
  const rulePresets = state.benchmarkAuthoring?.scoring_rule_presets || [];
  const scoringOptions = scoringRuleOptions(rulePresets)
    .map(
      (option) =>
        `<option value="${esc(option.id)}" data-value-type="${esc(option.value_type)}" ${scoringRule === option.id ? "selected" : ""}>${esc(option.label)}</option>`,
    )
    .join("");
  // The selected rule's value shape decides which control the form shows and
  // what that control asks for.
  const ruleType = ruleValueType(scoringRule, rulePresets);
  const valueLabel = RULE_VALUE_LABELS[scoringRule] || "Expected value";
  const valueHint = VALUE_TYPE_HINTS[ruleType] || "";
  // The rules the dropdown cannot hold are the seam's — the Advanced hint
  // names them so the author knows the JSON is where those live.
  const seamRules = seamRuleNames(rulePresets);
  // The verification commands: one row per command, each with its program
  // picked from the list the harness accepts (the authoring catalog's
  // verification section — the same list the backend enforces) and its
  // arguments beside it.
  const verifyPrograms = state.benchmarkAuthoring?.verification?.allowed_programs || [];
  const verifyCommandList = task?.verification_commands || [];
  const verifyCommandRows = (verifyCommandList.length ? verifyCommandList : [""])
    .map((command) => verificationCommandRow(command, verifyPrograms))
    .join("");
  const verifySyntaxNote = state.benchmarkAuthoring?.verification?.syntax
    || "One command per line, split on whitespace; no shell operators or globs.";
  // Execution/verification fields. The block is auto-opened when the task already
  // enables process_exec (editing a coding task) so the policy is visible; a fresh
  // task keeps it collapsed so simple prompt-only benchmarks stay uncluttered.
  const hasExec = allowedTools.includes("process_exec") || (task?.command_policy?.length || 0) > 0;
  const fixtureKind = task?.fixture_kind || "inline";
  const fixtureRef = task?.fixture_ref || "";
  // The fixture scaffolds the authoring API can materialize (the catalog's
  // fixture_scaffolds list) — the editor offers them instead of asking the
  // author to type a path that may not exist. A fixture that is not there
  // surfaces at RUN time as a cell that cannot start, far from the field
  // that caused it.
  const fixtureScaffolds = state.benchmarkAuthoring?.fixture_scaffolds || [];
  // A stored path names its scaffold by its last segment ("fixtures/
  // python-coding-project" → "python-coding-project"); anything else is the
  // author's own directory and stays a custom path.
  const refTail = fixtureRef.split("/").filter(Boolean).pop() || "";
  const pickedScaffold = fixtureScaffolds.find((id) => id === refTail) || "";
  const scaffoldOptions = fixtureScaffolds
    .map(
      (id) =>
        `<option value="${esc(id)}" ${id === pickedScaffold ? "selected" : ""}>${esc(String(id).replace(/-/g, " "))}</option>`,
    )
    .join("");
  const fixtureHint =
    fixtureKind === "workspace"
      ? "Pick a scaffold and materialize it — the server writes it into the workspace and hands back the path this task should use. A path that is not there fails at RUN time."
      : "A workspace fixture = a real directory; inline = all in the prompt.";
  // Command policy: the backend stores CommandPolicy as a bare JSON array of
  // {executable, args_prefix, workspace_access, timeout_seconds}. A task may
  // need more than one runner (`uv run pytest` AND `npm test`), so the editor
  // renders one row per policy — plus an empty row for a task that has none.
  const policyList = Array.isArray(task?.command_policy) ? task.command_policy : [];
  const policyRows = (policyList.length ? policyList : [{}])
    .map((policy) => commandPolicyRow(policy))
    .join("");
  // Per-task OxLoop turn budget and wall-clock timeout. max_iterations defaults
  // to 2 (one turn to act, one to read the result and stop cleanly); the editor
  // exposes it so a coding task can be given more room without editing JSON.
  const maxIterations = Number(task?.max_iterations) || 2;
  const taskTimeout = Number(task?.timeout_seconds) || 300;
  // Visible advanced-field state: every schema field the save path round-trips
  // has a control on the form, so an edit never carries data the author cannot
  // see or correct. The Advanced block stays closed while everything is at its
  // default so simple prompt-only benchmarks stay uncluttered.
  const extraRulesJson =
    Object.keys(task?.extra_scoring_rules || {}).length > 0
      ? JSON.stringify(task.extra_scoring_rules, null, 2)
      : "";
  // The rules the dropdown cannot show, named in the verifier block so the
  // form describes the task's whole contract (not just the rule it can edit).
  const otherRules = otherScoringRules(task);
  const protectedPaths = (task?.protected_paths ?? [".git"]).join(", ");
  const additionalRoots = (task?.additional_write_roots || []).join(", ");
  const networkEnabled = task?.network_policy?.enabled === true;
  const harnessFeatures = (task?.harness_features || []).join(", ");
  const attachments = task?.attachments || [];
  const allowToolsOnImageTurns = task?.allow_tools_on_image_turns === true;
  const hasAdvanced =
    extraRulesJson !== "" ||
    protectedPaths !== ".git" ||
    additionalRoots !== "" ||
    networkEnabled ||
    harnessFeatures !== "" ||
    attachments.length > 0 ||
    allowToolsOnImageTurns;
  // Sourced from the backend authoring catalog (GET /api/v1/benchmark-authoring),
  // not a hardcoded list — keeps the UI in sync with BUILTIN_TOOL_NAMES.
  const toolCatalog = state.benchmarkAuthoring?.tool_catalog || [];
  const toolCheckboxes = toolCatalog
    .map((entry) => {
      const tool = typeof entry === "string" ? entry : entry.name;
      const description = typeof entry === "string" ? "" : entry.description || "";
      const checked = allowedTools.includes(tool) ? "checked" : "";
      const titleAttr = description ? ` title="${esc(description)}"` : "";
      return `<label class="tool-chip"${titleAttr}><input type="checkbox" name="task-tools" value="${esc(tool)}" ${checked}>${esc(tool)}</label>`;
    })
    .join("");
  const toolGrid = toolCheckboxes || `<p class="hint">No tool catalog loaded.</p>`;
  // The capabilities summary line: what the task may use, in words. The chips
  // live in a collapsed block, so this line is how the author reads the
  // selection without opening it.
  const capabilityCount = capabilitiesSummary(allowedTools.length, allowedSkills.length);
  // Skills are discovered workspace packages (GET /api/v1/skills), not builtins.
  const skills = state.skills || [];
  const skillCheckboxes = skills
    .map((skill) => {
      const skillName = typeof skill === "string" ? skill : skill.name;
      const description = typeof skill === "string" ? "" : skill.description || "";
      const checked = allowedSkills.includes(skillName) ? "checked" : "";
      const titleAttr = description ? ` title="${esc(description)}"` : "";
      return `<label class="tool-chip"${titleAttr}><input type="checkbox" name="task-skills" value="${esc(skillName)}" ${checked}>${esc(skillName)}</label>`;
    })
    .join("");
  const skillGrid = skillCheckboxes || `<p class="hint">No skill packages in this workspace. Create or import skills first.</p>`;
  // Attachment rows: each row carries its full MessageAttachment JSON on
  // data-attachment so the save path round-trips fields the row doesn't render
  // (mime_type, text_excerpt) without an invisible carrier input.
  const attachmentRows = attachments
    .map((att, i) => {
      const label = att?.name || att?.path || `attachment ${i + 1}`;
      return `<li class="attachment-row" data-attachment="${esc(JSON.stringify(att))}">
        <span class="attachment-kind">${esc(att?.kind || "file")}</span>
        <span class="attachment-name" title="${esc(att?.path || "")}">${esc(att?.name || att?.path || "")}</span>
        <button class="icon danger" type="button" data-action="remove-task-attachment" title="Remove attachment" aria-label="Remove attachment ${esc(label)}">${svgIcon("close")}</button>
      </li>`;
    })
    .join("");
  const attachmentList = attachmentRows
    ? `<ul class="attachment-list">${attachmentRows}</ul>`
    : `<p class="hint">No attachments. Vision or audio files are added through the CLI/API.</p>`;
  return `<div class="benchmark-task" data-created-at="${esc(task?.created_at || "")}" data-updated-at="${esc(task?.updated_at || "")}">
    <div class="task-header">
      <span class="task-number">${index + 1}</span>
      <label class="task-name-label">Task name<input name="task-name" value="${esc(name)}" placeholder="e.g. exact_response"></label>
      <div class="task-order-controls">
        <button class="icon" type="button" data-action="move-task-up" title="Move task up" aria-label="Move task up">${svgIcon("caret-up")}</button>
        <button class="icon" type="button" data-action="move-task-down" title="Move task down" aria-label="Move task down">${svgIcon("caret-down")}</button>
        <button class="icon danger" type="button" data-action="remove-benchmark-task" title="Remove task" aria-label="Remove task">${svgIcon("close")}</button>
      </div>
    </div>
    <label>Task prompt<textarea name="task-prompt" rows="3" placeholder="Describe the exact outcome the agent should produce.">${esc(prompt)}</textarea></label>
    <label>Task description <small>· optional context stored with the task</small><input name="task-description" value="${esc(task?.description || "")}" placeholder="What this task measures (optional)"></label>
    <div class="task-scoring verifier-block">
      <div class="field-label">Verifier</div>
      <label>How is this task graded?<select name="task-scoring">
        <option value="" ${scoringRule === "" ? "selected" : ""}>${otherRules.length ? "Graded by other rules" : "None (manual review)"}</option>
        ${scoringOptions}
      </select></label>
      <p class="grading-note" data-grading-note data-other-rules="${esc(otherRules.join(","))}">${esc(gradingTruth(scoringRule, otherRules))}</p>
      <label class="scoring-detail" data-value-types="string" style="display:${ruleType === "string" ? "block" : "none"}"><span data-value-label>${esc(valueLabel)}</span><input name="task-expected" value="${esc(ruleType === "string" ? expectedText : "")}" placeholder="The value the rule looks for"></label>
      <label class="scoring-detail" data-value-types="array" style="display:${ruleType === "array" ? "block" : "none"}"><span data-value-label>${esc(valueLabel)}</span> <small>· ${esc(valueHint)}</small><textarea name="task-expected-list" rows="2" spellcheck="false" placeholder="One value per line">${esc(ruleType === "array" ? expectedText : "")}</textarea></label>
      <label class="scoring-detail" data-value-types="number" style="display:${ruleType === "number" ? "block" : "none"}"><span data-value-label>${esc(valueLabel)}</span><input type="number" name="task-expected-number" value="${esc(ruleType === "number" ? expectedNumber : "")}" placeholder="e.g. 5000"></label>
      <div class="field-label">Verification commands <small>· each command runs and its output is graded</small></div>
      <div class="verify-command-list">${verifyCommandRows}</div>
      <button type="button" class="ghost verify-command-add" data-action="add-verification-command" title="Add another verification command">+ Add command</button>
      <p class="hint">${esc(verifySyntaxNote)}</p>
      <p class="hint" data-verify-note>${esc(verificationNote(scoringRule))}</p>
      <p class="hint verifier-warn" data-verifier-warn style="display:${scoringRule === "expected_output" && !verifyCommandList.length ? "block" : "none"}">Expected output grades a command's stdout — add a command first.</p>
    </div>
    <details class="task-exec"${hasExec ? " open" : ""}>
      <summary>Execution &amp; verification</summary>
      <div class="task-exec-body">
        <div class="field-label">Allowed commands <small>· required when <code>process_exec</code> is enabled — one row per runner</small></div>
        <div class="command-policy-list">${policyRows}</div>
        <button type="button" class="ghost command-policy-add" data-action="add-command-policy" title="Allow another command for this task">+ Add command</button>
        <div class="field-label">Workspace fixture</div>
        <div class="fixture-row">
          <select name="task-fixture-kind" aria-label="Fixture kind">
            <option value="inline" ${fixtureKind === "inline" ? "selected" : ""}>Inline (prompt only)</option>
            <option value="workspace" ${fixtureKind === "workspace" ? "selected" : ""}>Workspace dir</option>
          </select>
          <select name="task-fixture-scaffold" aria-label="Fixture scaffold" ${fixtureKind === "workspace" ? "" : "disabled"}>
            <option value="">Custom path…</option>
            ${scaffoldOptions}
          </select>
          <input name="task-fixture-ref" spellcheck="false" value="${esc(fixtureRef)}" placeholder="relative dir under workspace, e.g. fixtures/py-project" aria-label="Fixture reference directory" ${fixtureKind === "workspace" ? "" : "disabled"}>
          <button type="button" class="ghost fixture-materialize" data-action="materialize-fixture" title="Write the selected fixture into the workspace and point this task at it" ${fixtureKind === "workspace" ? "" : "disabled"}>Materialize</button>
        </div>
        <p class="hint fixture-hint">${esc(fixtureHint)}</p>
        <div class="field-label">Limits</div>
        <div class="task-limits">
          <label>Max iterations <small>· OxLoop turns (1–200)</small><input name="task-max-iterations" type="number" min="1" max="200" value="${esc(String(maxIterations))}" title="How many OxLoop turns the agent gets for this task"></label>
          <label>Task timeout <small>· seconds (1–14400, up to 4 h)</small><input name="task-timeout" type="number" min="1" max="14400" value="${esc(String(taskTimeout))}" title="Wall-clock timeout for the whole task"></label>
        </div>
        <label>Retained turn text (bytes)<input name="task-turn-text-cap" type="number" min="0" max="8000000" step="1" value="${esc(task?.turn_text_char_cap ?? "")}" placeholder="inherit model"><span class="hint">Per field in OxLoop. Blank inherits; 0 uses the host ceiling.</span></label>
      </div>
    </details>
    <!-- The capabilities (the tool and skill chips) are the LAST block before
         Advanced: they are the least-changed part of a task, and 30+ chips
         above the verifier buried the fields that decide the grade. The
         summary line keeps the selection readable while collapsed. -->
    <details class="task-capabilities">
      <summary>Capabilities <span class="task-capabilities-count" data-capabilities-count>${esc(capabilityCount)}</span></summary>
      <div class="task-capabilities-body">
        <div class="task-tools">
          <span class="field-label">Allowed tools</span>
          <div class="tool-grid">${toolGrid}</div>
        </div>
        <div class="task-skills">
          <span class="field-label">Allowed skills <small>· selecting any enables <code>skill_load</code></small></span>
          <div class="tool-grid">${skillGrid}</div>
        </div>
      </div>
    </details>
    <details class="task-advanced"${hasAdvanced ? " open" : ""}>
      <summary>Advanced fields</summary>
      <div class="task-advanced-body">
        <label>Extra scoring rules <small title="Merged into scoring_rules beyond the rule above: ${seamRules.join(", ")}">· extra <code>scoring_rules</code> JSON — rules the dropdown cannot hold</small><textarea name="task-extra-rules" rows="2" spellcheck="false" placeholder='{"max_tool_call_counts": {"swarm_spawn": 1}}'>${esc(extraRulesJson)}</textarea></label>
        <label>Protected paths <small>· comma-separated paths the task cannot write (empty = <code>.git</code>)</small><input name="task-protected-paths" value="${esc(protectedPaths)}" spellcheck="false" placeholder=".git"></label>
        <label>Additional write roots <small>· absolute dirs the cell may also write; empty = workspace only</small><input name="task-additional-write-roots" value="${esc(additionalRoots)}" spellcheck="false" placeholder="/tmp/oxagent-scratch"></label>
        <label class="check-row"><input type="checkbox" name="task-network-enabled" ${networkEnabled ? "checked" : ""}> Network access <small>· off by default</small></label>
        <label>Harness features <small>· comma-separated; empty keeps the cell measurement-isolated</small><input name="task-harness-features" value="${esc(harnessFeatures)}" spellcheck="false" placeholder="e.g. swarm, consult"></label>
        <div class="field-label">Attachments</div>
        ${attachmentList}
        <label class="check-row"><input type="checkbox" name="task-allow-tools-on-image-turns" ${allowToolsOnImageTurns ? "checked" : ""}> Keep tools available on image turns <small>· for agentic-vision tasks</small></label>
      </div>
    </details>
  </div>`;
}

export function updateBenchmarkTaskCount() {
  const tasks = [...document.querySelectorAll(".benchmark-task")];
  tasks.forEach((task, index) => { task.querySelector(".task-number").textContent = index + 1; });
  tasks.forEach((task) => { task.querySelector('[data-action="remove-benchmark-task"]').disabled = tasks.length === 1; });
  // Move-up is disabled on the first task, move-down on the last — the boundary
  // tasks have nowhere to go. Recomputed on every add/remove/move so the arrows
  // always reflect the current order.
  tasks.forEach((task, index) => {
    const up = task.querySelector('[data-action="move-task-up"]');
    const down = task.querySelector('[data-action="move-task-down"]');
    if (up) up.disabled = index === 0;
    if (down) down.disabled = index === tasks.length - 1;
  });
  const count = document.querySelector("#benchmarkTaskCount");
  if (count) count.textContent = `${tasks.length} task${tasks.length === 1 ? "" : "s"}`;
}

// Applies an AI-drafted definition (POST /api/v1/benchmark-authoring/draft
// response) to the open editor form: the task rows are rebuilt from the draft,
// while name and description only fill in when the operator hasn't entered
// anything — a draft never clobbers hand-typed identity. The draft lands in
// the form for review; nothing persists until the normal save path runs.
export function applyDraftToForm(form, definition) {
  const content = definitionToEditorSeed(definition);
  const nameInput = form.querySelector('[name="name"]');
  if (nameInput && !nameInput.value.trim() && content.name) {
    nameInput.value = content.name;
    // The id auto-derives from the name through the existing input handler;
    // a programmatic assignment fires no event, so synthesize one.
    nameInput.dispatchEvent(new Event("input", { bubbles: true }));
  }
  const descriptionInput = form.querySelector('[name="description"]');
  if (descriptionInput && !descriptionInput.value.trim() && content.description) {
    descriptionInput.value = content.description;
  }
  const tasks = form.querySelector(".benchmark-tasks");
  tasks.replaceChildren();
  tasks.insertAdjacentHTML(
    "beforeend",
    content.tasks.map((task, index) => benchmarkTaskField(index, task)).join(""),
  );
  updateBenchmarkTaskCount();
}

export async function createBenchmark(form, data, runImmediately, submitValue = "create") {
  // The definition's own fan-out default: blank is a real answer ("inherit"),
  // so an empty field sends null rather than 0, and a typed value is clamped to
  // the ceiling the server enforces so the save never round-trips a rejection.
  const typedCellConcurrency = Number(data.cell_concurrency);
  const cellConcurrency = String(data.cell_concurrency ?? "").trim() === "" || !Number.isFinite(typedCellConcurrency)
    ? null
    : Math.min(4, Math.max(1, Math.floor(typedCellConcurrency)));
  const taskElements = [...form.querySelectorAll(".benchmark-task")];
  // Warn before silently dropping tasks that were added but left without a
  // prompt (the backend rejects empty prompts, so they'd be filtered at line
  // `.filter((t) => t.prompt)` below with no feedback).
  const blankTasks = taskElements.filter(
    (el) => !(el.querySelector('[name="task-prompt"]')?.value.trim() || ""),
  ).length;
  if (blankTasks > 0) {
    // A suite with every prompt blank can't be created (nothing to run). Blank
    // tasks are otherwise tolerated (warn + skip), so guard the all-blank case
    // so we don't POST an empty suite.
    if (blankTasks === taskElements.length) {
      showToast("Add at least one task prompt before creating the benchmark.", "bad");
      return;
    }
    showToast(
      blankTasks === 1
        ? "1 task without a prompt was skipped."
        : `${blankTasks} tasks without a prompt were skipped.`,
      "warn",
    );
  }
  const tasks = taskElements.map((el) => {
    const name = el.querySelector('[name="task-name"]')?.value.trim() || "";
    const prompt = el.querySelector('[name="task-prompt"]')?.value.trim() || "";
    const allowedTools = [...el.querySelectorAll('[name="task-tools"]:checked')].map((cb) => cb.value);
    const allowedSkills = [...el.querySelectorAll('[name="task-skills"]:checked')].map((cb) => cb.value);
    const scoringRule = el.querySelector('[name="task-scoring"]')?.value || "";
    // The rule's value shape decides which control carries the value: a list
    // of lines, one text, or a number. expected_text is the string carrier on
    // the wire — the scaffold seam splits it per line, the PUT path maps it
    // via scoringPayload; the number rides the payload.
    const ruleType = ruleValueType(scoringRule, state.benchmarkAuthoring?.scoring_rule_presets || []);
    const expectedText = (ruleType === "array"
      ? el.querySelector('[name="task-expected-list"]')?.value || ""
      : el.querySelector('[name="task-expected"]')?.value || ""
    ).trim();
    const expectedNumber = el.querySelector('[name="task-expected-number"]')?.value || "";
    // The verification commands: one per row, each a program the harness
    // accepts plus its arguments.
    const verification = [...el.querySelectorAll(".verify-command-rule")]
      .map((row) => {
        const program = row.querySelector('[name="task-verify-program"]')?.value || "";
        const args = row.querySelector('[name="task-verify-args"]')?.value.trim() || "";
        if (!program) return null;
        return args ? `${program} ${args}` : program;
      })
      .filter(Boolean);
    // Preserved state (F11/F15/F18) — one reader for the visible preserved
    // fields (Advanced block + data-attribute carriage).
    const preserved = preservedTaskFields(el);
    const taskDescription = preserved.description;
    // Naming a skill implies loading it: auto-enable skill_load so the task validates.
    const tools = allowedSkills.length > 0 && !allowedTools.includes("skill_load")
      ? [...allowedTools, "skill_load"]
      : allowedTools;
    const task = { name, prompt, allowed_tools: tools };
    if (allowedSkills.length > 0) task.allowed_skills = allowedSkills;
    if (scoringRule) task.scoring_rule = scoringRule;
    if (expectedText) task.expected_text = expectedText;
    if (expectedNumber !== "") task.expected_number = expectedNumber;
    if (verification.length) task.verification_commands = verification;
    if (taskDescription) task.description = taskDescription;
    // Preserved fields ride both save paths: the scaffold POST maps known
    // rules from the form pair and merges these extras around it; the PUT
    // merges them directly into scoring_rules. The form's own rule rides
    // both — the backend's pair covers the rules it knows, the payload
    // covers every rule the catalog serves (a number rule, a tool gate).
    const mergedRules = mergeScoringRules(preserved.extra_scoring_rules, scoringPayload(task));
    if (Object.keys(mergedRules).length > 0) task.scoring_rules = mergedRules;
    task.protected_paths = preserved.protected_paths;
    task.network_policy = preserved.network_policy;
    // Harness/vision wiring (F18): always emitted, matching the PUT body's
    // explicit defaults, so both save paths round-trip the stored values.
    task.harness_features = preserved.harness_features;
    task.additional_write_roots = preserved.additional_write_roots;
    task.attachments = preserved.attachments;
    task.allow_tools_on_image_turns = preserved.allow_tools_on_image_turns;
    if (preserved.created_at) task.created_at = preserved.created_at;
    if (preserved.updated_at) task.updated_at = preserved.updated_at;
    // Execution fields from the collapsible block. Only emit command_policy /
    // fixture fields when the user actually filled them, so a prompt-only task
    // stays minimal. process_exec requires a non-empty policy (validation), so
    // when the tool is checked we always send the rule even if partially blank —
    // the backend surfaces the validation error rather than silently dropping it.
    // Every policy row counts: the backend stores a LIST, and a task that needs
    // two runners (`uv run pytest` AND `npm test`) says so here.
    const policies = [...el.querySelectorAll(".command-policy-rule")]
      .map((row) => {
        const exec = row.querySelector('[name="policy-exec"]')?.value.trim() || "";
        if (!exec) return null;
        const args = row.querySelector('[name="policy-args"]')?.value.trim() || "";
        const leading = row.querySelector('[name="policy-leading-args"]')?.value.trim() || "";
        const access = row.querySelector('[name="policy-access"]')?.value || "read_write";
        const timeout = Number(row.querySelector('[name="policy-timeout"]')?.value) || 300;
        const network = Boolean(row.querySelector('[name="policy-network"]')?.checked);
        return {
          executable: exec,
          args_prefix: args ? args.split(/\s+/).filter(Boolean) : [],
          leading_args: leading ? leading.split(/\s+/).filter(Boolean) : [],
          workspace_access: access,
          network,
          timeout_seconds: Math.min(600, Math.max(1, timeout)),
        };
      })
      .filter(Boolean);
    if (policies.length) task.command_policy = policies;
    const fixtureKind = el.querySelector('[name="task-fixture-kind"]')?.value || "inline";
    const fixtureRef = el.querySelector('[name="task-fixture-ref"]')?.value.trim() || "";
    if (fixtureKind !== "inline") task.fixture_kind = fixtureKind;
    if (fixtureRef) task.fixture_ref = fixtureRef;
    // Per-task limits. Always emit max_iterations + timeout_seconds so an edited
    // definition round-trips (the backend fills defaults, but explicit values
    // keep an edited task's tuning instead of silently resetting it).
    const maxIterations = Number(el.querySelector('[name="task-max-iterations"]')?.value);
    const taskTimeout = Number(el.querySelector('[name="task-timeout"]')?.value);
    const turnTextCap = el.querySelector('[name="task-turn-text-cap"]')?.value.trim();
    if (turnTextCap) task.turn_text_char_cap = Number(turnTextCap);
    if (Number.isFinite(maxIterations) && maxIterations >= 1) task.max_iterations = Math.min(200, maxIterations);
    if (Number.isFinite(taskTimeout) && taskTimeout >= 1) task.timeout_seconds = Math.min(14400, taskTimeout);
    return task;
  }).filter((t) => t.prompt);
  await mutate(async () => {
    // Edit-in-place mode with an unchanged ID saves in place (PUT). Anything
    // else — create mode, duplicate mode, an edited ID, or the explicit "Save
    // as New" button — goes through POST and produces a new definition. PUT
    // takes the full BenchmarkDefinition; POST takes the scaffold (the same
    // shape create uses). Duplicate mode never reaches PUT because its id is
    // pre-seeded to differ from originalId.
    const mode = form.dataset.editorMode || "create";
    const originalId = form.dataset.originalId || "";
    const originalName = form.dataset.originalName || "";
    // "Save as New" must CREATE a new suite. With the id unchanged, the POST
    // lands on the SAME id and upserts the suite being edited — the
    // operator's original (and the run history that points at its version)
    // replaced by the edit, under a button that promised a copy. So the copy
    // is given its own id here, the way the duplicate path mints one.
    const wantsCopy = submitValue === "save-as-new" && !!originalId && data.id === originalId;
    const targetId = wantsCopy ? uniqueCopyId(data.id || originalId) : data.id;
    const targetName = wantsCopy && data.name === originalName ? `${data.name} (copy)` : data.name;
    const saveAsNew = wantsCopy || data.id !== originalId;
    const saveInPlace = mode === "edit" && originalId && data.id === originalId && !saveAsNew;
    let result;
    if (saveInPlace) {
      // Send the currently-loaded version; the server bumps it on update and
      // returns the stored definition with the new version/timestamp (we read
      // result.benchmark from the response, never echo our own version).
      const loadedVersion = Number(form.dataset.originalVersion) || 1;
      result = await gateway(`/api/v1/benchmarks/${encodeURIComponent(originalId)}`, {
        method: "PUT",
        body: {
          benchmark_id: data.id,
          name: data.name,
          description: data.description || null,
          cell_concurrency: cellConcurrency,
          version: loadedVersion,
          // F15: the PUT contract requires the stored timestamps — echo them.
          created_at: form.dataset.originalCreatedAt || undefined,
          updated_at: form.dataset.originalUpdatedAt || undefined,
          tasks: tasks.map((task, index) => ({
            task_id: `${data.id}:${task.name || `task-${index + 1}`}`,
            benchmark_id: data.id,
            ordinal: index + 1,
            name: task.name || `task-${index + 1}`,
            description: task.description || null,
            prompt: task.prompt,
            fixture_kind: task.fixture_kind || "inline",
            fixture_ref: task.fixture_ref || null,
            allowed_tools: task.allowed_tools || [],
            allowed_skills: task.allowed_skills || [],
            verification_commands: task.verification_commands || [],
            scoring_rules: mergeScoringRules(task.scoring_rules, scoringPayload(task)),
            max_iterations: task.max_iterations ?? 2,
            turn_text_char_cap: task.turn_text_char_cap ?? null,
            timeout_seconds: task.timeout_seconds ?? 300,
            protected_paths: task.protected_paths || [".git"],
            command_policy: task.command_policy || [],
            network_policy: task.network_policy || { enabled: false },
            // F18: serde-defaulted on the server, so omitting these would
            // silently clear a harness task's brokers or a vision task's
            // images on edit-in-place.
            harness_features: task.harness_features || [],
            attachments: task.attachments || [],
            allow_tools_on_image_turns: task.allow_tools_on_image_turns === true,
            additional_write_roots: task.additional_write_roots || [],
            created_at: task.created_at || undefined,
            updated_at: task.updated_at || undefined,
          })),
        },
      });
    } else {
      result = await gateway("/api/v1/benchmarks", { method: "POST", body: { scaffold: { id: targetId, name: targetName, description: data.description || null, cell_concurrency: cellConcurrency, tasks } } });
    }
    if (runImmediately) await gateway(`/api/v1/benchmarks/${encodeURIComponent(result.benchmark.benchmark_id)}/runs`, { method: "POST", body: { agents: [], temperature: 0 } });
  }, async () => { closeModal(); await refreshAll(); });
}

// Converts a task's editor fields into the scoring_rules JSON object the
// BenchmarkDefinition stores. The rule's value shape comes from the catalog
// (GET /api/v1/benchmark-authoring → scoring_rule_presets, the same
// SCORING_RULES table scoring.rs grades with), so a text rule stores a text,
// a list rule stores a list, a number rule stores a number, and a flag rule
// stores true. The backend's benchmark_from_scaffold mapping covers the
// simple pair; this covers every rule the dropdown serves. Exported for
// direct tests.
export function scoringPayload(task) {
  const rules = {};
  const rule = task.scoring_rule;
  if (!rule) return rules;
  const type = ruleValueType(rule, state.benchmarkAuthoring?.scoring_rule_presets || []);
  const value = ruleValue(type, {
    text: task.expected_text,
    list: task.expected_text,
    number: task.expected_number,
  });
  if (value === null) return rules;
  rules[rule] = value;
  return rules;
}
