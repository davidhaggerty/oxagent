//! Flight receipt orchestration shared by the gateway and CLI.
//!
//! [`ensure_oxloop_receipt`] lazy-materializes a receipt: if the row exists,
//! return it; otherwise build it from the agent run record and persist it.
//!
//! Swarm child artifact functions ([`get_child_artifact_receipt`],
//! [`set_artifact_integration_state`]) read and update the artifact metadata
//! stamped on a child receipt by the orchestrator's capture step.

use memory::{FlightReceipt, Memory, SessionId};
use shared::error::Result;

/// `receipt_id = oxloop:{run_id}`. Centralized so both surfaces compute it
/// the same way.
pub fn oxloop_receipt_id(run_id: &str) -> String {
    format!("oxloop:{run_id}")
}

/// Fetch an oxloop flight receipt by `(session_id, run_id)`, materializing it
/// from the agent run record if it doesn't yet exist. Returns `Ok(None)` when
/// the session or run doesn't exist (the caller decides whether that's a 404
/// or an error).
pub(crate) async fn ensure_oxloop_receipt(
    memory: &Memory,
    session_id: &SessionId,
    run_id: &str,
) -> Result<Option<FlightReceipt>> {
    let receipt_id = oxloop_receipt_id(run_id);
    if let Some(receipt) = memory.get_flight_receipt(&receipt_id).await? {
        return Ok(Some(receipt));
    }
    if !memory.session_exists(session_id).await {
        return Ok(None);
    }
    let Some(run) = memory.get_agent_run(run_id).await? else {
        return Ok(None);
    };
    let receipt = FlightReceipt::from_agent_run(&run);
    memory.upsert_flight_receipt(receipt).await?;
    memory.get_flight_receipt(&receipt_id).await
}

/// Fetch the flight receipt for a swarm child session's most recent run.
///
/// The orchestrator enriched this receipt with artifact metadata (diff, ref,
/// integration state) during the capture step. Returns `Ok(None)` if the child
/// session has no runs or no receipt.
pub(crate) async fn get_child_artifact_receipt(
    memory: &Memory,
    child_session_id: &SessionId,
) -> Result<Option<FlightReceipt>> {
    let runs = memory.list_agent_runs(child_session_id, 1, false).await?;
    let Some(latest_run) = runs.first() else {
        return Ok(None);
    };
    let receipt_id = oxloop_receipt_id(&latest_run.run_id);
    memory.get_flight_receipt(&receipt_id).await
}

/// Update the `integration_state` field on a receipt's `metadata_json` and
/// optionally stamp extra fields (e.g. `applied_head`, `conflict_message`).
/// Persists the updated receipt.
pub(crate) async fn set_artifact_integration_state(
    memory: &Memory,
    receipt: &mut FlightReceipt,
    state: &str,
    extra: Vec<(String, serde_json::Value)>,
) -> Result<()> {
    let mut metadata = receipt.metadata.as_object().cloned().unwrap_or_default();
    metadata.insert("integration_state".to_string(), serde_json::json!(state));
    for (key, value) in extra {
        metadata.insert(key, value);
    }
    receipt.metadata = serde_json::Value::Object(metadata);
    receipt.updated_at = chrono::Utc::now();
    memory.upsert_flight_receipt(receipt.clone()).await?;
    Ok(())
}
