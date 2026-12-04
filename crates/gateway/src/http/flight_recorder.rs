use super::{json_error, json_error_message, json_response, TransportState};
use axum::{
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use runtime::memory::{FlightReceipt, FlightReceiptQuery};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize)]
pub(super) struct ReceiptFormatQuery {
    #[serde(default)]
    format: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct ReceiptListQuery {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    route_mode: Option<String>,
    #[serde(default)]
    selected_agent: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default = "default_limit")]
    limit: usize,
}

#[derive(Debug, Serialize)]
struct ReceiptResponse {
    receipt: FlightReceipt,
}

#[derive(Debug, Serialize)]
struct ReceiptListResponse {
    receipts: Vec<FlightReceipt>,
    receipt_count: usize,
}

pub(super) async fn list_receipts(
    State(state): State<TransportState>,
    Query(query): Query<ReceiptListQuery>,
) -> Response {
    let receipts = match state
        .receipt_service()
        .list(FlightReceiptQuery {
            session_id: query.session_id,
            thread_id: query.thread_id,
            route_mode: query.route_mode,
            selected_agent: query.selected_agent,
            kind: query.kind,
            status: query.status,
            limit: query.limit,
            // List views rely on the parent row's summary counters; full child
            // detail is available via the single-receipt endpoint.
            include_children: false,
        })
        .await
    {
        Ok(receipts) => receipts,
        Err(error) => return json_error_message(error),
    };
    json_response(ReceiptListResponse {
        receipt_count: receipts.len(),
        receipts,
    })
}

/// Fetch a single flight receipt by id, with full child detail (tool calls,
/// verifications, events, etc. — hydrated unconditionally by the memory layer).
/// This is the surface benchmark task-run rows link to via `receipt_id`, so the
/// desktop can lazy-load a task's `final_response` (the model's actual output)
/// without bloating the benchmark-results list payload. Supports the same
/// `?format=json|markdown` option as the oxloop receipt route.
pub(super) async fn get_receipt(
    State(state): State<TransportState>,
    Path(receipt_id): Path<String>,
    Query(query): Query<ReceiptFormatQuery>,
) -> Response {
    match state.receipt_service().get(&receipt_id).await {
        Ok(Some(receipt)) => respond_receipt(receipt, query.format.as_deref()),
        Ok(None) => json_error(
            StatusCode::NOT_FOUND,
            format!("Receipt '{receipt_id}' not found"),
        ),
        Err(error) => json_error_message(error),
    }
}

fn respond_receipt(receipt: FlightReceipt, format: Option<&str>) -> Response {
    match format.unwrap_or("json") {
        "json" => json_response(ReceiptResponse { receipt }),
        "markdown" | "md" => (
            [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
            receipt.render_markdown(),
        )
            .into_response(),
        other => json_error(
            StatusCode::BAD_REQUEST,
            format!("Unsupported receipt format '{other}'. Use json or markdown."),
        ),
    }
}

fn default_limit() -> usize {
    20
}
