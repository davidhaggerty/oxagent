//! `POST /api/v1/benchmark-authoring/draft` — the mini composer's one-shot
//! generation: an operator's plain-language description becomes a
//! scaffold-shaped benchmark draft they review in the editor before anything
//! persists. Follows the `session_title` one-shot pattern (system prompt from
//! `prompts/`, bounded provider call); the draft is normalized through
//! `benchmark_from_scaffold`, so what the response carries is exactly the
//! definition the create path would store.

use super::{json_error, json_error_message, json_response, TransportState};
use axum::{
    extract::{Json, State},
    http::StatusCode,
    response::Response,
};
use runtime::memory::BenchmarkDefinition;
use serde::{Deserialize, Serialize};

/// Bound on the operator's description so one request cannot smuggle a novel
/// into the provider call.
const MAX_DESCRIPTION_CHARS: usize = 8_000;

/// How long a draft-generation provider call may run before the handler gives
/// up. Longer than the title budget: a full suite draft is a much larger
/// generation than a 3-word title.
const DRAFT_GENERATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DraftBenchmarkRequest {
    description: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Serialize)]
struct DraftBenchmarkResponse {
    benchmark: BenchmarkDefinition,
}

/// The model's output shape before normalization — the scaffold the create
/// path accepts. Typed against `runtime::benchmarks::ScaffoldTask` so a draft
/// that would fail the real create path fails here too.
#[derive(Debug, Deserialize)]
struct DraftScaffold {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    tasks: Vec<runtime::benchmarks::ScaffoldTask>,
}

/// Pull the first JSON object out of a model response: raw JSON, or a fenced
/// ```json block, or prose around one. Returns `None` when no parseable object
/// exists — the caller turns that into a 422 the editor surfaces as a toast.
fn extract_json_object(content: &str) -> Option<serde_json::Value> {
    let stripped = content
        .strip_prefix("```")
        .map(|rest| {
            let end = rest.rfind("```").unwrap_or(rest.len());
            &rest[..end]
        })
        .unwrap_or(content);
    let start = stripped.find('{')?;
    let end = stripped.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str(&stripped[start..=end]).ok()
}

fn parse_draft(content: &str) -> Result<DraftScaffold, String> {
    let value = extract_json_object(content)
        .ok_or_else(|| "the model returned no JSON object".to_string())?;
    let draft: DraftScaffold =
        serde_json::from_value(value).map_err(|error| format!("draft shape invalid: {error}"))?;
    validate_draft(draft)
}

fn validate_draft(draft: DraftScaffold) -> Result<DraftScaffold, String> {
    if draft.tasks.is_empty() {
        return Err("the draft contains no tasks".to_string());
    }
    if draft.tasks.iter().all(|task| task.prompt.trim().is_empty()) {
        return Err("every drafted task is prompt-less".to_string());
    }
    Ok(draft)
}

/// Normalize a validated draft into the definition a save would store:
/// the model's name wins, then the operator's name hint, then a placeholder;
/// the operator's description backs an empty model description. The id always
/// derives from the final name so an operator never inherits a model-invented
/// id.
fn normalize_draft(
    draft: DraftScaffold,
    requested_name: Option<String>,
    description: String,
) -> BenchmarkDefinition {
    let name = draft
        .name
        .filter(|name| !name.trim().is_empty())
        .or(requested_name)
        .unwrap_or_else(|| "AI Draft".to_string());
    let description = draft
        .description
        .filter(|text| !text.trim().is_empty())
        .or(Some(description));
    runtime::benchmarks::benchmark_from_scaffold(&draft_id(&name), &name, description, draft.tasks)
}

/// Derive a definition id from the name when the model supplied none —
/// `benchmark_from_scaffold` slugifies whatever id it is handed.
fn draft_id(name: &str) -> String {
    let slug = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        "ai-draft".to_string()
    } else {
        format!("ai-draft-{slug}")
    }
}

pub(super) async fn draft_benchmark(
    State(state): State<TransportState>,
    Json(request): Json<DraftBenchmarkRequest>,
) -> Response {
    let description = request.description.trim().to_string();
    if description.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "description must not be empty");
    }
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return json_error(
            StatusCode::BAD_REQUEST,
            format!("description exceeds {MAX_DESCRIPTION_CHARS} characters"),
        );
    }
    let agents = state.runtime.generation().agents.clone();
    let provider = match agents.resolve_name(None) {
        Ok(Some(name)) => match agents.provider_for(&name) {
            Ok(provider) => provider,
            Err(error) => return json_error_message(error),
        },
        Ok(None) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "no default agent configured — draft generation needs a provider",
            )
        }
        Err(error) => return json_error_message(error),
    };

    let user_prompt = match request.name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => {
            format!("Suite name the operator chose: {name}\n\nOperator description:\n{description}")
        }
        _ => format!("Operator description:\n{description}"),
    };
    let messages = vec![
        runtime::llm_providers::ChatMessage::text(
            "system",
            include_str!("../../../../prompts/benchmark-draft-system.md"),
        ),
        runtime::llm_providers::ChatMessage::text("user", user_prompt),
    ];

    let response =
        match tokio::time::timeout(DRAFT_GENERATION_TIMEOUT, provider.chat(&messages, &[])).await {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => return json_error_message(error),
            Err(_) => {
                return json_error(
                    StatusCode::GATEWAY_TIMEOUT,
                    "draft generation timed out — try a shorter description",
                )
            }
        };

    let draft = match parse_draft(&response.content) {
        Ok(draft) => draft,
        Err(reason) => {
            return json_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("could not read a benchmark draft from the model output: {reason}"),
            )
        }
    };

    // Normalize through the create path's own mapping so the response is the
    // definition a save would store — the editor seeds from it verbatim.
    let definition = normalize_draft(draft, request.name, description);
    json_response(DraftBenchmarkResponse {
        benchmark: definition,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_raw_and_fenced_json() {
        let raw = r#"{"name": "Suite", "tasks": []}"#;
        assert!(extract_json_object(raw).is_some());
        let fenced = "```json\n{\"name\": \"Suite\", \"tasks\": []}\n```";
        assert!(extract_json_object(fenced).is_some());
        let wrapped = "Here is your draft:\n{\"name\": \"Suite\", \"tasks\": []}\nEnjoy!";
        assert!(extract_json_object(wrapped).is_some());
        assert!(extract_json_object("no json here").is_none());
    }

    #[test]
    fn rejects_a_draft_without_usable_tasks() {
        assert!(parse_draft(r#"{"name": "S", "tasks": []}"#).is_err());
        assert!(parse_draft(r#"{"name": "S", "tasks": [{"name": "t", "prompt": "  "}]}"#).is_err());
    }

    #[test]
    fn accepts_a_scaffold_shaped_draft() {
        let draft = parse_draft(
            r#"{"name": "Py Suite", "tasks": [{"name": "fix_test", "prompt": "Make the failing test pass."}]}"#,
        )
        .unwrap();
        assert_eq!(draft.tasks.len(), 1);
        assert_eq!(draft.tasks[0].name, "fix_test");
    }

    #[test]
    fn draft_ids_slugify_and_never_fall_to_empty() {
        assert_eq!(draft_id("Python Coding"), "ai-draft-python-coding");
        assert_eq!(draft_id("!!!"), "ai-draft");
    }

    #[test]
    fn normalize_draft_prefers_the_models_name_and_falls_back_down_the_chain() {
        let draft = |name: Option<&str>, description: Option<&str>| {
            let mut json = serde_json::json!({"tasks": [{"name": "t", "prompt": "Do it."}]});
            if let Some(name) = name {
                json["name"] = serde_json::Value::String(name.to_string());
            }
            if let Some(description) = description {
                json["description"] = serde_json::Value::String(description.to_string());
            }
            serde_json::from_value::<DraftScaffold>(json).unwrap()
        };
        let from_model = normalize_draft(
            draft(Some("Model Name"), Some("Model desc.")),
            Some("Operator Hint".to_string()),
            "Operator desc.".to_string(),
        );
        assert_eq!(from_model.name, "Model Name");
        assert_eq!(from_model.description.as_deref(), Some("Model desc."));
        assert_eq!(from_model.benchmark_id, "ai-draft-model-name");

        let from_hint = normalize_draft(
            draft(None, None),
            Some("Operator Hint".to_string()),
            "Operator desc.".to_string(),
        );
        assert_eq!(from_hint.name, "Operator Hint");
        assert_eq!(from_hint.description.as_deref(), Some("Operator desc."));

        let placeholder = normalize_draft(draft(None, None), None, "Operator desc.".to_string());
        assert_eq!(placeholder.name, "AI Draft");
    }

    #[test]
    fn normalize_draft_drops_prompt_less_tasks_like_the_create_path() {
        let draft = serde_json::from_value::<DraftScaffold>(serde_json::json!({
            "name": "S",
            "tasks": [
                {"name": "blank", "prompt": "   "},
                {"name": "real", "prompt": "Do it."}
            ]
        }))
        .unwrap();
        let definition = normalize_draft(draft, None, "desc".to_string());
        assert_eq!(definition.tasks.len(), 1);
        assert_eq!(definition.tasks[0].name, "real");
    }
}
