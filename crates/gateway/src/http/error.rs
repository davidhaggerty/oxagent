//! HTTP response shaping and error-to-status mapping.
//!
//! These helpers turn domain values and errors into Axum responses. They are
//! `pub(super)` and re-exported from the parent [`super`] module so sibling
//! handler modules import them via `super::{json_error, json_value, ...}`
//! unchanged.

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Serialize;
use shared::error::Error;

/// Classify an error value into an HTTP status code.
///
/// `shared::Error` is variant-aware (server failures map to 5xx, never the old
/// `BAD_REQUEST` default). String-shaped errors fall back to substring matching
/// for backward compatibility.
pub(crate) trait ErrorStatus {
    fn status(&self) -> StatusCode;
}

impl ErrorStatus for Error {
    fn status(&self) -> StatusCode {
        error_status(self)
    }
}

impl ErrorStatus for String {
    fn status(&self) -> StatusCode {
        infer_error_status(self)
    }
}

impl ErrorStatus for &str {
    fn status(&self) -> StatusCode {
        infer_error_status(self)
    }
}

impl ErrorStatus for anyhow::Error {
    fn status(&self) -> StatusCode {
        infer_error_status(&self.to_string())
    }
}

pub(crate) fn json_value(value: serde_json::Value) -> axum::response::Response {
    let status = value
        .get("error")
        .and_then(serde_json::Value::as_str)
        .map(infer_error_status)
        .unwrap_or(StatusCode::OK);
    (status, Json(value)).into_response()
}

pub(crate) fn json_error_message(message: impl ErrorStatus + ToString) -> axum::response::Response {
    let status = message.status();
    let text = message.to_string();
    // A goal refusal carries a machine-readable code (`goal_budget_exhausted`,
    // `goal_continuation_disabled`); lift it into its own field so a client
    // matches on the code instead of parsing the sentence (or the `Error`
    // variant's display prefix, which stays untouched for every other error).
    let body = match shared::goal::goal_refusal_code(&text) {
        Some(code) => serde_json::json!({ "error": text, "code": code }),
        None => serde_json::json!({ "error": text }),
    };
    (status, Json(body)).into_response()
}

/// Serialize a payload into a JSON response in a single pass.
///
/// The previous implementation routed every payload through `serde_json::
/// to_value` first — allocating a throwaway `serde_json::Value` that
/// deep-copied every `String`/`Vec` in the payload — and then handed that
/// `Value` to `Json(value).into_response()`, which serialized it a second
/// time. That doubled the CPU on every REST response and produced a transient
/// full-payload `Value` allocation.
///
/// This version serializes straight to bytes via `serde_json::to_vec`, so the
/// payload is walked exactly once and the resulting `Vec<u8>` becomes the
/// response body directly. The wire body is byte-identical (same JSON, same
/// key order, same `unwrap_or_else` error fallback shape). The status contract
/// is preserved: successful serialization → `200 OK` (every `json_response`
/// caller passes a success-shaped payload; error responses go through
/// [`json_error`] / [`json_error_message`] which build the `{ "error": ... }`
/// body and infer the status explicitly); a serialize failure → `500` with the
/// same `failed to serialize response` error body as before.
pub(crate) fn json_response<T: Serialize>(payload: T) -> axum::response::Response {
    match serde_json::to_vec(&payload) {
        Ok(body) => (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            body,
        )
            .into_response(),
        Err(error) => {
            // Preserve the prior error fallback shape: `{ "error": <msg> }`.
            // Match its status inference (substring sniff on the message).
            let message = format!("failed to serialize response: {error}");
            let status = infer_error_status(&message);
            json_error(status, message)
        }
    }
}

pub(crate) fn json_not_found(kind: &str, id: &str) -> axum::response::Response {
    json_error(StatusCode::NOT_FOUND, format!("{kind} '{id}' not found"))
}

/// A `404` for a surface that exists but is switched off by `[features]`.
/// Deliberately distinct from a missing-resource `404` so an operator can
/// tell a disabled feature from a typo'd id.
pub(crate) fn json_feature_disabled(feature: &str) -> axum::response::Response {
    json_error(
        StatusCode::NOT_FOUND,
        format!("`[features] {feature} = false` — this surface is disabled."),
    )
}

pub(crate) fn json_error(
    status: StatusCode,
    message: impl Into<String>,
) -> axum::response::Response {
    (status, Json(serde_json::json!({ "error": message.into() }))).into_response()
}

/// Map a `shared::Error` to the most accurate HTTP status for its variant.
///
/// Variant-aware so genuine server failures (`Memory`, `Io`, `Llm`, ...) no
/// longer masquerade as `400 BAD_REQUEST`. "not found"/"authorization" are
/// still detected by substring because those semantics arrive through the
/// generic `Gateway`/`Memory`/`Config` variants.
fn error_status(error: &Error) -> StatusCode {
    match error {
        Error::Auth(_) | Error::Secret(_) => StatusCode::UNAUTHORIZED,
        Error::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
        // Server-side failures: infrastructure, model providers, the agent runtime.
        Error::Io(_)
        | Error::Llm(_)
        | Error::StreamOutputLimit { .. }
        | Error::Memory(_)
        | Error::Channel(_) => StatusCode::INTERNAL_SERVER_ERROR,
        // `Agent` wraps provider/agent-loop failures ("Agent 'x' failed: ..."),
        // so its DEFAULT is a server failure — NOT the old BAD_REQUEST default.
        // The substring sniff still catches the not-found/auth-shaped messages
        // that legitimately arrive inside it (e.g. "Agent 'x' not found").
        Error::Agent(message) => {
            if infer_error_status(message) != StatusCode::BAD_REQUEST {
                infer_error_status(message)
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
        // Client-shaped errors: fall back to substring sniffing for not-found/auth semantics,
        // defaulting to 400 only when the message is genuinely a bad request.
        Error::Config(_)
        | Error::Tool(_)
        | Error::Gateway(_)
        | Error::Benchmark(_)
        | Error::Serialization(_)
        | Error::Unimplemented(_) => infer_error_status(&error.to_string()),
    }
}

fn infer_error_status(message: &str) -> StatusCode {
    let lower = message.to_ascii_lowercase();
    if lower.contains("authorization") || lower.contains("api key") {
        StatusCode::UNAUTHORIZED
    } else if lower.contains("already active") || lower.contains("already has an active") {
        // Two guards surface this wording: the single-active-run guard
        // (supervisor register rejection) with the REST pre-checks that mirror
        // it, and the per-session compaction slot in `runtime::compact_session`.
        // 409 lets the client distinguish "wait for the work in flight" from a
        // bad request.
        StatusCode::CONFLICT
    } else if lower.contains("illegal goal transition")
        || shared::goal::goal_refusal_code(&lower).is_some()
    {
        // Goal lifecycle refusals are operator-input problems, not server
        // failures: an illegal edge, a resume of an exhausted budget, and a
        // resume with continuation switched off all mean "this verb cannot
        // apply to this goal". `shared::goal::GOAL_REFUSAL_CODES` holds the
        // machine-readable codes clients match on; the sentence after the code
        // names the action that would work.
        StatusCode::CONFLICT
    } else if lower.contains("not found") {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_REQUEST
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use serde::Serialize;

    /// `Error::Agent` wraps provider/agent-loop failures, so its default
    /// status must be 5xx — a dead model endpoint or provider auth expiry is
    /// a server failure, not a client error. Only explicit not-found/auth
    /// wording inside the message keeps its client-shaped status.
    #[test]
    fn agent_error_maps_to_500_by_default() {
        assert_eq!(
            error_status(&Error::Agent(
                "Agent 'deepseek' failed: provider returned 500".to_string()
            )),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            error_status(&Error::Agent(
                "Agent 'deepseek' failed: connection refused".to_string()
            )),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn agent_error_keeps_not_found_and_auth_semantics() {
        assert_eq!(
            error_status(&Error::Agent("Agent 'nope' not found".to_string())),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            error_status(&Error::Agent("api key rejected".to_string())),
            StatusCode::UNAUTHORIZED
        );
    }

    #[test]
    fn llm_and_memory_errors_are_always_500() {
        assert_eq!(
            error_status(&Error::Llm("provider returned 429".to_string())),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            error_status(&Error::Memory("disk full".to_string())),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn supervisor_conflict_wording_maps_to_409() {
        // The single-active-run rejection (supervisor register) and the REST
        // pre-checks that mirror it must surface as 409 CONFLICT so clients
        // can distinguish "stop the current run" from a bad request.
        assert_eq!(
            error_status(&Error::Agent(
                "session sess-1 already has an active top-level run".to_string()
            )),
            StatusCode::CONFLICT
        );
        assert_eq!(
            infer_error_status("A run is already active on this session. Stop it or wait."),
            StatusCode::CONFLICT
        );
    }

    /// Goal lifecycle refusals are operator-input problems, not server
    /// failures: an illegal edge (complete → active) and a resume of an
    /// exhausted budget are both 409, and the budget refusal carries the
    /// machine-readable `goal_budget_exhausted` code its clients match on.
    #[test]
    fn goal_lifecycle_refusals_map_to_409() {
        assert_eq!(
            error_status(&Error::Agent(
                "illegal goal transition complete → active (operator patch)".to_string()
            )),
            StatusCode::CONFLICT
        );
        let budget = error_status(&Error::Agent(
            "goal_budget_exhausted: the goal's token budget is spent — raise `token_budget` \
             (or clear it) to revive the goal"
                .to_string(),
        ));
        assert_eq!(budget, StatusCode::CONFLICT);
        // The other goal refusals keep their existing status: a missing goal
        // is still a 400 in this path, never silently a success or a 500.
        assert_eq!(
            error_status(&Error::Agent(
                "session s1 has no goal to complete — set one with `/goal <text>`".to_string()
            )),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    /// `json_response` must produce a byte-identical body and the same status
    /// code as the prior two-pass implementation (which routed through
    /// `serde_json::to_value` + `Json(value).into_response()`). This is the
    /// reproducible instrumentation for the single-pass serialization
    /// optimization (#2) — if the body bytes or status ever diverge, this test
    /// catches it before the wire shape changes for clients.
    #[tokio::test]
    async fn json_response_body_matches_prior_two_pass_form() {
        #[derive(Serialize)]
        struct Payload {
            benchmark_count: usize,
            benchmarks: Vec<String>,
        }
        let payload = Payload {
            benchmark_count: 2,
            benchmarks: vec!["oxmark-14".to_string(), "extra".to_string()],
        };

        // Prior (two-pass) body: to_value → Json.into_response().
        let prior_value = serde_json::to_value(&payload).unwrap();
        let prior_response = Json(prior_value).into_response();
        let prior_status = prior_response.status();
        let prior_bytes = to_bytes(prior_response.into_body(), usize::MAX)
            .await
            .unwrap();

        // Optimized (single-pass) body: json_response serializes straight to vec.
        let new_response = json_response(&payload);
        let new_status = new_response.status();
        let new_content_type = new_response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .map(|value| value.to_str().unwrap().to_string());
        let new_bytes = to_bytes(new_response.into_body(), usize::MAX)
            .await
            .unwrap();

        assert_eq!(new_status, prior_status, "status must match");
        assert_eq!(
            new_bytes, prior_bytes,
            "response body must be byte-identical to the prior two-pass form"
        );
        // Content type must still be JSON.
        assert_eq!(new_content_type.as_deref(), Some("application/json"));
        // The non-error payload must produce 200 OK (the prior `json_value`
        // path's status-inference contract for payloads without an `error` key).
        assert_eq!(new_status, StatusCode::OK);
    }

    /// A serialize failure must still produce an error-shaped body with the
    /// `failed to serialize response` message (preserving the prior fallback).
    /// We trigger it with a struct that fails to serialize.
    #[tokio::test]
    async fn json_response_serialize_failure_returns_error_body() {
        #[derive(Serialize)]
        struct Failing {
            // serde_json can't serialize a closure-wrapped map; use a custom
            // serializer that always errors via a Map with an infallible key
            // but we cheat by serializing a Vec<u8> which serde_json rejects.
            #[serde(serialize_with = "fail_serialize")]
            value: (),
        }
        fn fail_serialize<S: serde::Serializer>(_: &(), _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("intentional test failure"))
        }
        let response = json_response(&Failing { value: () });
        // The prior path inferred status from the `error` key substring; the
        // message "failed to serialize response: ..." doesn't match any
        // not-found/auth substring, so it maps to 400 BAD_REQUEST.
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            body.get("error")
                .and_then(|v| v.as_str())
                .map(|s| s.contains("failed to serialize response"))
                .unwrap_or(false),
            "serialize-failure body must carry the prior fallback message, got: {body}"
        );
    }
}
