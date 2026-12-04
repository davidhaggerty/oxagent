//! Voice dictation polish — one-shot rewrite of a raw transcript into the
//! prompt the operator meant. Thin mapping layer over
//! `runtime::voice_polish`, which owns the fleet walk, the shared deadline,
//! and the fallback contract (callers degrade to the raw transcript).

use super::{json_error_message, json_response, TransportState};
use axum::{extract::State, response::Response, Json};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub(super) struct PolishVoiceInput {
    text: String,
}

#[derive(Debug, Serialize)]
struct PolishVoiceResponse {
    text: String,
}

pub(super) async fn polish_voice_text(
    State(state): State<TransportState>,
    Json(input): Json<PolishVoiceInput>,
) -> Response {
    match runtime::voice_polish::polish_voice_text(&state.runtime, &input.text).await {
        Ok(text) => json_response(PolishVoiceResponse { text }),
        Err(error) => json_error_message(error),
    }
}
