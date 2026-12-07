//! Contamination-surface extraction for benchmark tasks.
//!
//! A benchmark's exact grading strings (`expected_contains` and friends) are
//! its contamination surface: if an exact expected-answer string is public on
//! the web (a leaked dataset, a solved write-up, a training-corpus dump),
//! models can pattern-match the grader instead of solving the task. This
//! module extracts those strings and classifies which ones are *searchable* —
//! long and distinctive enough that an exact-phrase web search over them
//! produces a meaningful contamination signal. `oxagent benchmark
//! Contamination-check` is the CLI surface; the audit protocol is
//! The calibration loop's lens 3. The audit ran the protocol: all 11
//! distinctive v7 strings returned no public exact matches.

use memory::BenchmarkTask;

/// Minimum length (bytes) for an expected string to be web-searchable as an
/// exact phrase. Shorter strings match too much incidental text to be a
/// Contamination signal — the audit confirmed the v7 suite's
/// searchable strings are all ≥ 11 chars.
pub const MIN_DISTINCTIVE_STRING_CHARS: usize = 8;

/// One exact expected string extracted from a task's scoring rules.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ContaminationItem {
    /// Scoring-rule key (e.g. `expected_contains`, `expected_values.P1`).
    pub rule: String,
    /// The exact string (`expected_values` flattened to `LABEL=<accepted>`).
    pub text: String,
    /// Whether an exact-phrase web search over `text` is meaningful.
    pub distinctive: bool,
    /// Why it is (or isn't) searchable.
    pub reason: String,
}

/// Extract every exact expected string a task grades against, classified for
/// contamination-searchability.
pub fn contamination_items(task: &BenchmarkTask) -> Vec<ContaminationItem> {
    let mut items = Vec::new();
    if let Some(text) = task
        .scoring_rules
        .get("expected_contains")
        .and_then(|value| value.as_str())
    {
        items.push(classify("expected_contains", text.to_string()));
    }
    for rule in ["expected_contains_all", "expected_contains_any"] {
        if let Some(list) = task
            .scoring_rules
            .get(rule)
            .and_then(|value| value.as_array())
        {
            for value in list.iter().filter_map(|value| value.as_str()) {
                items.push(classify(rule, value.to_string()));
            }
        }
    }
    if let Some(text) = task
        .scoring_rules
        .get("expected_output")
        .and_then(|value| value.as_str())
    {
        // Execution-graded: the token is produced by running the agent's code
        // in an isolated cell. Its public presence is not contamination of the
        // graded surface — the verification gate is the construct (a model
        // could echo the token and still fail verification).
        items.push(ContaminationItem {
            rule: "expected_output".to_string(),
            text: text.to_string(),
            distinctive: false,
            reason: "execution-graded — the verification command must produce it; \
                 public presence is not a graded-surface leak"
                .to_string(),
        });
    }
    if let Some(values) = task
        .scoring_rules
        .get("expected_values")
        .and_then(|value| value.as_object())
    {
        for (label, accepted) in values {
            items.push(ContaminationItem {
                rule: format!("expected_values.{label}"),
                text: format!("{label}=<{accepted}>"),
                distinctive: false,
                reason: "numeric tolerance — not phrase-searchable; audit the prompt instead"
                    .to_string(),
            });
        }
    }
    items
}

fn classify(rule: &str, text: String) -> ContaminationItem {
    let distinctive =
        text.len() >= MIN_DISTINCTIVE_STRING_CHARS && text.chars().any(|c| c.is_ascii_uppercase());
    let reason = if distinctive {
        "searchable exact phrase".to_string()
    } else {
        "too short or no uppercase — matches too much incidental text; \
         audit the prompt instead"
            .to_string()
    };
    ContaminationItem {
        rule: rule.to_string(),
        text,
        distinctive,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task_with(rules: serde_json::Value) -> BenchmarkTask {
        BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: "t:task".to_string(),
            benchmark_id: "t".to_string(),
            ordinal: 0,
            name: "task".to_string(),
            description: None,
            prompt: "do the thing".to_string(),
            fixture_kind: "inline".to_string(),
            fixture_ref: None,
            allowed_tools: Vec::new(),
            allowed_skills: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: rules,
            max_iterations: Some(2),
            timeout_seconds: Some(600),
            protected_paths: Vec::new(),
            command_policy: shared::command_policy::CommandPolicy::default(),
            network_policy: shared::command_policy::NetworkPolicy::default(),
            attachments: Vec::new(),
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn long_uppercase_expected_string_is_distinctive() {
        let items = contamination_items(&task_with(serde_json::json!({
            "expected_contains": "VERDICT: PROVEN, UNPROVEN, DISPROVEN, DISPROVEN"
        })));
        assert_eq!(items.len(), 1);
        assert!(items[0].distinctive, "{:?}", items[0].reason);
    }

    #[test]
    fn short_or_lowercase_expected_string_is_not_distinctive() {
        let items = contamination_items(&task_with(serde_json::json!({
            "expected_contains": "ok"
        })));
        assert!(!items[0].distinctive);
        let items = contamination_items(&task_with(serde_json::json!({
            "expected_contains": "the answer is hidden in the prompt"
        })));
        assert!(!items[0].distinctive);
    }

    #[test]
    fn expected_output_is_execution_graded_not_distinctive() {
        let items = contamination_items(&task_with(serde_json::json!({
            "expected_output": "TESTS_PASSED",
            "requires_changed_file": true
        })));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].rule, "expected_output");
        assert!(!items[0].distinctive);
        assert!(items[0].reason.contains("execution-graded"));
    }

    #[test]
    fn expected_values_flatten_and_are_numeric() {
        let items = contamination_items(&task_with(serde_json::json!({
            "expected_values": {
                "P1": {"tolerance_ratio": 0.01, "values": [60]},
                "P2": {"percent_equivalent": true, "values": [0.507]}
            }
        })));
        assert_eq!(items.len(), 2);
        for item in &items {
            assert!(!item.distinctive, "{item:?}");
            assert!(item.text.starts_with("P1=") || item.text.starts_with("P2="));
        }
    }

    #[test]
    fn contains_all_produces_one_item_per_element() {
        let items = contamination_items(&task_with(serde_json::json!({
            "expected_contains_all": ["ORDER: E1 > E5 > E2 > E3 > E4", "INCONSISTENT: NONE"]
        })));
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| item.distinctive));
    }

    #[test]
    fn v7_default_benchmark_contamination_surface_is_pinned() {
        // The audit searched every distinctive string below; all 13
        // returned no public exact matches. Pins the surface so a future
        // scoring-rule edit that changes a graded string is visible here.
        let benchmark = crate::default_benchmark();
        let mut distinctive = Vec::new();
        for task in &benchmark.tasks {
            for item in contamination_items(task) {
                if item.distinctive {
                    distinctive.push(item.text);
                }
            }
        }
        let expected = [
            "VERDICT: PROVEN, UNPROVEN, DISPROVEN, DISPROVEN",
            "CLASSIFICATION: V, I, V, I, V",
            "ANSWERS: 1=A, 2=A, 3=A",
            "ANSWER: A=KNIGHT, B=KNIGHT, C=KNAVE, D=KNAVE",
            "FIX: line 4",
            "FIX: line 5",
            "FINAL_ANSWER: a",
            "AVG_BITS: 2.400",
            "EV_ORIGINAL: 0",
            "EV_WITH_REPLACEMENT: 0",
            "ORDER: E1 > E5 > E2 > E3 > E4",
            "INCONSISTENT: NONE",
            "DIAGNOSIS: B",
        ];
        assert_eq!(distinctive.len(), expected.len());
        for text in expected {
            assert!(
                distinctive.iter().any(|item| item == text),
                "missing distinctive string {text:?}"
            );
        }
    }
}
