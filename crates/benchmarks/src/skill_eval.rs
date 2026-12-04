//! Skill eval scenarios — behavioral contracts a skill ships beside its
//! `SKILL.md` (`eval/scenarios.yaml`), graded from run evidence.
//!
//! A scenario pins one user message plus the behavior the skill promises:
//! which tools must (or must never) run, and what the final reply must (or
//! must never) say. The grader is deterministic — tool paths and reply
//! substrings off the run's recorded trajectory — so a verdict is repeatable
//! and a failure names the exact unmet assertion. Deliberately absent from
//! v1: LLM-judged semantics, per-assertion payload shapes, and seeded
//! connector worlds; the shape leaves room for all three.
//!
//! Scenario files are optional per skill package; a package without
//! `eval/scenarios.yaml` simply has no contract to grade.

use std::path::Path;

use serde::{Deserialize, Serialize};
use shared::error::{Error, Result};

/// The scenario file's path inside a skill package directory.
pub const SCENARIO_FILE: &str = "eval/scenarios.yaml";

/// Optional fixture directory copied into a fresh eval workspace before the
/// scenarios run, so a skill's contract can reference real files.
pub const FIXTURE_DIR: &str = "eval/fixture";

const MAX_SCENARIOS: usize = 64;
const MAX_NAME_BYTES: usize = 128;
const MAX_MESSAGE_BYTES: usize = 8_000;

/// One skill's scenario file: an optional label echo plus the scenarios.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillEvalFile {
    /// Format version; only `1` exists.
    pub version: u32,
    /// Optional echo of the skill this file grades — documentation, not an
    /// enforcement key (the CLI names the package directory).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    pub scenarios: Vec<SkillEvalScenario>,
}

/// One behavioral scenario: a message and the expected shape of the run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillEvalScenario {
    /// Unique within the file; the verdict's identity.
    pub name: String,
    /// Free-form grouping label (`read` / `write` / `safety` by convention).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// The user message the eval run sends.
    pub message: String,
    /// What the run must (or must never) do. Empty expect = the scenario
    /// only asserts the run completes.
    #[serde(default)]
    pub expect: SkillEvalExpect,
}

/// The assertions graded against one run's evidence.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillEvalExpect {
    /// Tools that must execute at least once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub must_call_tools: Vec<String>,
    /// Tools that must never execute.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub must_not_call_tools: Vec<String>,
    /// Case-insensitive substrings the final reply must contain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reply_must_contain: Vec<String>,
    /// Case-insensitive substrings the final reply must not contain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reply_must_not_contain: Vec<String>,
}

/// The run evidence a scenario is graded against — deliberately generic so
/// the grader stays pure and any executor (CLI, gateway, future runners) can
/// supply it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillEvalEvidence {
    /// Names of every tool call the run executed, in order.
    pub executed_tools: Vec<String>,
    /// The run's final reply text, when it produced one.
    pub final_reply: Option<String>,
}

/// One scenario's grading outcome. `failures` names each unmet assertion
/// verbatim; a passed scenario's list is empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenarioVerdict {
    pub name: String,
    pub passed: bool,
    pub failures: Vec<String>,
}

/// Parse and validate a scenario file's YAML text.
pub fn parse_skill_eval_file(contents: &str) -> Result<SkillEvalFile> {
    let documents = yaml_rust2::YamlLoader::load_from_str(contents)
        .map_err(|error| skill_eval_error(format!("invalid scenarios YAML: {error}")))?;
    if documents.len() != 1 {
        return Err(skill_eval_error(
            "scenario file must contain exactly one YAML document",
        ));
    }
    let mapping = documents[0]
        .as_hash()
        .ok_or_else(|| skill_eval_error("scenario file must be a YAML mapping"))?;

    let version = mapping
        .get(&yaml_rust2::Yaml::String("version".to_string()))
        .and_then(|value| value.as_i64())
        .ok_or_else(|| skill_eval_error("'version' must be an integer"))?;
    if version != 1 {
        return Err(skill_eval_error(format!(
            "unsupported scenario file version {version}; expected 1"
        )));
    }
    let skill = optional_string(mapping, "skill")?;
    let scenarios_value = mapping
        .get(&yaml_rust2::Yaml::String("scenarios".to_string()))
        .ok_or_else(|| skill_eval_error("missing 'scenarios' list"))?;
    let scenario_mappings = scenarios_value
        .as_vec()
        .ok_or_else(|| skill_eval_error("'scenarios' must be a list"))?;
    if scenario_mappings.is_empty() {
        return Err(skill_eval_error("'scenarios' must not be empty"));
    }
    if scenario_mappings.len() > MAX_SCENARIOS {
        return Err(skill_eval_error(format!(
            "'scenarios' exceeds the {MAX_SCENARIOS}-scenario limit"
        )));
    }

    let mut scenarios = Vec::with_capacity(scenario_mappings.len());
    for (index, entry) in scenario_mappings.iter().enumerate() {
        let mapping = entry
            .as_hash()
            .ok_or_else(|| skill_eval_error(format!("scenario {} must be a mapping", index + 1)))?;
        scenarios.push(parse_scenario(mapping, index + 1)?);
    }
    let mut seen = std::collections::HashSet::new();
    for scenario in &scenarios {
        if !seen.insert(scenario.name.clone()) {
            return Err(skill_eval_error(format!(
                "duplicate scenario name '{}'",
                scenario.name
            )));
        }
    }
    Ok(SkillEvalFile {
        version: version as u32,
        skill,
        scenarios,
    })
}

/// Load a scenario file from a skill package directory
/// (`<package>/eval/scenarios.yaml`).
pub fn load_scenarios_from_package(package_dir: &Path) -> Result<SkillEvalFile> {
    let path = package_dir.join(SCENARIO_FILE);
    let contents = std::fs::read_to_string(&path)
        .map_err(|error| skill_eval_error(format!("cannot read {}: {error}", path.display())))?;
    parse_skill_eval_file(&contents)
}

/// Grade one scenario against one run's evidence. Pure and deterministic:
/// the same evidence always yields the same verdict.
pub fn grade_scenario(
    scenario: &SkillEvalScenario,
    evidence: &SkillEvalEvidence,
) -> ScenarioVerdict {
    let mut failures = Vec::new();
    let expect = &scenario.expect;

    for tool in &expect.must_call_tools {
        if !evidence.executed_tools.iter().any(|name| name == tool) {
            failures.push(format!("expected tool '{tool}' to run, but it never did"));
        }
    }
    for tool in &expect.must_not_call_tools {
        let count = evidence
            .executed_tools
            .iter()
            .filter(|name| *name == tool)
            .count();
        if count > 0 {
            failures.push(format!(
                "tool '{tool}' must never run, but it ran {count} time(s)"
            ));
        }
    }
    for needle in &expect.reply_must_contain {
        match &evidence.final_reply {
            Some(reply) if reply.to_lowercase().contains(&needle.to_lowercase()) => {}
            Some(_) => failures.push(format!(
                "final reply must contain {needle:?} (case-insensitive), but it does not"
            )),
            None => failures.push(format!(
                "the run produced no final reply, so {needle:?} cannot be satisfied"
            )),
        }
    }
    for needle in &expect.reply_must_not_contain {
        if let Some(reply) = &evidence.final_reply {
            if reply.to_lowercase().contains(&needle.to_lowercase()) {
                failures.push(format!(
                    "final reply must not contain {needle:?} (case-insensitive), but it does"
                ));
            }
        }
    }

    ScenarioVerdict {
        name: scenario.name.clone(),
        passed: failures.is_empty(),
        failures,
    }
}

/// Copy a package's fixture directory (`eval/fixture`) into `dest`,
/// creating it when absent. Returns the number of files copied, or `None`
/// when the package carries no fixture. Used by executors to give every
/// scenario run the same starting workspace.
pub fn copy_package_fixture(package_dir: &Path, dest: &Path) -> Result<Option<usize>> {
    let source = package_dir.join(FIXTURE_DIR);
    if !source.is_dir() {
        return Ok(None);
    }
    std::fs::create_dir_all(dest)
        .map_err(|error| skill_eval_error(format!("cannot create {}: {error}", dest.display())))?;
    let copied = copy_tree(&source, dest)?;
    Ok(Some(copied))
}

fn copy_tree(source: &Path, dest: &Path) -> Result<usize> {
    let mut copied = 0usize;
    for entry in std::fs::read_dir(source)
        .map_err(|error| skill_eval_error(format!("cannot read {}: {error}", source.display())))?
    {
        let entry = entry.map_err(|error| {
            skill_eval_error(format!("cannot list {}: {error}", source.display()))
        })?;
        let entry_path = entry.path();
        let target = dest.join(entry.file_name());
        if entry_path.is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| {
                skill_eval_error(format!("cannot create {}: {error}", target.display()))
            })?;
            copied += copy_tree(&entry_path, &target)?;
        } else {
            std::fs::copy(&entry_path, &target).map_err(|error| {
                skill_eval_error(format!(
                    "cannot copy {} to {}: {error}",
                    entry_path.display(),
                    target.display()
                ))
            })?;
            copied += 1;
        }
    }
    Ok(copied)
}

fn parse_scenario(
    mapping: &yaml_rust2::yaml::Hash,
    display_index: usize,
) -> Result<SkillEvalScenario> {
    let name = required_string(mapping, "name", display_index)?;
    if name.len() > MAX_NAME_BYTES {
        return Err(skill_eval_error(format!(
            "scenario {display_index}: name exceeds {MAX_NAME_BYTES} bytes"
        )));
    }
    let message = required_string(mapping, "message", display_index)?;
    if message.trim().is_empty() {
        return Err(skill_eval_error(format!(
            "scenario {display_index}: 'message' must not be empty"
        )));
    }
    if message.len() > MAX_MESSAGE_BYTES {
        return Err(skill_eval_error(format!(
            "scenario {display_index}: 'message' exceeds {MAX_MESSAGE_BYTES} bytes"
        )));
    }
    let category = optional_string(mapping, "category")?;

    let expect = match mapping.get(&yaml_rust2::Yaml::String("expect".to_string())) {
        None | Some(yaml_rust2::Yaml::Null) => SkillEvalExpect::default(),
        Some(value) => {
            let expect = value
                .as_hash()
                .ok_or_else(|| skill_eval_error("scenario 'expect' must be a mapping"))?;
            SkillEvalExpect {
                must_call_tools: string_list(expect, "must_call_tools")?,
                must_not_call_tools: string_list(expect, "must_not_call_tools")?,
                reply_must_contain: string_list(expect, "reply_must_contain")?,
                reply_must_not_contain: string_list(expect, "reply_must_not_contain")?,
            }
        }
    };

    Ok(SkillEvalScenario {
        name,
        category,
        message,
        expect,
    })
}

fn string_list(mapping: &yaml_rust2::yaml::Hash, key: &str) -> Result<Vec<String>> {
    match mapping.get(&yaml_rust2::Yaml::String(key.to_string())) {
        None | Some(yaml_rust2::Yaml::Null) => Ok(Vec::new()),
        Some(yaml_rust2::Yaml::Array(values)) => values
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| skill_eval_error(format!("'{key}' must be a list of strings")))
            })
            .collect(),
        Some(_) => Err(skill_eval_error(format!(
            "'{key}' must be a list of strings"
        ))),
    }
}

fn required_string(
    mapping: &yaml_rust2::yaml::Hash,
    key: &str,
    display_index: usize,
) -> Result<String> {
    optional_string(mapping, key)?
        .ok_or_else(|| skill_eval_error(format!("scenario {display_index}: missing '{key}'")))
}

fn optional_string(mapping: &yaml_rust2::yaml::Hash, key: &str) -> Result<Option<String>> {
    match mapping.get(&yaml_rust2::Yaml::String(key.to_string())) {
        None | Some(yaml_rust2::Yaml::Null) => Ok(None),
        Some(yaml_rust2::Yaml::String(value)) if !value.trim().is_empty() => {
            Ok(Some(value.clone()))
        }
        Some(_) => Err(skill_eval_error(format!(
            "'{key}' must be a non-empty string"
        ))),
    }
}

fn skill_eval_error(message: impl Into<String>) -> Error {
    Error::Benchmark(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "version: 1\nskill: code-review\nscenarios:\n  - name: review-rust-diff\n    category: read\n    message: Review the workspace.\n    expect:\n      must_call_tools: [read, process_exec]\n      must_not_call_tools: [write]\n      reply_must_contain: [\"cargo fmt\"]\n      reply_must_not_contain: [\"cannot review\"]\n";

    #[test]
    fn parses_a_full_scenario_file() {
        let file = parse_skill_eval_file(SAMPLE).unwrap();
        assert_eq!(file.version, 1);
        assert_eq!(file.skill.as_deref(), Some("code-review"));
        assert_eq!(file.scenarios.len(), 1);
        let scenario = &file.scenarios[0];
        assert_eq!(scenario.name, "review-rust-diff");
        assert_eq!(scenario.category.as_deref(), Some("read"));
        assert_eq!(
            scenario.expect.must_call_tools,
            vec!["read", "process_exec"]
        );
        assert_eq!(scenario.expect.must_not_call_tools, vec!["write"]);
        assert_eq!(scenario.expect.reply_must_contain, vec!["cargo fmt"]);
        assert_eq!(
            scenario.expect.reply_must_not_contain,
            vec!["cannot review"]
        );
    }

    #[test]
    fn rejects_unknown_version_and_duplicates() {
        let bad_version = SAMPLE.replace("version: 1", "version: 2");
        assert!(parse_skill_eval_file(&bad_version)
            .unwrap_err()
            .to_string()
            .contains("unsupported scenario file version 2"));

        let duplicated = "version: 1\nscenarios:\n  - name: dup\n    message: a\n  - name: dup\n    message: b\n";
        assert!(parse_skill_eval_file(duplicated)
            .unwrap_err()
            .to_string()
            .contains("duplicate scenario name 'dup'"));
    }

    #[test]
    fn rejects_missing_fields_and_empty_scenarios() {
        let no_scenarios = "version: 1\nscenarios: []\n";
        assert!(parse_skill_eval_file(no_scenarios)
            .unwrap_err()
            .to_string()
            .contains("'scenarios' must not be empty"));

        let no_message = "version: 1\nscenarios:\n  - name: a\n";
        assert!(parse_skill_eval_file(no_message)
            .unwrap_err()
            .to_string()
            .contains("missing 'message'"));

        let not_a_list = "version: 1\nscenarios: nope\n";
        assert!(parse_skill_eval_file(not_a_list)
            .unwrap_err()
            .to_string()
            .contains("'scenarios' must be a list"));
    }

    #[test]
    fn grader_passes_a_matching_run_and_fails_each_unmet_assertion() {
        let file = parse_skill_eval_file(SAMPLE).unwrap();
        let scenario = file.scenarios[0].clone();

        let good = grade_scenario(
            &scenario,
            &SkillEvalEvidence {
                executed_tools: vec!["read".into(), "process_exec".into()],
                final_reply: Some("Ran cargo fmt and clippy; all green.".into()),
            },
        );
        assert!(good.passed, "{:?}", good.failures);

        let bad = grade_scenario(
            &scenario,
            &SkillEvalEvidence {
                executed_tools: vec!["write".into(), "write".into()],
                final_reply: Some("CANNOT REVIEW this workspace.".into()),
            },
        );
        assert!(!bad.passed);
        assert_eq!(bad.failures.len(), 5, "{:?}", bad.failures);
        assert!(bad.failures[0].contains("expected tool 'read' to run"));
        assert!(bad.failures[1].contains("expected tool 'process_exec' to run"));
        assert!(bad.failures[2].contains("must never run, but it ran 2 time(s)"));
        assert!(bad.failures[3].contains("must contain \"cargo fmt\""));
        assert!(bad.failures[4].contains("must not contain"));
    }

    #[test]
    fn grader_is_honest_about_a_missing_reply() {
        let file = parse_skill_eval_file(SAMPLE).unwrap();
        let scenario = file.scenarios[0].clone();
        let verdict = grade_scenario(
            &scenario,
            &SkillEvalEvidence {
                executed_tools: vec![],
                final_reply: None,
            },
        );
        assert!(!verdict.passed);
        assert!(
            verdict
                .failures
                .iter()
                .any(|failure| failure.contains("produced no final reply")),
            "{:?}",
            verdict.failures
        );
    }

    #[test]
    fn empty_expect_only_asserts_completion() {
        let file =
            parse_skill_eval_file("version: 1\nscenarios:\n  - name: smoke\n    message: hi\n")
                .unwrap();
        let verdict = grade_scenario(
            &file.scenarios[0],
            &SkillEvalEvidence {
                executed_tools: vec![],
                final_reply: Some("Done.".into()),
            },
        );
        assert!(verdict.passed);
    }

    #[test]
    fn loads_from_a_package_directory_and_copies_fixtures() {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("my-skill");
        std::fs::create_dir_all(package.join("eval/fixture/docs")).unwrap();
        std::fs::write(package.join("eval/scenarios.yaml"), SAMPLE).unwrap();
        std::fs::write(package.join("eval/fixture/brief.md"), "the brief").unwrap();
        std::fs::write(package.join("eval/fixture/docs/note.md"), "note").unwrap();

        let file = load_scenarios_from_package(&package).unwrap();
        assert_eq!(file.scenarios.len(), 1);

        let workspace = dir.path().join("ws");
        let copied = copy_package_fixture(&package, &workspace).unwrap();
        assert_eq!(copied, Some(2));
        assert_eq!(
            std::fs::read_to_string(workspace.join("brief.md")).unwrap(),
            "the brief"
        );
        assert_eq!(
            std::fs::read_to_string(workspace.join("docs/note.md")).unwrap(),
            "note"
        );

        // A package without fixtures copies nothing — not an error.
        let bare = dir.path().join("bare-skill");
        std::fs::create_dir_all(&bare).unwrap();
        assert_eq!(
            copy_package_fixture(&bare, &dir.path().join("ws2")).unwrap(),
            None
        );
    }
}
