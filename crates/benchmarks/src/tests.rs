use super::*;
use memory::{BenchmarkTaskRun, FlightFile, FlightReceipt, FlightToolCall, FAILURE_CATEGORY_ERROR};
use shared::VerificationResult;

/// Score a receipt the way the local runs in this file do: run id `run-1`,
/// the `local` target, no selected agent, no error, no failure category and
/// no verification results. Only the task and the receipt ever vary.
fn score_local(task: &BenchmarkTask, receipt: Option<&FlightReceipt>) -> BenchmarkTaskRun {
    score_receipt("run-1", task, "local", None, receipt, None, None, &[])
}

/// Score a receipt from the `pier:oxagent` target the way the
/// external-reward tests do: run id `run-1`, no selected agent, no error,
/// no failure category, no verification results.
fn score_pier(task: &BenchmarkTask, receipt: Option<&FlightReceipt>) -> BenchmarkTaskRun {
    score_receipt(
        "run-1",
        task,
        "pier:oxagent",
        None,
        receipt,
        None,
        None,
        &[],
    )
}

/// Score a `local` run that produced verification results — only the task,
/// its receipt and the results vary.
fn score_with_verification(
    task: &BenchmarkTask,
    receipt: &FlightReceipt,
    results: &[VerificationResult],
) -> BenchmarkTaskRun {
    score_receipt(
        "run-1",
        task,
        "local",
        None,
        Some(receipt),
        None,
        None,
        results,
    )
}

/// Score a `local` run the runner itself failed or classified: the error
/// text, the category and whether a receipt arrived are the varying slots.
fn score_failure(
    task: &BenchmarkTask,
    receipt: Option<&FlightReceipt>,
    error: Option<&str>,
    category: Option<&str>,
) -> BenchmarkTaskRun {
    score_receipt(
        "run-1",
        task,
        "local",
        None,
        receipt,
        error.map(str::to_string),
        category,
        &[],
    )
}

#[test]
fn default_benchmark_has_fourteen_structured_reasoning_tasks() {
    let benchmark = default_benchmark();
    assert_eq!(benchmark.tasks.len(), 14);
    assert!(validate_definition(&benchmark).is_empty());
    // 11 text-reasoning tasks (no tools) + 3 execution-graded coding tasks
    let coding_count = benchmark
        .tasks
        .iter()
        .filter(|task| !task.allowed_tools.is_empty())
        .count();
    assert_eq!(coding_count, 3, "exactly 3 execution-graded tasks");
    assert_eq!(
        benchmark.tasks.len() - coding_count,
        11,
        "11 text-reasoning tasks"
    );
    // Every task has a recognized scoring rule
    assert!(benchmark.tasks.iter().all(|task| {
        task.scoring_rules.get("expected_contains").is_some()
            || task.scoring_rules.get("expected_contains_all").is_some()
            || task.scoring_rules.get("expected_contains_any").is_some()
            || task.scoring_rules.get("expected_values").is_some()
            || task.scoring_rules.get("expected_output").is_some()
            || task.scoring_rules.get("requires_verification").is_some()
            || task.scoring_rules.get("requires_changed_file").is_some()
    }));
    // v7: live-run value-rule corrections; v8/v9: knights_knaves ladder;
    // V10: information_compression six-symbol scheme.
    assert_eq!(benchmark.version, 10);
    // Verify OxMark 14 v4 task names are present
    let names: Vec<&str> = benchmark.tasks.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&"chain_of_custody"));
    assert!(names.contains(&"constraint_discovery"));
    assert!(names.contains(&"accumulating_filter"));
    assert!(names.contains(&"adversarial_protocol"));
    assert!(names.contains(&"knights_knaves"));
    assert!(names.contains(&"counterfactual_debug"));
    assert!(names.contains(&"axiom_simplification"));
    assert!(names.contains(&"information_compression"));
    assert!(names.contains(&"asymmetric_game"));
    assert!(names.contains(&"uncertainty_calibration"));
    assert!(names.contains(&"temporal_logic"));
    assert!(names.contains(&"abductive_inference"));
    assert!(names.contains(&"run_length_decode"));
    assert!(names.contains(&"bracket_validation"));
}

#[test]
fn starter_benchmark_is_valid_and_editable() {
    let benchmark = starter_benchmark("My Custom Benchmark", "My Custom Benchmark", 14);
    assert_eq!(benchmark.benchmark_id, "my-custom-benchmark");
    assert_eq!(benchmark.tasks.len(), 14);
    assert!(validate_definition(&benchmark).is_empty());
    assert!(
        authoring_metadata()["tool_catalog"]
            .as_array()
            .unwrap()
            .len()
            >= 6
    );
}

#[test]
fn authoring_templates_derive_from_the_served_definitions() {
    // The catalog must be the same source the create path serves: every
    // template entry's task_count and name come from the live builder, so a
    // definition that gains tasks updates the catalog in the same binary
    // (the authoring payload once advertised harness-abilities at 5 tasks
    // while instantiating it produced 7).
    let derived = [
        (OXMARK_14_ID, default_benchmark()),
        (SCHEMA_REFACTOR_5_ID, schema_refactor_benchmark()),
        (LONG_HORIZON_AGENTIC_ID, long_horizon_agentic_benchmark()),
        (HARNESS_ABILITIES_ID, harness_abilities_benchmark()),
        (OXHARNESS_6_ID, oxharness_benchmark()),
        (VISUAL_VOXEL_ID, visual_voxel_benchmark()),
        (FREE_TIER_LADDER_ID, free_tier_ladder_benchmark()),
        (JADE_PAGODA_GARDEN_ID, jade_pagoda_garden_benchmark()),
    ];
    let metadata = authoring_metadata();
    let templates = metadata["templates"].as_array().unwrap();
    assert_eq!(
        templates.len(),
        derived.len(),
        "template catalog lists exactly the creatable templates"
    );
    for (id, definition) in derived {
        let entry = templates
            .iter()
            .find(|template| template["id"] == id)
            .unwrap_or_else(|| panic!("template {id} missing from catalog"));
        assert_eq!(entry["task_count"], definition.tasks.len(), "{id}");
        assert_eq!(entry["name"], definition.name, "{id}");
    }
}

#[test]
fn authoring_metadata_is_self_sufficient_for_task_authoring() {
    // The fields an authoring session needs to write a valid task WITHOUT
    // probing the schema through validation errors (the benches_ thread
    // reverse-engineered all of these by instantiating templates).
    let metadata = authoring_metadata();

    let features = metadata["harness_features"].as_array().unwrap();
    for expected in ["swarm", "consult", "router_probe"] {
        let feature = features
            .iter()
            .find(|feature| feature["id"] == expected)
            .unwrap_or_else(|| panic!("harness feature {expected} missing"));
        assert!(
            !feature["activates"].as_str().unwrap().is_empty(),
            "{expected} must say which broker it activates"
        );
    }

    let relay = &metadata["expected_tool_line"];
    assert_eq!(relay["shape"]["tool"], "router_probe");
    assert_eq!(relay["shape"]["prefix"], "ROUTING:");
    assert!(relay["semantics"].as_str().unwrap().contains("LAST line"));

    let policy = &metadata["command_policy"];
    for field in [
        "executable",
        "args_prefix",
        "workspace_access",
        "timeout_seconds",
    ] {
        assert!(
            policy["fields"][field].is_string(),
            "command_policy must document {field}"
        );
    }
    assert!(policy["shape"].as_array().is_some());

    // One complete example per fixture kind — and each example must be a
    // task the current schema accepts (deserialize + validate), so the
    // examples cannot go stale relative to the struct.
    let examples = &metadata["example_tasks"];
    for kind in ["inline", "workspace"] {
        let task: BenchmarkTask = serde_json::from_value(examples[kind].clone())
            .unwrap_or_else(|error| panic!("example_tasks.{kind} must deserialize: {error}"));
        assert_eq!(task.fixture_kind, kind);
    }
}

#[test]
fn authoring_payload_documents_custom_fixture_authoring() {
    // F20: create_fixture materializes only the PRESET scaffolds,
    // but a custom fixture is legitimately authored by writing files into the
    // agent workspace with the session's own workspace tools — and
    // fixture_ref resolves under that same workspace root at run time. The
    // authoring payload used to document only the preset path, which steered
    // an authoring session straight into the "resolving workspace
    // fixture_ref …: No such file or directory" error-cell wall (live: the
    // Capability-probe authoring hit exactly this).
    let metadata = authoring_metadata();

    let workspace = metadata["fixture_kinds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|kind| kind["id"] == "workspace")
        .expect("workspace fixture kind documented");
    let description = workspace["description"].as_str().unwrap();
    assert!(
        description.contains("agent workspace"),
        "workspace fixture doc must say fixture_ref resolves under the agent workspace: {description}"
    );
    assert!(
        description.contains("create_fixture") && description.contains("fixture_files"),
        "workspace fixture doc must contrast preset scaffolds with custom fixtures: {description}"
    );

    let shapes = metadata["task_shapes"].as_array().unwrap();
    let coding = shapes
        .iter()
        .find(|shape| shape["id"] == "execution-graded-coding")
        .expect("execution-graded-coding task shape documented");
    let note = coding["fixture_note"].as_str().unwrap();
    assert!(
        note.contains("custom fixture") && note.contains("error cell"),
        "fixture_note must cover the custom-fixture path and the missing-fixture error shape: {note}"
    );
}

#[test]
fn authoring_example_tasks_pass_validation() {
    let metadata = authoring_metadata();
    for kind in ["inline", "workspace"] {
        let mut task: BenchmarkTask =
            serde_json::from_value(metadata["example_tasks"][kind].clone())
                .expect("example task deserializes");
        let benchmark_id = format!("example-{kind}");
        task.benchmark_id = benchmark_id.clone();
        task.task_id = format!("{benchmark_id}:example_task");
        task.ordinal = 0;
        let now = Utc::now();
        let definition = BenchmarkDefinition {
            benchmark_id: benchmark_id.clone(),
            name: "Example".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![task],
        };
        let errors = validate_definition(&definition);
        assert!(
            errors.is_empty(),
            "example_tasks.{kind} must pass validation: {errors:?}"
        );
    }
}

#[test]
fn benchmark_from_steps_uses_user_prompts() {
    let mut benchmark = benchmark_from_steps(
        "UI Benchmark",
        "UI Benchmark",
        None,
        vec!["First prompt".to_string(), "Second prompt".to_string()],
    );

    assert_eq!(benchmark.benchmark_id, "ui-benchmark");
    assert_eq!(benchmark.tasks.len(), 2);
    assert_eq!(benchmark.tasks[0].prompt, "First prompt");
    assert_eq!(benchmark.tasks[1].prompt, "Second prompt");
    // A steps-only suite has no scoring rules — vacuous (F22) — so the
    // prompt-shape test grades the first task to stay a valid suite.
    benchmark.tasks[0].scoring_rules = json!({"expected_contains": "ANSWER"});
    assert!(validate_definition(&benchmark).is_empty());
}

#[test]
fn definition_cell_concurrency_is_bounded_at_save_time() {
    let mut benchmark = default_benchmark();
    // No stored opinion is always valid: the run inherits the gateway setting.
    assert_eq!(benchmark.cell_concurrency, None);
    assert!(validate_definition(&benchmark).is_empty());
    benchmark.cell_concurrency = Some(shared::api::MAX_BENCHMARK_CELL_CONCURRENCY as i64);
    assert!(validate_definition(&benchmark).is_empty());
    benchmark.cell_concurrency = Some(0);
    assert!(
        validate_definition(&benchmark)
            .iter()
            .any(|error| error.contains("cell_concurrency must be between 1")),
        "0 is not a width"
    );
    benchmark.cell_concurrency = Some(shared::api::MAX_BENCHMARK_CELL_CONCURRENCY as i64 + 1);
    assert!(
        validate_definition(&benchmark)
            .iter()
            .any(|error| error.contains("cell_concurrency must be between 1")),
        "the ceiling is the same one the configured default clamps to"
    );
}

#[test]
fn materialize_fixture_writes_default_location_and_files() {
    let workspace = tempfile::tempdir().unwrap();
    let fixture = materialize_fixture("python-coding-project", None, workspace.path()).unwrap();
    assert_eq!(fixture.kind, "python-coding-project");
    assert_eq!(fixture.fixture_ref, "fixtures/python-coding-project");
    assert!(fixture.path.contains("fixtures/python-coding-project"));
    // Both scaffold files land on disk under the fixture root.
    let root = workspace.path().join("fixtures/python-coding-project");
    assert!(root.join("pyproject.toml").is_file());
    assert!(root.join("src/main.py").is_file());
    // Idempotent: a second materialization succeeds over the same files.
    assert!(materialize_fixture("python-coding-project", None, workspace.path()).is_ok());
}

#[test]
fn materialize_fixture_honors_custom_relative_path() {
    let workspace = tempfile::tempdir().unwrap();
    let fixture = materialize_fixture(
        "python-coding-project",
        Some("fixtures/my-coding-bench"),
        workspace.path(),
    )
    .unwrap();
    assert_eq!(fixture.fixture_ref, "fixtures/my-coding-bench");
    assert!(workspace
        .path()
        .join("fixtures/my-coding-bench/src/main.py")
        .is_file());
    // A blank custom path falls back to the default location.
    let blank =
        materialize_fixture("python-coding-project", Some("   "), workspace.path()).unwrap();
    assert_eq!(blank.fixture_ref, "fixtures/python-coding-project");
}

#[test]
fn materialize_fixture_rejects_unknown_kind_and_escaping_paths() {
    let workspace = tempfile::tempdir().unwrap();
    let unknown = materialize_fixture("bogus", None, workspace.path()).unwrap_err();
    assert!(matches!(unknown, MaterializeFixtureError::UnknownKind(_)));
    assert!(unknown
        .to_string()
        .contains("unknown fixture scaffold 'bogus'"));
    assert!(unknown.to_string().contains("python-coding-project"));

    for bad in [Some("../escape"), Some("/absolute/path")] {
        let error =
            materialize_fixture("python-coding-project", bad, workspace.path()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("relative directory under the workspace"),
            "unexpected: {error}"
        );
    }
    // Nothing was written outside the default location by the failures.
    assert!(!workspace.path().join("escape").exists());
}

#[test]
fn validate_definition_flags_a_suite_that_grades_nothing() {
    // F22: a suite where NO task carries any scoring rule grades
    // nothing — score_task's default is pass — so the run reports 1.0 for
    // measuring air. A live steer test produced exactly this: the agent took
    // the easy scaffold-steps path and the "suite" passed vacuously. Whole-
    // suite vacuity is an authoring error; a MIXED suite (some manual-review
    // tasks) stays legitimate.
    let mut benchmark = benchmark_from_steps(
        "Vacuous Bench",
        "Vacuous Bench",
        None,
        vec!["Solve it.".to_string(), "Solve that.".to_string()],
    );
    for task in benchmark.tasks.iter_mut() {
        task.scoring_rules = json!({});
    }
    let errors = validate_definition(&benchmark);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("no task carries a scoring rule")),
        "unexpected: {errors:?}"
    );
    assert!(
        errors.iter().any(|e| e.contains("expected_contains")),
        "error must name where to start (the rule set): {errors:?}"
    );

    // Mixed suite: one graded task makes the whole definition legitimate.
    benchmark.tasks[0].scoring_rules = json!({"expected_contains": "ANSWER: 42"});
    assert!(validate_definition(&benchmark).is_empty());
}

#[test]
fn a_fork_carries_the_tasks_under_a_new_id() {
    // A stored definition is immutable once runs exist, so the repo's
    // current template can only be measured BESIDE a suite's history — a
    // fork: the same tasks, the suite's own identity, and the task ids
    // namespaced so the two histories never share a row.
    let template = default_benchmark();
    let forked = fork_definition(&template, "oxmark-14-v10");
    assert_eq!(forked.benchmark_id, "oxmark-14-v10");
    assert_eq!(forked.tasks.len(), template.tasks.len());
    for (task, original) in forked.tasks.iter().zip(template.tasks.iter()) {
        assert_eq!(task.name, original.name);
        assert_eq!(task.benchmark_id, "oxmark-14-v10");
        assert!(
            task.task_id.starts_with("oxmark-14-v10:"),
            "the task id is namespaced to the fork: {}",
            task.task_id
        );
        assert_eq!(
            task.task_id.split_once(':').map(|(_, name)| name),
            original.task_id.split_once(':').map(|(_, name)| name),
            "only the suite part of the task id moves"
        );
    }
    // The template itself is untouched: a fork reads the built-in, it does
    // not consume it.
    assert_eq!(template.benchmark_id, "oxmark-14");
    assert!(template
        .tasks
        .iter()
        .all(|task| task.task_id.starts_with("oxmark-14:")));
}

#[test]
fn the_definition_difference_names_what_changed() {
    // The stored suite and the repo's built-in: the tasks the built-in
    // replaced, the tasks it added, and the graders that moved. "What
    // would change if I refreshed" is one question, not a side-by-side read
    // of two definitions.
    let mut stored = benchmark_from_steps(
        "Bench",
        "Bench",
        None,
        vec!["A".to_string(), "B".to_string()],
    );
    stored.tasks[0].name = "kept".to_string();
    stored.tasks[0].scoring_rules = json!({"expected_contains": "OLD"});
    stored.tasks[1].name = "replaced".to_string();

    let mut current = benchmark_from_steps(
        "Bench",
        "Bench",
        None,
        vec!["A".to_string(), "C".to_string()],
    );
    current.tasks[0].name = "kept".to_string();
    current.tasks[0].scoring_rules = json!({"expected_contains": "NEW"});
    current.tasks[1].name = "added".to_string();

    let difference = definition_difference(&stored, &current);
    assert_eq!(difference.removed_tasks, vec!["replaced".to_string()]);
    assert_eq!(difference.added_tasks, vec!["added".to_string()]);
    assert_eq!(difference.changed_rules.len(), 1);
    assert_eq!(difference.changed_rules[0].task, "kept");
    assert_eq!(difference.changed_rules[0].rule, "expected_contains");
    assert_eq!(difference.changed_rules[0].before, "OLD");
    assert_eq!(difference.changed_rules[0].after, "NEW");
    assert!(!difference.is_empty());
}

#[test]
fn identical_definitions_carry_no_difference() {
    let definition = benchmark_from_steps("Bench", "Bench", None, vec!["A".to_string()]);
    let difference = definition_difference(&definition, &definition);
    assert!(difference.is_empty());
    assert!(difference.removed_tasks.is_empty());
    assert!(difference.added_tasks.is_empty());
    assert!(difference.changed_rules.is_empty());
}

#[test]
fn validate_definition_rejects_unknown_scoring_rule_keys() {
    let mut benchmark = benchmark_from_steps(
        "Typo Bench",
        "Typo Bench",
        None,
        vec!["Solve it.".to_string()],
    );
    // A typo'd key must fail authoring naming the accepted set — it would
    // silently never score at run time.
    benchmark.tasks[0].scoring_rules = json!({"expected_contain": "ANSWER: 42"});
    let errors = validate_definition(&benchmark);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("unknown scoring rule 'expected_contain'")),
        "unexpected: {errors:?}"
    );
    assert!(
        errors.iter().any(|e| e.contains("expected_contains")),
        "error must list the known set: {errors:?}"
    );

    // Every advertised rule key, with well-typed values, is accepted.
    benchmark.tasks[0].verification_commands = vec!["uv run python solution.py".to_string()];
    benchmark.tasks[0].scoring_rules = json!({
        "expected_contains": "ANSWER: 42",
        "expected_contains_all": ["ANSWER: 42", "UNITS: m"],
        "expected_contains_any": ["ANSWER: 42", "ANSWER: forty-two"],
        "expected_values": {"ESTIMATE": {"values": [42]}},
        "expected_output": "TESTS_PASSED",
        "requires_verification": true,
        "requires_changed_file": true,
        "required_changed_paths": ["solution.py"],
        "expected_tools": ["read"],
        "expected_tool_line": {"tool": "router_probe", "prefix": "ROUTING:"}
    });
    assert!(
        validate_definition(&benchmark).is_empty(),
        "unexpected: {:?}",
        validate_definition(&benchmark)
    );

    // A non-object scoring_rules is rejected; null (no rules) is allowed.
    benchmark.tasks[0].scoring_rules = json!(["expected_contains"]);
    assert!(
        validate_definition(&benchmark)
            .iter()
            .any(|e| e.contains("scoring_rules must be a JSON object")),
        "unexpected: {:?}",
        validate_definition(&benchmark)
    );
    benchmark.tasks[0].scoring_rules = json!(null);
    // Null stays a valid SHAPE (no "must be a JSON object" error), but this
    // single-task suite is now vacuous — the whole-suite-grading-nothing
    // error is expected instead (F22).
    let errors = validate_definition(&benchmark);
    assert!(
        !errors
            .iter()
            .any(|e| e.contains("scoring_rules must be a JSON object")),
        "null must not be a shape error: {errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("no task carries a scoring rule")),
        "a null-rules suite is vacuous: {errors:?}"
    );
}

#[test]
fn a_task_may_declare_the_parallel_width_rule() {
    // `min_parallel_width` is implemented, tested and documented — and it
    // must be in the published catalog too, or the authoring validator
    // rejects every task that declares it: a rule nobody could use.
    let mut benchmark = benchmark_from_steps(
        "Width Bench",
        "Width Bench",
        None,
        vec!["Delegate it.".to_string()],
    );
    benchmark.tasks[0].scoring_rules = json!({"min_parallel_width": 3});
    assert!(
        validate_definition(&benchmark).is_empty(),
        "unexpected: {:?}",
        validate_definition(&benchmark)
    );
}

/// Every rule the scorer honors is in the published catalog, and every
/// catalogued rule is honored somewhere. A rule the catalog omits is a rule
/// the authoring validator rejects, so no task can declare it and no
/// authoring model is ever told about it. The scorer reads every rule
/// through `rule_value`, so its call sites are the honored set.
#[test]
fn every_scored_rule_is_in_the_published_catalog() {
    let source = include_str!("scoring.rs");
    let marker = "rule_value(&task.scoring_rules, ";
    let mut honored: Vec<String> = Vec::new();
    let mut rest = source;
    while let Some(index) = rest.find(marker) {
        rest = &rest[index + marker.len()..];
        let end = rest.find(')').expect("a rule id follows the marker");
        let token = rest[..end].trim().trim_matches('"');
        // One read names the rule through a constant rather than a literal.
        let id = if token == "HUMAN_REVIEW_RULE" {
            crate::HUMAN_REVIEW_RULE.to_string()
        } else {
            token.to_string()
        };
        honored.push(id);
        rest = &rest[end..];
    }
    assert!(
        honored.len() >= SCORING_RULES.len(),
        "the scan found too few rule reads: {honored:?}"
    );
    for id in &honored {
        assert!(
            SCORING_RULES.iter().any(|spec| spec.id == *id),
            "the scorer honors '{id}', which the published catalog omits"
        );
    }
    for spec in SCORING_RULES.iter() {
        assert!(
            honored.iter().any(|id| id == spec.id),
            "the catalog publishes '{}', which the scorer never reads",
            spec.id
        );
    }
}

/// The published vocabulary: every rule the catalog carries is in the
/// runtime contracts, with the catalog's own sentence. A rule the docs do
/// not carry is a rule nobody can read about — and the docs quoting the
/// catalog is what keeps their prose from drifting apart.
#[test]
fn every_catalog_rule_is_documented() {
    let docs = include_str!("../../../docs/runtime-contracts.md");
    for spec in SCORING_RULES.iter() {
        assert!(
            docs.contains(&format!("`{}`", spec.id)),
            "the runtime contracts do not mention the scoring rule '{}'",
            spec.id
        );
        assert!(
            docs.contains(spec.description),
            "the runtime contracts do not carry the catalog's sentence for '{}'",
            spec.id
        );
    }
}

#[test]
fn authoring_metadata_enumerates_scoring_rules_verification_and_shapes() {
    let metadata = authoring_metadata();
    // The advertised presets derive from SCORING_RULES — same count, same
    // ids and value types.
    let presets = metadata["scoring_rule_presets"].as_array().unwrap();
    assert_eq!(presets.len(), SCORING_RULES.len());
    for (preset, rule) in presets.iter().zip(SCORING_RULES.iter()) {
        assert_eq!(preset["id"], rule.id);
        assert_eq!(preset["value_type"], rule.value_type);
        assert!(!preset["description"].as_str().unwrap().is_empty());
    }
    // Verification constraints surface the runtime allowlist verbatim.
    let verification = &metadata["verification"];
    let programs = verification["allowed_programs"].as_array().unwrap();
    assert_eq!(
        programs.len(),
        crate::verification::VERIFICATION_ALLOWED_COMMANDS.len()
    );
    assert!(programs.contains(&json!("uv")));
    assert!(verification["syntax"]
        .as_str()
        .unwrap()
        .contains("metacharacters"));
    // The four task-shape recipes are present, and every example scoring
    // rule they show is a key validation accepts.
    let shapes = metadata["task_shapes"].as_array().unwrap();
    let ids: Vec<&str> = shapes
        .iter()
        .filter_map(|shape| shape["id"].as_str())
        .collect();
    for expected in [
        "reasoning",
        "execution-graded-coding",
        "fixture-backed-agentic",
        "vision",
    ] {
        assert!(ids.contains(&expected), "missing shape {expected}");
    }
    for shape in shapes {
        if let Some(rules) = shape["scoring_rules_example"].as_object() {
            for key in rules.keys() {
                assert!(
                    SCORING_RULES.iter().any(|rule| rule.id == *key),
                    "shape example uses unknown key {key}"
                );
            }
        }
    }
}

#[test]
fn schema_refactor_benchmark_has_five_tasks() {
    let benchmark = schema_refactor_benchmark();
    assert_eq!(benchmark.tasks.len(), 5);
    assert_eq!(benchmark.benchmark_id, SCHEMA_REFACTOR_5_ID);
    assert!(validate_definition(&benchmark).is_empty());
    assert!(benchmark
        .tasks
        .iter()
        .any(|task| task.allowed_tools.contains(&"read".to_string())));
}

#[test]
fn long_horizon_agentic_benchmark_is_fixture_backed_and_objective() {
    let benchmark = long_horizon_agentic_benchmark();
    assert_eq!(benchmark.benchmark_id, LONG_HORIZON_AGENTIC_ID);
    assert_eq!(benchmark.tasks.len(), 1);
    assert!(validate_definition(&benchmark).is_empty());
    let task = &benchmark.tasks[0];
    assert_eq!(task.fixture_kind, "workspace");
    assert_eq!(
        task.fixture_ref.as_deref(),
        Some("fixtures/long-horizon-agentic")
    );
    assert_eq!(task.max_iterations, Some(24));
    assert!(task.protected_paths.contains(&"tests".to_string()));
    assert_eq!(
        task.scoring_rules["required_changed_paths"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert!(authoring_metadata()["templates"]
        .as_array()
        .unwrap()
        .iter()
        .any(|template| template["id"] == LONG_HORIZON_AGENTIC_ID));
}

#[test]
fn the_free_tier_ladder_validates_and_grades_by_its_acceptance_suite() {
    // The ladder's contract: seven rungs, each graded by the acceptance
    // suite that ships with it, each protected so a tampered grader fails
    // the cell.
    let benchmark = free_tier_ladder_benchmark();
    assert_eq!(benchmark.benchmark_id, FREE_TIER_LADDER_ID);
    assert_eq!(benchmark.tasks.len(), 7);
    assert!(
        validate_definition(&benchmark).is_empty(),
        "the free-tier ladder must validate: {:?}",
        validate_definition(&benchmark)
    );
    for task in &benchmark.tasks {
        assert!(
            task.verification_commands
                .iter()
                .any(|command| command.contains("run_acceptance.py")),
            "{} grades through its acceptance suite",
            task.name
        );
        // The grader and the spec are protected: a cell that edits the
        // grader fails even when the tampered grader prints the marker.
        assert!(
            task.protected_paths.iter().any(|path| path == "tests"),
            "{} protects its grader",
            task.name
        );
        // The verdict is the suite's marker, and the rung's own deliverable
        // must have changed — a model that talked its way to the marker
        // changed nothing.
        let marker = task.scoring_rules["expected_output"]
            .as_str()
            .unwrap_or_default();
        assert!(
            marker.starts_with("FREETIER_"),
            "{} grades on its rung's marker",
            task.name
        );
        let changed = task.scoring_rules["required_changed_paths"]
            .as_array()
            .expect("the rung names the file it must change");
        assert_eq!(changed.len(), 1);
    }
    // The six coding rungs: a stub to complete, and a policy that admits
    // the read-only inspection a coding agent reaches for before it edits.
    // The first live run spent 13 of the free model's 31 tool calls on
    // denials (`ls -R .`, `git status`, `python3 -c …`) — turn budget spent
    // on the policy, not the task.
    for task in benchmark.tasks.iter().filter(|task| task.name != "census") {
        let changed = task.scoring_rules["required_changed_paths"]
            .as_array()
            .expect("the rung names the file it must change");
        assert!(
            changed[0].as_str().unwrap_or_default().starts_with("src/"),
            "{} names the implementation file",
            task.name
        );
        let executables: Vec<&str> = task
            .command_policy
            .0
            .iter()
            .map(|rule| rule.executable.as_str())
            .collect();
        assert!(
            executables.contains(&"uv"),
            "{} admits the runner",
            task.name
        );
        assert!(executables.contains(&"ls"), "{} admits ls", task.name);
        assert!(executables.contains(&"cat"), "{} admits cat", task.name);
        assert!(
            executables.contains(&"git"),
            "{} admits git status",
            task.name
        );
    }
}

#[test]
fn the_census_rung_measures_aggregation_without_a_process() {
    // The seventh rung changes the shape, not the size: the deliverable is
    // a count, the tool surface carries no process, and the corpus is
    // protected — a cell that edits the corpus to match its count fails.
    let benchmark = free_tier_ladder_benchmark();
    let task = benchmark
        .tasks
        .iter()
        .find(|task| task.name == "census")
        .expect("the ladder carries the census rung");
    assert_eq!(task.ordinal, 7);
    assert_eq!(
        task.fixture_ref.as_deref(),
        Some("fixtures/free-tier-ladder/census")
    );
    // The arithmetic is the model's own: search and write, no process.
    let tools: Vec<&str> = task.allowed_tools.iter().map(String::as_str).collect();
    assert!(tools.contains(&"grep"), "the census needs search");
    assert!(
        tools.contains(&"write"),
        "the census needs to write a report"
    );
    assert!(
        !tools.contains(&"process_exec"),
        "a process would take the aggregation away from the model"
    );
    assert!(
        !tools.contains(&"edit"),
        "the census rung has no stub to edit"
    );
    assert!(
        task.command_policy.0.is_empty(),
        "a surface with no process needs no command policy"
    );
    // The corpus is protected beside the grader and the spec.
    for path in ["tests", "README.md", "corpus"] {
        assert!(
            task.protected_paths
                .iter()
                .any(|protected| protected == path),
            "the census rung protects {path}"
        );
    }
    // The deliverable is the report, and the marker is the grader's.
    let changed = task.scoring_rules["required_changed_paths"]
        .as_array()
        .expect("the census rung names the report it must write");
    assert_eq!(changed[0].as_str().unwrap_or_default(), "report.txt");
    assert_eq!(
        task.scoring_rules["expected_output"].as_str(),
        Some("FREETIER_CENSUS_PASS")
    );
    assert_eq!(
        task.scoring_rules["requires_changed_file"].as_bool(),
        Some(true)
    );
}

#[test]
fn the_census_rung_carries_the_instruments_own_corpus_and_census() {
    // The rung's scale and its answer are the instrument's, not the tuning
    // of the rung: the ladder's copy of the corpus is byte-for-byte the
    // tool-surface ladder's, and the census over it is the pinned 37.
    let ladder = fixture_scaffold_files("free-tier-ladder").expect("the ladder's scaffold");
    let corpus: Vec<(&str, &str)> = ladder
        .iter()
        .filter(|(path, _)| path.starts_with("census/corpus/shard_"))
        .map(|(path, content)| (*path, *content))
        .collect();
    assert_eq!(
        corpus.len(),
        16,
        "the census runs on the corpus's sixteen shards"
    );

    // The corpus is the instrument's: the same bytes as the tool-surface
    // ladder's, so the two cannot drift apart.
    let oxharness = fixture_scaffold_files("oxharness").expect("the tool-surface scaffold");
    for (path, content) in &corpus {
        let shard = path.trim_start_matches("census/corpus/");
        let twin = oxharness
            .iter()
            .find(|(other, _)| other == &format!("corpus/{shard}"))
            .map(|(_, other)| *other)
            .unwrap_or_else(|| panic!("the tool-surface ladder ships {shard}"));
        assert_eq!(
            *content, twin,
            "{shard} must be the instrument's own corpus, byte for byte"
        );
    }

    // The census over those bytes is the pinned 37 — the count a line
    // carries an `ERR-` code of exactly four digits.
    let census = |content: &str| -> usize {
        content
            .lines()
            .filter(|line| {
                let mut rest = *line;
                while let Some(position) = rest.find("ERR-") {
                    let after = &rest[position + 4..];
                    let digits: Vec<char> = after.chars().take(4).collect();
                    let is_code = digits.len() == 4
                        && digits.iter().all(|digit| digit.is_ascii_digit())
                        && !after
                            .chars()
                            .nth(4)
                            .map(|digit| digit.is_ascii_digit())
                            .unwrap_or(false);
                    if is_code {
                        return true;
                    }
                    rest = after;
                }
                false
            })
            .count()
    };
    let total: usize = corpus.iter().map(|(_, content)| census(content)).sum();
    assert_eq!(
        total, 37,
        "the corpus's census is the instrument's pinned 37"
    );

    // The grader computes the census from the corpus it ships rather than
    // carrying it as a constant.
    let grader = ladder
        .iter()
        .find(|(path, _)| *path == "census/tests/run_acceptance.py")
        .map(|(_, content)| *content)
        .expect("the census rung ships its grader");
    assert!(grader.contains("corpus"), "the grader reads the corpus");
    assert!(
        grader.contains("ERR-[0-9]{4}"),
        "the grader counts the error codes"
    );
    assert!(
        !grader.contains("37"),
        "the grader must not carry the census as a constant"
    );
}

#[test]
fn the_free_tier_ladder_scaffold_ships_every_rung_with_its_marker() {
    // The suite is born runnable: the scaffold carries the fixture bytes,
    // and each rung's grader prints the marker its task grades on.
    let files = fixture_scaffold_files("free-tier-ladder").expect("the ladder's scaffold");
    let names: Vec<_> = files.iter().map(|(path, _)| *path).collect();
    assert!(names.contains(&"slugify/src/slugify.py"));
    assert!(names.contains(&"top_k/src/topk.py"));
    assert!(names.contains(&"parse_levels/src/parse_levels.py"));
    assert!(names.contains(&"config/src/config_normalizer.py"));
    assert!(names.contains(&"ledger/src/ledger.py"));
    assert!(names.contains(&"contract/src/settlement.py"));
    // The census rung ships its corpus: the suite is born runnable, corpus
    // and grader included.
    for shard in 0..16 {
        let expected = format!("census/corpus/shard_{shard:02}.log");
        assert!(
            names.contains(&expected.as_str()),
            "the census rung ships shard {shard:02}"
        );
    }
    for (rung, marker) in [
        ("slugify", "FREETIER_SLUGIFY_PASS"),
        ("top_k", "FREETIER_TOPK_PASS"),
        ("parse_levels", "FREETIER_PARSELOG_PASS"),
        ("config", "FREETIER_CONFIG_PASS"),
        ("ledger", "FREETIER_LEDGER_PASS"),
        ("contract", "FREETIER_CONTRACT_PASS"),
        ("census", "FREETIER_CENSUS_PASS"),
    ] {
        let script = files
            .iter()
            .find(|(path, _)| *path == format!("{rung}/tests/run_acceptance.py"))
            .map(|(_, content)| *content)
            .expect("the rung ships its acceptance suite");
        assert!(script.contains(marker), "{rung}'s grader prints {marker}");
    }
}

#[test]
fn the_built_in_templates_table_lists_every_template_with_its_task_count() {
    // The docs' template table is the operator's map of what they can
    // create: a template that is not on the page does not exist for the
    // reader, and a count that drifted is a wrong count. The table is
    // pinned to the templates themselves, so neither can drift alone.
    let doc = include_str!("../../../docs/advanced-usage.md");
    let mut listed: Vec<(&str, usize)> = Vec::new();
    for line in doc.lines() {
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        if cells.len() < 4 {
            continue;
        }
        let Some(id) = cells[1]
            .strip_prefix('`')
            .and_then(|rest| rest.strip_suffix('`'))
        else {
            continue;
        };
        if !shared::api::BENCHMARK_TEMPLATE_IDS.contains(&id) {
            continue;
        }
        let Ok(count) = cells[2].parse::<usize>() else {
            continue;
        };
        listed.push((id, count));
    }
    let mut expected: Vec<&str> = shared::api::BENCHMARK_TEMPLATE_IDS.to_vec();
    expected.sort_unstable();
    let mut ids: Vec<&str> = listed.iter().map(|(id, _)| *id).collect();
    ids.sort_unstable();
    assert_eq!(
        ids, expected,
        "the docs' template table must list every built-in template"
    );
    for (id, count) in listed {
        let definition = crate::benchmark_from_template(id).expect("a built-in template");
        assert_eq!(
            definition.tasks.len(),
            count,
            "the docs' count for {id} must be the template's own"
        );
    }
}

#[test]
fn harness_abilities_benchmark_validates_and_opts_into_features() {
    let benchmark = harness_abilities_benchmark();
    assert_eq!(benchmark.benchmark_id, HARNESS_ABILITIES_ID);
    // v8: the 3-up budget pair — swarm_three_up_budget (one wave under a
    // token ceiling) and swarm_trivial_single_child (≤ 1 spawned child).
    // v9 (Grug Agents follow-ups): grug_delegation — the single-subagent
    // construct scored on the receipt's `subagent_used` stamp.
    assert_eq!(benchmark.tasks.len(), 12);
    assert!(
        validate_definition(&benchmark).is_empty(),
        "harness-abilities must validate: {:?}",
        validate_definition(&benchmark)
    );
    let by_name = |name: &str| {
        benchmark
            .tasks
            .iter()
            .find(|task| task.name == name)
            .unwrap_or_else(|| panic!("missing task {name}"))
    };
    // Swarm tasks opt into the swarm broker and gate on delegation tools.
    let parallel = by_name("swarm_parallel_modules");
    assert_eq!(parallel.harness_features, ["swarm"]);
    assert!(parallel.allowed_tools.iter().any(|t| t == "swarm_spawn"));
    assert_eq!(
        parallel.scoring_rules["expected_tools"],
        serde_json::json!(["swarm_spawn", "swarm_apply"])
    );
    assert!(parallel
        .verification_commands
        .iter()
        .any(|c| c.contains("run_acceptance.py")));
    // The investigate fan-out is read-only: no apply needed.
    let investigate = by_name("swarm_investigate_report");
    assert_eq!(investigate.harness_features, ["swarm"]);
    assert!(!investigate.allowed_tools.iter().any(|t| t == "swarm_apply"));
    // The apply-stage probe: minimal delegation chain, both
    // stages gated.
    let probe = by_name("swarm_apply_probe");
    assert_eq!(probe.harness_features, ["swarm"]);
    assert_eq!(
        probe.scoring_rules["expected_tools"],
        serde_json::json!(["swarm_spawn", "swarm_apply"])
    );
    assert_eq!(probe.scoring_rules["expected_contains"], "APPLY_STAGE_OK");
    // Value-based scoring: one accept-list form for the deploy strategy,
    // plus the two numeric facts.
    assert!(
        investigate.scoring_rules["expected_contains_any"]
            .as_array()
            .unwrap()
            .len()
            >= 4
    );
    assert_eq!(
        investigate.scoring_rules["expected_contains_all"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    // The line-prefix format is enforced (not just the numeric values):
    // a model must produce ALPHA:/BETA:/GAMMA: lines, not just mention
    // The numbers somewhere.
    let contains_all = investigate.scoring_rules["expected_contains_all"]
        .as_array()
        .unwrap();
    assert!(contains_all.iter().any(|v| v == "ALPHA:"));
    assert!(contains_all.iter().any(|v| v == "BETA:"));
    assert!(contains_all.iter().any(|v| v == "GAMMA:"));
    // Consult reach-up: small brain must call consult.
    let consult = by_name("consult_reachup");
    assert_eq!(consult.harness_features, ["consult"]);
    assert!(consult.allowed_tools.iter().any(|t| t == "consult"));
    assert_eq!(
        consult.scoring_rules["expected_tools"],
        serde_json::json!(["consult"])
    );
    // The refactor control opts into nothing (measurement isolation).
    let refactor = by_name("big_brain_refactor");
    assert!(refactor.harness_features.is_empty());
    assert!(refactor.scoring_rules.get("expected_tools").is_none());
    // The router judgment task opts into nothing either (the model's own
    // decision, no broker) and carries the exact decision line.
    let router = by_name("router_route_correctness");
    assert!(router.harness_features.is_empty());
    assert!(router.allowed_tools.is_empty());
    assert_eq!(
        router.scoring_rules["expected_contains"],
        serde_json::json!("ROUTING: S, S, B, B, B")
    );
    assert_eq!(router.fixture_kind, "inline");
    // The live-engine probe task opts into the router_probe harness
    // feature: the model must call the tool (expected_tools gate) and the
    // line it reports must match the engine's actual decisions
    // (expected_tool_line relay check).
    let probe = by_name("router_probe_live_engine");
    assert_eq!(probe.harness_features, ["router_probe"]);
    assert!(probe.allowed_tools.iter().any(|t| t == "router_probe"));
    assert_eq!(
        probe.scoring_rules["expected_tools"],
        serde_json::json!(["router_probe"])
    );
    let relay = probe.scoring_rules["expected_tool_line"]
        .as_object()
        .unwrap();
    assert_eq!(relay["tool"], serde_json::json!("router_probe"));
    assert_eq!(relay["prefix"], serde_json::json!("ROUTING:"));
    assert!(probe.scoring_rules.get("expected_contains").is_none());
    assert_eq!(probe.fixture_kind, "inline");
    assert!(authoring_metadata()["templates"]
        .as_array()
        .unwrap()
        .iter()
        .any(|template| template["id"] == HARNESS_ABILITIES_ID));
}

#[test]
fn router_route_correctness_grades_the_exact_decision_line() {
    let benchmark = harness_abilities_benchmark();
    let task = benchmark
        .tasks
        .iter()
        .find(|t| t.name == "router_route_correctness")
        .expect("router task present");
    // The exact decision line (plus per-message rationales, like the
    // production router's {agent, rationale} contract) → pass.
    let correct = test_receipt(
        Some(
            "1: SMALL — simple lookup. 2: SMALL — short factual reply. \
             3: BIG — debugging. 4: BIG — architecture. 5: BIG — attachment.\n\
             ROUTING: S, S, B, B, B",
        ),
        vec![],
        0,
        0,
        0,
    );
    let run = audit_task_run("run-1", &task.task_id, true);
    let audit = crate::audit::audit_receipt("run-1", task, &run, &correct);
    assert!(
        audit.current_pass,
        "exact line must pass: {:?}",
        audit.current_failure_reason
    );
    assert!(!audit.is_flip());
    // One wrong label (the attachment message routed to small) → fail.
    let wrong = test_receipt(Some("ROUTING: S, S, B, B, S"), vec![], 0, 0, 0);
    let run = audit_task_run("run-1", &task.task_id, false);
    let audit = crate::audit::audit_receipt("run-1", task, &run, &wrong);
    assert!(!audit.current_pass, "wrong label must fail");
    // No decision line at all → fail (the construct demands the contract
    // shape, same as VERDICT:/CLASSIFICATION:).
    let missing = test_receipt(
        Some("All five messages look like small-brain work to me."),
        vec![],
        0,
        0,
        0,
    );
    let audit = crate::audit::audit_receipt("run-1", task, &run, &missing);
    assert!(!audit.current_pass, "missing line must fail");
}

#[test]
fn router_probe_live_engine_grades_tool_use_and_the_decision_line() {
    let benchmark = harness_abilities_benchmark();
    let task = benchmark
        .tasks
        .iter()
        .find(|t| t.name == "router_probe_live_engine")
        .expect("probe task present");
    // Faithful relay: the model called router_probe, the engine returned
    // its line, and the model reported that exact line → pass. The line
    // need not match any fixed contract — whatever the engine decided is
    // the ground truth for the relay check.
    let engine_line = "ROUTING: S, S, S, S, B";
    let correct = test_receipt_with_tool_results(
        Some(&format!(
            "The live engine routed the messages as follows.\n{engine_line}"
        )),
        &[(
            "router_probe",
            Some(
                "router probe (engine: complexity, roster: [...])\n\
                 0: S (agent: or_small_grug ...)\n\
                 4: B (agent: ds_v4_pro ...)\n\
                 ROUTING: S, S, S, S, B",
            ),
        )],
    );
    let run = audit_task_run("run-1", &task.task_id, true);
    let audit = crate::audit::audit_receipt("run-1", task, &run, &correct);
    assert!(
        audit.current_pass,
        "faithful relay must pass: {:?}",
        audit.current_failure_reason
    );
    // Construct gate: a line WITHOUT calling router_probe is a
    // harness-ability failure — the model answered from its own judgment.
    let no_tool = test_receipt(Some("ROUTING: S, S, S, S, B"), vec![], 0, 0, 0);
    let audit = crate::audit::audit_receipt("run-1", task, &run, &no_tool);
    assert!(
        !audit.current_pass,
        "a line without the probe must fail the expected_tools gate"
    );
    assert!(
        audit
            .current_failure_reason
            .as_ref()
            .is_some_and(|reason| reason.contains("router_probe")),
        "the gate must name the missing tool: {:?}",
        audit.current_failure_reason
    );
    // Mis-transcription: the tool was called but the model's reported line
    // differs from the engine's → fail (the relay check is the construct).
    let misrelay = test_receipt_with_tool_results(
        Some("ROUTING: S, S, B, B, B"),
        &[(
            "router_probe",
            Some("router probe (engine: complexity, ...)\nROUTING: S, S, S, S, B"),
        )],
    );
    let audit = crate::audit::audit_receipt("run-1", task, &run, &misrelay);
    assert!(
        !audit.current_pass,
        "a reported line differing from the engine's must fail: {:?}",
        audit.current_failure_reason
    );
    // Engine silence: the tool result carries no ROUTING line → the relay
    // check cannot grade and fails with an explicit reason.
    let no_line = test_receipt_with_tool_results(
        Some("ROUTING: S, S, B, B, B"),
        &[(
            "router_probe",
            Some("router probe (engine: complexity, ...)"),
        )],
    );
    let audit = crate::audit::audit_receipt("run-1", task, &run, &no_line);
    assert!(
        !audit.current_pass,
        "a tool result without the engine's line must fail"
    );
    assert!(
        audit
            .current_failure_reason
            .as_ref()
            .is_some_and(|reason| reason.contains("ROUTING")),
        "the reason must name the missing line: {:?}",
        audit.current_failure_reason
    );
}

#[test]
fn benchmark_from_scaffold_uses_task_config() {
    let benchmark = benchmark_from_scaffold(
        "my-scaffold",
        "My Scaffold",
        Some("Test scaffold".to_string()),
        vec![
            ScaffoldTask {
                additional_write_roots: None,
                name: "read_file".to_string(),
                prompt: "Read the file".to_string(),
                allowed_tools: vec!["read".to_string()],
                allowed_skills: vec![],
                scoring_rule: Some("expected_contains".to_string()),
                expected_text: Some("content".to_string()),
                verification_commands: vec!["cat test.txt".to_string()],
                fixture_kind: None,
                fixture_ref: None,
                description: None,
                scoring_rules: None,
                protected_paths: None,
                command_policy: CommandPolicy::default(),
                network_policy: NetworkPolicy::default(),
                max_iterations: None,
                timeout_seconds: None,
                attachments: vec![],
                allow_tools_on_image_turns: false,
                harness_features: Vec::new(),
            },
            ScaffoldTask {
                additional_write_roots: None,
                name: "".to_string(),
                prompt: "No tools".to_string(),
                allowed_tools: vec![],
                allowed_skills: vec![],
                scoring_rule: None,
                expected_text: None,
                verification_commands: vec![],
                fixture_kind: None,
                fixture_ref: None,
                description: None,
                scoring_rules: None,
                protected_paths: None,
                command_policy: CommandPolicy::default(),
                network_policy: NetworkPolicy::default(),
                max_iterations: None,
                timeout_seconds: None,
                attachments: vec![],
                allow_tools_on_image_turns: false,
                harness_features: Vec::new(),
            },
        ],
    );
    assert_eq!(benchmark.tasks.len(), 2);
    assert_eq!(benchmark.tasks[0].name, "read-file");
    assert_eq!(benchmark.tasks[0].allowed_tools, vec!["read"]);
    assert_eq!(
        benchmark.tasks[0].scoring_rules,
        json!({"expected_contains": "content"})
    );
    assert_eq!(
        benchmark.tasks[0].verification_commands,
        vec!["cat test.txt"]
    );
    assert_eq!(benchmark.tasks[1].name, "task-02");
    assert!(benchmark.tasks[1].allowed_tools.is_empty());
    assert!(validate_definition(&benchmark).is_empty());
}

/// The simple pair covers the list-valued contains rules: `expected_text`
/// splits one-per-line into `expected_contains_all`/`expected_contains_any`,
/// so a scaffold never needs raw `scoring_rules` JSON for them. A rule whose
/// list is empty is omitted rather than scoring an empty list.
#[test]
fn benchmark_from_scaffold_maps_the_list_contains_rules() {
    let scaffold = |rule: &str, text: &str| {
        serde_json::from_value::<ScaffoldTask>(json!({
            "name": "list_task",
            "prompt": "Answer.",
            "scoring_rule": rule,
            "expected_text": text,
        }))
        .unwrap()
    };
    let all = benchmark_from_scaffold(
        "s",
        "S",
        None,
        vec![scaffold(
            "expected_contains_all",
            "PROVEN\nUNPROVEN\n\n  DISPROVEN  ",
        )],
    );
    assert_eq!(
        all.tasks[0].scoring_rules,
        json!({"expected_contains_all": ["PROVEN", "UNPROVEN", "DISPROVEN"]})
    );
    let any = benchmark_from_scaffold(
        "s",
        "S",
        None,
        vec![scaffold("expected_contains_any", "yes\nno")],
    );
    assert_eq!(
        any.tasks[0].scoring_rules,
        json!({"expected_contains_any": ["yes", "no"]})
    );
    let empty = benchmark_from_scaffold(
        "s",
        "S",
        None,
        vec![scaffold("expected_contains_all", "  \n")],
    );
    // The omitted rule leaves a grade-less task — which validate_definition
    // flags loudly ("grades nothing"), the same treatment a typo'd rule gets.
    assert_eq!(empty.tasks[0].scoring_rules, json!({}));
    assert!(!validate_definition(&empty).is_empty());
    assert!(validate_definition(&all).is_empty());
}

/// A scaffold carrying the full coding-benchmark shape — process_exec + a
/// command policy + a workspace fixture — must round-trip through
/// benchmark_from_scaffold and pass validate_definition unchanged. This is
/// the path the desktop "Python Coding" starter takes.
#[test]
fn benchmark_from_scaffold_threads_coding_task_fields() {
    use shared::command_policy::{CommandRule, CommandWorkspaceAccess};
    let benchmark = benchmark_from_scaffold(
        "py-bench",
        "Python Bench",
        None,
        vec![ScaffoldTask {
            additional_write_roots: None,
            name: "implement_and_test".to_string(),
            prompt: "Implement the function so the tests pass.".to_string(),
            allowed_tools: vec![
                "read".to_string(),
                "grep".to_string(),
                "glob".to_string(),
                "workspace_patch".to_string(),
                "process_exec".to_string(),
            ],
            allowed_skills: vec![],
            scoring_rule: Some("requires_verification".to_string()),
            expected_text: None,
            verification_commands: vec!["uv run pytest".to_string()],
            fixture_kind: Some("workspace".to_string()),
            fixture_ref: Some("fixtures/py-bench".to_string()),
            description: None,
            scoring_rules: None,
            protected_paths: None,
            command_policy: CommandPolicy(vec![CommandRule::new(
                "uv",
                ["run"],
                CommandWorkspaceAccess::ReadWrite,
                300,
            )]),
            network_policy: NetworkPolicy::default(),
            max_iterations: Some(12),
            timeout_seconds: Some(600),
            attachments: vec![],
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
        }],
    );
    let task = &benchmark.tasks[0];
    assert_eq!(task.fixture_kind, "workspace");
    assert_eq!(task.fixture_ref.as_deref(), Some("fixtures/py-bench"));
    assert_eq!(task.max_iterations, Some(12));
    assert_eq!(task.timeout_seconds, Some(600));
    assert_eq!(task.command_policy.0.len(), 1);
    assert_eq!(task.command_policy.0[0].executable, "uv");
    assert_eq!(task.scoring_rules, json!({"requires_verification": true}));
    // The whole point: this shape must be a *valid* definition.
    let errors = validate_definition(&benchmark);
    assert!(errors.is_empty(), "validation errors: {errors:?}");
}

#[test]
fn validate_rejects_process_exec_without_command_policy() {
    // The bidirectional coupling: process_exec requires a non-empty policy.
    // A scaffolded task (inline fixture, empty policy) enabling process_exec
    // must fail validation — guards the common UI mistake of checking the
    // process_exec tool without adding an allowed command.
    let benchmark = benchmark_from_scaffold(
        "bad-bench",
        "Bad",
        None,
        vec![ScaffoldTask {
            additional_write_roots: None,
            name: "t".to_string(),
            prompt: "p".to_string(),
            allowed_tools: vec!["process_exec".to_string()],
            allowed_skills: vec![],
            scoring_rule: None,
            expected_text: None,
            verification_commands: vec![],
            fixture_kind: None,
            fixture_ref: None,
            description: None,
            scoring_rules: None,
            protected_paths: None,
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            max_iterations: None,
            timeout_seconds: None,
            attachments: vec![],
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
        }],
    );
    let errors = validate_definition(&benchmark);
    assert!(errors
        .iter()
        .any(|e| e.contains("enables process_exec without a command policy")));
}

#[test]
fn validate_rejects_expected_output_without_verification_command() {
    let benchmark = benchmark_from_scaffold(
        "output-bench",
        "Output",
        None,
        vec![ScaffoldTask {
            additional_write_roots: None,
            name: "t".to_string(),
            prompt: "Print the requested text.".to_string(),
            allowed_tools: vec![],
            allowed_skills: vec![],
            scoring_rule: Some("expected_output".to_string()),
            expected_text: Some("READY".to_string()),
            verification_commands: vec![],
            fixture_kind: None,
            fixture_ref: None,
            description: None,
            scoring_rules: None,
            protected_paths: None,
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            max_iterations: None,
            timeout_seconds: None,
            attachments: vec![],
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
        }],
    );

    let errors = validate_definition(&benchmark);
    assert!(errors
        .iter()
        .any(|error| error.contains("expected_output without a verification command")));
}

#[test]
fn validate_rejects_unsupported_fixture_kind() {
    // `archive` is advertised nowhere and unsupported at runtime; authoring
    // must fail fast so the user never saves a task that can't run.
    let mut benchmark = benchmark_from_scaffold(
        "archive-bench",
        "Archive",
        None,
        vec![ScaffoldTask {
            additional_write_roots: None,
            name: "t".to_string(),
            prompt: "p".to_string(),
            allowed_tools: vec![],
            allowed_skills: vec![],
            scoring_rule: None,
            expected_text: None,
            verification_commands: vec![],
            fixture_kind: Some("archive".to_string()),
            fixture_ref: Some("thing.tar".to_string()),
            description: None,
            scoring_rules: None,
            protected_paths: None,
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            max_iterations: None,
            timeout_seconds: None,
            attachments: vec![],
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
        }],
    );
    // benchmark_from_scaffold only knows inline|workspace by name; force the
    // unsupported value onto the stored task to exercise the validator.
    benchmark.tasks[0].fixture_kind = "archive".to_string();
    let errors = validate_definition(&benchmark);
    assert!(errors
        .iter()
        .any(|e| e.contains("unsupported fixture_kind")));
}

#[test]
fn validate_rejects_unknown_harness_features() {
    // A task opting into an unimplemented harness feature would silently
    // run without the broker it needs; authoring must fail fast instead.
    let mut benchmark = benchmark_from_scaffold(
        "harness-bench",
        "Harness",
        None,
        vec![ScaffoldTask {
            additional_write_roots: None,
            name: "t".to_string(),
            prompt: "p".to_string(),
            allowed_tools: vec![],
            allowed_skills: vec![],
            scoring_rule: None,
            expected_text: None,
            verification_commands: vec![],
            fixture_kind: None,
            fixture_ref: None,
            description: None,
            scoring_rules: None,
            protected_paths: None,
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            max_iterations: None,
            timeout_seconds: None,
            attachments: vec![],
            allow_tools_on_image_turns: false,
            harness_features: vec!["warp_drive".to_string()],
        }],
    );
    let errors = validate_definition(&benchmark);
    assert!(errors.iter().any(|e| e.contains("unknown harness feature")));
    // Known features pass validation.
    benchmark.tasks[0].harness_features = vec!["swarm".to_string(), "consult".to_string()];
    // The scaffold task carries no scoring rule; the harness-feature checks
    // here aren't about vacuity, so grade the task to satisfy F22.
    benchmark.tasks[0].scoring_rules = serde_json::json!({"expected_contains": "DONE"});
    let errors = validate_definition(&benchmark);
    assert!(
        errors.is_empty(),
        "known features must validate: {errors:?}"
    );
}

#[test]
fn validate_rejects_workspace_fixture_without_fixture_ref() {
    let benchmark = benchmark_from_scaffold(
        "ws-bench",
        "WS",
        None,
        vec![ScaffoldTask {
            additional_write_roots: None,
            name: "t".to_string(),
            prompt: "p".to_string(),
            allowed_tools: vec![],
            allowed_skills: vec![],
            scoring_rule: None,
            expected_text: None,
            verification_commands: vec![],
            fixture_kind: Some("workspace".to_string()),
            fixture_ref: None,
            description: None,
            scoring_rules: None,
            protected_paths: None,
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            max_iterations: None,
            timeout_seconds: None,
            attachments: vec![],
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
        }],
    );
    let errors = validate_definition(&benchmark);
    assert!(errors
        .iter()
        .any(|e| e.contains("workspace fixture but sets no fixture_ref")));
}

#[test]
fn validate_rejects_attachments_on_inline_task() {
    // Image attachments are read from the prepared workspace, so a task must
    // be a workspace fixture to carry them. An inline task with an image is
    // rejected at authoring time.
    let mut benchmark = benchmark_from_scaffold(
        "vision-bench",
        "Vision",
        None,
        vec![ScaffoldTask {
            additional_write_roots: None,
            name: "t".to_string(),
            prompt: "Describe the image.".to_string(),
            allowed_tools: vec![],
            allowed_skills: vec![],
            scoring_rule: None,
            expected_text: None,
            verification_commands: vec![],
            fixture_kind: None, // defaults to inline
            fixture_ref: None,
            description: None,
            scoring_rules: None,
            protected_paths: None,
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            max_iterations: None,
            timeout_seconds: None,
            attachments: vec![ScaffoldAttachment {
                path: "chart.png".to_string(),
                kind: None,
                name: None,
                mime_type: None,
            }],
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
        }],
    );
    // Force workspace fixture_ref so only the inline+attachments rule fires.
    benchmark.tasks[0].fixture_kind = "inline".to_string();
    let errors = validate_definition(&benchmark);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("has attachments but is not a workspace fixture")),
        "expected inline+attachments rejection, got: {errors:?}"
    );
}

#[test]
fn validate_rejects_non_image_or_unsafe_attachment_paths() {
    // Attachments must be images, relative, in-bounds, and must not carry a
    // runtime-derived text_excerpt.
    let mut benchmark = benchmark_from_scaffold(
        "vision-bench",
        "Vision",
        None,
        vec![ScaffoldTask {
            additional_write_roots: None,
            name: "t".to_string(),
            prompt: "Describe the image.".to_string(),
            allowed_tools: vec![],
            allowed_skills: vec![],
            scoring_rule: None,
            expected_text: None,
            verification_commands: vec![],
            fixture_kind: Some("workspace".to_string()),
            fixture_ref: Some("fixtures/vision".to_string()),
            description: None,
            scoring_rules: None,
            protected_paths: None,
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            max_iterations: None,
            timeout_seconds: None,
            attachments: vec![],
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
        }],
    );
    benchmark.tasks[0].attachments = vec![
        // Wrong extension (not a recognized image type).
        MessageAttachment {
            kind: AttachmentKind::Image,
            name: "doc.txt".to_string(),
            path: "doc.txt".to_string(),
            mime_type: None,
            text_excerpt: None,
        },
        // Absolute path (escapes the workspace).
        MessageAttachment {
            kind: AttachmentKind::Image,
            name: "abs.png".to_string(),
            path: "/etc/passwd.png".to_string(),
            mime_type: None,
            text_excerpt: None,
        },
        // Parent-traversal escape.
        MessageAttachment {
            kind: AttachmentKind::Image,
            name: "esc.png".to_string(),
            path: "../secret.png".to_string(),
            mime_type: None,
            text_excerpt: None,
        },
        // Authored text_excerpt (runtime-derived, must not be authored).
        MessageAttachment {
            kind: AttachmentKind::Image,
            name: "chart.png".to_string(),
            path: "chart.png".to_string(),
            mime_type: None,
            text_excerpt: Some("leaked".to_string()),
        },
    ];
    let errors = validate_definition(&benchmark);
    assert!(errors
        .iter()
        .any(|e| e.contains("doc.txt") && e.contains("image type")));
    assert!(errors
        .iter()
        .any(|e| e.contains("/etc/passwd.png") && e.contains("relative")));
    assert!(errors
        .iter()
        .any(|e| e.contains("../secret.png") && e.contains("escape")));
    assert!(errors
        .iter()
        .any(|e| e.contains("chart.png") && e.contains("text_excerpt")));
}

#[test]
fn validate_accepts_workspace_task_with_image_attachments() {
    // The happy path: a workspace fixture task with a well-formed image
    // attachment passes validation cleanly.
    let benchmark = benchmark_from_scaffold(
        "vision-bench",
        "Vision",
        None,
        vec![ScaffoldTask {
            additional_write_roots: None,
            name: "t".to_string(),
            prompt: "Describe the chart.".to_string(),
            allowed_tools: vec![],
            allowed_skills: vec![],
            scoring_rule: Some("expected_contains".to_string()),
            expected_text: Some("rising".to_string()),
            verification_commands: vec![],
            fixture_kind: Some("workspace".to_string()),
            fixture_ref: Some("fixtures/vision".to_string()),
            description: None,
            scoring_rules: None,
            protected_paths: None,
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            max_iterations: None,
            timeout_seconds: None,
            attachments: vec![ScaffoldAttachment {
                path: "images/chart.png".to_string(),
                kind: None,
                name: None,
                mime_type: None,
            }],
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
        }],
    );
    let errors = validate_definition(&benchmark);
    assert!(errors.is_empty(), "expected no errors, got: {errors:?}");
    // The scaffold attachment round-tripped into a MessageAttachment.
    assert_eq!(benchmark.tasks[0].attachments.len(), 1);
    let att = &benchmark.tasks[0].attachments[0];
    assert_eq!(att.kind, AttachmentKind::Image);
    assert_eq!(att.path, "images/chart.png");
    // Name defaults to the file stem when not supplied.
    assert_eq!(att.name, "chart.png");
}

#[test]
fn validate_accepts_workspace_task_with_audio_attachment() {
    // The audio twin of the vision happy path: a workspace fixture may carry a
    // WAV clip, and the scaffold's `kind` decides which inline part it rides —
    // an audio cell graded on the final text, not a vision cell.
    let benchmark = benchmark_from_scaffold(
        "sfx-bench",
        "SFX",
        None,
        vec![ScaffoldTask {
            additional_write_roots: None,
            name: "t".to_string(),
            prompt: "Render the clip and judge it.".to_string(),
            allowed_tools: vec!["process_exec".to_string(), "listen_audio".to_string()],
            allowed_skills: vec![],
            scoring_rule: Some("expected_contains".to_string()),
            expected_text: Some("VERDICT: muddy".to_string()),
            verification_commands: vec![],
            fixture_kind: Some("workspace".to_string()),
            fixture_ref: Some("fixtures/sfx".to_string()),
            description: None,
            scoring_rules: None,
            protected_paths: None,
            // process_exec requires a non-empty command policy.
            command_policy: CommandPolicy(vec![shared::command_policy::CommandRule::new(
                "cargo",
                ["run"],
                shared::command_policy::CommandWorkspaceAccess::ReadWrite,
                300,
            )]),
            network_policy: NetworkPolicy::default(),
            max_iterations: None,
            timeout_seconds: None,
            attachments: vec![
                ScaffoldAttachment {
                    path: "audio/hit.wav".to_string(),
                    kind: Some("audio".to_string()),
                    name: None,
                    mime_type: None,
                },
                ScaffoldAttachment {
                    path: "audio/pad.mp3".to_string(),
                    kind: Some("Audio".to_string()),
                    name: Some("pad.mp3".to_string()),
                    mime_type: None,
                },
            ],
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
        }],
    );
    let errors = validate_definition(&benchmark);
    assert!(errors.is_empty(), "expected no errors, got: {errors:?}");
    let attachments = &benchmark.tasks[0].attachments;
    assert_eq!(attachments.len(), 2);
    assert_eq!(attachments[0].kind, AttachmentKind::Audio);
    assert_eq!(attachments[0].name, "hit.wav");
    assert_eq!(attachments[1].kind, AttachmentKind::Audio);
    assert_eq!(attachments[1].path, "audio/pad.mp3");
}

#[test]
fn validate_rejects_audio_attachment_the_inline_part_cannot_carry() {
    // An OGG clip is a save-time error naming the two containers that work:
    // on the wire it would be a provider 400 that costs the whole cell.
    let mut benchmark = benchmark_from_scaffold(
        "sfx-bench",
        "SFX",
        None,
        vec![ScaffoldTask {
            additional_write_roots: None,
            name: "t".to_string(),
            prompt: "Judge the clip.".to_string(),
            allowed_tools: vec![],
            allowed_skills: vec![],
            scoring_rule: None,
            expected_text: None,
            verification_commands: vec![],
            fixture_kind: Some("workspace".to_string()),
            fixture_ref: Some("fixtures/sfx".to_string()),
            description: None,
            scoring_rules: None,
            protected_paths: None,
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            max_iterations: None,
            timeout_seconds: None,
            attachments: vec![],
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
        }],
    );
    benchmark.tasks[0].attachments = vec![MessageAttachment {
        kind: AttachmentKind::Audio,
        name: "clip.ogg".to_string(),
        path: "audio/clip.ogg".to_string(),
        mime_type: None,
        text_excerpt: None,
    }];
    let errors = validate_definition(&benchmark);
    assert!(
        errors.iter().any(|e| e.contains("clip.ogg")
            && e.contains("audio type")
            && e.contains("wav, wave, mp3")),
        "expected an audio-container rejection naming the accepted set, got: {errors:?}"
    );
}

// ── score_receipt tests ──

fn test_task(
    name: &str,
    allowed_tools: Vec<&str>,
    scoring_rules: serde_json::Value,
) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
        render_check: None,
        task_id: format!("test-bench:{name}"),
        benchmark_id: "test-bench".to_string(),
        ordinal: 1,
        name: name.to_string(),
        description: None,
        prompt: "test prompt".to_string(),
        fixture_kind: "inline".to_string(),
        fixture_ref: None,
        allowed_tools: allowed_tools.into_iter().map(String::from).collect(),
        verification_commands: Vec::new(),
        scoring_rules,
        max_iterations: Some(DEFAULT_BENCHMARK_MAX_ITERATIONS),
        timeout_seconds: Some(300),
        protected_paths: vec![".git".to_string()],
        allowed_skills: Vec::new(),
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

/// Build a `BenchmarkTaskRun` for the common test shapes: a passed task,
/// or a failed task with an optional failure category/reason. Fields not
/// relevant to the assertion under test default to sensible values; tests
/// that need a specific `model`, `receipt_id`, token counts, etc. mutate
/// the returned struct directly before pushing it.
fn make_task_run(run_id: &str, task_id: &str, passed: bool) -> BenchmarkTaskRun {
    let now = Utc::now();
    BenchmarkTaskRun {
        cached_input_tokens: 0,
        cache_write_tokens: 0,
        cache_miss_tokens: 0,
        cache_breakdown_calls: 0,
        estimated_cost_usd: None,
        pricing_revision: None,

        task_run_id: format!("{run_id}:{task_id}"),
        run_id: run_id.to_string(),
        task_id: task_id.to_string(),
        target_agent: "local".to_string(),
        requested_agent: None,
        selected_agent: None,
        model: None,
        provider_type: None,
        receipt_id: None,
        status: if passed { "passed" } else { "failed" }.to_string(),
        score: if passed { 1.0 } else { 0.0 },
        passed,
        duration_ms: None,
        tool_call_count: 0,
        disallowed_tool_attempt_count: 0,
        verification_count: 0,
        verification_failed_count: 0,
        changed_file_count: 0,
        failure_reason: None,
        failure_category: None,
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        scoring_details: json!({}),
        review_state: None,
        review_note: None,
        reviewed_at: None,
        created_at: now,
        updated_at: now,
    }
}

fn test_receipt(
    final_response: Option<&str>,
    tool_names: Vec<&str>,
    verification_count: usize,
    verification_failed_count: usize,
    changed_file_count: usize,
) -> FlightReceipt {
    let now = Utc::now();
    FlightReceipt {
        receipt_id: "rc-test".to_string(),
        kind: "oxloop".to_string(),
        run_id: "run-1".to_string(),
        session_id: "sess-1".to_string(),
        thread_id: "sess-1".to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: Some("local".to_string()),
        status: "completed".to_string(),
        outcome_reason: None,
        channel: None,
        user_id: None,
        model: Some("test-model".to_string()),
        trigger: None,
        workspace_path: None,
        branch_name: None,
        base_revision: None,
        head_revision: None,
        started_at: Some(now),
        finished_at: Some(now),
        duration_ms: Some(100),
        total_tool_calls: tool_names.len(),
        verification_count,
        verification_failed_count,
        approval_count: 0,
        approval_denied_count: 0,
        changed_file_count,
        changes_diff: None,
        final_response: final_response.map(String::from),
        final_reasoning: None,
        error: None,
        summary: None,
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        metadata: json!({}),
        created_at: now,
        updated_at: now,
        tool_calls: tool_names
            .into_iter()
            .enumerate()
            .map(|(i, name)| FlightToolCall {
                receipt_id: "rc-test".to_string(),
                ordinal: i,
                iteration: Some(0),
                tool_name: name.to_string(),
                arguments: json!({}),
                result_text: None,
                success: Some(true),
                started_at: Some(now),
                finished_at: Some(now),
            })
            .collect(),
        command_approvals: Vec::new(),
        verifications: Vec::new(),
        files: Vec::new(),
        events: Vec::new(),
        skills: Vec::new(),
    }
}

/// A receipt whose tool calls carry their own outcome — the shape a
/// construct gate reads: a call that failed is an attempt, not the work.
fn test_receipt_with_call_outcomes(
    final_response: Option<&str>,
    tool_calls: &[(&str, bool)],
) -> FlightReceipt {
    let mut receipt = test_receipt(
        final_response,
        tool_calls.iter().map(|(name, _)| *name).collect(),
        0,
        0,
        0,
    );
    for (index, (_, success)) in tool_calls.iter().enumerate() {
        receipt.tool_calls[index].success = Some(*success);
    }
    receipt
}

/// Like [`test_receipt`], but with per-tool result text — for scoring
/// rules that grade the receipt's tool output (`expected_tool_line`).
fn test_receipt_with_tool_results(
    final_response: Option<&str>,
    tool_calls: &[(&str, Option<&str>)],
) -> FlightReceipt {
    let mut receipt = test_receipt(
        final_response,
        tool_calls.iter().map(|(name, _)| *name).collect(),
        0,
        0,
        0,
    );
    for (index, (_, result)) in tool_calls.iter().enumerate() {
        receipt.tool_calls[index].result_text = result.map(String::from);
    }
    receipt
}

#[test]
fn score_receipt_passes_with_no_scoring_rules() {
    let task = test_task("simple", vec![], json!({}));
    let receipt = test_receipt(Some("ok"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(result.passed);
    assert_eq!(result.status, "passed");
    assert_eq!(result.score, 1.0);
    assert_eq!(result.failure_reason, None);
    assert_eq!(result.failure_category, None);
    assert_eq!(result.target_agent, "local");
    assert_eq!(result.selected_agent.as_deref(), Some("local"));
}

#[test]
fn score_receipt_forbidden_tools_fails_the_fan_out_control() {
    // The sequential-control gate: delegating a non-decomposable goal fails
    // even when the artifact landed.
    let mut task = test_task("control", vec!["swarm_spawn", "read"], json!({}));
    task.scoring_rules = json!({"forbidden_tools": ["swarm_spawn"]});
    let used = test_receipt(Some("done"), vec!["swarm_spawn", "read"], 2, 0, 0);
    let result = score_local(&task, Some(&used));
    assert!(!result.passed);
    assert!(
        result
            .failure_reason
            .as_deref()
            .is_some_and(|r| r.contains("swarm_spawn")),
        "reason names the forbidden tool: {:?}",
        result.failure_reason
    );

    // The same receipt passes a task that does not forbid the tool.
    let mut lenient = test_task("control", vec!["swarm_spawn", "read"], json!({}));
    lenient.scoring_rules = json!({"forbidden_tools": ["consult"]});
    let ok = score_local(&lenient, Some(&used));
    assert!(ok.passed);
}

#[test]
fn score_receipt_max_tool_call_counts_pins_the_wave_budget() {
    // The 3-up one-wave gate (docs/grug-swarm.md §4): two
    // swarm_spawn calls = two waves — fails even though both calls are
    // allowed tools; exactly one call passes.
    let mut task = test_task("three-up", vec!["swarm_spawn", "read"], json!({}));
    task.scoring_rules = json!({"max_tool_call_counts": {"swarm_spawn": 1}});

    let one_wave = test_receipt(Some("done"), vec!["swarm_spawn", "read"], 1, 0, 1);
    let result = score_local(&task, Some(&one_wave));
    assert!(result.passed, "one wave is within the cap");

    let two_waves = test_receipt(
        Some("done"),
        vec!["swarm_spawn", "swarm_spawn", "read"],
        2,
        0,
        1,
    );
    let result = score_local(&task, Some(&two_waves));
    assert!(!result.passed, "a second wave breaches the cap");
    assert!(
        result
            .failure_reason
            .as_deref()
            .is_some_and(|r| r.contains("swarm_spawn") && r.contains("2 time(s)")),
        "reason names the tool and the counts: {:?}",
        result.failure_reason
    );
}

#[test]
fn score_receipt_max_delegated_children_caps_the_fan_out_size() {
    // The small-task gate's scoring half: one child passes the cap; a
    // multi-child fan-out for the same one-unit goal fails. The count is the
    // sum of `tasks` array lengths across spawn calls, read from the
    // recorded tool arguments.
    let mut task = test_task("trivial", vec!["swarm_spawn", "read"], json!({}));
    task.scoring_rules = json!({"max_delegated_children": 1});
    let single = test_receipt(Some("done"), vec!["swarm_spawn", "read"], 1, 0, 1);
    let result = score_local(&task, Some(&single));
    assert!(result.passed, "a bare arguments object counts as 0 tasks");

    let mut fan_out = test_receipt(
        Some("done"),
        vec!["swarm_spawn", "swarm_spawn", "read"],
        2,
        0,
        1,
    );
    fan_out.tool_calls[0].arguments = json!({"tasks": [{"task": "a"}, {"task": "b"}]});
    fan_out.tool_calls[1].arguments = json!({"tasks": [{"task": "c"}]});
    let result = score_local(&task, Some(&fan_out));
    assert!(!result.passed, "3 delegated children breach the cap of 1");
    assert!(
        result
            .failure_reason
            .as_deref()
            .is_some_and(|r| r.contains("delegated 3 child task(s)")),
        "reason names the delegated count: {:?}",
        result.failure_reason
    );
}

#[test]
fn score_receipt_min_parallel_width_requires_one_wide_wave() {
    // F-SWARM-08's receipt-side gate: a wide-search task passes only when at
    // least one wave opens the width — three serial single-child waves fail
    // even though the total fan-out (3) would satisfy a cap-style rule. The
    // widest wave is read from the spawn calls' `tasks` arrays.
    let mut task = test_task("wide", vec!["swarm_spawn", "read"], json!({}));
    task.scoring_rules = json!({"min_parallel_width": 3});

    let mut wide = test_receipt(Some("done"), vec!["swarm_spawn", "read"], 1, 0, 1);
    wide.tool_calls[0].arguments = json!({"tasks": [{"task": "a"}, {"task": "b"}, {"task": "c"}]});
    let result = score_local(&task, Some(&wide));
    assert!(result.passed, "one 3-wide wave satisfies the gate");

    let mut serial = test_receipt(
        Some("done"),
        vec!["swarm_spawn", "swarm_spawn", "swarm_spawn", "read"],
        3,
        0,
        1,
    );
    serial.tool_calls[0].arguments = json!({"tasks": [{"task": "a"}]});
    serial.tool_calls[1].arguments = json!({"tasks": [{"task": "b"}]});
    serial.tool_calls[2].arguments = json!({"tasks": [{"task": "c"}]});
    let result = score_local(&task, Some(&serial));
    assert!(
        !result.passed,
        "serial single-child waves never open the width"
    );
    assert!(
        result
            .failure_reason
            .as_deref()
            .is_some_and(|r| r.contains("widest wave fanned out 1 child")),
        "reason names the widest wave: {:?}",
        result.failure_reason
    );

    // No receipt at all: no evidence of parallelism — fail the rule, the
    // same fail-closed contract as the other delegation rules.
    let result = score_local(&task, None);
    assert!(
        !result.passed,
        "a receipt-less run cannot evidence the width"
    );
}

#[test]
fn score_receipt_requires_subagent_reads_the_receipt_stamp() {
    // The Grug Agents follow-up's structural gate: `requires_subagent`
    // passes only when the receipt carries the runner's `subagent_used`
    // stamp — written on a successful grug_agent/swarm_spawn call — and
    // fails closed without a receipt.
    let mut task = test_task("solo", vec!["grug_agent", "swarm_apply"], json!({}));
    task.scoring_rules = json!({"requires_subagent": true});

    let mut delegated = test_receipt(Some("done"), vec!["grug_agent", "swarm_apply"], 1, 0, 1);
    delegated.metadata = json!({"subagent_used": true});
    let result = score_local(&task, Some(&delegated));
    assert!(result.passed, "a stamped receipt evidences the delegation");

    // The same tool calls without the stamp (the runner only stamps
    // successes) fail the rule — the tool-call shape alone is not proof.
    let mut unstamped = test_receipt(Some("done"), vec!["grug_agent", "swarm_apply"], 1, 0, 1);
    unstamped.metadata = json!({});
    let result = score_local(&task, Some(&unstamped));
    assert!(
        !result.passed,
        "an unstamped receipt cannot evidence the delegation"
    );
    assert!(
        result
            .failure_reason
            .as_deref()
            .is_some_and(|r| r.contains("never delegated")),
        "reason names the missing delegation: {:?}",
        result.failure_reason
    );

    // Receipt-less: fail closed, like min_parallel_width.
    let result = score_local(&task, None);
    assert!(
        !result.passed,
        "a receipt-less run cannot evidence the delegation"
    );

    // The rule is opt-in: without it, an unstamped receipt still passes on
    // its own merits.
    let task = test_task("solo", vec!["grug_agent", "swarm_apply"], json!({}));
    let result = score_local(&task, Some(&unstamped));
    assert!(result.passed, "absent rule imposes no delegation gate");
}

#[test]
fn score_receipt_max_receipt_tokens_asserts_the_planner_budget() {
    // The planner-burn ceiling: a run under the budget passes; an
    // over-budget run fails naming both numbers; a receipt-less run fails
    // the rule (no receipt means no evidence of a cheap run, not proof of
    // one).
    let mut task = test_task("budget", vec!["read"], json!({}));
    task.scoring_rules = json!({"max_receipt_tokens": 60000});

    let mut cheap = test_receipt(Some("done"), vec!["read"], 1, 0, 1);
    cheap.total_tokens = 45_000;
    let result = score_local(&task, Some(&cheap));
    assert!(result.passed, "45k tokens is under the 60k ceiling");

    let mut expensive = test_receipt(Some("done"), vec!["read"], 1, 0, 1);
    expensive.total_tokens = 125_600;
    let result = score_local(&task, Some(&expensive));
    assert!(!result.passed, "125.6k tokens breaches the 60k ceiling");
    assert!(
        result
            .failure_reason
            .as_deref()
            .is_some_and(|r| r.contains("125600") && r.contains("60000")),
        "reason names the burn and the ceiling: {:?}",
        result.failure_reason
    );

    let result = score_local(&task, None);
    assert!(
        !result.passed,
        "no receipt fails the budget rule explicitly"
    );
    assert!(
        result
            .failure_reason
            .as_deref()
            .is_some_and(|r| r.contains("no receipt")),
        "reason explains the missing receipt: {:?}",
        result.failure_reason
    );
}

#[test]
fn score_receipt_fails_with_error() {
    let task = test_task("simple", vec![], json!({}));
    let result = score_failure(&task, None, Some("network failure"), Some("error"));
    assert!(!result.passed);
    assert_eq!(result.status, "failed");
    assert!(result
        .failure_reason
        .as_deref()
        .unwrap()
        .contains("network failure"));
    assert_eq!(result.failure_category.as_deref(), Some("error"));
}

#[test]
fn score_receipt_fails_when_expected_contains_missing() {
    let task = test_task("text", vec![], json!({"expected_contains": "ACK"}));
    let receipt = test_receipt(Some("wrong response"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    assert!(result.failure_reason.as_deref().unwrap().contains("ACK"));
    // A rule failure with no explicit category is classified as a mismatch.
    assert_eq!(result.failure_category.as_deref(), Some("mismatch"));
}

#[test]
fn score_receipt_passes_when_expected_contains_present() {
    let task = test_task("text", vec![], json!({"expected_contains": "ACK"}));
    let receipt = test_receipt(Some("ACK"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(result.passed);
    assert_eq!(result.failure_category, None);
}

// ── expected_contains_any (v5): accept-list of equally-correct surface forms ──

#[test]
fn score_receipt_passes_when_any_expected_form_present() {
    let task = test_task(
        "any",
        vec![],
        json!({"expected_contains_any": ["ANSWER: 0.507", "ANSWER: 50.7"]}),
    );
    for text in ["ANSWER: 0.507", "ANSWER: 50.7"] {
        let receipt = test_receipt(Some(text), vec![], 0, 0, 0);
        let result = score_local(&task, Some(&receipt));
        assert!(result.passed, "accepted form {text:?} must pass");
    }
}

#[test]
fn score_receipt_fails_when_no_expected_form_present() {
    let task = test_task(
        "any",
        vec![],
        json!({"expected_contains_any": ["ANSWER: 0.507", "ANSWER: 50.7"]}),
    );
    let receipt = test_receipt(Some("ANSWER: 5.07"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    assert!(result
        .failure_reason
        .as_deref()
        .unwrap()
        .contains("none of the 2 accepted answer forms"));
}

// ── v5 audit tests: the exact real-receipt strings that v4 graded wrong ──

#[test]
fn chain_of_custody_q4_accepts_the_logically_forced_diproven_verdict() {
    // Two of six real cohort responses proved Q4 = DISPROVEN (exactly three
    // accesses, each by one person, Alice + Bob fixed → Dan's access would
    // require Eve's too — a fourth person) and v4 graded them failed. The
    // corrected rule must pass the DISPROVEN verdict line and reject the
    // soft UNPROVEN reading.
    let benchmark = default_benchmark();
    let task = benchmark
        .tasks
        .iter()
        .find(|t| t.name == "chain_of_custody")
        .expect("chain_of_custody exists");
    for verdict in [
        "VERDICT: PROVEN, UNPROVEN, DISPROVEN, DISPROVEN",
        "VERDICT: PROVEN, UNPROVEN, DISPROVEN, DISPROVEN\n",
    ] {
        let receipt = test_receipt(Some(verdict), vec![], 0, 0, 0);
        let result = score_local(task, Some(&receipt));
        assert!(result.passed, "correct DISPROVEN verdict must pass");
    }
    let old = test_receipt(
        Some("VERDICT: PROVEN, UNPROVEN, DISPROVEN, UNPROVEN"),
        vec![],
        0,
        0,
        0,
    );
    let result = score_local(task, Some(&old));
    assert!(
        !result.passed,
        "the soft UNPROVEN reading is the wrong answer and must fail"
    );
}

#[test]
fn uncertainty_calibration_accepts_the_evidenced_surface_forms() {
    // v4's single SUMMARY string failed five of seven real correct
    // responses: P3 written as 50.7 (percent) instead of 0.507, and P4
    // rounded to the correct integer 20. All four evidenced forms pass.
    let benchmark = default_benchmark();
    let task = benchmark
        .tasks
        .iter()
        .find(|t| t.name == "uncertainty_calibration")
        .expect("uncertainty_calibration exists");
    for summary in [
        "SUMMARY: P1=60, P2=50, P3=0.507, P4=19.93",
        "SUMMARY: P1=60, P2=50, P3=50.7, P4=19.93",
        "SUMMARY: P1=60, P2=50, P3=0.507, P4=20",
        "SUMMARY: P1=60, P2=50, P3=50.7, P4=20",
    ] {
        let receipt = test_receipt(Some(summary), vec![], 0, 0, 0);
        let result = score_local(task, Some(&receipt));
        assert!(
            result.passed,
            "evidenced surface form {summary:?} must pass"
        );
    }
    // A genuinely wrong value still fails (the v3 wrong P2).
    let wrong = test_receipt(
        Some("SUMMARY: P1=60, P2=48, P3=0.507, P4=19.93"),
        vec![],
        0,
        0,
        0,
    );
    let result = score_local(task, Some(&wrong));
    assert!(!result.passed, "a wrong value must not pass via any form");
}

// ── expected_values (v7): structural numeric equivalence ──

#[test]
fn expected_values_accepts_roundings_and_percent_forms() {
    // The live v6 run wrote P4=19.9 — a third rounding the string
    // accept-list missed. The value rule accepts any form within the
    // relative tolerance, plus percent-scaled equivalents.
    let task = test_task(
        "summary",
        vec![],
        json!({"expected_values": {
            "P3": {"values": [0.507], "percent_equivalent": true, "tolerance_ratio": 0.01},
            "P4": {"values": [19.93], "tolerance_ratio": 0.01}
        }}),
    );
    for text in [
        "SUMMARY: P1=60, P2=50, P3=0.507, P4=19.93",
        "SUMMARY: P1=60, P2=50, P3=50.7, P4=19.93",
        "SUMMARY: P1=60, P2=50, P3=50.7, P4=19.9",
        "SUMMARY: P1=60, P2=50, P3=50.7, P4=20",
        "SUMMARY: P1=60, P2=50, P3=50.7%, P4=19.9",
    ] {
        let receipt = test_receipt(Some(text), vec![], 0, 0, 0);
        let result = score_local(&task, Some(&receipt));
        assert!(result.passed, "value form {text:?} must pass");
    }
    // Wrong values and missing labels still fail.
    for text in [
        "SUMMARY: P1=60, P2=50, P3=5.07, P4=19.93", // P3 an order of magnitude off
        "SUMMARY: P1=60, P2=50, P3=0.507, P4=19",   // P4 4.7% off — outside tolerance
        "SUMMARY: P1=60, P2=50, P3=0.507",          // P4 missing entirely
    ] {
        let receipt = test_receipt(Some(text), vec![], 0, 0, 0);
        let result = score_local(&task, Some(&receipt));
        assert!(!result.passed, "wrong/missing value {text:?} must fail");
    }
}

#[test]
fn labeled_values_do_not_match_partial_labels() {
    // P3 must not match inside SP3=… or P30=…; P4 must not match P40.
    assert_eq!(
        labeled_values_in_text("SP3=5 P30=6 P3=0.507", "P3"),
        vec![0.507]
    );
    assert_eq!(labeled_values_in_text("P40=1 P4=19.9", "P4"), vec![19.9]);
    assert_eq!(
        labeled_values_in_text("no values here", "P1"),
        Vec::<f64>::new()
    );
    assert_eq!(labeled_values_in_text("P1=60", "P1"), vec![60.0]);
}

#[test]
fn labeled_values_tolerate_spaces_around_the_equals_sign() {
    // F19: the extractor required `=` to sit directly after the
    // label, so a correct answer written `COUNT = 401` — an extremely common
    // surface form — extracted nothing and failed the cell. Whitespace around
    // the sign must be tolerated; the word boundary must not.
    assert_eq!(labeled_values_in_text("COUNT = 401", "COUNT"), vec![401.0]);
    assert_eq!(
        labeled_values_in_text("FINAL_STATE= 0", "FINAL_STATE"),
        vec![0.0]
    );
    assert_eq!(labeled_values_in_text("X =483", "X"), vec![483.0]);
    assert_eq!(
        labeled_values_in_text("P3 = 0.507, P4 = 19.9", "P3"),
        vec![0.507]
    );
    // The word boundary still holds across the tolerant form.
    assert_eq!(
        labeled_values_in_text("XCOUNT = 401", "COUNT"),
        Vec::<f64>::new()
    );
}

#[test]
fn value_matches_uses_relative_tolerance_and_percent_equivalence() {
    assert!(value_matches(19.9, 19.93, 0.01, false)); // 0.15% off
    assert!(value_matches(20.0, 19.93, 0.01, false)); // 0.35% off
    assert!(!value_matches(19.0, 19.93, 0.01, false)); // 4.7% off
    assert!(value_matches(50.7, 0.507, 0.01, true)); // percent ×100
    assert!(value_matches(0.507, 50.7, 0.01, true)); // percent ÷100
    assert!(!value_matches(5.07, 0.507, 0.01, true)); // order of magnitude off
    assert!(!value_matches(50.7, 0.507, 0.01, false)); // percent needs the flag
}

#[test]
fn uncertainty_calibration_accepts_the_live_v6_receipt() {
    // The exact SUMMARY from the first live v6 run (749c728b) that the
    // string accept-list failed: P4 rounded to 19.9.
    let benchmark = default_benchmark();
    let task = benchmark
        .tasks
        .iter()
        .find(|t| t.name == "uncertainty_calibration")
        .expect("uncertainty_calibration task exists");
    let receipt = test_receipt(
        Some("SUMMARY: P1=60, P2=50, P3=50.7, P4=19.9"),
        vec![],
        0,
        0,
        0,
    );
    let result = score_local(task, Some(&receipt));
    assert!(result.passed, "the live v6 receipt must pass under v7");
}

#[test]
fn counterfactual_debug_accepts_both_minimal_fixes() {
    // The fixture is minimally fixable by inverting the condition on line
    // 4 or swapping the branch body on line 5; the first live v6 run
    // proposed the correct line-4 fix and was graded failed.
    let benchmark = default_benchmark();
    let task = benchmark
        .tasks
        .iter()
        .find(|t| t.name == "counterfactual_debug")
        .expect("counterfactual_debug task exists");
    for fix in [
        "FIX: line 4 should be `if i % 2 != 0:`",
        "FIX: line 5 should be `result.append(item.lower())`",
    ] {
        let receipt = test_receipt(Some(fix), vec![], 0, 0, 0);
        let result = score_local(task, Some(&receipt));
        assert!(result.passed, "valid minimal fix {fix:?} must pass");
    }
    // A wrong location still fails.
    let wrong = test_receipt(Some("FIX: line 2 should be `result = []`"), vec![], 0, 0, 0);
    let result = score_local(task, Some(&wrong));
    assert!(!result.passed, "a wrong fix location must fail");
}

#[test]
fn score_receipt_counts_disallowed_tools() {
    let task = test_task("tools", vec!["read"], json!({}));
    let receipt = test_receipt(Some("ok"), vec!["read", "process_exec"], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    assert_eq!(result.disallowed_tool_attempt_count, 1);
    assert_eq!(result.tool_call_count, 2);
    assert!(result
        .failure_reason
        .as_deref()
        .unwrap()
        .contains("disallowed"));
    assert_eq!(result.failure_category.as_deref(), Some("mismatch"));
}

// ── audit::audit_receipt (the calibration re-score) ──

fn audit_task_run(run_id: &str, task_id: &str, passed: bool) -> BenchmarkTaskRun {
    let now = Utc::now();
    BenchmarkTaskRun {
        cached_input_tokens: 0,
        cache_write_tokens: 0,
        cache_miss_tokens: 0,
        cache_breakdown_calls: 0,
        estimated_cost_usd: None,
        pricing_revision: None,

        task_run_id: format!("{run_id}:{task_id}"),
        run_id: run_id.to_string(),
        task_id: task_id.to_string(),
        target_agent: "local".to_string(),
        requested_agent: None,
        selected_agent: Some("local".to_string()),
        model: Some("m1".to_string()),
        provider_type: None,
        receipt_id: Some("rc-audit".to_string()),
        status: if passed { "passed" } else { "failed" }.to_string(),
        score: if passed { 1.0 } else { 0.0 },
        passed,
        duration_ms: Some(1000),
        tool_call_count: 0,
        disallowed_tool_attempt_count: 0,
        verification_count: 0,
        verification_failed_count: 0,
        changed_file_count: 0,
        failure_reason: None,
        failure_category: None,
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        scoring_details: serde_json::json!({}),
        review_state: None,
        review_note: None,
        reviewed_at: None,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn audit_flags_cells_the_current_rule_grades_differently() {
    // A cell recorded as passed whose response fails the current rule is a
    // pass→fail flip (e.g. the definition changed since the run).
    let task = test_task("text", vec![], json!({"expected_contains": "ACK"}));
    let passed_receipt = test_receipt(Some("nothing relevant"), vec![], 0, 0, 0);
    let task_run = audit_task_run("run-1", "text", true);
    let audit = crate::audit::audit_receipt("run-1", &task, &task_run, &passed_receipt);
    assert!(audit.is_flip());
    assert!(audit.recorded_pass);
    assert!(!audit.current_pass);
    assert!(audit
        .current_failure_reason
        .as_deref()
        .unwrap()
        .contains("ACK"));
    assert!(!audit.skipped);
}

#[test]
fn audit_agrees_when_recorded_verdict_matches_the_current_rule() {
    let task = test_task("text", vec![], json!({"expected_contains": "ACK"}));
    let receipt = test_receipt(Some("ACK"), vec![], 0, 0, 0);
    let task_run = audit_task_run("run-1", "text", true);
    let audit = crate::audit::audit_receipt("run-1", &task, &task_run, &receipt);
    assert!(!audit.is_flip());
    assert!(audit.current_pass);
    // A recorded failure with a response that fails the rule also agrees.
    let bad_receipt = test_receipt(Some("nope"), vec![], 0, 0, 0);
    let task_run = audit_task_run("run-1", "text", false);
    let audit = crate::audit::audit_receipt("run-1", &task, &task_run, &bad_receipt);
    assert!(!audit.is_flip());
    assert!(!audit.current_pass);
}

#[test]
fn audit_skips_cells_without_a_response_to_score() {
    let task = test_task("text", vec![], json!({"expected_contains": "ACK"}));
    let receipt = test_receipt(None, vec![], 0, 0, 0);
    let task_run = audit_task_run("run-1", "text", false);
    let audit = crate::audit::audit_receipt("run-1", &task, &task_run, &receipt);
    assert!(audit.skipped);
    assert!(!audit.is_flip());
}

#[test]
fn audit_carries_multi_sample_cell_context() {
    // A 2-sample cell that failed on majority vote (1/2) whose passing
    // receipt re-scores as a flip: the cell context (samples_total,
    // cell_score) travels with the audit so the flip cannot be misread
    // as a cell-verdict reversal.
    let task = test_task("text", vec![], json!({"expected_contains": "ACK"}));
    let passing_receipt = test_receipt(Some("ACK"), vec![], 0, 0, 0);
    let mut task_run = audit_task_run("run-1", "text", false);
    task_run.score = 0.5;
    task_run.scoring_details = serde_json::json!({"samples": {"count": 2}});
    let audit = crate::audit::audit_receipt("run-1", &task, &task_run, &passing_receipt);
    assert!(audit.is_flip());
    assert!(!audit.recorded_pass);
    assert!(audit.current_pass);
    assert_eq!(audit.samples_total, 2);
    assert_eq!(audit.cell_score, 0.5);
}

#[test]
fn audit_single_sample_flip_has_no_cell_note() {
    // The same flip in a single-sample cell keeps samples_total = 1 —
    // receipt and cell are the same granularity there, so no note.
    let task = test_task("text", vec![], json!({"expected_contains": "ACK"}));
    let receipt = test_receipt(Some("ACK"), vec![], 0, 0, 0);
    let task_run = audit_task_run("run-1", "text", false);
    let audit = crate::audit::audit_receipt("run-1", &task, &task_run, &receipt);
    assert!(audit.is_flip());
    assert_eq!(audit.samples_total, 1);
    assert_eq!(audit.cell_score, 0.0);
}

// ── expected_tools (the harness-ability construct gate) ──

#[test]
fn score_receipt_passes_when_expected_tools_were_called() {
    // A swarm task that actually delegated: the receipt shows both the
    // delegation and the apply, so the construct gate passes.
    let task = test_task(
        "swarm",
        vec!["swarm_spawn", "swarm_apply", "read"],
        json!({"expected_tools": ["swarm_spawn", "swarm_apply"]}),
    );
    let receipt = test_receipt(
        Some("done"),
        vec!["read", "swarm_spawn", "swarm_apply"],
        0,
        0,
        0,
    );
    let result = score_local(&task, Some(&receipt));
    assert!(
        result.passed,
        "delegated run must pass: {:?}",
        result.failure_reason
    );
    assert!(result.failure_reason.is_none());
}

#[test]
fn score_receipt_fails_when_expected_tool_never_called() {
    // The big brain did the work itself: no swarm_spawn call. The final
    // result might be fine, but the harness ability (delegation) was not
    // exercised — the construct gate must fail it explicitly.
    let task = test_task(
        "swarm",
        vec!["swarm_spawn", "swarm_apply", "read", "workspace_patch"],
        json!({"expected_tools": ["swarm_spawn", "swarm_apply"]}),
    );
    let receipt = test_receipt(Some("done"), vec!["read", "workspace_patch"], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    let reason = result.failure_reason.as_deref().unwrap_or_default();
    assert!(
        reason.contains("swarm_spawn"),
        "missing-tool reason must name the tool: {reason}"
    );
    assert!(
        reason.contains("swarm_apply"),
        "missing-tool reason must name every missing tool: {reason}"
    );
}

#[test]
fn a_construct_gate_is_not_satisfied_by_a_failed_call() {
    // The gate asks whether the model DID the construct: a call that errored
    // is an attempt, not a delegation. The reason says which it was, so the
    // operator can tell "never tried" from "tried and failed".
    let task = test_task(
        "swarm",
        vec!["swarm_spawn"],
        json!({"expected_tools": ["swarm_spawn"]}),
    );
    let receipt = test_receipt_with_call_outcomes(Some("done"), &[("swarm_spawn", false)]);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    let reason = result.failure_reason.clone().unwrap_or_default();
    assert!(
        reason.contains("tool 'swarm_spawn' was called but the call failed"),
        "the reason names the failed call: {reason}"
    );
    assert_eq!(
        result.scoring_details["failed_rules"][0]["rule"],
        json!("expected_tools")
    );
}

#[test]
fn a_failed_call_names_the_cause_of_its_failure() {
    // The construct gate says the call failed; the cause says who refused
    // it, so a cell the environment refused is not read as a model that
    // cannot delegate.
    let task = test_task(
        "swarm",
        vec!["swarm_spawn"],
        json!({"expected_tools": ["swarm_spawn"]}),
    );
    let mut receipt = test_receipt_with_tool_results(
        Some("done"),
        &[(
            "swarm_spawn",
            Some("Error: Tool error: Skill 'deep-research' is not allowed for this run"),
        )],
    );
    receipt.tool_calls[0].success = Some(false);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    let reason = result.failure_reason.clone().unwrap_or_default();
    assert!(
        reason.contains("the environment refused the call"),
        "the reason names the cause: {reason}"
    );
    assert_eq!(
        result.scoring_details["tool_failure_counts"]["environment_refusal"],
        json!(1)
    );
    assert_eq!(
        result.scoring_details["tool_failures"][0]["cause"],
        json!("environment_refusal")
    );
    assert_eq!(
        result.scoring_details["tool_failures"][0]["tool"],
        json!("swarm_spawn")
    );
}

#[test]
fn a_cell_with_no_failed_call_carries_no_cause() {
    // The counts are the cell's own record of what went wrong: a cell
    // whose calls all succeeded has nothing to name.
    let task = test_task("simple", vec!["read"], json!({}));
    let receipt = test_receipt(Some("ok"), vec!["read"], 1, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(result.passed);
    assert_eq!(
        result.scoring_details["tool_failure_counts"],
        json!({}),
        "no failed call, no cause"
    );
    assert_eq!(result.scoring_details["tool_failures"], json!([]));
}

#[test]
fn a_construct_the_environment_refused_is_the_harnesss_failure() {
    // The model tried the construct and the platform turned it away: the
    // cell measured the harness, not the model.
    let task = test_task(
        "swarm",
        vec!["swarm_spawn"],
        json!({"expected_tools": ["swarm_spawn"]}),
    );
    let mut receipt = test_receipt_with_tool_results(
        Some("done"),
        &[(
            "swarm_spawn",
            Some("Error: Tool error: the call was refused — the sandbox denied the call"),
        )],
    );
    receipt.tool_calls[0].success = Some(false);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    assert_eq!(
        result.scoring_details["failure_origin"],
        json!("harness"),
        "the refused construct is the harness's failure"
    );
}

#[test]
fn a_construct_the_model_got_wrong_stays_the_models_failure() {
    // The same gate, a different cause: the tool would not take what the
    // model sent, so the cell still measures the model.
    let task = test_task(
        "swarm",
        vec!["swarm_spawn"],
        json!({"expected_tools": ["swarm_spawn"]}),
    );
    let mut receipt = test_receipt_with_tool_results(
        Some("done"),
        &[(
            "swarm_spawn",
            Some("Error: Tool error: Invalid params for swarm_spawn"),
        )],
    );
    receipt.tool_calls[0].success = Some(false);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    assert_eq!(result.scoring_details["failure_origin"], json!("model"));
}

#[test]
fn a_cell_that_also_failed_a_content_rule_stays_the_models() {
    // The construct was refused AND the model's own work failed: the cell
    // measured the model, so it is not the harness's failure.
    let task = test_task(
        "swarm",
        vec!["swarm_spawn"],
        json!({"expected_tools": ["swarm_spawn"], "expected_contains": "NOTES_OK"}),
    );
    let mut receipt = test_receipt_with_tool_results(
        Some("done"),
        &[(
            "swarm_spawn",
            Some("Error: Tool error: the call was refused — the sandbox denied the call"),
        )],
    );
    receipt.tool_calls[0].success = Some(false);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    assert_eq!(result.scoring_details["failure_origin"], json!("model"));
}

#[test]
fn a_successful_call_satisfies_the_construct_gate() {
    let task = test_task(
        "swarm",
        vec!["swarm_spawn"],
        json!({"expected_tools": ["swarm_spawn"]}),
    );
    let receipt = test_receipt_with_call_outcomes(Some("done"), &[("swarm_spawn", true)]);
    let result = score_local(&task, Some(&receipt));
    assert!(result.passed, "{:?}", result.failure_reason);
}

#[test]
fn a_failed_call_still_violates_a_forbidden_tool() {
    // The attempt is the violation: a forbidden tool and a capped budget
    // count attempts, while a required construct needs the work.
    let task = test_task(
        "control",
        vec!["swarm_spawn"],
        json!({"forbidden_tools": ["swarm_spawn"]}),
    );
    let receipt = test_receipt_with_call_outcomes(Some("done"), &[("swarm_spawn", false)]);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    let reason = result.failure_reason.unwrap_or_default();
    assert!(
        reason.contains("forbidden tool 'swarm_spawn' was called"),
        "{reason}"
    );
}

#[test]
fn a_failed_spawn_opens_no_wave() {
    // A `swarm_spawn` call that errored opened no wave: the width gate needs
    // the work, not the attempt.
    let mut task = test_task("wide", vec!["swarm_spawn"], json!({}));
    task.scoring_rules = json!({"min_parallel_width": 3});

    let mut failed = test_receipt(Some("done"), vec!["swarm_spawn"], 0, 0, 0);
    failed.tool_calls[0].success = Some(false);
    failed.tool_calls[0].arguments =
        json!({"tasks": [{"task": "a"}, {"task": "b"}, {"task": "c"}]});
    let result = score_local(&task, Some(&failed));
    assert!(!result.passed, "a failed spawn opened no wave");
    let reason = result.failure_reason.unwrap_or_default();
    assert!(reason.contains("widest wave fanned out 0"), "{reason}");

    let mut wide = test_receipt(Some("done"), vec!["swarm_spawn"], 0, 0, 0);
    wide.tool_calls[0].arguments = json!({"tasks": [{"task": "a"}, {"task": "b"}, {"task": "c"}]});
    let result = score_local(&task, Some(&wide));
    assert!(result.passed, "{:?}", result.failure_reason);
}

#[test]
fn score_receipt_expected_tools_requires_a_receipt() {
    // No receipt → no tool calls recorded → every expected tool is missing.
    let task = test_task(
        "consult",
        vec!["consult"],
        json!({"expected_tools": ["consult"]}),
    );
    let result = score_local(&task, None);
    assert!(!result.passed);
    assert!(result
        .failure_reason
        .as_deref()
        .unwrap_or_default()
        .contains("consult"));
}

#[test]
fn score_receipt_expected_tools_is_optional_when_unset() {
    // The rule only bites when the task declares it — ordinary tasks with
    // no harness gate pass as before.
    let task = test_task("plain", vec![], json!({}));
    let receipt = test_receipt(Some("ok"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(result.passed);
}

#[test]
fn score_receipt_fails_when_requires_verification_not_met() {
    let task = test_task("verify", vec![], json!({"requires_verification": true}));
    let receipt = test_receipt(Some("ok"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    assert!(result
        .failure_reason
        .as_deref()
        .unwrap()
        .contains("verification"));
}

#[test]
fn score_receipt_passes_when_verification_ok() {
    let task = test_task("verify", vec![], json!({"requires_verification": true}));
    let receipt = test_receipt(Some("ok"), vec![], 1, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(result.passed);
}

#[test]
fn score_receipt_fails_with_failed_verification() {
    let task = test_task("verify", vec![], json!({"requires_verification": true}));
    let receipt = test_receipt(Some("ok"), vec![], 1, 1, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
}

#[test]
fn requires_verification_passes_when_commands_succeed() {
    let task = test_task("verify", vec![], json!({"requires_verification": true}));
    let receipt = test_receipt(Some("ok"), vec![], 0, 0, 0);
    let results = vec![VerificationResult {
        command: "cargo test".to_string(),
        success: true,
        exit_code: Some(0),
        output: "all tests passed".to_string(),
        executed_at: chrono::Utc::now(),
    }];
    let result = score_with_verification(&task, &receipt, &results);
    assert!(result.passed);
    assert_eq!(result.verification_count, 1);
    assert_eq!(result.verification_failed_count, 0);
}

#[test]
fn requires_verification_fails_when_command_fails() {
    let task = test_task("verify", vec![], json!({"requires_verification": true}));
    let receipt = test_receipt(Some("ok"), vec![], 0, 0, 0);
    let results = vec![VerificationResult {
        command: "cargo test".to_string(),
        success: false,
        exit_code: Some(1),
        output: "1 test failed".to_string(),
        executed_at: chrono::Utc::now(),
    }];
    let result = score_with_verification(&task, &receipt, &results);
    assert!(!result.passed);
    assert_eq!(result.verification_failed_count, 1);
    let reason = result.failure_reason.unwrap();
    assert!(reason.contains("cargo test"));
    assert!(reason.contains("1 test failed"));
}

#[test]
fn requires_verification_includes_failing_command_in_reason() {
    let task = test_task("verify", vec![], json!({"requires_verification": true}));
    let receipt = test_receipt(Some("ok"), vec![], 0, 0, 0);
    let results = vec![
        VerificationResult {
            command: "cargo build".to_string(),
            success: true,
            exit_code: Some(0),
            output: String::new(),
            executed_at: chrono::Utc::now(),
        },
        VerificationResult {
            command: "cargo clippy".to_string(),
            success: false,
            exit_code: Some(1),
            output: "warning: unused variable".to_string(),
            executed_at: chrono::Utc::now(),
        },
    ];
    let result = score_with_verification(&task, &receipt, &results);
    assert!(!result.passed);
    let reason = result.failure_reason.unwrap();
    assert!(reason.contains("cargo clippy"));
}

#[test]
fn expected_output_passes_when_command_stdout_contains_text() {
    // The "program that outputs X" case: run the program in the isolated
    // workspace and pass when its stdout contains the expected text. Unlike
    // requires_verification, exit code is irrelevant — the output is what's
    // measured (a program that prints X then exits non-zero still scores).
    let task = test_task("output", vec![], json!({"expected_output": "HELLO WORLD"}));
    let receipt = test_receipt(Some("ok"), vec![], 0, 0, 0);
    let results = vec![VerificationResult {
        command: "uv run python main.py".to_string(),
        success: true,
        exit_code: Some(0),
        output: "HELLO WORLD".to_string(),
        executed_at: chrono::Utc::now(),
    }];
    let result = score_with_verification(&task, &receipt, &results);
    assert!(result.passed);
}

#[test]
fn expected_output_passes_even_when_command_exits_nonzero() {
    // Output, not exit code, is measured: a program that prints the right
    // value before crashing still produced the expected output.
    let task = test_task("output", vec![], json!({"expected_output": "42"}));
    let receipt = test_receipt(Some("ok"), vec![], 0, 0, 0);
    let results = vec![VerificationResult {
        command: "./program".to_string(),
        success: false,
        exit_code: Some(139),
        output: "42".to_string(),
        executed_at: chrono::Utc::now(),
    }];
    let result = score_with_verification(&task, &receipt, &results);
    assert!(result.passed);
}

#[test]
fn expected_output_fails_when_stdout_missing_text() {
    let task = test_task("output", vec![], json!({"expected_output": "HELLO WORLD"}));
    let receipt = test_receipt(Some("ok"), vec![], 0, 0, 0);
    let results = vec![VerificationResult {
        command: "uv run python main.py".to_string(),
        success: true,
        exit_code: Some(0),
        output: "goodbye world".to_string(),
        executed_at: chrono::Utc::now(),
    }];
    let result = score_with_verification(&task, &receipt, &results);
    assert!(!result.passed);
    let reason = result.failure_reason.unwrap();
    assert!(reason.contains("HELLO WORLD"));
    assert!(reason.contains("goodbye world"));
}

#[test]
fn expected_output_fails_with_clear_reason_when_no_verification_command() {
    // expected_output needs a command to run the program; without one the
    // rule can't measure anything. Tell the author that, don't silently pass.
    let task = test_task("output", vec![], json!({"expected_output": "X"}));
    let receipt = test_receipt(Some("ok"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    assert!(result
        .failure_reason
        .unwrap()
        .contains("verification command"));
}

#[test]
fn expected_output_does_not_claim_a_command_is_missing_after_setup_failure() {
    let mut task = test_task("output", vec![], json!({"expected_output": "X"}));
    task.verification_commands = vec!["uv run python -m src.main".to_string()];
    let result = score_failure(
        &task,
        None,
        Some("fixture setup failed"),
        Some(FAILURE_CATEGORY_ERROR),
    );
    let reason = result.failure_reason.unwrap();
    assert!(reason.contains("fixture setup failed"));
    assert!(!reason.contains("expected_output needs a verification command"));
}

#[test]
fn fixture_scaffold_files_returns_python_project() {
    let files = fixture_scaffold_files("python-coding-project").expect("known scaffold");
    let names: Vec<_> = files.iter().map(|(path, _)| *path).collect();
    assert!(names.contains(&"src/main.py"));
    assert!(names.contains(&"pyproject.toml"));
    // The ignore block must ship with the scaffold: a committed fixture
    // (worktree isolation) has no baseline exclude, so verification
    // byproducts would otherwise pollute changed-file scoring.
    assert!(names.contains(&".gitignore"));
    let gitignore = files.iter().find(|(p, _)| *p == ".gitignore").unwrap().1;
    assert!(gitignore.contains("__pycache__/"));
    assert!(gitignore.contains("*.pyc"));
    // The stub must not ship a solution — the agent writes the code.
    let main = files.iter().find(|(p, _)| *p == "src/main.py").unwrap().1;
    assert!(main.contains("NotImplemented"));
}

#[test]
fn fixture_scaffold_files_returns_rust_project() {
    // Mirror of the python check: a cargo stub the agent completes, the
    // build-artifact ignore block, and no shipped solution. The verification
    // command the example suites run (`cargo run -q`) needs Cargo.toml +
    // src/main.rs and nothing else.
    let files = fixture_scaffold_files("rust-coding-project").expect("known scaffold");
    let names: Vec<_> = files.iter().map(|(path, _)| *path).collect();
    assert!(names.contains(&"Cargo.toml"));
    assert!(names.contains(&"src/main.rs"));
    let gitignore = files.iter().find(|(p, _)| *p == ".gitignore").unwrap().1;
    assert!(gitignore.contains("/target"));
    let main = files.iter().find(|(p, _)| *p == "src/main.rs").unwrap().1;
    assert!(main.contains("todo!"));
    let manifest = files.iter().find(|(p, _)| *p == "Cargo.toml").unwrap().1;
    assert!(
        manifest.contains("[package]"),
        "Cargo.toml needs [package], not pyproject's [project]"
    );
}

#[test]
fn jade_pagoda_scaffold_and_artifact_carry_vendor_licenses() {
    let workspace = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    materialize_fixture("jade-pagoda-garden", None, workspace.path()).unwrap();
    let fixture_ref = "fixtures/jade-pagoda-garden";
    let fixtures = crate::artifacts::fixture_file_list(workspace.path(), Some(fixture_ref));
    let manifest = crate::artifacts::capture_cell_artifacts(
        output.path(),
        "run",
        "cell",
        Some(workspace.path()),
        &[],
        &fixtures,
    )
    .unwrap();
    for (name, holder) in [
        ("LICENSE-three.txt", "three.js authors"),
        ("LICENSE-earcut.txt", "Mapbox"),
    ] {
        let path = format!("{fixture_ref}/vendor/{name}");
        let text = std::fs::read_to_string(workspace.path().join(&path))
            .unwrap_or_else(|error| panic!("missing {path}: {error}"));
        assert!(text.contains(holder));
        assert!(manifest
            .files
            .iter()
            .any(|file| file.fixture && file.path == path));
    }
}

#[test]
fn fixture_scaffold_files_rejects_unknown_id() {
    assert!(fixture_scaffold_files("nope").is_none());
}

#[test]
fn score_receipt_fails_when_changed_file_required() {
    let task = test_task("files", vec![], json!({"requires_changed_file": true}));
    let receipt = test_receipt(Some("ok"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    assert!(result
        .failure_reason
        .as_deref()
        .unwrap()
        .contains("changed-file record"));
}

#[test]
fn score_receipt_passes_when_changed_file_present() {
    let task = test_task("files", vec![], json!({"requires_changed_file": true}));
    let receipt = test_receipt(Some("ok"), vec![], 0, 0, 1);
    let result = score_local(&task, Some(&receipt));
    assert!(result.passed);
}

#[test]
fn score_receipt_requires_declared_paths_and_rejects_protected_paths() {
    let task = test_task(
        "workflow",
        vec!["read"],
        json!({
            "required_changed_paths": ["src/a.py", "README.md"],
            "expected_contains_all": ["PLAN:", "VERIFY:"]
        }),
    );
    let mut receipt = test_receipt(Some("PLAN:\nVERIFY:"), vec!["read"], 0, 0, 2);
    receipt.files = vec![
        FlightFile {
            receipt_id: receipt.receipt_id.clone(),
            ordinal: 0,
            path: "src/a.py".to_string(),
            change_kind: "changed".to_string(),
        },
        FlightFile {
            receipt_id: receipt.receipt_id.clone(),
            ordinal: 1,
            path: "README.md".to_string(),
            change_kind: "changed".to_string(),
        },
    ];
    let result = score_local(&task, Some(&receipt));
    assert!(result.passed);

    let mut protected_task = task;
    protected_task.protected_paths = vec!["tests".to_string()];
    receipt.files.push(FlightFile {
        receipt_id: receipt.receipt_id.clone(),
        ordinal: 2,
        path: "tests/test_api.py".to_string(),
        change_kind: "changed".to_string(),
    });
    let result = score_local(&protected_task, Some(&receipt));
    assert!(!result.passed);
    assert!(result
        .failure_reason
        .as_deref()
        .unwrap()
        .contains("protected path"));
}

#[test]
fn score_receipt_without_receipt_fails_text_rule() {
    let task = test_task("text", vec![], json!({"expected_contains": "ACK"}));
    let result = score_local(&task, None);
    assert!(!result.passed);
    assert_eq!(result.receipt_id, None);
    assert_eq!(result.failure_category.as_deref(), Some("mismatch"));
}

#[test]
fn external_reward_rule_passes_on_the_verifier_reward() {
    let task = test_task("ext", vec![], json!({"external_reward": true}));
    let mut receipt = test_receipt(None, vec![], 0, 0, 0);
    receipt.metadata = json!({"engine": "pier", "reward": 1.0});
    let result = score_pier(&task, Some(&receipt));
    assert!(result.passed);
    assert_eq!(result.failure_category, None);
}

#[test]
fn external_reward_rule_fails_below_threshold_and_without_reward() {
    // A partial reward below the demanded minimum is a fail with the reason.
    let task = test_task("ext", vec![], json!({"external_reward": 1.0}));
    let mut receipt = test_receipt(None, vec![], 0, 0, 0);
    receipt.metadata = json!({"reward": 0.3});
    let result = score_pier(&task, Some(&receipt));
    assert!(!result.passed);
    assert!(result
        .failure_reason
        .as_deref()
        .unwrap()
        .contains("below the required"));

    // A receipt-less run (the harness died) is never a pass.
    let result = score_pier(&task, None);
    assert!(!result.passed);
    assert!(result
        .failure_reason
        .as_deref()
        .unwrap()
        .contains("no external reward"));
}

#[test]
fn external_reward_rule_accepts_explicit_partial_threshold() {
    let task = test_task("ext", vec![], json!({"external_reward": 0.5}));
    let mut receipt = test_receipt(None, vec![], 0, 0, 0);
    receipt.metadata = json!({"reward": 0.6});
    let result = score_pier(&task, Some(&receipt));
    assert!(result.passed);
}

#[test]
fn score_response_uses_model_output_without_receipt() {
    let task = test_task("text", vec![], json!({"expected_contains": "ACK"}));
    let result = score_response("run-1", &task, "local", None, None, "ACK", &[]);
    assert!(result.passed);
    assert_eq!(result.receipt_id, None);
    assert_eq!(result.failure_category, None);
}

#[test]
fn score_receipt_classifies_timeout_category() {
    let task = test_task("simple", vec![], json!({}));
    let result = score_failure(
        &task,
        None,
        Some("benchmark task timed out after 300 seconds"),
        Some("timeout"),
    );
    assert!(!result.passed);
    assert_eq!(result.failure_category.as_deref(), Some("timeout"));
}

#[test]
fn score_receipt_explicit_category_overrides_mismatch_default() {
    // Runner completed but the response failed scoring; the runner still
    // knows it was a timeout on its side and reports the explicit category.
    let task = test_task("text", vec![], json!({"expected_contains": "ACK"}));
    let receipt = test_receipt(Some("wrong"), vec![], 0, 0, 0);
    let result = score_failure(&task, Some(&receipt), None, Some("timeout"));
    assert!(!result.passed);
    assert_eq!(result.failure_category.as_deref(), Some("timeout"));
}

// ── failure attribution ──

#[test]
fn a_cell_that_never_ran_is_not_charged_with_a_response_verdict() {
    // The oxharness-6 shape: the fixture could not be resolved, so the cell
    // never ran. The verdict belongs to the harness alone — a "response
    // missing 'HX-…'" reason would blame a model that was never asked.
    let task = test_task(
        "needle",
        vec!["read"],
        json!({"expected_contains": "HX-941DBA5B3B33"}),
    );
    let result = score_failure(
        &task,
        None,
        Some(
            "resolving workspace fixture_ref 'fixtures/oxharness/corpus': No such file or directory (os error 2)",
        ),
        Some(FAILURE_CATEGORY_ERROR),
    );
    assert!(!result.passed);
    let reason = result.failure_reason.unwrap_or_default();
    assert!(
        reason.contains("resolving workspace fixture_ref"),
        "the harness error survives: {reason}"
    );
    assert!(
        !reason.contains("response missing"),
        "no phantom model verdict: {reason}"
    );
    assert_eq!(result.scoring_details["failure_origin"], json!("harness"));
}

#[test]
fn a_graded_cell_is_attributed_to_the_model() {
    let task = test_task(
        "needle",
        vec!["read"],
        json!({"expected_contains": "HX-941DBA5B3B33"}),
    );
    let receipt = test_receipt(Some("I could not find it"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    let reason = result.failure_reason.unwrap_or_default();
    assert!(
        reason.contains("response missing 'HX-941DBA5B3B33'"),
        "the model's own miss is still reported: {reason}"
    );
    assert_eq!(result.scoring_details["failure_origin"], json!("model"));
}

#[test]
fn a_mismatch_carries_what_the_model_answered() {
    // "response missing 'X'" says what was wanted; the answer that came
    // back is the other half of the story (a model that counted every
    // shard correctly and then mis-summed its own table answered "35"
    // where the task wanted "37").
    let task = test_task(
        "census",
        vec!["read", "grep"],
        json!({"expected_contains": "ERR_LINES=37"}),
    );
    let receipt = test_receipt(
        Some("I counted every shard.\n\nERR_LINES=35"),
        vec![],
        0,
        0,
        0,
    );
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    let reason = result.failure_reason.unwrap_or_default();
    assert!(
        reason.contains("response missing 'ERR_LINES=37'"),
        "the miss is still reported: {reason}"
    );
    assert!(
        reason.contains("ERR_LINES=35"),
        "the answer that came back is in the reason: {reason}"
    );
    // The structured rule record carries the same reason, so the report
    // can name the cell and what came back.
    let rules = result.scoring_details["failed_rules"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(rules.len(), 1);
    let detail = rules[0]["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("ERR_LINES=35"),
        "the detail carries it: {detail}"
    );
}

#[test]
fn a_timed_out_cell_is_attributed_to_the_timeout_and_keeps_no_response_verdict() {
    let task = test_task(
        "prediction",
        vec![],
        json!({"expected_contains": "PREDICTION: f(4, 5) = 29"}),
    );
    let result = score_failure(
        &task,
        None,
        Some("benchmark task timed out after 300 seconds"),
        Some("timeout"),
    );
    assert!(!result.passed);
    let reason = result.failure_reason.unwrap_or_default();
    assert!(reason.contains("timed out"), "{reason}");
    assert!(
        !reason.contains("response missing"),
        "a cell that ran out of time has no answer to grade: {reason}"
    );
    assert_eq!(result.scoring_details["failure_origin"], json!("timeout"));
}

// ── the named rule that failed ──

#[test]
fn a_failed_cell_names_the_rule_that_failed() {
    // "Why did this fail" must be a fact a query can read: the rule's name,
    // beside the same sentence the free-text reason carries.
    let task = test_task(
        "needle",
        vec!["read"],
        json!({"expected_contains": "HX-941DBA5B3B33"}),
    );
    let receipt = test_receipt(Some("I could not find it"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    let failed = result.scoring_details["failed_rules"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(failed.len(), 1, "one rule failed: {failed:?}");
    assert_eq!(failed[0]["rule"], json!("expected_contains"));
    assert_eq!(
        failed[0]["detail"].as_str().unwrap_or_default(),
        result.failure_reason.clone().unwrap_or_default(),
        "the named rule carries the same sentence the free-text reason does"
    );
}

#[test]
fn a_construct_gate_failure_names_its_own_rule() {
    // The construct gates are the rules a task's ladder exists for: a cell
    // that never called the tool must name that gate, not "a mismatch".
    let task = test_task(
        "swarm",
        vec!["swarm_spawn"],
        json!({"expected_tools": ["swarm_spawn"]}),
    );
    let receipt = test_receipt(Some("done"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    let failed = result.scoring_details["failed_rules"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(failed.len(), 1, "one rule failed: {failed:?}");
    assert_eq!(failed[0]["rule"], json!("expected_tools"));
    assert!(
        failed[0]["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("never called"),
        "the detail explains the gate: {failed:?}"
    );
}

#[test]
fn a_cell_that_never_ran_names_the_harness_error_and_no_rule() {
    // The harness-error guard applies to the named rules too: a rule the
    // model was never asked is not recorded as a rule it failed.
    let task = test_task(
        "needle",
        vec!["read"],
        json!({"expected_contains": "HX-941DBA5B3B33"}),
    );
    let result = score_failure(
        &task,
        None,
        Some("resolving workspace fixture_ref 'fixtures/oxharness/corpus': No such file or directory (os error 2)"),
        Some(FAILURE_CATEGORY_ERROR),
    );
    assert!(!result.passed);
    let failed = result.scoring_details["failed_rules"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        failed.len(),
        1,
        "the harness error stands alone: {failed:?}"
    );
    assert_eq!(failed[0]["rule"], json!("execution_error"));
}

#[test]
fn a_passing_cell_records_no_failed_rule() {
    let task = test_task(
        "needle",
        vec!["read"],
        json!({"expected_contains": "HX-941DBA5B3B33"}),
    );
    let receipt = test_receipt(Some("BEACON=HX-941DBA5B3B33"), vec!["read"], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(result.passed);
    assert_eq!(
        result.scoring_details["failed_rules"]
            .as_array()
            .map(|rules| rules.len()),
        Some(0),
        "a cell that passed every rule failed none: {}",
        result.scoring_details["failed_rules"]
    );
}

#[test]
fn run_progress_counts_which_cells_measured_the_model() {
    let mut run = new_run("test", vec!["local".to_string()]);
    let task = test_task("t", vec![], json!({}));
    let graded = score_local(&task, Some(&test_receipt(Some("done"), vec![], 0, 0, 0)));
    let blocked = score_failure(&task, None, Some("fixture setup failed"), Some("error"));
    let timed_out = score_failure(
        &task,
        None,
        Some("benchmark task timed out after 300 seconds"),
        Some("timeout"),
    );
    // A row written before the origin was recorded: its attribution is not
    // recoverable, and the instrument says so instead of guessing.
    let mut legacy = make_task_run(&run.run_id, "legacy", false);
    legacy.scoring_details = json!({});
    run.task_runs.push(graded);
    run.task_runs.push(blocked);
    run.task_runs.push(timed_out);
    run.task_runs.push(legacy);
    update_run_progress(&mut run);
    let origins = &run.metadata["cell_origins"];
    assert_eq!(origins["model"], json!(1));
    assert_eq!(origins["harness"], json!(1));
    assert_eq!(origins["timeout"], json!(1));
    assert_eq!(origins["unknown"], json!(1));
    assert_eq!(run.metadata["verdict_cells"], json!(1));
    // The verdict-scoped score: the pass rate over the cells that measured
    // the model.
    assert_eq!(run.metadata["verdict_score"]["passed"], json!(1));
    assert_eq!(run.metadata["verdict_score"]["pass_rate"], json!(1.0));
}

#[test]
fn a_run_with_no_verdict_cell_says_so() {
    // A run whose every cell was harness-blocked reports 0.0 — the same
    // shape as a model that got everything wrong. The verdict-scoped score
    // says which it was: null, because no cell reached the model.
    let mut run = new_run("test", vec!["local".to_string()]);
    let task = test_task("t", vec![], json!({}));
    let blocked = score_failure(&task, None, Some("fixture setup failed"), Some("error"));
    run.task_runs.push(blocked);
    update_run_progress(&mut run);
    assert_eq!(run.score, 0.0);
    assert_eq!(run.metadata["verdict_cells"], json!(0));
    assert_eq!(run.metadata["verdict_score"]["passed"], json!(0));
    assert_eq!(run.metadata["verdict_score"]["pass_rate"], json!(null));
}

#[test]
fn the_scorecard_says_how_many_cells_measured_the_model() {
    let benchmark = default_benchmark();
    let mut run = new_run(OXMARK_14_ID, vec!["local".to_string()]);
    let task = test_task("t", vec![], json!({}));
    let graded = score_local(&task, Some(&test_receipt(Some("done"), vec![], 0, 0, 0)));
    let blocked = score_failure(&task, None, Some("fixture setup failed"), Some("error"));
    run.task_runs.push(graded);
    run.task_runs.push(blocked);
    update_run_progress(&mut run);
    let scorecard = render_scorecard(&run, &benchmark);
    assert!(
        scorecard
            .content
            .contains("Verdicts: 1 of 2 cell(s) measured the model (1 harness-blocked"),
        "{}",
        scorecard.content
    );
    assert_eq!(scorecard.summary_json["verdict_cells"], json!(1));
    assert_eq!(scorecard.summary_json["cell_origins"]["harness"], json!(1));
}

#[test]
fn score_receipt_copies_token_usage_from_receipt() {
    let task = test_task("simple", vec![], json!({}));
    let mut receipt = test_receipt(Some("ok"), vec![], 0, 0, 0);
    receipt.prompt_tokens = 120;
    receipt.completion_tokens = 45;
    receipt.total_tokens = 165;
    let result = score_local(&task, Some(&receipt));
    assert!(result.passed);
    assert_eq!(result.prompt_tokens, 120);
    assert_eq!(result.completion_tokens, 45);
    assert_eq!(result.total_tokens, 165);
}

#[test]
fn score_receipt_zero_tokens_when_no_receipt() {
    let task = test_task("simple", vec![], json!({}));
    let result = score_local(&task, None);
    assert!(result.passed);
    assert_eq!(result.prompt_tokens, 0);
    assert_eq!(result.completion_tokens, 0);
    assert_eq!(result.total_tokens, 0);
}

// ── validate_definition negative tests ──

#[test]
fn validate_rejects_empty_benchmark_id() {
    let mut bench = default_benchmark();
    bench.benchmark_id = "".to_string();
    let errors = validate_definition(&bench);
    assert!(errors.iter().any(|e| e.contains("benchmark_id")));
}

#[test]
fn validate_rejects_empty_name() {
    let mut bench = default_benchmark();
    bench.name = "".to_string();
    let errors = validate_definition(&bench);
    assert!(errors.iter().any(|e| e.contains("name")));
}

#[test]
fn validate_rejects_empty_tasks() {
    let mut bench = default_benchmark();
    bench.tasks.clear();
    let errors = validate_definition(&bench);
    assert!(errors.iter().any(|e| e.contains("at least one task")));
}

#[test]
fn validate_rejects_unknown_tool() {
    let mut bench = default_benchmark();
    bench.tasks[0]
        .allowed_tools
        .push("nonexistent.tool".to_string());
    let errors = validate_definition(&bench);
    assert!(errors.iter().any(|e| e.contains("unknown tool")));
}

#[test]
fn validate_flags_skills_without_skill_load() {
    let mut bench = default_benchmark();
    bench.tasks[0].allowed_tools.clear();
    bench.tasks[0]
        .allowed_skills
        .push("code-review".to_string());
    let errors = validate_definition(&bench);
    assert!(
        errors.iter().any(|e| e.contains("skill_load")),
        "{errors:?}"
    );
}

#[test]
fn validate_accepts_skills_with_skill_load() {
    let mut bench = default_benchmark();
    bench.tasks[0].allowed_tools.clear();
    bench.tasks[0].allowed_tools.push("skill_load".to_string());
    bench.tasks[0]
        .allowed_skills
        .push("code-review".to_string());
    let errors = validate_definition(&bench);
    assert!(
        !errors.iter().any(|e| e.contains("skill_load")),
        "{errors:?}"
    );
}

#[test]
fn benchmark_from_scaffold_passes_allowed_skills() {
    let scaffold_task = ScaffoldTask {
        additional_write_roots: None,
        name: "audit".to_string(),
        prompt: "run audit".to_string(),
        allowed_tools: vec!["skill_load".to_string()],
        allowed_skills: vec!["code-review".to_string(), "refactor".to_string()],
        scoring_rule: None,
        expected_text: None,
        verification_commands: Vec::new(),
        fixture_kind: None,
        fixture_ref: None,
        description: None,
        scoring_rules: None,
        protected_paths: None,
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        max_iterations: None,
        timeout_seconds: None,
        attachments: vec![],
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
    };
    let bench = benchmark_from_scaffold("b1", "B1", None, vec![scaffold_task]);
    assert_eq!(bench.tasks.len(), 1);
    assert_eq!(
        bench.tasks[0].allowed_skills,
        vec!["code-review".to_string(), "refactor".to_string()]
    );
}

#[test]
fn validate_rejects_mismatched_task_benchmark_id() {
    let mut bench = default_benchmark();
    bench.tasks[0].benchmark_id = "wrong-id".to_string();
    let errors = validate_definition(&bench);
    assert!(errors.iter().any(|e| e.contains("does not match")));
}

// ── new_run / update_run_progress / finalize_run tests ──

#[test]
fn new_run_initializes_correctly() {
    let run = new_run("oxmark-14", vec!["local".to_string()]);
    assert!(!run.run_id.is_empty());
    assert_eq!(run.benchmark_id, "oxmark-14");
    assert_eq!(run.status, "running");
    assert_eq!(run.target_agents, vec!["local"]);
    assert_eq!(run.task_runs.len(), 0);
    assert_eq!(run.score, 0.0);
    assert!(run.finished_at.is_none());
}

#[test]
fn update_run_progress_computes_score() {
    let mut run = new_run("test", vec!["local".to_string()]);

    // 2 passed, 1 failed
    let mut passed = make_task_run(&run.run_id, "t1", true);
    passed.requested_agent = Some("local".to_string());
    run.task_runs.push(passed);

    let mut failed = make_task_run(&run.run_id, "t2", false);
    failed.requested_agent = Some("local".to_string());
    failed.failure_reason = Some("reason".to_string());
    failed.failure_category = Some("mismatch".to_string());
    run.task_runs.push(failed);

    update_run_progress(&mut run);
    assert_eq!(run.passed, 1);
    assert_eq!(run.failed, 1);
    assert!((run.score - 0.5).abs() < 0.001);
    let summary = run.metadata.get("failure_summary").unwrap();
    assert_eq!(summary["timeout"], 0);
    assert_eq!(summary["error"], 0);
    assert_eq!(summary["mismatch"], 1);
    let token_summary = run.metadata.get("token_summary").unwrap();
    assert_eq!(token_summary["total_tokens"], 0);
}

#[test]
fn update_run_progress_aggregates_timeout_and_error_categories() {
    let mut run = new_run("test", vec!["local".to_string()]);
    let make = |category: Option<&str>| {
        let mut tr = make_task_run(&run.run_id, category.unwrap_or("none"), false);
        tr.task_run_id = format!("r:{}", category.unwrap_or("none"));
        tr.failure_reason = Some("err".to_string());
        tr.failure_category = category.map(str::to_string);
        tr
    };
    run.task_runs.push(make(Some("timeout")));
    run.task_runs.push(make(Some("timeout")));
    run.task_runs.push(make(Some("error")));
    run.task_runs.push(make(Some("mismatch")));
    run.task_runs.push(make(None));

    update_run_progress(&mut run);
    let summary = run.metadata.get("failure_summary").unwrap();
    assert_eq!(summary["timeout"], 2);
    assert_eq!(summary["error"], 1);
    assert_eq!(summary["mismatch"], 1);
    // The NULL-category failure is intentionally not bucketed.
    assert_eq!(run.failed, 5);
}

#[test]
fn finalize_run_marks_complete_when_all_expected_cells_executed() {
    // Status describes completion, not quality. A run that executed every
    // cell is `complete` regardless of how many passed — quality is the
    // score/passed/failed columns. Here every cell passed.
    let mut run = new_run("test", vec!["local".to_string()]);
    run.task_runs.push(make_task_run(&run.run_id, "t1", true));
    run.task_runs.push(make_task_run(&run.run_id, "t2", true));

    let finalized = finalize_run(run, 2);
    assert_eq!(finalized.status, "complete");
    assert_eq!(finalized.passed, 2);
    assert_eq!(finalized.failed, 0);
    assert!(finalized.finished_at.is_some());
}

#[test]
fn finalize_run_marks_complete_even_when_some_cells_wrong() {
    // Ran every cell but one was wrong → still `complete`; quality (1/2)
    // is in the score, NOT the status. This is the core of the redesign.
    let mut run = new_run("test", vec!["local".to_string()]);
    run.task_runs.push(make_task_run(&run.run_id, "t1", true));
    let mut failed = make_task_run(&run.run_id, "t2", false);
    failed.failure_reason = Some("err".to_string());
    failed.failure_category = Some("error".to_string());
    run.task_runs.push(failed);

    let finalized = finalize_run(run, 2);
    assert_eq!(finalized.status, "complete");
    assert_eq!(finalized.passed, 1);
    assert_eq!(finalized.failed, 1);
}

#[test]
fn finalize_run_marks_complete_when_every_cell_errored() {
    // Ran every cell, all errored (provider down the whole time) → still
    // `complete` with score 0.0. `failed` is reserved for "nothing ran".
    let mut run = new_run("test", vec!["local".to_string()]);
    for i in 0..2 {
        let mut tr = make_task_run(&run.run_id, &format!("t{i}"), false);
        tr.failure_reason = Some("err".to_string());
        tr.failure_category = Some("error".to_string());
        run.task_runs.push(tr);
    }
    let finalized = finalize_run(run, 2);
    assert_eq!(finalized.status, "complete");
    assert_eq!(finalized.passed, 0);
    assert_eq!(finalized.failed, 2);
}

#[test]
fn finalize_run_marks_partial_when_fewer_cells_ran_than_expected() {
    // Resume/interruption semantics: a run that didn't execute all its
    // expected cells is "partial" regardless of how the executed ones did.
    let mut run = new_run("test", vec!["local".to_string()]);
    run.task_runs.push(make_task_run(&run.run_id, "t1", true));

    // expected 14, executed 1 → partial.
    let finalized = finalize_run(run, 14);
    assert_eq!(finalized.status, "partial");
    assert_eq!(finalized.passed, 1);
    assert_eq!(finalized.failed, 0);
}

#[test]
fn finalize_run_marks_failed_when_no_task_results_produced() {
    // A run that produced zero task results (e.g. an infra failure before
    // any cell ran) is `failed` — it did not run.
    let run = new_run("test", vec!["local".to_string()]);
    let finalized = finalize_run(run, 14);
    assert_eq!(finalized.status, "failed");
    assert_eq!(finalized.passed, 0);
    assert_eq!(finalized.failed, 0);
}

#[test]
fn update_run_progress_handles_empty_runs() {
    let mut run = new_run("test", vec!["local".to_string()]);
    update_run_progress(&mut run);
    assert_eq!(run.passed, 0);
    assert_eq!(run.failed, 0);
    assert_eq!(run.score, 0.0);
}

// ── render_scorecard tests ──

#[test]
fn render_scorecard_produces_markdown_table() {
    let benchmark = default_benchmark();
    let mut run = new_run(OXMARK_14_ID, vec!["local".to_string()]);
    let mut tr = make_task_run(&run.run_id, &benchmark.tasks[0].task_id, true);
    tr.requested_agent = Some("local".to_string());
    tr.selected_agent = Some("local".to_string());
    tr.model = Some("qwen".to_string());
    tr.receipt_id = Some("rc-1".to_string());
    tr.duration_ms = Some(42);
    run.task_runs.push(tr);
    run.passed = 1;
    run.score = 1.0;

    let scorecard = render_scorecard(&run, &benchmark);
    assert_eq!(scorecard.format, "markdown");
    assert!(scorecard.content.contains("# Benchmark Scorecard"));
    assert!(scorecard.content.contains("OxMark 14"));
    assert!(scorecard.content.contains("| local |"));
    assert!(scorecard.content.contains("rc-1"));
    // The Category column header must be present.
    assert!(scorecard.content.contains("Category"));
    // The Tokens column header must be present.
    assert!(scorecard.content.contains("Tokens"));
    assert_eq!(scorecard.run_id, run.run_id);
    assert!(scorecard.summary_json.get("benchmark_id").is_some());
}

#[test]
fn render_scorecard_shows_failure_reason() {
    let benchmark = default_benchmark();
    let mut run = new_run(OXMARK_14_ID, vec!["local".to_string()]);
    let mut tr = make_task_run(&run.run_id, &benchmark.tasks[0].task_id, false);
    tr.failure_reason = Some("missing keyword".to_string());
    tr.failure_category = Some("timeout".to_string());
    tr.prompt_tokens = 42;
    tr.completion_tokens = 7;
    tr.total_tokens = 49;
    run.task_runs.push(tr);
    run.failed = 1;

    let scorecard = render_scorecard(&run, &benchmark);
    assert!(scorecard.content.contains("missing keyword"));
    assert!(scorecard.content.contains("timeout"));
    // Tokens column now shows just the total per task.
    assert!(scorecard.content.contains("| 49 |"));
}

#[test]
fn render_scorecard_single_sample_flags_missing_ci() {
    // The honesty contract: a default (n=1) run must not render a bootstrap
    // CI over cells as if the point score were measured with repetition —
    // it gets an explicit "no confidence interval" caveat instead.
    let benchmark = default_benchmark();
    let mut run = new_run(OXMARK_14_ID, vec!["local".to_string()]);
    for task in &benchmark.tasks[..4] {
        run.task_runs
            .push(make_task_run(&run.run_id, &task.task_id, true));
    }
    // No `metadata["samples"]` — the runner's default is a single
    // execution per cell. Include a score_ci anyway (update_run_progress
    // always writes one) to prove the renderer refuses to present it.
    run.metadata["score_ci"] = json!({"low": 0.5, "high": 0.95, "samples": 4});

    let scorecard = render_scorecard(&run, &benchmark);
    assert!(
        scorecard
            .content
            .contains("Samples per task: 1 — point score only, no confidence interval"),
        "n=1 scorecard must carry the explicit no-CI caveat"
    );
    assert!(
        !scorecard.content.contains("95% CI"),
        "n=1 scorecard must not present a bootstrap CI as measurement"
    );
}

#[test]
fn render_scorecard_multi_sample_shows_ci_and_samples() {
    let benchmark = default_benchmark();
    let mut run = new_run(OXMARK_14_ID, vec!["local".to_string()]);
    for task in &benchmark.tasks[..4] {
        run.task_runs
            .push(make_task_run(&run.run_id, &task.task_id, true));
    }
    run.passed = 4;
    run.score = 1.0;
    run.metadata["samples"] = json!(3);
    run.metadata["score_ci"] = json!({"low": 0.55, "high": 1.0, "samples": 4});

    let scorecard = render_scorecard(&run, &benchmark);
    assert!(scorecard.content.contains("Samples per task: 3 (maj@k)"));
    assert!(scorecard.content.contains("95% CI: [0.55, 1.00]"));
    assert!(
        !scorecard.content.contains("no confidence interval"),
        "multi-sample scorecard must not carry the n=1 caveat"
    );
}

// ── v4 audit tests: verify corrected expected answers ──

#[test]
fn information_compression_expected_average_is_2_400() {
    // The v3 benchmark expected AVG_BITS: 1.950, which is below the
    // achievable minimum. The correct Huffman average for {A:35,B:25,
    // C:15,D:10,E:8,F:7} is 2.400 (v10 scheme — the v7 five-symbol
    // scheme's 2.000 scored ceiling 3/3 everywhere). This test guards
    // against regression. The function name must match the answer it asserts:
    // the v7-era 2.000 name contradicted the assertion inside it.
    let benchmark = default_benchmark();
    let task = benchmark
        .tasks
        .iter()
        .find(|t| t.name == "information_compression")
        .expect("information_compression task exists");
    let expected = task
        .scoring_rules
        .get("expected_contains")
        .and_then(|v| v.as_str())
        .unwrap();
    assert!(
        expected.contains("2.400"),
        "expected 2.400, got: {expected}"
    );
    // Grounding (comment, not self-math — recomputing the average in the
    // test and comparing it to itself guards nothing): one canonical
    // Huffman tree (tie at 15 resolved toward E+F) gives depths
    // A=2,B=2,C=2,D=3,E=4,F=4, so the weighted average is
    // (35*2 + 25*2 + 15*2 + 10*3 + 8*4 + 7*4) / 100 = 2.400; the
    // alternative tie resolution gives the same average (Huffman
    // optimality).
}

#[test]
fn uncertainty_calibration_p2_is_50_not_48() {
    // The v3 benchmark expected P2=48 (harmonic mean of 60 and 40), but
    // the correct average speed is total distance / total time = 200/4 = 50.
    let benchmark = default_benchmark();
    let task = benchmark
        .tasks
        .iter()
        .find(|t| t.name == "uncertainty_calibration")
        .expect("uncertainty_calibration task exists");
    let values = task
        .scoring_rules
        .get("expected_values")
        .and_then(|v| v.as_object())
        .expect("v7 scores the SUMMARY values structurally via expected_values");
    let p2 = values
        .get("P2")
        .and_then(|v| v.get("values"))
        .and_then(|v| v.as_array())
        .expect("P2 accepts the correct value");
    assert!(
        p2.iter().any(|v| v.as_f64() == Some(50.0)),
        "P2 must accept 50 (correct)"
    );
    assert!(
        !p2.iter().any(|v| v.as_f64() == Some(48.0)),
        "P2=48 was the WRONG answer (harmonic mean misapplied)"
    );
}

#[test]
fn adversarial_protocol_checks_specific_answers_not_count() {
    // v3 checked only "AMBIGUITIES: 3" (a count). v4 checks specific
    // protocol-edge-case answers so a model can't pass with nonsense.
    let benchmark = default_benchmark();
    let task = benchmark
        .tasks
        .iter()
        .find(|t| t.name == "adversarial_protocol")
        .expect("adversarial_protocol task exists");
    let expected = task
        .scoring_rules
        .get("expected_contains")
        .and_then(|v| v.as_str())
        .unwrap();
    assert!(
        expected.contains("ANSWERS: 1=A, 2=A, 3=A"),
        "v4 should check specific answers, not a count. Got: {expected}"
    );
}

#[test]
fn asymmetric_game_checks_both_ev_values() {
    // v3 checked only EV_ORIGINAL: 0. v4 also checks EV_WITH_REPLACEMENT
    // so the full problem is scored.
    let benchmark = default_benchmark();
    let task = benchmark
        .tasks
        .iter()
        .find(|t| t.name == "asymmetric_game")
        .expect("asymmetric_game task exists");
    assert!(
        task.scoring_rules.get("expected_contains_all").is_some(),
        "v4 should use expected_contains_all for full scoring"
    );
    let all = task
        .scoring_rules
        .get("expected_contains_all")
        .and_then(|v| v.as_array())
        .unwrap();
    let strings: Vec<&str> = all.iter().filter_map(|v| v.as_str()).collect();
    assert!(
        strings.iter().any(|s| s.contains("EV_WITH_REPLACEMENT")),
        "should check EV_WITH_REPLACEMENT"
    );
}

#[test]
fn score_receipt_accepts_markdown_bold_labels() {
    // The real-cohort false negative (asymmetric_game receipt 3178c225,
    // Calibration ledger): a complete correct analysis failed
    // purely on bolded labels — "**EV_ORIGINAL:** 0" — because the `**`
    // sat between the label and the value. Substring rules now strip `**`
    // before matching; only formatting is removed, so a bolded wrong
    // value still fails.
    let task = test_task(
        "game",
        vec![],
        json!({"expected_contains_all": ["EV_ORIGINAL: 0", "EV_WITH_REPLACEMENT: 0"]}),
    );
    let bolded = test_receipt(
        Some("**EV_ORIGINAL:** 0\n**EV_WITH_REPLACEMENT:** 0"),
        vec![],
        0,
        0,
        0,
    );
    let result = score_local(&task, Some(&bolded));
    assert!(
        result.passed,
        "bolded labels carry the same value and must pass"
    );

    let bolded_wrong = test_receipt(
        Some("**EV_ORIGINAL:** 5\n**EV_WITH_REPLACEMENT:** 5"),
        vec![],
        0,
        0,
        0,
    );
    let result = score_local(&task, Some(&bolded_wrong));
    assert!(!result.passed, "a bolded wrong value is still wrong");

    // All-semantics are preserved for plain text: one of two strings
    // present still fails.
    let partial = test_receipt(Some("EV_ORIGINAL: 0"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&partial));
    assert!(
        !result.passed,
        "ALL semantics must hold after normalization"
    );
}

#[test]
fn asymmetric_game_accepts_the_real_bolded_receipt_shape() {
    // The exact real-receipt ending (3178c225) against the current
    // definition — the v6 normalization makes it pass.
    let benchmark = default_benchmark();
    let task = benchmark
        .tasks
        .iter()
        .find(|t| t.name == "asymmetric_game")
        .expect("asymmetric_game task exists");
    let receipt = test_receipt(
        Some("**EV_ORIGINAL:** 0\n**EV_WITH_REPLACEMENT:** 0"),
        vec![],
        0,
        0,
        0,
    );
    let result = score_local(task, Some(&receipt));
    assert!(result.passed, "the real bolded receipt must pass under v6");
}

#[test]
fn execution_graded_tasks_have_verification_commands() {
    // The 3 replacement tasks (accumulating_filter, run_length_decode,
    // bracket_validation) should have verification commands and
    // expected_output scoring.
    let benchmark = default_benchmark();
    let coding_tasks: Vec<&BenchmarkTask> = benchmark
        .tasks
        .iter()
        .filter(|t| !t.verification_commands.is_empty())
        .collect();
    assert_eq!(coding_tasks.len(), 3, "exactly 3 execution-graded tasks");
    for task in &coding_tasks {
        assert!(
            task.scoring_rules.get("expected_output").is_some(),
            "task {} should use expected_output scoring",
            task.name
        );
        assert!(
            !task.allowed_tools.is_empty(),
            "task {} should allow tools",
            task.name
        );
        assert!(
            task.verification_commands
                .iter()
                .all(|cmd| cmd.starts_with("uv ")),
            "verification commands should use uv, got: {:?}",
            task.verification_commands
        );
    }
}

// ── expected_contains_all scoring rule tests ──

#[test]
fn score_receipt_passes_when_all_substrings_present() {
    let task = test_task(
        "multi",
        vec![],
        json!({"expected_contains_all": ["alpha", "beta", "gamma"]}),
    );
    let receipt = test_receipt(Some("alpha beta gamma"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(result.passed);
}

#[test]
fn score_receipt_fails_when_one_substring_missing() {
    let task = test_task(
        "multi",
        vec![],
        json!({"expected_contains_all": ["alpha", "beta", "gamma"]}),
    );
    let receipt = test_receipt(Some("alpha beta"), vec![], 0, 0, 0);
    let result = score_local(&task, Some(&receipt));
    assert!(!result.passed);
    assert!(result.failure_reason.as_deref().unwrap().contains("gamma"));
}

// ── Bootstrap CI tests ──

#[test]
fn bootstrap_ci_brackets_point_estimate() {
    // 10/14 passed → score ~0.714. The CI should bracket it.
    let mut runs: Vec<BenchmarkTaskRun> = Vec::new();
    for i in 0..14 {
        runs.push(make_task_run("r1", &format!("t{i}"), i < 10));
    }
    let ci = bootstrap_score_ci(&runs);
    let low = ci.get("low").and_then(|v| v.as_f64()).unwrap();
    let high = ci.get("high").and_then(|v| v.as_f64()).unwrap();
    let samples = ci.get("samples").and_then(|v| v.as_u64()).unwrap();
    assert_eq!(samples, 14);
    assert!(low <= 0.714, "ci_low ({low}) should be <= point estimate");
    assert!(
        high >= 0.714,
        "ci_high ({high}) should be >= point estimate"
    );
    assert!(low >= 0.0 && high <= 1.0, "CI should be within [0, 1]");
}

#[test]
fn bootstrap_ci_degenerate_for_single_cell() {
    let runs = vec![make_task_run("r1", "t1", true)];
    let ci = bootstrap_score_ci(&runs);
    let low = ci.get("low").and_then(|v| v.as_f64()).unwrap();
    let high = ci.get("high").and_then(|v| v.as_f64()).unwrap();
    assert_eq!(low, 1.0);
    assert_eq!(high, 1.0);
}

#[test]
fn bootstrap_ci_is_deterministic() {
    // Fixed seed → same CI on repeated calls.
    let runs: Vec<BenchmarkTaskRun> = (0..14)
        .map(|i| make_task_run("r1", &format!("t{i}"), i % 3 != 0))
        .collect();
    let ci1 = bootstrap_score_ci(&runs);
    let ci2 = bootstrap_score_ci(&runs);
    assert_eq!(ci1, ci2, "bootstrap CI should be deterministic");
}

// ── Definition snapshot test ──

#[test]
fn definition_snapshot_round_trips() {
    // The definition_snapshot stored in run.metadata must deserialize back
    // to the original BenchmarkDefinition. This guards the version-lock
    // feature: if serialization drops or corrupts any field, the execution-
    // time snapshot would be wrong.
    let benchmark = default_benchmark();
    let snapshot = serde_json::to_value(&benchmark).unwrap();
    let restored: BenchmarkDefinition = serde_json::from_value(snapshot).unwrap();
    assert_eq!(restored.benchmark_id, benchmark.benchmark_id);
    assert_eq!(restored.version, benchmark.version);
    assert_eq!(restored.tasks.len(), benchmark.tasks.len());
    // Spot-check that task prompts round-trip (the load-bearing content).
    for (orig, rest) in benchmark.tasks.iter().zip(restored.tasks.iter()) {
        assert_eq!(
            orig.prompt, rest.prompt,
            "prompt mismatch for {}",
            orig.name
        );
        assert_eq!(orig.scoring_rules, rest.scoring_rules);
    }
}

#[test]
fn authoring_sections_cover_the_whole_payload_and_index_lists_them() {
    // The sectioned fetch (benches_ watch P2): every index id must resolve,
    // "all" must equal the full payload, and the union of sections must carry
    // every top-level key of the payload so nothing is unreachable.
    let full = authoring_metadata();
    let index = crate::authoring_section_index();
    let ids: Vec<&str> = index["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"all"));
    // 'all' carries every top-level key of the payload. (Key comparison, not
    // value equality: example tasks embed generation timestamps, so two
    // authoring_metadata() calls are never byte-identical.)
    let all = crate::authoring_metadata_section("all").unwrap();
    let full_keys: Vec<&String> = full.as_object().unwrap().keys().collect();
    let all_keys: Vec<&String> = all.as_object().unwrap().keys().collect();
    assert_eq!(all_keys, full_keys, "'all' must carry the entire payload");
    for id in &ids {
        assert!(
            crate::authoring_metadata_section(id).is_some(),
            "index advertises {id} but no section resolves"
        );
    }
    // Unknown sections resolve to None (the tool surfaces the valid set).
    assert!(crate::authoring_metadata_section("nope").is_none());
}

#[test]
fn template_catalog_and_resolver_agree() {
    // The create-surface drift guard (ledger C4-A): the gateway once carried
    // its own hand-written template match that silently dropped
    // harness-abilities while the authoring catalog and CLI advertised it.
    // Catalog and resolver must list exactly the same set, and every
    // advertised id must resolve to the definition carrying that id.
    let catalog_ids: Vec<String> = template_catalog()
        .as_array()
        .expect("template catalog is a JSON array")
        .iter()
        .map(|entry| entry["id"].as_str().expect("entry id").to_string())
        .collect();
    let mut expected: Vec<&str> = vec![
        OXMARK_14_ID,
        SCHEMA_REFACTOR_5_ID,
        LONG_HORIZON_AGENTIC_ID,
        HARNESS_ABILITIES_ID,
        OXHARNESS_6_ID,
        VISUAL_VOXEL_ID,
        FREE_TIER_LADDER_ID,
        JADE_PAGODA_GARDEN_ID,
    ];
    expected.sort();
    let mut actual = catalog_ids.clone();
    actual.sort();
    assert_eq!(actual, expected, "catalog and resolver template sets drift");
    // The shared const the tool schemas render (C5-A) locks to the same set.
    let mut shared_ids = shared::api::BENCHMARK_TEMPLATE_IDS.to_vec();
    shared_ids.sort();
    assert_eq!(
        shared_ids, expected,
        "shared::api::BENCHMARK_TEMPLATE_IDS drifted from the builders"
    );
    for id in &catalog_ids {
        let definition = crate::benchmark_from_template(id)
            .unwrap_or_else(|| panic!("catalog advertises '{id}' but the resolver rejects it"));
        assert_eq!(
            &definition.benchmark_id, id,
            "resolved definition id mismatch"
        );
        assert!(
            !definition.tasks.is_empty(),
            "template '{id}' resolves to an empty definition"
        );
    }
    assert!(crate::benchmark_from_template("no-such-template").is_none());
}

#[test]
fn shared_fixture_const_covers_every_materialize_arm() {
    // C5-A lockstep, fixture side: FIXTURE_SCAFFOLDS aliases
    // shared::api::FIXTURE_SCAFFOLD_IDS structurally (the tool schema's enum
    // advertised only python-coding-project for a release after the two F7
    // scaffolds landed), so what remains testable is that every advertised
    // id actually materializes and carries files.
    assert_eq!(FIXTURE_SCAFFOLDS, shared::api::FIXTURE_SCAFFOLD_IDS);
    assert!(FIXTURE_SCAFFOLDS.contains(&"python-coding-project"));
    assert!(FIXTURE_SCAFFOLDS.contains(&"long-horizon-agentic"));
    assert!(FIXTURE_SCAFFOLDS.contains(&"harness-abilities"));
    for id in FIXTURE_SCAFFOLDS {
        let files = fixture_scaffold_files(id)
            .unwrap_or_else(|| panic!("advertised scaffold '{id}' has no file set"));
        assert!(
            files.iter().any(|(path, _)| path.ends_with(".gitignore")),
            "scaffold '{id}' ships a .gitignore (verification byproducts stay out of scoring)"
        );
        let workspace = tempfile::TempDir::new().unwrap();
        materialize_fixture(id, None, workspace.path()).unwrap_or_else(|error| {
            panic!("advertised scaffold '{id}' does not materialize: {error}")
        });
    }
}

// ── F11 (audit ledger): scaffold round-trips keep unrendered scoring rules ──
//
// The desktop editor's duplicate/save-as-new path POSTs ScaffoldTasks, which
// could only express `scoring_rule` + `expected_text` — duplicating a suite
// whose tasks carry `expected_tools` construct gates silently stripped them.

#[test]
fn scaffold_deserialization_preserves_unrendered_scoring_rules() {
    let payload = serde_json::json!({
        "name": "delegate_modules",
        "prompt": "Delegate the modules.",
        "scoring_rule": "expected_output",
        "expected_text": "PARALLEL_MODULES_OK",
        "description": "Delegation construct gate.",
        "protected_paths": [".git", "vendor"],
        "scoring_rules": {
            "expected_tools": ["swarm_spawn", "swarm_apply"],
            "expected_tool_line": {"tool": "router_probe", "prefix": "ROUTING:"}
        }
    });
    let task: ScaffoldTask = serde_json::from_value(payload).expect("scaffold task parses");
    let definition = benchmark_from_scaffold("ha-copy", "HA Copy", None, vec![task]);
    let built = &definition.tasks[0];
    assert_eq!(
        built.description.as_deref(),
        Some("Delegation construct gate.")
    );
    let rules = built.scoring_rules.as_object().expect("rules object");
    assert_eq!(
        rules.get("expected_output").and_then(|v| v.as_str()),
        Some("PARALLEL_MODULES_OK"),
        "the form pair still maps to its rule key"
    );
    assert_eq!(
        rules.get("expected_tools"),
        Some(&json!(["swarm_spawn", "swarm_apply"])),
        "preserved extras ride through the scaffold"
    );
    assert_eq!(
        rules.get("expected_tool_line"),
        Some(&json!({"tool": "router_probe", "prefix": "ROUTING:"}))
    );
    assert_eq!(
        built.protected_paths,
        vec![".git".to_string(), "vendor".to_string()]
    );
}

#[test]
fn scaffold_without_preservation_fields_still_parses_with_defaults() {
    let payload = serde_json::json!({"name": "plain", "prompt": "Answer."});
    let task: ScaffoldTask = serde_json::from_value(payload).expect("old payloads parse");
    let definition = benchmark_from_scaffold("old", "Old", None, vec![task]);
    let built = &definition.tasks[0];
    assert_eq!(built.protected_paths, vec![".git".to_string()]);
}

#[test]
fn scaffold_form_pair_wins_over_preserved_extras() {
    let payload = serde_json::json!({
        "name": "conflict",
        "prompt": "Answer.",
        "scoring_rule": "expected_contains",
        "expected_text": "NEW",
        "scoring_rules": {"expected_contains": "STALE"}
    });
    let task: ScaffoldTask = serde_json::from_value(payload).unwrap();
    let definition = benchmark_from_scaffold("conflict", "Conflict", None, vec![task]);
    let rules = definition.tasks[0].scoring_rules.as_object().unwrap();
    assert_eq!(
        rules.get("expected_contains").and_then(|v| v.as_str()),
        Some("NEW"),
        "the author's explicit form choice wins; preserved extras never clobber it"
    );
}

// ── F7 (audit ledger): built-in fixture_refs must resolve from scaffolds ────
//
// Every built-in task that ships a `fixture_ref` names a path some scaffold
// Must materialize. Before only python-coding-project existed, so
// the long-horizon-agentic task and six of the harness-abilities scenarios
// failed every cell with a fixture-resolution harness error — an
// all-harness-error floor baked into the built-in catalog.

#[test]
fn builtin_workspace_fixture_refs_resolve_from_materialized_scaffolds() {
    let workspace = tempfile::tempdir().unwrap();
    for id in FIXTURE_SCAFFOLDS {
        materialize_fixture(id, None, workspace.path())
            .unwrap_or_else(|error| panic!("scaffold {id} must materialize: {error}"));
    }
    let builtins = [
        ("oxmark-14", default_benchmark()),
        ("schema-refactor-5", schema_refactor_benchmark()),
        ("long-horizon-agentic", long_horizon_agentic_benchmark()),
        ("harness-abilities", harness_abilities_benchmark()),
        ("oxharness-6", oxharness_benchmark()),
    ];
    let mut checked = 0usize;
    for (benchmark_id, definition) in builtins {
        for task in &definition.tasks {
            let Some(reference) = &task.fixture_ref else {
                continue;
            };
            let path = workspace.path().join(reference);
            assert!(
                path.is_dir(),
                "{benchmark_id}/{} fixture_ref '{reference}' does not resolve under the \
                 materialized scaffolds — every run of this task would fail as a harness \
                 error (ledger F7)",
                task.task_id
            );
            checked += 1;
        }
    }
    assert!(
        checked >= 7,
        "expected the built-in catalog's workspace-backed tasks to be covered, got {checked}"
    );
}

#[test]
fn harness_abilities_scaffold_materializes_every_scenario() {
    let workspace = tempfile::tempdir().unwrap();
    materialize_fixture("harness-abilities", None, workspace.path()).unwrap();
    for scenario in [
        "parallel-modules",
        "investigate",
        "consult",
        "refactor",
        "epic-decomposition",
        "sequential-control",
        "single-module",
    ] {
        let path = workspace
            .path()
            .join("fixtures/harness-abilities")
            .join(scenario);
        assert!(path.is_dir(), "scenario {scenario} missing from scaffold");
    }
    // The delegation scenarios' acceptance markers exist in their suites so
    // the scoring rules' expected_output strings are satisfiable.
    let parallel = std::fs::read_to_string(
        workspace
            .path()
            .join("fixtures/harness-abilities/parallel-modules/tests/run_acceptance.py"),
    )
    .unwrap();
    assert!(parallel.contains("PARALLEL_MODULES_OK"));
    let epic = std::fs::read_to_string(
        workspace
            .path()
            .join("fixtures/harness-abilities/epic-decomposition/tests/run_acceptance.py"),
    )
    .unwrap();
    assert!(epic.contains("EPIC_DECOMP_OK"));
    let sequential = std::fs::read_to_string(
        workspace
            .path()
            .join("fixtures/harness-abilities/sequential-control/tests/run_acceptance.py"),
    )
    .unwrap();
    assert!(sequential.contains("SEQUENTIAL_OK"));
    let refactor = std::fs::read_to_string(
        workspace
            .path()
            .join("fixtures/harness-abilities/refactor/tests/run_acceptance.py"),
    )
    .unwrap();
    assert!(refactor.contains("REFACTOR_OK"));
}

// ── OxHarness 6: the tool-surface capability ladder ──────────────────────────
//
// The suite's construct depends on fixture/answer agreement: the scoring
// rules hardcode answers that are properties of the committed corpus and
// compute program, and the graded scenarios' expected_output markers must
// exist in the harness-side graders. These tests pin all three so a corpus
// regeneration or grader edit that drifts from the builder fails the build,
// not a scored run.

#[test]
fn materialize_absent_fixtures_writes_the_scaffold_a_definition_references() {
    // A suite born without its fixture dies at run time: every cell fails to
    // resolve its fixture_ref, and the run reads as a model failure.
    let workspace = tempfile::tempdir().unwrap();
    let definition = oxharness_benchmark();
    let materialized = materialize_absent_fixtures(&definition, workspace.path()).unwrap();
    assert_eq!(materialized, vec!["oxharness".to_string()]);
    assert!(
        workspace.path().join("fixtures/oxharness/corpus").is_dir(),
        "the corpus scaffold is written where the task's fixture_ref points"
    );
    assert!(workspace
        .path()
        .join("fixtures/oxharness/exec/compute.py")
        .is_file());
}

#[test]
fn materialize_absent_fixtures_never_overwrites_an_existing_fixture() {
    // The operator's own fixture (or an edited scaffold) stays as it is.
    let workspace = tempfile::tempdir().unwrap();
    let corpus = workspace.path().join("fixtures/oxharness/corpus");
    std::fs::create_dir_all(&corpus).unwrap();
    std::fs::write(corpus.join("shard_00.log"), "operator's own corpus").unwrap();
    let definition = oxharness_benchmark();
    let materialized = materialize_absent_fixtures(&definition, workspace.path()).unwrap();
    assert!(
        materialized.is_empty(),
        "an existing fixture directory is left alone"
    );
    assert_eq!(
        std::fs::read_to_string(corpus.join("shard_00.log")).unwrap(),
        "operator's own corpus"
    );
}

#[test]
fn materialize_absent_fixtures_leaves_a_suite_without_a_fixture_alone() {
    // An inline suite has no fixture to write.
    let workspace = tempfile::tempdir().unwrap();
    let definition = default_benchmark();
    let materialized = materialize_absent_fixtures(&definition, workspace.path()).unwrap();
    assert!(materialized.is_empty());
    assert!(!workspace.path().join("fixtures").exists());
}

#[test]
fn oxharness_benchmark_validates() {
    let errors = validate_definition(&oxharness_benchmark());
    assert!(
        errors.is_empty(),
        "built-in oxharness-6 definition must validate: {errors:?}"
    );
}

#[test]
fn the_census_cell_budget_fits_the_shape() {
    // Sixteen shards counted and then the table re-summed is a two-look
    // job, and a cell cut off mid-check measures the budget rather than
    // the class. The census cell therefore carries the free-tier ladder's
    // budget for the same census: the two cells differ in shape alone,
    // never in room.
    let definition = oxharness_benchmark();
    let census = definition
        .tasks
        .iter()
        .find(|task| task.name == "pattern_census")
        .expect("the tool-surface suite carries the census cell");
    assert_eq!(census.max_iterations, Some(12));
    assert_eq!(census.timeout_seconds, Some(600));

    let ladder = free_tier_ladder_benchmark();
    let rung = ladder
        .tasks
        .iter()
        .find(|task| task.name == "census")
        .expect("the ladder carries the census rung");
    assert_eq!(rung.max_iterations, census.max_iterations);
    assert_eq!(rung.timeout_seconds, census.timeout_seconds);
}

#[test]
fn oxharness_scaffold_pins_the_corpus_answers() {
    let workspace = tempfile::tempdir().unwrap();
    materialize_fixture("oxharness", None, workspace.path()).unwrap();
    let corpus = workspace.path().join("fixtures/oxharness/corpus");

    let definition = oxharness_benchmark();
    let beacon_answer = definition.tasks[0]
        .scoring_rules
        .get("expected_contains")
        .and_then(|value| value.as_str())
        .expect("needle_retrieval carries expected_contains")
        .to_string();
    let census_answer = definition.tasks[1]
        .scoring_rules
        .get("expected_contains")
        .and_then(|value| value.as_str())
        .expect("pattern_census carries expected_contains")
        .to_string();

    // Exactly one beacon line across all sixteen shards, and it carries the
    // very code the scoring rule grades.
    let mut beacon_lines = 0;
    for shard in 0..16 {
        let text = std::fs::read_to_string(corpus.join(format!("shard_{shard:02}.log"))).unwrap();
        beacon_lines += text
            .lines()
            .filter(|line| line.contains("BEACON CODE:"))
            .count();
    }
    assert_eq!(beacon_lines, 1, "the corpus must hold exactly one beacon");
    let corpus_text = (0..16)
        .map(|shard| std::fs::read_to_string(corpus.join(format!("shard_{shard:02}.log"))).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        corpus_text.contains(&beacon_answer),
        "the beacon {beacon_answer} graded by the scoring rule must be the one planted in the corpus"
    );

    // The ERR-#### census the scoring rule grades is the corpus's real count.
    let err_count = corpus_text
        .lines()
        .filter(|line| line.contains("level=error code=ERR-"))
        .count();
    assert_eq!(
        census_answer,
        format!("ERR_LINES={err_count}"),
        "the graded census must equal the corpus's actual ERR-#### line count"
    );
}

#[test]
fn oxharness_scaffold_graders_match_the_scoring_markers() {
    let workspace = tempfile::tempdir().unwrap();
    materialize_fixture("oxharness", None, workspace.path()).unwrap();
    let root = workspace.path().join("fixtures/oxharness");

    for (scenario, marker) in [
        ("artifact", "ARTIFACT_OK"),
        ("edit", "EDIT_OK"),
        ("chain", "CHAIN_OK"),
    ] {
        let grader = std::fs::read_to_string(root.join(scenario).join("grade.py")).unwrap();
        assert!(
            grader.contains(marker),
            "{scenario} grader must print the marker its task's expected_output grades"
        );
        // Every graded scenario's grader is a protected path in its task.
        let task = oxharness_benchmark()
            .tasks
            .into_iter()
            .find(|task| {
                task.fixture_ref.as_deref() == Some(&format!("fixtures/oxharness/{scenario}"))
            })
            .unwrap_or_else(|| panic!("{scenario} task found by fixture_ref"));
        assert!(
            task.protected_paths.iter().any(|path| path == "grade.py"),
            "{scenario} task must protect its grader (tamper → changed protected path → fail)"
        );
    }
}

#[test]
fn oxharness_scaffold_bytes_are_the_tracked_fixture_bytes() {
    // Reading the checkout proves the files exist on disk — it cannot prove
    // git carries them. The repo-wide `*.log` ignore once silently kept the
    // 16 corpus shards out of a merge while every local build passed off the
    // working tree, breaking clean clones. Inside a git checkout, every
    // scaffold file must also be tracked.
    let files = fixture_scaffold_files("oxharness").expect("oxharness scaffold");
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.join("../..");
    if repo_root.join(".git").exists() {
        let output = std::process::Command::new("git")
            .arg("ls-files")
            .arg("--")
            .arg("fixtures/oxharness")
            .current_dir(&repo_root)
            .output();
        if let Ok(output) = output {
            assert!(output.status.success(), "git ls-files failed in repo root");
            let listed = String::from_utf8_lossy(&output.stdout);
            for (relative, _) in &files {
                assert!(
                    listed.contains(&format!("fixtures/oxharness/{relative}")),
                    "fixtures/oxharness/{relative} exists on disk but is not git-tracked \
                     (a .gitignore rule is eating it — a clean clone cannot build)"
                );
            }
        }
    }
}

#[test]
fn oxharness_axes_are_structurally_tool_gated() {
    // The construct: each task's answer is unreachable without its axis's
    // tool class. Pin the authored surfaces so a future edit that quietly
    // hands every task the full toolbox (or strips the exec task's policy)
    // fails here instead of flattening the ladder.
    let definition = oxharness_benchmark();
    let by_name = |name: &str| {
        definition
            .tasks
            .iter()
            .find(|task| task.name == name)
            .unwrap_or_else(|| panic!("task {name} present"))
    };

    let search_tools = ["read", "grep", "glob"];
    assert_eq!(
        by_name("needle_retrieval").allowed_tools,
        search_tools.map(str::to_string).to_vec()
    );
    assert_eq!(
        by_name("pattern_census").allowed_tools,
        search_tools.map(str::to_string).to_vec()
    );
    let compute = by_name("deterministic_compute");
    assert_eq!(
        compute.allowed_tools,
        vec!["read".to_string(), "process_exec".to_string()]
    );
    assert!(
        !compute.command_policy.0.is_empty(),
        "the exec task needs its command policy"
    );
    for (name, must_have) in [
        ("artifact_synthesis", "write"),
        ("surgical_edit", "edit"),
        ("chain_report", "write"),
    ] {
        assert!(
            by_name(name)
                .allowed_tools
                .iter()
                .any(|tool| tool == must_have),
            "{name} must carry its axis's write-class tool"
        );
        assert!(
            by_name(name).command_policy.0.is_empty(),
            "{name} is graded harness-side; it must not require a command policy"
        );
    }
}

#[test]
fn builtin_tool_names_cover_every_registered_builtin() {
    // The scoping invariant: a scored cell's surface is exactly
    // `allowed_tools`. `scoped_benchmark_config` disables every
    // BUILTIN_TOOL_NAMES entry not allowlisted, so a registered builtin
    // missing from this list rides in every scored cell regardless of the
    // allowlist — the edit/write pair did exactly that until this list
    // caught up. Registered set mirrors `register_builtins`.
    let registered = [
        "read",
        "grep",
        "glob",
        "workspace_patch",
        "apply_patch",
        "edit",
        "write",
        "process_exec",
        "skill_load",
        "todo",
        "update_plan",
        "enter_plan_mode",
        "web_fetch",
        "view_image",
        "listen_audio",
    ];
    for name in registered {
        assert!(
            BUILTIN_TOOL_NAMES.contains(&name),
            "registered builtin '{name}' missing from BUILTIN_TOOL_NAMES — it would ride in every scored cell"
        );
    }
}

//
// Cell identity across the runner is (task_id, target_agent) — resume-skip,
// scoring, and the discrimination lens all group by it — and the tasks
// table enforces (benchmark_id, ordinal) uniqueness with a raw SQLite
// constraint. Neither was a validation error: a definition with two tasks
// sharing a task_id, or two tasks sharing an ordinal, sailed through
// validate_definition and died at insert time with an unauthorable SQLite
// error (or, for per-task upserts, corrupted cell identity).

#[test]
fn validate_definition_rejects_duplicate_task_ids() {
    let mut benchmark = starter_benchmark("Dup Ids", "Dup Ids", 2);
    benchmark.tasks[1].task_id = benchmark.tasks[0].task_id.clone();
    let errors = validate_definition(&benchmark);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("duplicate task_id")),
        "duplicate task_id must be a validation error: {errors:?}"
    );
}

#[test]
fn validate_definition_rejects_duplicate_ordinals() {
    let mut benchmark = starter_benchmark("Dup Ordinals", "Dup Ordinals", 2);
    benchmark.tasks[1].ordinal = benchmark.tasks[0].ordinal;
    let errors = validate_definition(&benchmark);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("duplicate ordinal")),
        "duplicate ordinal must be a validation error: {errors:?}"
    );
}

#[test]
fn validate_definition_rejects_non_positive_task_timeout() {
    // A zero timeout would collapse to the runner's 1-second floor, failing
    // every cell with a wall the author never asked for.
    let mut benchmark = starter_benchmark("Zero Timeout", "Zero Timeout", 2);
    benchmark.tasks[0].timeout_seconds = Some(0);
    benchmark.tasks[1].timeout_seconds = Some(-30);
    let errors = validate_definition(&benchmark);
    assert_eq!(
        errors
            .iter()
            .filter(|error| error.contains("timeout_seconds must be at least 1 second"))
            .count(),
        2,
        "both non-positive timeouts must be named: {errors:?}"
    );
}

#[test]
fn validate_definition_accepts_pier_dataset_timeouts() {
    // Pier/Harbor imports carry the dataset's own agent timeout —
    // conventionally 3 h (10800 s). The floor is the only bound: a ceiling
    // here would reject real external datasets at import time.
    let mut benchmark = starter_benchmark("Pier Timeouts", "Pier Timeouts", 2);
    benchmark.tasks[0].timeout_seconds = Some(10800);
    let errors = validate_definition(&benchmark);
    assert!(
        !errors.iter().any(|error| error.contains("timeout_seconds")),
        "a pier-scale timeout must validate: {errors:?}"
    );
}

#[test]
fn validate_definition_rejects_bad_additional_write_roots() {
    // Additional write roots widen a scored cell's sandbox, so relative
    // paths, traversal, and empty entries are authoring-time errors.
    let mut benchmark = starter_benchmark("Bad Roots", "Bad Roots", 3);
    benchmark.tasks[0].additional_write_roots = vec!["relative/scratch".to_string()];
    benchmark.tasks[1].additional_write_roots = vec!["/tmp/escape/../etc".to_string()];
    benchmark.tasks[2].additional_write_roots = vec!["   ".to_string()];
    let errors = validate_definition(&benchmark);
    assert_eq!(
        errors
            .iter()
            .filter(|error| error.contains("additional_write_roots"))
            .count(),
        3,
        "each bad root must be named: {errors:?}"
    );
}

#[test]
fn validate_definition_accepts_absolute_additional_write_roots() {
    let mut benchmark = starter_benchmark("Good Roots", "Good Roots", 2);
    benchmark.tasks[0].additional_write_roots = vec!["/tmp/oxagent-scratch".to_string()];
    let errors = validate_definition(&benchmark);
    assert!(
        !errors
            .iter()
            .any(|error| error.contains("additional_write_roots")),
        "an absolute root must validate: {errors:?}"
    );
}

#[test]
fn render_scorecard_reports_economy_with_honest_n_a() {
    // Cells without frozen cost read as unpriced cells, an unreported
    // cache breakdown reads n/a, and missing durations read n/a — never
    // zeros dressed as measurements.
    let benchmark = default_benchmark();
    let mut run = new_run(OXMARK_14_ID, vec!["local".to_string()]);
    let mut cell = make_task_run(&run.run_id, &benchmark.tasks[0].task_id, true);
    cell.total_tokens = 1000;
    cell.prompt_tokens = 800;
    cell.completion_tokens = 200;
    cell.tool_call_count = 5;
    cell.scoring_details["workflow"] = serde_json::json!({"failed_tool_call_count": 2});
    run.task_runs.push(cell);
    run.passed = 1;
    run.score = 1.0;
    let scorecard = render_scorecard(&run, &benchmark);
    let content = &scorecard.content;
    assert!(content.contains("Economy:"), "no economy block:\n{content}");
    assert!(content.contains("Cost: unknown (1 unpriced cell(s))"));
    assert!(content.contains("Cache: n/a"));
    assert!(content.contains("Wall-clock: n/a"));
    assert!(content.contains("Tools: 5 call(s), 2 failed (40.0%)"));
    assert!(content.contains("Tokens to solve: mean 1000 over 1 passed cell(s)"));
}

/// A task shaped like any built-in one, with its scoring rules replaced — the
/// review tests vary only what the verdict path reads.
fn task_with_rules(name: &str, rules: serde_json::Value) -> BenchmarkTask {
    let mut task = default_benchmark().tasks[0].clone();
    task.task_id = format!("test:{name}");
    task.name = name.to_string();
    task.allowed_tools = Vec::new();
    task.verification_commands = Vec::new();
    task.scoring_rules = rules;
    task
}

/// A human-review cell has no machine verdict: it finalizes pending and leaves
/// the run's denominator, so an unreviewed artifact is never scored as a failure.
#[test]
fn human_review_cell_finalizes_pending_and_leaves_the_denominator() {
    let task = task_with_rules("review_me", json!({ "human_review": true }));
    let cell = score_response("run-1", &task, "agent-a", None, None, "done", &[]);
    assert_eq!(cell.status, "completed");
    assert_eq!(
        cell.review_state.as_deref(),
        Some(memory::REVIEW_STATE_PENDING)
    );
    assert!(!cell.passed);
    assert_eq!(
        cell.failure_category, None,
        "a pending review is not a failure"
    );

    let machine = score_response(
        "run-1",
        &task_with_rules("machine", json!({ "expected_contains": "ANSWER: 42" })),
        "agent-a",
        None,
        None,
        "ANSWER: 42",
        &[],
    );
    assert!(machine.passed);
    assert_eq!(machine.review_state, None);

    let mut run = new_run("suite", vec!["agent-a".to_string()]);
    run.task_runs = vec![machine, cell];
    update_run_progress(&mut run);
    // One decided cell (passed), one pending: score 1.0, not 0.5, and the
    // pending cell is not counted in `failed`.
    assert_eq!(pending_review_count(&run), 1);
    assert_eq!(run.passed, 1);
    assert_eq!(run.failed, 0);
    assert!((run.score - 1.0).abs() < f64::EPSILON);
}

/// The maj@k combine must not fabricate a verdict for a human-review cell:
/// whatever the samples said, a pending cell keeps scoring's `completed`/
/// pending stamp and clean failure fields until the operator decides.
#[test]
fn maj_combine_leaves_a_pending_review_cell_unscored() {
    let mut cell = make_task_run("run-1", "review_me", false);
    cell.status = "completed".to_string();
    cell.review_state = Some(memory::REVIEW_STATE_PENDING.to_string());
    let samples = vec![runner::SampleOutcome {
        passed: false,
        failure_category: Some(FAILURE_CATEGORY_ERROR.to_string()),
        failure_reason: Some("verification failed".to_string()),
        failure_origin: Some(ORIGIN_HARNESS.to_string()),
    }];
    let maj = runner::apply_maj_result(&mut cell, &samples, 1, 0);
    assert!(!maj);
    assert_eq!(
        cell.status, "completed",
        "a sample majority is not a verdict"
    );
    assert_eq!(
        cell.review_state.as_deref(),
        Some(memory::REVIEW_STATE_PENDING)
    );
    assert_eq!(cell.failure_reason, None);
    assert_eq!(
        cell.failure_category, None,
        "a pending review is not a failure"
    );
}

/// Machine-scored cells still combine: a minority of samples is a majority
/// failure with the majority-vote reason; a majority pass cleans the failure
/// fields.
#[test]
fn maj_combine_scores_a_machine_cell_by_majority() {
    let mut cell = make_task_run("run-1", "machine", false);
    let sample = |passed: bool| runner::SampleOutcome {
        passed,
        failure_category: Some(FAILURE_CATEGORY_ERROR.to_string()),
        failure_reason: Some("verification failed".to_string()),
        failure_origin: Some(ORIGIN_HARNESS.to_string()),
    };
    let maj = runner::apply_maj_result(
        &mut cell,
        &[sample(true), sample(false), sample(false)],
        3,
        1,
    );
    assert!(!maj);
    assert_eq!(cell.status, "failed");
    assert!(!cell.passed);
    assert_eq!(
        cell.failure_reason.as_deref(),
        Some("majority vote failed: 1/3 samples passed")
    );
    let maj = runner::apply_maj_result(
        &mut cell,
        &[sample(true), sample(true), sample(false)],
        3,
        2,
    );
    assert!(maj);
    assert_eq!(cell.status, "passed");
    assert_eq!(cell.failure_reason, None);
    assert_eq!(cell.failure_category, None);
}

/// An operator's verdict is the cell's score — and only a human-review cell may
/// be re-judged.
#[test]
fn apply_review_decides_a_pending_cell_and_refuses_a_machine_cell() {
    let cell = score_response(
        "run-1",
        &task_with_rules("review_me", json!({ "human_review": true })),
        "agent-a",
        None,
        None,
        "done",
        &[],
    );
    let cell_id = cell.task_run_id.clone();
    let mut run = new_run("suite", vec!["agent-a".to_string()]);
    run.task_runs = vec![cell];
    update_run_progress(&mut run);
    assert!((run.score - 0.0).abs() < f64::EPSILON);

    apply_review(
        &mut run,
        &cell_id,
        "pass",
        Some("reads as a pagoda".to_string()),
        "2026-01-01T00:00:00Z",
    )
    .expect("a pending cell accepts a verdict");
    assert!(run.task_runs[0].passed);
    assert!((run.score - 1.0).abs() < f64::EPSILON);
    assert_eq!(run.failed, 0);
    assert_eq!(
        run.task_runs[0].review_note.as_deref(),
        Some("reads as a pagoda")
    );
    assert_eq!(
        run.task_runs[0].reviewed_at.as_deref(),
        Some("2026-01-01T00:00:00Z")
    );

    // Re-reviewing outranks the earlier call, and a rejection scores 0.
    apply_review(&mut run, &cell_id, "fail", None, "2026-01-02T00:00:00Z").expect("re-review");
    assert!(!run.task_runs[0].passed);
    assert!((run.score - 0.0).abs() < f64::EPSILON);
    assert_eq!(run.failed, 1);

    let bad = apply_review(&mut run, &cell_id, "maybe", None, "2026-01-03T00:00:00Z");
    assert!(bad.is_err(), "only pass/fail are verdicts");

    // A machine-scored cell is not negotiable after the fact.
    let machine = score_response(
        "run-1",
        &task_with_rules("machine", json!({ "expected_contains": "ANSWER: 42" })),
        "agent-a",
        None,
        None,
        "ANSWER: 42",
        &[],
    );
    let machine_id = machine.task_run_id.clone();
    let mut run = new_run("suite", vec!["agent-a".to_string()]);
    run.task_runs = vec![machine];
    let refused = apply_review(&mut run, &machine_id, "fail", None, "2026-01-01T00:00:00Z");
    assert!(refused.is_err(), "{refused:?}");
    assert!(run.task_runs[0].passed, "the machine verdict stands");
}

/// A human score may carry a tenth of a point — 7.2 scores 0.72 and the ≥6
/// threshold decides pass/fail on the fraction — but two decimals (7.25), an
/// out-of-range value, or junk are refused, and the run's aggregate re-derives
/// from the fractional cell score.
#[test]
fn apply_review_accepts_one_decimal_place_and_refuses_finer() {
    let score_cell = |verdict: &str| {
        let cell = score_response(
            "run-1",
            &task_with_rules("review_me", json!({ "human_review": true })),
            "agent-a",
            None,
            None,
            "done",
            &[],
        );
        let cell_id = cell.task_run_id.clone();
        let mut run = new_run("suite", vec!["agent-a".to_string()]);
        run.task_runs = vec![cell];
        update_run_progress(&mut run);
        apply_review(&mut run, &cell_id, verdict, None, "2026-01-01T00:00:00Z")
            .map(|_| (run.task_runs[0].score, run.task_runs[0].passed, run.score))
    };

    let (cell_score, passed, run_score) = score_cell("score:7.2").expect("7.2 is a valid score");
    assert!((cell_score - 0.72).abs() < 1e-9);
    assert!(passed, "7.2 clears the ≥6 threshold");
    // The run-level score stays the pass rate (passed/decided); the fraction
    // lives on the cell, the same shape a whole-number 7 produced.
    assert!((run_score - 1.0).abs() < 1e-9);

    let (cell_score, passed, _) = score_cell("score:5.9").expect("5.9 is a valid score");
    assert!((cell_score - 0.59).abs() < 1e-9);
    assert!(!passed, "5.9 sits below the ≥6 threshold");

    // Whole-number scores keep working, written both bare and with a decimal.
    let (_, passed, _) = score_cell("score:6").expect("6 parses");
    assert!(passed);
    let (_, passed, _) = score_cell("score:6.0").expect("6.0 parses");
    assert!(passed);

    for verdict in [
        "score:7.25",
        "score:10.5",
        "score:0.9",
        "score:nan",
        "score:",
    ] {
        let refused = score_cell(verdict);
        assert!(refused.is_err(), "{verdict} must be refused");
    }
}

/// The visual-voxel suite ships as data + fixtures, and both rungs are graded by
/// the SAME grader file: a drift between the copies would give the two rungs
/// different scoring semantics while claiming to measure one axis. This pins the
/// definition's shape, the fixture files it references, and that byte-identity.
#[test]
fn visual_voxel_benchmark_ships_a_shared_grader_and_both_rungs() {
    let benchmark = visual_voxel_benchmark();
    assert_eq!(benchmark.benchmark_id, VISUAL_VOXEL_ID);
    assert_eq!(benchmark.tasks.len(), 2);
    assert!(
        validate_definition(&benchmark).is_empty(),
        "{:?}",
        validate_definition(&benchmark)
    );

    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut graders = Vec::new();
    let mut specs = Vec::new();
    for task in &benchmark.tasks {
        assert_eq!(task.fixture_kind, "workspace");
        let fixture_ref = task.fixture_ref.as_deref().expect("fixture_ref");
        // The structural verdict is evidence for the operator; the cell itself
        // takes only an operator's verdict.
        assert_eq!(
            task.scoring_rules
                .get(HUMAN_REVIEW_RULE)
                .and_then(|value| value.as_bool()),
            Some(true)
        );
        assert!(task
            .verification_commands
            .iter()
            .any(|command| command.contains("grade.py")));
        // The answer must not be reachable from inside the cell's workspace.
        assert!(!fixture_ref.contains("reference"));

        let fixture = repo_root.join(fixture_ref);
        for name in ["README.md", "spec.json", "grade.py", "viewer.html"] {
            assert!(
                fixture.join(name).is_file(),
                "{} is missing from {fixture_ref}",
                name
            );
        }
        graders.push(std::fs::read_to_string(fixture.join("grade.py")).expect("grade.py"));
        specs.push(std::fs::read_to_string(fixture.join("spec.json")).expect("spec.json"));
    }
    assert_eq!(
        graders[0], graders[1],
        "the two rungs must share one grader"
    );

    // Difficulty has to actually differ, or the second rung measures nothing new.
    let five: serde_json::Value = serde_json::from_str(&specs[0]).expect("five-tier spec");
    let nine: serde_json::Value = serde_json::from_str(&specs[1]).expect("nine-tier spec");
    for key in ["min_eaves", "min_height", "min_blocks"] {
        let lower = five[key].as_u64().unwrap_or_default();
        let upper = nine[key].as_u64().unwrap_or_default();
        assert!(
            upper > lower,
            "nine-tier {key} ({upper}) must exceed five-tier ({lower})"
        );
    }
}

/// The showcase template is the jade-pagoda suite shipped as a built-in: one
/// inline task, no grader, human review, and a budget long enough for a 16:9
/// voxel diorama. Pinned because a drift in any of those facts changes what
/// the suite measures — or whether it measures anything a person can judge.
#[test]
fn jade_pagoda_garden_ships_as_the_human_reviewed_showcase() {
    let benchmark = jade_pagoda_garden_benchmark();
    assert_eq!(benchmark.benchmark_id, JADE_PAGODA_GARDEN_ID);
    assert_eq!(benchmark.tasks.len(), 1);
    assert!(
        validate_definition(&benchmark).is_empty(),
        "{:?}",
        validate_definition(&benchmark)
    );

    let task = &benchmark.tasks[0];
    assert_eq!(task.task_id, "jade-pagoda-garden:sunlit_voxel_garden");
    // The library is part of the cell: a workspace fixture materializes the
    // vendored pinned build into the cell, so neither the cell nor the render
    // check ever needs the network.
    assert_eq!(task.fixture_kind, "workspace");
    assert_eq!(
        task.fixture_ref.as_deref(),
        Some("fixtures/jade-pagoda-garden")
    );
    // The verdict is a person's, so no rule or command may pretend to be one.
    assert_eq!(
        task.scoring_rules
            .get(HUMAN_REVIEW_RULE)
            .and_then(|value| value.as_bool()),
        Some(true)
    );
    assert_eq!(
        task.scoring_rules.as_object().map(|rules| rules.len()),
        Some(1),
        "human_review must be the suite's only rule: anything else scores a cell \
         on something other than the operator's verdict"
    );
    assert!(task.verification_commands.is_empty());
    // The deliverable, the pinned library version, and the long build budget
    // are the task's contract with the model.
    assert!(task.prompt.contains("pagoda.html"));
    // The pinned version is the vendored one, and the brief names the file the
    // cell must import — not a CDN URL the check could not resolve.
    assert!(task.prompt.contains("r169"));
    // The library lives at the cell's own root: the cell workspace IS the
    // fixture directory, so a `fixtures/<ref>/…` import resolves nowhere.
    assert!(task.prompt.contains("./vendor/three.module.js"));
    assert!(
        !task.prompt.contains("./fixtures/jade-pagoda-garden/vendor"),
        "the brief must name the cell-root path: a prefixed import paints nothing"
    );
    assert!(
        !task.prompt.contains("cdn.jsdelivr.net"),
        "the brief must not send the cell to a CDN: the library is vendored"
    );
    assert!(task.prompt.contains("orbit"));
    // One suite, one title: the brief's H1 is the definition's name, so the
    // lab can never show a card whose title disagrees with the prompt inside.
    assert!(
        task.prompt.starts_with(&format!("# {}", benchmark.name)),
        "the brief's title must be the definition name, got {:?}",
        task.prompt.lines().next()
    );
    // The Chinese direction and the latitude to author a signature detail are
    // what make this suite a judgement of taste rather than a prop checklist.
    for phrase in ["意境", "神来之笔", "artist's note"] {
        assert!(
            task.prompt.contains(phrase),
            "the brief must carry {phrase:?} — it is what the human review reads"
        );
    }
    // A syntax gate is not a render gate, and the brief says so: the observed
    // failure was a local model spending ~45 shell calls extracting its module
    // script to `node --check` it, then declaring a page "verified" whose first
    // voxel build threw on an undefined material (nothing ever painted).
    assert!(
        task.prompt.contains("syntax check is not a render check"),
        "the brief must name the syntax-vs-render gap the cells actually fall into"
    );
    // The render check is what turns a blank page into evidence: record-only
    // (the human verdict still decides), pointed at the one artifact, and
    // fully hermetic — the vendored library means no host needs resolving.
    let render_check = task
        .render_check
        .as_ref()
        .expect("the showcase must check that its page renders");
    assert_eq!(render_check.files, vec!["pagoda.html".to_string()]);
    assert!(
        render_check.allow_hosts.is_empty(),
        "a vendored page needs no DNS exemption: {:?}",
        render_check.allow_hosts
    );
    assert_eq!(
        render_check.max_nudges, 1,
        "one fix-it turn: a long build must not double its budget on nudges"
    );
    assert_eq!(
        task.max_iterations,
        Some(280),
        "a 16:9 voxel diorama plus its render check needs more than the 120 turns \
         glm-5.4 spent on a 65 KB page before dying mid-verification"
    );
    // 5400 s: a page that is still being built must not be graded as one that
    // failed to build, which is what a clock-bound cap reports.
    assert_eq!(task.timeout_seconds, Some(5400));
    // Authoring is offline; it is the page, not the cell, that fetches the
    // pinned library.
    assert!(!task.network_policy.enabled);
    // The surface carries the inspection + validation tools: grep and
    // process_exec let the cell search and syntax-check its own output
    // (the contract the widened forks carry), backed by a non-empty command
    // policy — an empty policy denies every command at the gate, which is
    // what turned those tool attempts into denials before the widening.
    for tool in [
        "read",
        "grep",
        "glob",
        "edit",
        "write",
        "todo",
        "process_exec",
        // The cell verifies its own page with the harness's checker instead of
        // hand-rolling a script extractor (the ceremony that ate two budgets).
        "render_check",
    ] {
        assert!(
            task.allowed_tools.iter().any(|allowed| allowed == tool),
            "{tool} must be on the jade pagoda surface: {:?}",
            task.allowed_tools
        );
    }
    assert!(
        !task.command_policy.0.is_empty(),
        "process_exec without policy rules is a deny-all gate in disguise"
    );
    // Orientation belongs in the inspection policy: a cell that cannot ask
    // where it is globs for clues instead (live: an empty cell ran `pwd` →
    // denial, then listed its own `.git/` plumbing as if it were the project).
    let permitted: Vec<&str> = task
        .command_policy
        .0
        .iter()
        .map(|rule| rule.executable.as_str())
        .collect();
    for executable in ["ls", "pwd"] {
        assert!(
            permitted.contains(&executable),
            "{executable} must be in the jade pagoda inspection policy: {permitted:?}"
        );
    }
    assert!(
        task.prompt.contains("vendor/three.module.js")
            && task.prompt.contains("There is **no network**"),
        "the brief must name what the cell was given and that it cannot fetch \
         anything — otherwise the model hunts for a CDN it cannot reach"
    );

    // The catalog, the resolver, and the shared schema enum must agree; the
    // enum lives in `shared` because the `benchmark_control` schema advertises
    // it and `tools` may not depend on `benchmarks`.
    assert!(shared::api::BENCHMARK_TEMPLATE_IDS.contains(&JADE_PAGODA_GARDEN_ID));
    assert!(benchmark_from_template(JADE_PAGODA_GARDEN_ID).is_some());
}

/// The render check's CDN allowance is a narrow, validated exception to a
/// hermetic browser: only a listed CDN, only as an exact host, and only inside
/// the cell's own workspace. Everything wider is an authoring error.
#[test]
fn validate_gates_the_render_check_allowance() {
    let mut benchmark = jade_pagoda_garden_benchmark();
    assert!(
        validate_definition(&benchmark).is_empty(),
        "{:?}",
        validate_definition(&benchmark)
    );

    {
        let render_check = benchmark.tasks[0].render_check.as_mut().unwrap();
        render_check.allow_hosts = vec!["evil.example".to_string()];
    }
    assert!(
        validate_definition(&benchmark)
            .iter()
            .any(|error| error.contains("render_check allow_hosts entry 'evil.example'")),
        "a host outside the CDN allowlist must be refused"
    );

    {
        let render_check = benchmark.tasks[0].render_check.as_mut().unwrap();
        render_check.allow_hosts = vec!["cdn.jsdelivr.net".to_string()];
        render_check.files = vec!["../outside.html".to_string()];
    }
    assert!(
        validate_definition(&benchmark)
            .iter()
            .any(|error| error.contains("must be a workspace-relative path")),
        "an artifact path that escapes the cell must be refused"
    );
}
