//! Model discovery — resolving the configured model against a provider's
//! live catalog, fetching available model lists, and ranking local models.

use super::*;

/// One discovered model: its id plus the context window when the provider
/// reports one on `/v1/models` (OpenRouter `context_length`, vLLM/Ollama
/// `max_model_len`, LM Studio `max_context_length`). `None` when the provider
/// returns bare ids — DeepSeek's endpoint, for one, reports no metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCatalogEntry {
    pub id: String,
    pub context_length: Option<u64>,
}

/// Read a context-window value that may arrive as a JSON number or a numeric
/// string (some providers stringify it).
fn value_as_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
}

/// Extract the context window from a `/v1/models` entry object, checking the
/// field names seen across OpenAI-compatible servers, then the nested
/// `meta.max_model_len` Ollama uses.
fn entry_context_length(map: &serde_json::Map<String, Value>) -> Option<u64> {
    for key in [
        "context_length",
        "context_window",
        "max_model_len",
        "max_context_length",
    ] {
        if let Some(tokens) = map.get(key).and_then(value_as_u64) {
            return Some(tokens);
        }
    }
    map.get("meta")
        .and_then(Value::as_object)
        .and_then(|meta| meta.get("max_model_len"))
        .and_then(value_as_u64)
}

pub(crate) fn parse_model_entries(payload: &Value) -> Vec<ModelCatalogEntry> {
    fn dedup_preserving_order(values: Vec<ModelCatalogEntry>) -> Vec<ModelCatalogEntry> {
        let mut deduped: Vec<ModelCatalogEntry> = Vec::new();
        for value in values {
            if !deduped
                .iter()
                .any(|existing: &ModelCatalogEntry| existing.id == value.id)
            {
                deduped.push(value);
            }
        }
        deduped
    }

    fn collect_from_entries(entries: &[Value]) -> Vec<ModelCatalogEntry> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                Value::String(value) => Some(ModelCatalogEntry {
                    id: value.clone(),
                    context_length: None,
                }),
                Value::Object(map) => {
                    let id = map
                        .get("id")
                        .and_then(Value::as_str)
                        .or_else(|| map.get("name").and_then(Value::as_str))?;
                    Some(ModelCatalogEntry {
                        id: id.to_string(),
                        context_length: entry_context_length(map),
                    })
                }
                _ => None,
            })
            .map(|mut entry| {
                entry.id = entry.id.trim().to_string();
                entry
            })
            .filter(|entry| !entry.id.is_empty())
            .collect()
    }

    let models = match payload {
        Value::Object(map) => {
            let mut collected = Vec::new();
            for key in ["data", "models", "result"] {
                if let Some(entries) = map.get(key).and_then(Value::as_array) {
                    collected.extend(collect_from_entries(entries));
                }
            }

            if collected.is_empty() {
                if let Some(id) = map
                    .get("id")
                    .and_then(Value::as_str)
                    .or_else(|| map.get("name").and_then(Value::as_str))
                {
                    collected.push(ModelCatalogEntry {
                        id: id.trim().to_string(),
                        context_length: entry_context_length(map),
                    });
                }
            }

            collected
        }
        Value::Array(entries) => collect_from_entries(entries),
        _ => Vec::new(),
    };

    dedup_preserving_order(models)
}

pub(crate) fn parse_model_ids(payload: &Value) -> Vec<String> {
    parse_model_entries(payload)
        .into_iter()
        .map(|entry| entry.id)
        .collect()
}

/// Per-candidate connection-refused backoff for `/models` discovery: without
/// the hold, every discovery pass probes a dead local server's candidate
/// URLs and warns once per candidate (≈143 warn lines/day at the mined
/// baseline). The first refusal arms a hold; the pass-level probe skips held
/// candidates until the window ends. Process-global on purpose: discovery
/// passes are infrequent (boot + the health-refresh tick), the map only ever
/// shortens that schedule, and a restart re-probes once and converges.
static DISCOVERY_BACKOFF: LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, (std::time::Instant, u32)>>,
> = LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// How long a refused `/models` candidate is left alone.
const DISCOVERY_BACKOFF_WINDOW: Duration = Duration::from_secs(600);

/// Record a refused candidate probe (refreshing its hold, counting the
/// attempt).
fn note_discovery_failure(candidate: &str, now: std::time::Instant) {
    let mut breaker = DISCOVERY_BACKOFF
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (until, attempts) = breaker
        .entry(candidate.to_string())
        .or_insert((now + DISCOVERY_BACKOFF_WINDOW, 0));
    *until = now + DISCOVERY_BACKOFF_WINDOW;
    *attempts += 1;
}

/// Total recorded refusal attempts across the candidates derived from
/// `base_url` — the test seam for "the second pass must not probe again".
#[cfg(test)]
pub(crate) fn discovery_backoff_attempts(base_url: &str, now: std::time::Instant) -> u32 {
    let breaker = DISCOVERY_BACKOFF
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    breaker
        .iter()
        .filter(|(candidate, (until, _))| candidate.starts_with(base_url) && *until > now)
        .map(|(_, (_, attempts))| *attempts)
        .sum()
}

/// Whether a candidate is riding a live backoff hold.
fn discovery_backoff_active(candidate: &str, now: std::time::Instant) -> bool {
    let breaker = DISCOVERY_BACKOFF
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    breaker
        .get(candidate)
        .is_some_and(|(until, _)| *until > now)
}

/// A reachable host ends every hold — the candidates all derive from one
/// configured base URL, so an answer means the server is back and the next
/// pass should probe its real candidates again.
fn clear_discovery_backoff() {
    DISCOVERY_BACKOFF
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

pub(crate) fn endpoint_base_candidates(base_url: &str) -> Vec<String> {
    fn push_unique(candidates: &mut Vec<String>, value: String) {
        let trimmed = value.trim_end_matches('/').to_string();
        if !trimmed.is_empty() && !candidates.iter().any(|candidate| candidate == &trimmed) {
            candidates.push(trimmed);
        }
    }

    let normalized = base_url.trim_end_matches('/').to_string();
    let mut candidates = Vec::new();
    push_unique(&mut candidates, normalized.clone());

    if let Some(root) = normalized.strip_suffix("/api/v1") {
        let root = root.trim_end_matches('/');
        if !root.is_empty() {
            push_unique(&mut candidates, format!("{}/v1", root));
            push_unique(&mut candidates, root.to_string());
        }
    } else if let Some(root) = normalized.strip_suffix("/v1") {
        let root = root.trim_end_matches('/');
        if !root.is_empty() {
            push_unique(&mut candidates, format!("{}/api/v1", root));
            push_unique(&mut candidates, root.to_string());
        }
    } else {
        push_unique(&mut candidates, format!("{}/v1", normalized));
        push_unique(&mut candidates, format!("{}/api/v1", normalized));
    }

    candidates
}

fn models_url(base_url: &str) -> String {
    format!("{}/models", base_url.trim_end_matches('/'))
}

/// Whether the endpoint is Anthropic's API. Discovery carries no `api_mode`
/// input, so the host is the signal: `api.anthropic.com` (and subdomains)
/// authenticates with the `x-api-key` + `anthropic-version` header pair —
/// `/v1/models` rejects `Authorization: Bearer` even with a valid key.
pub(crate) fn is_anthropic_endpoint(base_url: &str) -> bool {
    let trimmed = base_url.trim().to_ascii_lowercase();
    let host = trimmed
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host_root = host.split('/').next().unwrap_or_default();
    host_root == "api.anthropic.com" || host_root.ends_with(".anthropic.com")
}

/// Attach discovery auth to a request. Anthropic endpoints get the
/// x-api-key + anthropic-version pair; everything else the standard Bearer
/// header. Callers gate on a non-empty key.
pub(crate) fn apply_discovery_auth(
    request: reqwest::RequestBuilder,
    base_url: &str,
    api_key: &str,
) -> reqwest::RequestBuilder {
    if api_key.trim().is_empty() {
        return request;
    }
    if is_anthropic_endpoint(base_url) {
        let request = request.header("x-api-key", api_key);
        request.header("anthropic-version", "2023-06-01")
    } else {
        request.bearer_auth(api_key)
    }
}

/// Matches a parameter size like "7B" / "70b" / "0.5b" in a model name.
/// Compiled once and reused; `local_model_rank` is called inside a sort
/// comparator, so re-compiling per call was O(n log n) compilations.
static MODEL_SIZE_RE: LazyLock<Option<regex::Regex>> =
    LazyLock::new(|| regex::Regex::new(r"(?i)(\d*\.?\d+)\s*b\b").ok());

fn local_model_rank(name: &str) -> (u32, usize, String) {
    let normalized = normalize_model(name);
    let size = MODEL_SIZE_RE
        .as_ref()
        .and_then(|re| re.captures(name))
        .and_then(|caps| caps.get(1))
        .and_then(|m| m.as_str().parse::<f32>().ok())
        .map(|value| (value * 1000.0).round() as u32)
        .unwrap_or(u32::MAX);
    (size, normalized.len(), normalized)
}

pub(crate) fn pick_preferred_local_model(models: &[String]) -> Option<String> {
    models
        .iter()
        .min_by(|left, right| {
            local_model_rank(left)
                .cmp(&local_model_rank(right))
                .then_with(|| left.cmp(right))
        })
        .cloned()
}

pub async fn resolve_model(
    base_url: &str,
    api_key: &str,
    configured_model: &str,
    timeout_seconds: u64,
) -> Result<(String, String)> {
    let candidates = endpoint_base_candidates(base_url);
    let model_normalized = configured_model
        .trim()
        .to_lowercase()
        .replace(['-', '_'], "")
        .replace(" ", "");

    let is_auto = configured_model.trim().eq_ignore_ascii_case("auto");
    let is_local = base_url.to_lowercase().contains("localhost")
        || base_url.contains("127.0.0.1")
        || base_url.contains("0.0.0.0");

    // For local providers, always query the server to resolve the model name.
    // For "auto", pick the first available model.
    // For a specific name, find the best match among available models.
    if is_local {
        let client = crate::provider_client_builder()
            .user_agent(USER_AGENT_PRODUCT)
            .timeout(Duration::from_secs(timeout_seconds))
            .build()
            .unwrap_or_default();

        let mut backoff_skipped = 0usize;
        let emit_backoff_summary = |skipped: usize| {
            if skipped > 0 {
                info!(
                    base_url = %base_url,
                    skipped,
                    "Model discovery: unreachable candidates were skipped on backoff"
                );
            }
        };
        for candidate in &candidates {
            if discovery_backoff_active(candidate, std::time::Instant::now()) {
                backoff_skipped += 1;
                continue;
            }
            let mut request = client.get(models_url(candidate));
            if !api_key.trim().is_empty() {
                request = request.bearer_auth(api_key);
            }

            let response = match request.send().await {
                Ok(r) => r,
                Err(e) => {
                    note_discovery_failure(candidate, std::time::Instant::now());
                    warn!(candidate = %candidate, error = %e, "Failed to query /models endpoint");
                    continue;
                }
            };
            // A reachable host ends every hold: all candidates derive from one
            // configured base URL, so an answer means the server is back.
            clear_discovery_backoff();

            if !response.status().is_success() {
                warn!(
                    candidate = %candidate,
                    status = %response.status(),
                    "Non-success status from /models endpoint"
                );
                continue;
            }

            let payload: Value = match response.json().await {
                Ok(p) => p,
                Err(e) => {
                    warn!(candidate = %candidate, error = %e, "Failed to parse /models response");
                    continue;
                }
            };

            let available_models = parse_model_ids(&payload);

            if is_auto {
                // Auto: prefer the smallest available local model when possible.
                if let Some(model) = pick_preferred_local_model(&available_models) {
                    info!(
                        base_url = %candidate,
                        resolved_model = %model,
                        mode = "auto",
                        preference = "smallest_local",
                        "Resolved model automatically"
                    );
                    emit_backoff_summary(backoff_skipped);
                    return Ok((candidate.clone(), model));
                }
                warn!(candidate = %candidate, "No models returned from /models endpoint");
                continue;
            }

            // Specific model name: try to match against available models

            // 1. Exact case-insensitive match (after normalization)
            if let Some(exact) = available_models
                .iter()
                .find(|m| normalize_model(m) == model_normalized)
            {
                info!(
                    base_url = %candidate,
                    configured = %configured_model,
                    resolved_model = %exact,
                    match_type = "exact",
                    "Resolved model name"
                );
                emit_backoff_summary(backoff_skipped);
                return Ok((candidate.clone(), exact.clone()));
            }
            // 2. Configured name is a substring of an available model (e.g., "qwen3.5-0.8b-mlx" -> "Qwen3.5-0.8B-MLX-4bit")
            let matched = available_models.iter().find(|m| {
                let m_norm = normalize_model(m);
                m_norm.contains(&model_normalized)
            });
            if let Some(m) = matched {
                info!(
                    base_url = %candidate,
                    configured = %configured_model,
                    resolved_model = %m,
                    match_type = "substring",
                    available = ?available_models,
                    "Resolved model name via substring match"
                );
                emit_backoff_summary(backoff_skipped);
                return Ok((candidate.clone(), m.clone()));
            }

            // 3. Available model is a substring of the configured name
            let matched = available_models.iter().find(|m| {
                let m_norm = normalize_model(m);
                model_normalized.contains(&m_norm)
            });
            if let Some(m) = matched {
                info!(
                    base_url = %candidate,
                    configured = %configured_model,
                    resolved_model = %m,
                    match_type = "reverse_substring",
                    available = ?available_models,
                    "Resolved model name via reverse substring match"
                );
                emit_backoff_summary(backoff_skipped);
                return Ok((candidate.clone(), m.clone()));
            }

            // No match found — log clearly with available models
            warn!(
                configured = %configured_model,
                configured_normalized = %model_normalized,
                available = ?available_models,
                "Configured model name did not match any available model on server"
            );
        }

        emit_backoff_summary(backoff_skipped);
        if is_auto {
            warn!(
                base_url = %base_url,
                "Could not autodetect a local model during provider startup - using 'auto' until the provider is reachable."
            );
        } else {
            warn!(
                configured = %configured_model,
                base_url = %base_url,
                "Could not resolve model name against LM Studio — using configured name as-is. \
                 Make sure LM Studio is running and the model is loaded."
            );
        }
    }

    // For non-local providers, or local providers where resolution failed, use configured name directly
    let resolved_base = candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| base_url.trim_end_matches('/').to_string());

    if !is_local {
        info!(
            base_url = %resolved_base,
            model = %configured_model,
            "Using configured model name directly (non-local provider)"
        );
    }

    Ok((resolved_base, configured_model.to_string()))
}

pub async fn fetch_available_models(
    base_url: &str,
    api_key: &str,
    timeout_seconds: u64,
) -> Result<Vec<String>> {
    // Legacy contract: every discovery failure collapses to an empty list.
    // Startup model autodetect and the CLI depend on the empty result (they
    // fall back to the configured model name). The discovery *endpoint* uses
    // the classified variant below so the model picker can report the real
    // cause instead of the misleading "connected, but no models" empty success.
    Ok(
        fetch_available_models_detailed(base_url, api_key, timeout_seconds)
            .await
            .unwrap_or_default(),
    )
}

/// Why model discovery could not return a catalog.
///
/// An empty-list success cannot distinguish "reachable, but no models" from
/// an unreachable endpoint, a rejected key, or a timeout — this classified
/// variant exists so the discovery endpoint can report the real cause instead
/// of the misleading "Connected, but no models were returned" empty success.
/// The `Display` text is written for the end user: the gateway forwards it
/// verbatim into the model picker's status line.
#[derive(Debug, Clone)]
pub enum ModelDiscoveryError {
    /// The endpoint answered but rejected the request (401/403) — key problem.
    Auth { status: u16 },
    /// The endpoint answered with a non-success status (404/5xx) — wrong URL.
    Http { status: u16 },
    /// No candidate could be reached (DNS failure, connection refused).
    Unreachable { target: String },
    /// Every candidate timed out.
    Timeout { seconds: u64 },
    /// A candidate answered 2xx but with a body that isn't a model catalog.
    BadResponse,
}

impl std::fmt::Display for ModelDiscoveryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ModelDiscoveryError::Auth { status } => write!(
                formatter,
                "the provider rejected the API key (HTTP {status}) — check the API key on this profile or its connection"
            ),
            ModelDiscoveryError::Http { status } => write!(
                formatter,
                "the provider returned HTTP {status} — check that the base URL points at an OpenAI-compatible /v1/models endpoint"
            ),
            ModelDiscoveryError::Unreachable { target } => write!(
                formatter,
                "could not reach {target} — check that the provider is running and the base URL is correct"
            ),
            ModelDiscoveryError::Timeout { seconds } => write!(
                formatter,
                "timed out after {seconds}s waiting for the provider — it may be slow or overloaded; try again or raise the timeout"
            ),
            ModelDiscoveryError::BadResponse => write!(
                formatter,
                "the provider returned an unexpected response that isn't a model catalog — check that the base URL points at an OpenAI-compatible /v1/models endpoint"
            ),
        }
    }
}

impl std::error::Error for ModelDiscoveryError {}

/// Like [`fetch_available_models`] but distinguishes why no catalog came back:
/// `Ok(models)` on success, `Ok(vec![])` only when an endpoint genuinely
/// answered with an empty catalog, and `Err(classified)` when the endpoint was
/// unreachable, rejected the request, timed out, or answered with garbage.
pub async fn fetch_available_models_detailed(
    base_url: &str,
    api_key: &str,
    timeout_seconds: u64,
) -> std::result::Result<Vec<String>, ModelDiscoveryError> {
    Ok(
        fetch_model_catalog_detailed(base_url, api_key, timeout_seconds)
            .await?
            .into_iter()
            .map(|entry| entry.id)
            .collect(),
    )
}

/// The catalog variant of [`fetch_available_models_detailed`]: entries carry
/// the provider-reported context window when the endpoint includes one, so the
/// caller can resolve a real context budget instead of assuming a flat default.
pub async fn fetch_model_catalog_detailed(
    base_url: &str,
    api_key: &str,
    timeout_seconds: u64,
) -> std::result::Result<Vec<ModelCatalogEntry>, ModelDiscoveryError> {
    let client = crate::provider_client_builder()
        .user_agent(USER_AGENT_PRODUCT)
        .timeout(Duration::from_secs(timeout_seconds))
        .build()
        .unwrap_or_default();

    fetch_model_catalog(&client, base_url, api_key, timeout_seconds).await
}

/// Probe a keyless loopback server without sending traffic through a proxy or following redirects.
pub async fn fetch_loopback_model_catalog(
    base_url: &str,
    timeout_seconds: u64,
) -> std::result::Result<Vec<ModelCatalogEntry>, ModelDiscoveryError> {
    let base_url = shared::local_provider::validate_loopback_base_url(base_url)
        .map_err(|_| ModelDiscoveryError::BadResponse)?;
    let limit = Duration::from_secs(timeout_seconds);
    let client = crate::provider_client_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(limit)
        .build()
        .map_err(|_| ModelDiscoveryError::BadResponse)?;
    tokio::time::timeout(
        limit,
        fetch_model_catalog(&client, &base_url, "", timeout_seconds),
    )
    .await
    .map_err(|_| ModelDiscoveryError::Timeout {
        seconds: timeout_seconds,
    })?
}

async fn fetch_model_catalog(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    timeout_seconds: u64,
) -> std::result::Result<Vec<ModelCatalogEntry>, ModelDiscoveryError> {
    // The most actionable failure seen across candidates. Candidates are URL
    // variants of the same endpoint, so keep the failure that best tells the
    // user what to fix (a 401 on one variant is a 401 on the endpoint).
    let mut best_failure: Option<ModelDiscoveryError> = None;
    // Any candidate answered 2xx with a parseable (even empty) catalog.
    let mut answered = false;

    for candidate in endpoint_base_candidates(base_url) {
        let request = client.get(models_url(&candidate));
        let request = apply_discovery_auth(request, &candidate, api_key);

        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                consider_best_failure(
                    &mut best_failure,
                    send_failure(&error, &candidate, timeout_seconds),
                );
                continue;
            }
        };

        if !response.status().is_success() {
            let status = response.status().as_u16();
            consider_best_failure(
                &mut best_failure,
                if status == 401 || status == 403 {
                    ModelDiscoveryError::Auth { status }
                } else {
                    ModelDiscoveryError::Http { status }
                },
            );
            continue;
        }

        let payload: Value = match response.json().await {
            Ok(payload) => payload,
            Err(_) => {
                consider_best_failure(&mut best_failure, ModelDiscoveryError::BadResponse);
                continue;
            }
        };

        let models = parse_model_entries(&payload);
        if !models.is_empty() {
            return Ok(models);
        }
        answered = true;
    }

    if answered {
        // The endpoint answered with an empty catalog — a genuine
        // "connected, no models" success, not a failure.
        return Ok(Vec::new());
    }

    Err(best_failure.unwrap_or(ModelDiscoveryError::Unreachable {
        target: base_url.to_string(),
    }))
}

/// The ChatGPT-plan catalog: the same `/models` GET, but the bearer is the
/// sign-in access token and the body is the plan's own shape — a `models`
/// array of `{slug, display_name, visibility?}` objects, not the
/// OpenAI-compatible `{data: [{id}]}` the generic probe parses. Only
/// display-intended entries (`visibility: "list"`, or absent on catalogs
/// predating the field) come back, and the server's ordering is preserved —
/// the plan docs pin the ordering as part of the picker contract.
pub async fn fetch_chatgpt_model_catalog(
    base_url: &str,
    access_token: &str,
    timeout_seconds: u64,
) -> std::result::Result<Vec<ModelCatalogEntry>, ModelDiscoveryError> {
    let client = crate::provider_client_builder()
        .user_agent(USER_AGENT_PRODUCT)
        .timeout(Duration::from_secs(timeout_seconds))
        .build()
        .unwrap_or_default();
    let response = client
        .get(models_url(base_url))
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|error| send_failure(&error, base_url, timeout_seconds))?;
    if !response.status().is_success() {
        let status = response.status().as_u16();
        return Err(if status == 401 || status == 403 {
            ModelDiscoveryError::Auth { status }
        } else {
            ModelDiscoveryError::Http { status }
        });
    }
    let payload: Value = response
        .json()
        .await
        .map_err(|_| ModelDiscoveryError::BadResponse)?;
    parse_chatgpt_model_entries(&payload).ok_or(ModelDiscoveryError::BadResponse)
}

/// The plan catalog body → entries, or `None` when the body is not a plan
/// catalog at all — distinguished from a genuine empty `models: []`, which
/// parses to an empty success.
fn parse_chatgpt_model_entries(payload: &Value) -> Option<Vec<ModelCatalogEntry>> {
    let models = payload.get("models")?.as_array()?;
    Some(
        models
            .iter()
            .filter_map(|entry| {
                let slug = entry.get("slug")?.as_str()?.trim().to_string();
                if slug.is_empty() {
                    return None;
                }
                match entry.get("visibility").and_then(Value::as_str) {
                    Some(visibility) if visibility != "list" => None,
                    _ => Some(ModelCatalogEntry {
                        id: slug,
                        context_length: None,
                    }),
                }
            })
            .collect(),
    )
}

/// Keep the more actionable failure. Ranked: auth (the key is wrong) > HTTP
/// error (the URL is wrong) > bad body (the URL points at something else) >
/// unreachable > timeout.
fn consider_best_failure(best: &mut Option<ModelDiscoveryError>, candidate: ModelDiscoveryError) {
    fn rank(error: &ModelDiscoveryError) -> u8 {
        match error {
            ModelDiscoveryError::Auth { .. } => 5,
            ModelDiscoveryError::Http { .. } => 4,
            ModelDiscoveryError::BadResponse => 3,
            ModelDiscoveryError::Unreachable { .. } => 2,
            ModelDiscoveryError::Timeout { .. } => 1,
        }
    }
    if best.as_ref().map(rank).unwrap_or(0) < rank(&candidate) {
        *best = Some(candidate);
    }
}

/// Classify a request-send failure (connect/DNS vs timeout vs other).
fn send_failure(
    error: &reqwest::Error,
    candidate: &str,
    timeout_seconds: u64,
) -> ModelDiscoveryError {
    if error.is_timeout() {
        ModelDiscoveryError::Timeout {
            seconds: timeout_seconds,
        }
    } else if error.is_connect() {
        ModelDiscoveryError::Unreachable {
            target: candidate.to_string(),
        }
    } else {
        ModelDiscoveryError::Unreachable {
            target: format!("{candidate} ({error})"),
        }
    }
}

/// What a key probe proved about the API key used for discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyVerification {
    /// An authenticated probe answered 2xx — the key is known-good.
    Verified,
    /// An authenticated probe was rejected (401/403) — the key is known-bad.
    Rejected { status: u16 },
    /// This provider's catalog is public and there is no cheap authed probe
    /// we can run generically — a catalog 200 proves reachability, not the
    /// key, and callers must not word their success as if it did.
    NotSupported,
}

/// The authed probe endpoint for providers whose `/models` catalog is public
/// (so a catalog 200 proves reachability, not authentication), or `None` when
/// the host offers no cheap authed probe we can run generically. OpenRouter is
/// the canonical case: `/models` answers 200 with any key, while `/key` 401s
/// for anything but a valid one.
pub(crate) fn key_probe_target(base_url: &str) -> Option<String> {
    let trimmed = base_url.trim();
    let host = trimmed
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    // Compare against the registrable host only, ignoring any path — both
    // `https://openrouter.ai/api/v1` and `https://openrouter.ai/v1` probe
    // `https://openrouter.ai/api/v1/key` (OpenRouter serves /key under /api/v1).
    let host_root = host.split('/').next().unwrap_or_default();
    if host_root != "openrouter.ai" && !is_anthropic_endpoint(base_url) {
        return None;
    }
    let root = trimmed.trim_end_matches('/');
    // Longest suffix first — `/api/v1` must not be mis-stripped as `/v1`,
    // which would leave a stray `/api` and double it on append.
    let root = root
        .strip_suffix("/api/v1")
        .or_else(|| root.strip_suffix("/v1"))
        .unwrap_or(root);
    if is_anthropic_endpoint(base_url) {
        // Anthropic's catalog is not public — the authed /v1/models GET is
        // itself the probe (a bad key 401s it), answered with the same
        // x-api-key pair the discovery request uses.
        return Some(format!("{root}/v1/models"));
    }
    Some(format!("{root}/api/v1/key"))
}

/// Best-effort API-key verification for providers whose `/models` catalog is
/// public — the class where a discovery success says nothing about the key
/// (e2e soak F5: a garbage OpenRouter key got the same green "Connected" as a
/// real one, because `GET /models` answers 200 with any key). The probe is
/// additive — network/parse failures return [`KeyVerification::NotSupported`]
/// rather than failing a discovery that already succeeded.
pub async fn verify_api_key(
    base_url: &str,
    api_key: &str,
    timeout_seconds: u64,
) -> KeyVerification {
    if api_key.trim().is_empty() {
        return KeyVerification::NotSupported;
    }
    let Some(probe_url) = key_probe_target(base_url) else {
        return KeyVerification::NotSupported;
    };
    let client = crate::provider_client_builder()
        .user_agent(USER_AGENT_PRODUCT)
        .timeout(Duration::from_secs(timeout_seconds))
        .build()
        .unwrap_or_default();
    let request = client.get(probe_url);
    let request = apply_discovery_auth(request, base_url, api_key);
    let Ok(response) = request.send().await else {
        return KeyVerification::NotSupported;
    };
    let status = response.status().as_u16();
    match status {
        200..=299 => KeyVerification::Verified,
        401 | 403 => KeyVerification::Rejected { status },
        _ => KeyVerification::NotSupported,
    }
}

/// Normalize a model name for comparison: lowercase, remove hyphens/underscores/spaces.
pub(crate) fn normalize_model(name: &str) -> String {
    name.trim()
        .to_lowercase()
        .replace(['-', '_'], "")
        .replace(" ", "")
}

#[cfg(test)]
mod chatgpt_catalog_tests {
    use super::*;

    #[test]
    fn plan_catalog_keeps_only_display_entries_in_server_order() {
        let payload = serde_json::json!({
            "models": [
                {"slug": "gpt-6.1-sol", "display_name": "GPT-6.1 Sol", "visibility": "list"},
                {"slug": "internal-probe", "display_name": "Internal", "visibility": "hidden"},
                {"slug": "legacy-no-field", "display_name": "Legacy"},
                {"slug": "gpt-5-codex", "display_name": "GPT-5 Codex", "visibility": "list"}
            ]
        });
        let entries = parse_chatgpt_model_entries(&payload).expect("plan catalog");
        let ids: Vec<_> = entries.iter().map(|entry| entry.id.clone()).collect();
        // Server ordering is part of the plan picker contract — no re-sort.
        assert_eq!(ids, ["gpt-6.1-sol", "legacy-no-field", "gpt-5-codex"]);
        assert!(entries.iter().all(|entry| entry.context_length.is_none()));
    }

    #[test]
    fn plan_catalog_empty_models_list_is_a_genuine_empty_success() {
        let entries =
            parse_chatgpt_model_entries(&serde_json::json!({"models": []})).expect("empty catalog");
        assert!(entries.is_empty());
    }

    #[test]
    fn a_body_without_a_models_array_is_not_a_plan_catalog() {
        // The generic OpenAI-compatible shape parses to None, not to a
        // silently-empty success — a wrong endpoint must surface as a
        // classified failure, never as "connected, no models".
        assert!(parse_chatgpt_model_entries(&serde_json::json!({"data": [{"id": "x"}]})).is_none());
        assert!(parse_chatgpt_model_entries(&serde_json::json!({"error": "nope"})).is_none());
    }

    #[test]
    fn blank_or_missing_slugs_are_dropped_and_slugs_are_trimmed() {
        let payload = serde_json::json!({
            "models": [
                {"slug": ""},
                {"display_name": "no slug here"},
                {"slug": "  padded  ", "visibility": "list"}
            ]
        });
        let entries = parse_chatgpt_model_entries(&payload).expect("plan catalog");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "padded");
    }
}
