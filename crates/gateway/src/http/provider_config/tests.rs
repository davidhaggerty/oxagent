use super::*;
use std::sync::Arc;

fn key_request(
    api_key: Option<&str>,
    api_key_ref: Option<&str>,
    preserve_api_key: bool,
) -> UpsertProviderConfigRequest {
    UpsertProviderConfigRequest {
        recover_leaked_tool_calls: None,
        display_name: None,
        base_url: Some("http://localhost:1234/v1".to_string()),
        api_key: api_key.map(str::to_string),
        api_key_ref: api_key_ref.map(str::to_string),
        preserve_api_key,
        model: Some("tiny".to_string()),
        temperature: None,
        thinking_style: None,
        reasoning_effort: None,
        timeout_seconds: None,
        max_retries: None,
        provider_type: None,
        role: None,
        api_mode: None,
        auth_mode: None,
        experimental_text_tool_protocol: None,
        vision: None,
        fallback_providers: None,
        request_options: None,
        headers: None,
        set_default: None,
        compact_mode: None,
        tool_use_policy: None,
        inline_images: None,
        max_iterations: None,
        max_history_window: None,
        max_tool_output_chars: None,
        system_prompt_ids: None,
        connection: None,
        context_window_tokens: None,
        turn_text_char_cap: None,
        stream_output_char_cap: None,
        stream_stall_seconds: None,
    }
}

fn existing_agent() -> ProviderAgentConfig {
    ProviderAgentConfig {
        name: "test".to_string(),
        name_is_custom: true,
        archived: false,
        provider: ProviderConfig {
            recover_leaked_tool_calls: false,
            reasoning_effort: None,
            thinking_style: None,
            stream_output_char_cap: None,
            stream_stall_seconds: None,
            base_url: "http://localhost:1234/v1".to_string(),
            api_key_ref: Some("keyring:oxmark/provider/test/api_key".to_string()),
            model: "tiny".to_string(),
            temperature: 0.7,
            timeout_seconds: 60,
            max_retries: 3,
            provider_type: Some(ProviderType::Local),
            api_mode: ApiMode::ChatCompletions,
            auth_mode: runtime::llm_providers::AuthMode::ApiKey,
            experimental_text_tool_protocol: false,
            fallback_providers: Vec::new(),
            request_options: std::collections::BTreeMap::new(),
            headers: std::collections::BTreeMap::new(),
            secret_configured: true,
            vision: false,
        },
        behavior: AgentBehaviorConfig::default(),
        role: AgentRole::Big,
        connection: None,
    }
}

// ─── resolved_api_key_ref ────────────────────────────────────────────────

#[test]
fn resolved_key_ref_with_plaintext_key_defaults_to_file_backend() {
    // A plaintext key with no explicit ref and no existing ref lands in the
    // no-prompt file store (file:provider/<id>/api_key), not the OS keychain.
    // The keychain remains available via an explicit keyring: ref.
    let dir = tempfile::tempdir().unwrap();
    let _guard =
        runtime::llm_providers::test_override_secrets_file(dir.path().join("secrets.json"));
    let payload = key_request(Some("sk-test"), None, false);
    // No existing agent → no prior ref to preserve, so the file default fires.
    let result = resolved_api_key_ref("test", None, &payload).unwrap();
    let (ref_val, configured) = result;
    assert_eq!(ref_val.as_deref(), Some("file:provider/test/api_key"));
    assert!(configured);
    // The key was actually written to the isolated store, not the keychain.
    assert_eq!(
        runtime::llm_providers::resolve_secret_ref(Some("file:provider/test/api_key")).unwrap(),
        Some("sk-test".to_string())
    );
}

#[test]
fn resolved_key_ref_with_plaintext_key_keeps_existing_ref_over_the_default() {
    // When a provider already has a secret ref (saved before the file
    // backend shipped), saving a new plaintext key REUSES that ref rather
    // than falling through to the file default: the .or_else ordering is
    // explicit payload ref > existing ref > file default. Driven for real:
    // a plaintext key over an agent carrying a DISTINCT existing ref — the
    // resolved ref must be the existing one (the default for this agent id
    // would read file:provider/test/api_key), the flag configured, and the
    // rotated secret stored under the preserved ref.
    //
    // The existing ref here is the file flavor: the ref string is opaque to
    // the selection, and a literal keyring: fixture would make the write
    // land in the operator's real keychain from `cargo test`.
    let dir = tempfile::tempdir().unwrap();
    let _guard =
        runtime::llm_providers::test_override_secrets_file(dir.path().join("secrets.json"));
    let mut agent = existing_agent();
    agent.provider.api_key_ref = Some("file:legacy/test/api_key".to_string());
    let payload = key_request(Some("sk-rotated"), None, false);
    let (ref_val, configured) = resolved_api_key_ref("test", Some(&agent), &payload).unwrap();
    assert_eq!(
        ref_val.as_deref(),
        Some("file:legacy/test/api_key"),
        "the existing ref must win over the file default"
    );
    assert!(configured);
    assert_eq!(
        runtime::llm_providers::resolve_secret_ref(Some("file:legacy/test/api_key")).unwrap(),
        Some("sk-rotated".to_string())
    );
}

#[test]
fn resolved_key_ref_with_preserve_api_key_keeps_existing() {
    let payload = key_request(None, None, true);
    let result = resolved_api_key_ref("test", Some(&existing_agent()), &payload).unwrap();
    assert_eq!(
        result,
        (
            Some("keyring:oxmark/provider/test/api_key".to_string()),
            true
        )
    );
}

// ─── should_promote_saved_profile_to_default ─────────────────────────────

fn config_with_default(default_agent: Option<&str>, agent_count: usize) -> config::Config {
    let mut cfg = config::Config::default();
    for index in 0..agent_count {
        let id = if index == 0 {
            "local".to_string()
        } else {
            format!("extra{index}")
        };
        cfg.multi_agent.agents.insert(id, existing_agent());
    }
    cfg.multi_agent.default_agent = default_agent.map(str::to_string);
    cfg
}

#[test]
fn saving_a_second_profile_never_hijacks_an_explicit_default() {
    // The audit's P2: with default_agent="local" explicit and one profile
    // on disk, saving a second profile ("grug") flipped the default to
    // grug — every new thread then defaulted to a swarm child brain. A
    // bare save carries no set_default intent and must leave an explicit
    // default alone, regardless of how many profiles exist.
    let config = config_with_default(Some("local"), 1);
    let payload = key_request(None, None, false); // set_default: None
    assert!(!should_promote_saved_profile_to_default(
        &config,
        &payload.set_default
    ));
}

#[test]
fn first_profile_becomes_default_when_none_exists() {
    let config = config_with_default(None, 0);
    let payload = key_request(None, None, false);
    assert!(should_promote_saved_profile_to_default(
        &config,
        &payload.set_default
    ));
}

#[test]
fn explicit_set_default_flag_always_wins() {
    let config = config_with_default(Some("local"), 3);
    let mut payload = key_request(None, None, false);
    payload.set_default = Some(true);
    assert!(should_promote_saved_profile_to_default(
        &config,
        &payload.set_default
    ));
}

#[test]
fn resolved_key_ref_with_api_key_ref_uses_provided_ref() {
    let payload = key_request(None, Some("env:MY_KEY"), false);
    let result = resolved_api_key_ref("test", Some(&existing_agent()), &payload).unwrap();
    assert_eq!(result, (Some("env:MY_KEY".to_string()), true));
}

#[test]
fn resolved_key_ref_with_no_key_info_preserves_existing() {
    let payload = key_request(None, None, false);
    let result = resolved_api_key_ref("test", Some(&existing_agent()), &payload).unwrap();
    assert_eq!(
        result,
        (
            Some("keyring:oxmark/provider/test/api_key".to_string()),
            true
        ),
        "else branch must preserve existing ref/flag instead of deleting"
    );
}

#[test]
fn resolved_key_ref_with_no_key_info_and_no_prior_returns_none() {
    let payload = key_request(None, None, false);
    let result = resolved_api_key_ref("test", None, &payload).unwrap();
    assert_eq!(result, (None, false));
}

// ─── delete_owned_api_key_ref ────────────────────────────────────────────

#[test]
fn delete_owned_file_ref_removes_key_from_file_store() {
    let dir = tempfile::tempdir().unwrap();
    let _guard =
        runtime::llm_providers::test_override_secrets_file(dir.path().join("secrets.json"));
    // Seed the file store with the default file ref.
    runtime::llm_providers::set_secret_ref("file:provider/or/api_key", "sk-or").unwrap();
    assert_eq!(
        runtime::llm_providers::resolve_secret_ref(Some("file:provider/or/api_key")).unwrap(),
        Some("sk-or".to_string())
    );
    // Deleting the owned file ref clears it.
    delete_owned_api_key_ref("or", Some("file:provider/or/api_key")).unwrap();
    assert_eq!(
        runtime::llm_providers::resolve_secret_ref(Some("file:provider/or/api_key")).unwrap(),
        None
    );
}

#[test]
fn delete_owned_connection_file_ref_removes_shared_key() {
    let dir = tempfile::tempdir().unwrap();
    let _guard =
        runtime::llm_providers::test_override_secrets_file(dir.path().join("secrets.json"));
    let reference = connection_api_key_ref_file("shared");
    runtime::llm_providers::set_secret_ref(&reference, "sk-shared").unwrap();
    assert_eq!(
        runtime::llm_providers::resolve_secret_ref(Some(&reference)).unwrap(),
        Some("sk-shared".to_string())
    );

    delete_owned_api_key_ref("shared", Some(&reference)).unwrap();

    assert_eq!(
        runtime::llm_providers::resolve_secret_ref(Some(&reference)).unwrap(),
        None
    );
}

#[test]
fn delete_owned_legacy_keyring_ref_still_cleans_up() {
    let reference = "keyring:oxmark/provider/legacy/api_key";
    let mut attempted = false;
    delete_owned_api_key_ref_with("legacy", Some(reference), |target| {
        assert_eq!(target, Some(reference));
        attempted = true;
        Ok(true)
    })
    .unwrap();
    assert!(attempted, "the owned legacy key must reach the backend");
}

#[test]
fn delete_owned_ref_leaves_user_supplied_refs_alone() {
    let dir = tempfile::tempdir().unwrap();
    let _guard =
        runtime::llm_providers::test_override_secrets_file(dir.path().join("secrets.json"));
    // A user-managed env: ref (or a third-party keyring ref) is NOT owned by
    // OxMark — delete_owned_api_key_ref must leave it untouched.
    delete_owned_api_key_ref("custom", Some("env:MY_OWN_KEY")).unwrap();
    // No file-store write happened (the override dir stays empty for deletes
    // of non-owned refs). Nothing to assert beyond "didn't error / write".
    assert!(dir.path().read_dir().unwrap().next().is_none());
}

// ─── discover_provider_models error mapping ──────────────────────────────
// The handler is the contract the desktop model picker consumes: a failed
// discovery must surface a classified, user-facing reason with a non-2xx
// status — never the historical 200 `{models: []}` that the UI read as
// "Connected, but no models". Timeouts map to 504, everything else to 502.

/// Serve one raw HTTP response on an ephemeral port, returning a base URL
/// of the form `http://127.0.0.1:<port>/v1`.
async fn spawn_discovery_server(status_line: &'static str, body: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
            .await;
        let response = format!(
            "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.flush().await;
    });
    format!("http://{addr}/v1")
}

async fn call_discover(base_url: &str) -> (axum::http::StatusCode, String) {
    call_discover_with(base_url, None).await
}

async fn call_discover_with(
    base_url: &str,
    connection_id: Option<&str>,
) -> (axum::http::StatusCode, String) {
    call_discover_full(base_url, connection_id, None).await
}

async fn call_discover_full(
    base_url: &str,
    connection_id: Option<&str>,
    auth_mode: Option<runtime::llm_providers::AuthMode>,
) -> (axum::http::StatusCode, String) {
    let (state, _dir) = discover_state_with_connection(None).await;
    let response = discover_provider_models(
        State(state),
        Json(DiscoverProviderModelsRequest {
            base_url: base_url.to_string(),
            api_key: None,
            connection_id: connection_id.map(str::to_string),
            auth_mode,
            timeout_seconds: Some(2),
        }),
    )
    .await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("response body must be readable");
    (status, String::from_utf8_lossy(&bytes).to_string())
}

/// A TransportState whose config snapshot carries at most one connection row —
/// the minimum the auth-inheritance tests need. The tempdir is returned so the
/// workspace (and the memory.db under it) outlives the call.
async fn discover_state_with_connection(
    connection: Option<(&str, runtime::llm_providers::AuthMode)>,
) -> (TransportState, tempfile::TempDir) {
    let row = connection.map(|(id, auth_mode)| {
        (
            id.to_string(),
            runtime::llm_providers::ConnectionConfig {
                name: Some("Test connection".to_string()),
                base_url: runtime::llm_providers::subscription::RESOURCE.to_string(),
                api_key_ref: None,
                provider_type: Some(runtime::llm_providers::ProviderType::Cloud),
                api_mode: runtime::llm_providers::ApiMode::Responses,
                auth_mode,
                timeout_seconds: 60,
                max_retries: 3,
                request_options: std::collections::BTreeMap::new(),
                headers: std::collections::BTreeMap::new(),
                secret_configured: false,
                reasoning_effort: None,
                thinking_style: None,
            },
        )
    });
    discover_state_with_connection_row(row).await
}

/// The shared body of the discovery states: one optional connection row on an
/// otherwise default config.
async fn discover_state_with_connection_row(
    connection: Option<(String, runtime::llm_providers::ConnectionConfig)>,
) -> (TransportState, tempfile::TempDir) {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.path().to_path_buf();
    if let Some((id, row)) = connection {
        config.multi_agent.connections.insert(id, row);
    }
    let memory = runtime::memory::Memory::load_persistent(workspace.path().join("memory.db"))
        .await
        .unwrap();
    let runtime = runtime::RuntimeBuilder::from_config_and_store(
        config,
        Arc::new(runtime::memory::Store::from(memory)),
    )
    .build()
    .await
    .unwrap();
    let mut state = TransportState::from_runtime(
        runtime,
        workspace.path().join("config.toml"),
        Vec::new(),
        None,
        None,
    );
    // The ChatGPT auth routes delete a credential file on logout; point them
    // at a scratch store so this state can never reach the operator's sign-in
    // under the config dir (see `ChatGptAuthFlows::scratch`).
    state.chatgpt_auth = Arc::new(crate::http::chatgpt_auth::ChatGptAuthFlows::scratch());
    (state, workspace)
}

/// Discover with NO explicit auth mode against a state that carries the named
/// connection — the exact shape the connection-backed profile form sends.
async fn call_discover_inheriting(
    state: TransportState,
    base_url: &str,
    connection_id: &str,
) -> (axum::http::StatusCode, String) {
    let response = discover_provider_models(
        State(state),
        Json(DiscoverProviderModelsRequest {
            base_url: base_url.to_string(),
            api_key: None,
            connection_id: Some(connection_id.to_string()),
            auth_mode: None,
            timeout_seconds: Some(2),
        }),
    )
    .await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("response body must be readable");
    (status, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
async fn discover_refuses_a_disabled_connection_before_any_probe() {
    // A connection whose transport retired has no wire left to probe: the
    // handler answers 400 naming the disabled state and never opens a socket
    // to the endpoint.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");
    let row = runtime::llm_providers::ConnectionConfig {
        name: Some("Retired connection".to_string()),
        base_url: base_url.clone(),
        api_key_ref: None,
        provider_type: Some(runtime::llm_providers::ProviderType::Cloud),
        api_mode: runtime::llm_providers::ApiMode::Disabled,
        auth_mode: runtime::llm_providers::AuthMode::ApiKey,
        timeout_seconds: 60,
        max_retries: 3,
        request_options: std::collections::BTreeMap::new(),
        headers: std::collections::BTreeMap::new(),
        secret_configured: false,
        reasoning_effort: None,
        thinking_style: None,
    };
    let (state, _dir) =
        discover_state_with_connection_row(Some(("retired".to_string(), row))).await;
    let (status, body) = call_discover_inheriting(state, &base_url, "retired").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("disabled"), "{body}");
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), listener.accept())
            .await
            .is_err(),
        "a disabled connection must not be probed"
    );
}

#[tokio::test]
async fn discover_inherits_a_plan_connections_auth_mode() {
    let (state, _dir) = discover_state_with_connection(Some((
        "planconn",
        runtime::llm_providers::AuthMode::ChatGptSubscription,
    )))
    .await;
    let (status, body) = call_discover_inheriting(
        state,
        runtime::llm_providers::subscription::RESOURCE,
        "planconn",
    )
    .await;
    // The plan branch ran, not the keyless API-key probe. Its own outcome
    // varies with the environment — 400 without a stored sign-in, 200 with
    // the plan catalog (and key_verified true) on a signed-in, online
    // machine, 504 when the catalog fetch cannot reach the network, and 502
    // when a reachable network answers with something that is not a catalog
    // (a proxy or resolver interstitial renders one). The invariant under
    // test: never the keyless probe's own signature, which is a 502 that
    // NAMES the API key, or a 200 carrying key_verified false. The status
    // alone cannot carry it — both paths can answer 502 — so the body that
    // names the path decides. The keyless signature is pinned on its own by
    // `discover_reports_auth_failure_as_bad_gateway`.
    let keyless_probe = (status == StatusCode::BAD_GATEWAY
        && body.contains("rejected the API key"))
        || (status == StatusCode::OK && body.contains("\"key_verified\":false"));
    assert!(
        !keyless_probe,
        "the plan connection fell into the keyless API-key probe — status {status}, body: {body}"
    );
}

#[tokio::test]
async fn discover_inherits_an_api_key_connections_auth_mode() {
    let url = spawn_discovery_server("HTTP/1.1 200 OK", r#"{"models":[{"id":"m-a"}]}"#).await;
    let (state, _dir) =
        discover_state_with_connection(Some(("keyconn", runtime::llm_providers::AuthMode::ApiKey)))
            .await;
    let (status, body) = call_discover_inheriting(state, &url, "keyconn").await;
    // A key-authed connection inherits nothing dramatic: the plain catalog
    // probe runs exactly as before.
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("m-a"), "{body}");
}

#[tokio::test]
async fn discover_with_an_unmapped_connection_stays_keyless() {
    let url = spawn_discovery_server("HTTP/1.1 200 OK", r#"{"models":[{"id":"m-b"}]}"#).await;
    let (state, _dir) = discover_state_with_connection(Some((
        "planconn",
        runtime::llm_providers::AuthMode::ChatGptSubscription,
    )))
    .await;
    let (status, body) = call_discover_inheriting(state, &url, "other").await;
    // A connection_id that maps to no row inherits nothing — the keyless
    // probe runs rather than guessing the plan's credential story.
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("m-b"), "{body}");
}

#[tokio::test]
async fn discover_plan_mode_refuses_a_base_url_outside_the_plan_root() {
    // The plan bearer is the operator's sign-in credential: discovery must
    // refuse to point it at anything but the plan's own public API root,
    // before any credential is resolved. Store-free by construction.
    let (status, body) = call_discover_full(
        "https://api.openai.com/v1/extra",
        None,
        Some(runtime::llm_providers::AuthMode::ChatGptSubscription),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("only valid at"), "{body}");
}

#[tokio::test]
async fn discover_plan_mode_accepts_the_pinned_root_with_a_trailing_slash() {
    let (status, body) = call_discover_full(
        "https://api.openai.com/v1/",
        None,
        Some(runtime::llm_providers::AuthMode::ChatGptSubscription),
    )
    .await;
    // The pin passed; whatever comes next (sign-in resolution) is not a
    // base-URL rejection.
    assert!(!body.contains("only valid at"), "{body}");
    let _ = status;
}

#[tokio::test]
async fn discover_resolves_a_stored_connection_key_when_the_body_has_none() {
    // The connection-backed profile form has no key field — the key never
    // leaves the gateway. Discovery must probe with the connection's STORED
    // key (file:connection/<id>/api_key), so the probe can verify instead of
    // Silently going keyless.
    let dir = tempfile::tempdir().unwrap();
    let _guard =
        runtime::llm_providers::test_override_secrets_file(dir.path().join("secrets.json"));
    runtime::llm_providers::set_secret_ref(
        "file:connection/testconn/api_key",
        "sk-stored-test-key",
    )
    .unwrap();

    // A discovery server that captures the Authorization header it received.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen_auth: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
    let auth_for_task = seen_auth.clone();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 8192];
        let read = socket.read(&mut buf).await.unwrap_or(0);
        let request = String::from_utf8_lossy(&buf[..read]).to_string();
        *auth_for_task.lock().unwrap() = request
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with("authorization:"))
            .map(str::to_string);
        let body = r#"{"models":[{"id":"model-a"}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.flush().await;
    });
    let base_url = format!("http://{addr}/v1");

    let (status, body) = call_discover_with(&base_url, Some("testconn")).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    let auth = seen_auth.lock().unwrap().clone();
    // Header name and scheme casing is the client's business — the contract
    // is that the STORED key value reached the probe.
    let auth = auth.as_deref().unwrap_or_default();
    assert!(
        auth.to_ascii_lowercase().contains("bearer") && auth.contains("sk-stored-test-key"),
        "the probe must carry the connection's stored key, got: {auth:?}"
    );
}

#[tokio::test]
async fn discover_rejects_a_path_shaped_connection_id() {
    // An id with separator characters can't be a gateway-written id — reject
    // it rather than interpolating it into a secret-file reference.
    let (status, body) = call_discover_with("http://127.0.0.1:9/v1", Some("../../etc")).await;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    assert!(body.contains("Unknown connection"), "{body}");
}

#[tokio::test]
async fn discover_reports_auth_failure_as_bad_gateway() {
    let url = spawn_discovery_server(
        "HTTP/1.1 401 Unauthorized",
        r#"{"error":{"message":"Incorrect API key provided"}}"#,
    )
    .await;
    let (status, body) = call_discover(&url).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(
        body.contains("rejected the API key"),
        "the classified reason must reach the picker: {body}"
    );
    assert!(body.contains("401"), "the status must be named: {body}");
}

#[tokio::test]
async fn discover_reports_timeout_as_gateway_timeout() {
    // Accept and stall so the discovery client hits its 2s timeout.
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..3 {
            let (mut socket, _) = match listener.accept().await {
                Ok(pair) => pair,
                Err(_) => break,
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = tokio::time::timeout(
                    std::time::Duration::from_millis(500),
                    socket.read(&mut buf),
                )
                .await;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            });
        }
    });
    let url = format!("http://{addr}/v1");
    let (status, body) = call_discover(&url).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert!(
        body.contains("timed out after 2s"),
        "the timeout reason must reach the picker: {body}"
    );
}

#[tokio::test]
async fn discover_keeps_empty_base_url_a_bad_request_with_user_facing_text() {
    let (status, body) = call_discover("").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains("base URL first"),
        "the empty-URL message must be operator-facing: {body}"
    );
}

#[tokio::test]
async fn discover_returns_models_on_success() {
    let url = spawn_discovery_server("HTTP/1.1 200 OK", r#"{"data":[{"id":"model-a"}]}"#).await;
    let (status, body) = call_discover(&url).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("model-a"), "models must round-trip: {body}");
}

#[tokio::test]
async fn discover_returns_context_metadata_entries_on_success() {
    // The response is a list of {id, context_length?} objects — the picker
    // prefills the profile's context window from the provider-reported
    // value; entries without metadata omit the key entirely.
    let url = spawn_discovery_server(
        "HTTP/1.1 200 OK",
        r#"{"data":[{"id":"model-a","context_length":200000},{"id":"model-b"}]}"#,
    )
    .await;
    let (status, body) = call_discover(&url).await;
    assert_eq!(status, StatusCode::OK);
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    let models = payload["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0]["id"], "model-a");
    assert_eq!(models[0]["context_length"], 200_000);
    assert_eq!(models[1]["id"], "model-b");
    assert!(models[1].get("context_length").is_none());
}

#[test]
fn default_provider_agent_temperature_is_one() {
    // Fresh profiles created through the provider-config API default to the
    // interactive 1.0 (vendor reasoning models publish eval configs at
    // temperature 1.0 and degrade under greedy decoding), matching the
    // config crate's defaults. Explicit operator values are data and
    // unaffected.
    let agent = default_provider_agent("fresh-profile", None);
    assert_eq!(agent.provider.temperature, 1.0);
}
