//! `/api/v1/provider-config/chatgpt/auth/*` — the gateway-hosted
//! sign-in-with-ChatGPT flow.
//!
//! Three authenticated routes drive the subscription sign-in for clients
//! that are not a terminal: `start` binds the shared loopback callback
//! listener, builds the authorization URL, and parks a task that completes
//! the exchange and stores the credential; `status` reports the pending
//! flow, its outcome, and the stored account; `logout` deletes the
//! credential. The browser talks only to the ephemeral loopback port —
//! never to a route on this gateway's main listener, which may bind
//! non-loopback — and the `state` parameter is validated by the exchange
//! before any token request, so a drive-by POST to the callback port
//! cannot complete or poison a sign-in.
//!
//! One flow at a time: a second `start` aborts the first task and drops its
//! listener, so the older browser tab simply never completes. The client
//! opens the returned URL itself (desktop shell, browser, `open`).

use std::path::PathBuf;
use std::sync::Arc;

use crate::http::{json_error, json_response, TransportState};
use axum::extract::State;
use axum::http::StatusCode;
use runtime::llm_providers::subscription::{
    begin, bind_callback, exchange, wait_for_callback, CallbackParams, CredentialRecord,
    CredentialStore, ExchangeOutcome, PendingAuthorization, SavedRegistration,
    CALLBACK_WAIT_SECONDS,
};
use serde::Serialize;
use tokio::sync::Mutex;

/// How a parked sign-in task ended. `account` is set only when the exchange
/// succeeded and the credential was stored.
#[derive(Default)]
struct FlowOutcome {
    account: Option<String>,
    error: Option<String>,
    retry_client_id: Option<String>,
}

struct InFlightFlow {
    task: tokio::task::JoinHandle<()>,
    outcome: Arc<Mutex<FlowOutcome>>,
}

/// Gateway-owned sign-in flow state. One flow at a time; `start` replaces.
#[derive(Default)]
pub struct ChatGptAuthFlows {
    in_flight: Mutex<Option<InFlightFlow>>,
    /// The credential store every route below reads, writes, or deletes.
    ///
    /// Unset in production, where each request resolves the operator's config
    /// dir — so a config dir that appears after boot still works. [`Self::at`]
    /// pins one store instead, which is what keeps a test off live operator
    /// state: `logout` deletes a credential file, and a suite that resolved the
    /// default location would delete the operator's real sign-in.
    store: Option<CredentialStore>,
}

impl ChatGptAuthFlows {
    /// Flows whose credential calls are confined to one store — the seam tests
    /// pin so no route can reach the operator's credential file.
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self {
            in_flight: Mutex::new(None),
            store: Some(CredentialStore::at(dir)),
        }
    }

    /// The store the routes operate on: the pinned one, else the operator's.
    pub(crate) fn store(&self) -> shared::error::Result<CredentialStore> {
        match &self.store {
            Some(store) => Ok(store.clone()),
            None => CredentialStore::default_location(),
        }
    }
}

#[cfg(test)]
impl ChatGptAuthFlows {
    /// Flows pointed at a fresh scratch store — what every gateway test state
    /// installs, so a route a test drives touches only that scratch file.
    pub(crate) fn scratch() -> Self {
        Self::at(shared::test_artifacts::TempArtifact::unowned_path(
            "oxagent-http-test-chatgpt",
            "",
        ))
    }
}

#[derive(Serialize)]
struct AuthAccount {
    email: Option<String>,
    scopes: Vec<String>,
    plan_scope: bool,
    expires_at: Option<String>,
    can_refresh: bool,
    signature_verification: String,
}

fn account_payload(record: &CredentialRecord) -> AuthAccount {
    AuthAccount {
        email: record.email.clone(),
        scopes: record.scopes.clone(),
        plan_scope: record.has_plan_scope(),
        expires_at: record.access_token_expires_at().map(|at| at.to_rfc3339()),
        can_refresh: record.can_refresh(),
        signature_verification: record.signature_verification.as_str().to_string(),
    }
}

#[derive(Serialize)]
struct StartResponse {
    authorize_url: String,
    redirect_uri: String,
    wait_seconds: u64,
}

#[derive(Serialize)]
struct StatusResponse {
    signed_in: bool,
    pending: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<AuthAccount>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
}

/// `POST /api/v1/provider-config/chatgpt/auth/start` — begin a sign-in.
/// Returns the URL to open; completion is observed through `status`.
pub(crate) async fn start_chatgpt_auth(
    State(state): State<TransportState>,
) -> axum::response::Response {
    let store = match state.chatgpt_auth.store() {
        Ok(store) => store,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let mut flows = state.chatgpt_auth.in_flight.lock().await;
    let host_id = match store.load_or_create_host_id() {
        Ok(id) => id,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let existing = match store.load() {
        Ok(existing) => existing,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let registration = match store.registration(&host_id, existing.as_ref()) {
        Ok(registration) => registration,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let active = existing
        .as_ref()
        .filter(|record| record.ext_agent_host_id == host_id);
    let mut client_id = active
        .map(|record| record.client_id.clone())
        .or_else(|| registration.as_ref().map(|record| record.client_id.clone()));
    let id_token_hint = active.and_then(|record| record.id_token.as_deref());

    if client_id.is_none() {
        if let Some(previous) = flows.as_ref() {
            client_id = previous.outcome.lock().await.retry_client_id.clone();
        }
    }
    let bound = match bind_callback().await {
        Ok(bound) => bound,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let request = match begin(
        &host_id,
        &bound.redirect_uri,
        client_id.as_deref(),
        id_token_hint,
    ) {
        Ok(request) => request,
        Err(error) => return json_error(StatusCode::BAD_REQUEST, error.to_string()),
    };

    let outcome = Arc::new(Mutex::new(FlowOutcome {
        retry_client_id: client_id,
        ..Default::default()
    }));
    let task_outcome = Arc::clone(&outcome);
    let listener = bound.listener;
    let task = tokio::spawn(async move {
        // The store the request path resolved, so a parked exchange writes
        // where `status` will look for it.
        let result = complete_sign_in(
            store,
            listener,
            request.pending,
            &host_id,
            registration.as_ref(),
            &task_outcome,
        )
        .await;
        let mut outcome = task_outcome.lock().await;
        match result {
            Ok(account) => outcome.account = Some(account),
            Err(error) => outcome.error = Some(error.to_string()),
        }
    });

    // A re-start supersedes: abort the old task so its listener closes and a
    // stale tab can never complete against the newer flow's state value.
    if let Some(previous) = flows.take() {
        previous.task.abort();
    }
    *flows = Some(InFlightFlow { task, outcome });

    json_response(StartResponse {
        authorize_url: request.url,
        redirect_uri: bound.redirect_uri,
        wait_seconds: CALLBACK_WAIT_SECONDS,
    })
}

/// Wait for the callback, exchange the code, store the credential. Runs on
/// the parked task, never on the request path; returns the signed-in
/// account label. The store is the one the starting request resolved, so an
/// exchange lands where the reader of that same state will find it.
async fn complete_sign_in(
    store: CredentialStore,
    listener: tokio::net::TcpListener,
    pending: PendingAuthorization,
    host_id: &str,
    registration: Option<&SavedRegistration>,
    outcome: &Mutex<FlowOutcome>,
) -> shared::error::Result<String> {
    let params: CallbackParams = wait_for_callback(listener).await?;
    let record = match exchange(&reqwest::Client::new(), &pending, &params, host_id).await? {
        ExchangeOutcome::Connected(record) => *record,
        ExchangeOutcome::Reauthorize { client_id } => {
            outcome.lock().await.retry_client_id = Some(client_id);
            return Err(shared::error::Error::Config(
                "ChatGPT rejected this one-time code (invalid_grant). Start sign-in again in OxAgent and use the new browser tab.".into(),
            ));
        }
    };
    if let Some(registration) = registration {
        registration.validate(&record)?;
    }
    store.save(&record)?;
    Ok(record
        .email
        .unwrap_or_else(|| "<unknown account>".to_string()))
}

/// `GET /api/v1/provider-config/chatgpt/auth/status` — stored account plus
/// the live flow's pending/outcome state. Never returns tokens.
pub(crate) async fn chatgpt_auth_status(
    State(state): State<TransportState>,
) -> axum::response::Response {
    let store = match state.chatgpt_auth.store() {
        Ok(store) => store,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let record = match store.load() {
        Ok(record) => record,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };

    let flows = state.chatgpt_auth.in_flight.lock().await;
    let (pending, last_error) = match flows.as_ref() {
        Some(flow) if !flow.task.is_finished() => (true, None),
        Some(flow) => {
            let outcome = flow.outcome.lock().await;
            (false, outcome.error.clone())
        }
        None => (false, None),
    };

    json_response(StatusResponse {
        signed_in: record.is_some(),
        pending,
        account: record.as_ref().map(account_payload),
        last_error,
    })
}

/// `POST /api/v1/provider-config/chatgpt/auth/logout` — remove the stored
/// credential, superseding any parked flow so it cannot rewrite the file.
pub(crate) async fn chatgpt_auth_logout(
    State(state): State<TransportState>,
) -> axum::response::Response {
    let mut flows = state.chatgpt_auth.in_flight.lock().await;
    if let Some(previous) = flows.take() {
        previous.task.abort();
        let _ = previous.task.await;
    }
    match state.chatgpt_auth.store().and_then(|store| store.delete()) {
        Ok(removed) => json_response(serde_json::json!({ "removed": removed })),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}
