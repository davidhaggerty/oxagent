//! HTTP client helpers for talking to a running gateway.
//!
//! The CLI talks to the gateway over HTTP for some commands (the generic `api`
//! passthrough, oxloop audit, and flight recorder). Benchmark execution is
//! explicitly delegated to a reachable gateway or explicitly run in-process.
//! These helpers own
//! that HTTP surface: URL construction, the shared `reqwest` client, and
//! secret-reference resolution for the `doctor`/`onboard` probes.

use crate::style;

/// Map a bind address to the host a client on the same machine should use.
pub(crate) fn loopback_host(bind: &str) -> &str {
    match bind {
        "0.0.0.0" | "::" | "[::]" => "127.0.0.1",
        value => value,
    }
}

pub(crate) fn gateway_base_url(config: &config::Config) -> String {
    format!(
        "http://{}:{}",
        loopback_host(&config.gateway.bind),
        config.gateway.port
    )
}

pub(crate) fn api_url(base_url: &str, path: &str) -> String {
    if path.starts_with("http://") || path.starts_with("https://") {
        return path.to_string();
    }
    format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// The gateway auth token for CLI↔gateway requests. Resolution order:
/// `OXAGENT_GATEWAY_TOKEN` (the scripted/agentic escape hatch — the same env
/// the drills and the axe audit use, so one convention spans the repo), the
/// config's explicit token, then the generated-token file of the last
/// gateway booted on this config (the default config path when the caller
/// didn't load through one). An unset or empty value falls through.
pub(crate) fn gateway_token(
    config: &config::Config,
    config_path: Option<&std::path::Path>,
) -> String {
    if let Some(token) = std::env::var("OXAGENT_GATEWAY_TOKEN")
        .ok()
        .filter(|token| !token.is_empty())
    {
        return token;
    }
    if let Some(explicit) = config
        .gateway
        .auth
        .token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        return explicit.to_string();
    }
    let path = config_path
        .map(|path| path.to_path_buf())
        .or_else(|| config::ConfigManager::default_config_path().ok());
    path.and_then(|path| config::gateway_token::read_token_file(&path))
        .unwrap_or_default()
}

#[derive(Debug)]
pub(crate) struct GatewayHttpError {
    pub(crate) status: reqwest::StatusCode,
    message: String,
}

impl std::fmt::Display for GatewayHttpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for GatewayHttpError {}

/// Issue a JSON request to the gateway and return the parsed response. Used by
/// commands that need typed data back from a running gateway.
pub(crate) async fn gateway_json(
    config: &config::Config,
    config_path: Option<&std::path::Path>,
    method: reqwest::Method,
    path: &str,
    body: Option<serde_json::Value>,
    base_url: Option<String>,
) -> anyhow::Result<serde_json::Value> {
    let base_url = base_url.unwrap_or_else(|| gateway_base_url(config));
    let url = api_url(&base_url, path);
    // Bounded waits: a black-holed gateway or a silent server must fail the
    // command with a clear error instead of hanging it indefinitely (the
    // overnight queue leans on this — every call it makes acks fast).
    let client = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(120))
        .build()?;
    let mut request = client
        .request(method, &url)
        .bearer_auth(gateway_token(config, config_path));
    if let Some(body) = body {
        request = request.json(&body);
    }

    let response = request.send().await?;
    let status = response.status();
    let text = response.text().await?;
    if !status.is_success() {
        return Err(GatewayHttpError {
            status,
            message: style::friendly_http_error(status, &text, 500),
        }
        .into());
    }
    Ok(serde_json::from_str(&text)?)
}

/// Shared read/set/clear round-trip for the per-session override routes
/// (`temperature`, `approval-policy`, `sandbox`, `recovery-profile`,
/// `max-history-window`, ...): bare reads via GET; `default` (or `clear`/
/// `unset`) clears via PATCH null; anything else is parsed by `parse` and
/// PATCHed under `key`. The gateway rejects invalid values itself — the parse
/// closure only gives the CLI a clearer local error for the common cases.
/// Takes the `ConfigManager` so the token resolution can follow the active
/// `-c` config path.
pub(crate) async fn session_override(
    manager: &config::ConfigManager,
    session: &str,
    route: &str,
    key: &str,
    raw: Option<&str>,
    parse: impl Fn(&str) -> anyhow::Result<serde_json::Value>,
    base_url: Option<String>,
) -> anyhow::Result<serde_json::Value> {
    let config = manager.get().await.clone();
    let config_path = Some(manager.path());
    let path = format!("/api/v1/sessions/{session}/{route}");
    match raw {
        None => {
            gateway_json(
                &config,
                config_path,
                reqwest::Method::GET,
                &path,
                None,
                base_url,
            )
            .await
        }
        Some("default" | "clear" | "unset") => {
            let mut body = serde_json::Map::new();
            body.insert(key.to_string(), serde_json::Value::Null);
            gateway_json(
                &config,
                config_path,
                reqwest::Method::PATCH,
                &path,
                Some(serde_json::Value::Object(body)),
                base_url,
            )
            .await
        }
        Some(value) => {
            let parsed = parse(value)?;
            let mut body = serde_json::Map::new();
            body.insert(key.to_string(), parsed);
            gateway_json(
                &config,
                config_path,
                reqwest::Method::PATCH,
                &path,
                Some(serde_json::Value::Object(body)),
                base_url,
            )
            .await
        }
    }
}

/// Probe whether a gateway is listening at the configured address. Returns
/// `true` if `/health` responds with any success/non-success HTTP status
/// (i.e. *something* is serving HTTP there); `false` only on connection
/// refusal/timeout. A fast 1s timeout keeps the CLI snappy when no gateway
/// is running. Execution commands use this to require an explicit choice when
/// the gateway is unavailable.
pub(crate) async fn gateway_reachable(config: &config::Config) -> bool {
    let url = format!("{}/health", gateway_base_url(config));
    let Ok(client) = reqwest::Client::builder().no_proxy().build() else {
        return false;
    };
    // Any HTTP response means a gateway is up (even a 401 without auth).
    client
        .get(&url)
        .timeout(std::time::Duration::from_secs(1))
        .send()
        .await
        .is_ok()
}

/// Delegate a benchmark run to a running gateway: POST the queued run and
/// return immediately (fire-and-forget). The runtime-owned benchmark worker
/// picks it up and executes it. Returns the created run as JSON on success.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn post_run_to_gateway(
    config: &config::Config,
    config_path: Option<&std::path::Path>,
    benchmark: &str,
    targets: &[String],
    max_turns: Option<u32>,
    samples: Option<u32>,
    temperature: Option<f32>,
    cell_concurrency: Option<u32>,
) -> anyhow::Result<serde_json::Value> {
    let url = api_url(
        &gateway_base_url(config),
        &format!("api/v1/benchmarks/{benchmark}/runs"),
    );
    let client = reqwest::Client::builder().no_proxy().build()?;
    let mut body = serde_json::json!({
        "agents": targets,
    });
    if let Some(n) = max_turns {
        body["max_turns"] = serde_json::json!(n);
    }
    if let Some(n) = samples {
        body["samples"] = serde_json::json!(n);
    }
    if let Some(t) = temperature {
        body["temperature"] = serde_json::json!(t);
    }
    if let Some(n) = cell_concurrency {
        body["cell_concurrency"] = serde_json::json!(n);
    }
    let response = client
        .post(&url)
        .bearer_auth(gateway_token(config, config_path))
        .json(&body)
        .send()
        .await?;
    let status = response.status();
    let text = response.text().await?;
    if !status.is_success() {
        anyhow::bail!("{}", style::friendly_http_error(status, &text, 500));
    }
    Ok(serde_json::from_str(&text)?)
}

/// Cancel a benchmark run through the gateway. The gateway's cancel handler
/// signals its in-process scheduler (the only thing that can promptly stop a
/// gateway-owned run) and falls back to a direct DB row flip when it holds no
/// handle. Returns whether the gateway reported the run as cancelled.
pub(crate) async fn cancel_run_on_gateway(
    config: &config::Config,
    config_path: Option<&std::path::Path>,
    run_id: &str,
) -> anyhow::Result<bool> {
    let url = api_url(
        &gateway_base_url(config),
        &format!("api/v1/benchmark-runs/{run_id}/cancel"),
    );
    let client = reqwest::Client::builder().no_proxy().build()?;
    let response = client
        .post(&url)
        .bearer_auth(gateway_token(config, config_path))
        .send()
        .await?;
    let status = response.status();
    let text = response.text().await?;
    if !status.is_success() {
        anyhow::bail!("{}", style::friendly_http_error(status, &text, 500));
    }
    let value: serde_json::Value = serde_json::from_str(&text)?;
    Ok(value
        .get("cancelled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false))
}

/// Resolve an API-key reference for the `doctor`/`onboard` connectivity probe.
/// Returns `Ok(None)` (with a guidance message) when the OS secret store is
/// unavailable for a `keyring:` ref, rather than hard-failing on headless boxes.
pub(crate) fn resolve_key_for_probe(reference: Option<&str>) -> anyhow::Result<Option<String>> {
    match runtime::llm_providers::resolve_secret_ref(reference) {
        Ok(value) => Ok(value),
        Err(error) => {
            // Only the secret-store *availability* failures are recoverable
            // here; a malformed ref (Config) should still surface as an error.
            if matches!(error, shared::error::Error::Secret(_))
                && reference.is_some_and(|r| r.trim().starts_with("keyring:"))
                && !runtime::llm_providers::secret_store_available()
            {
                println!("! OS secret store unavailable — cannot resolve `keyring:` reference.");
                println!(
                    "  On headless Linux, install a Secret Service (e.g. gnome-keyring-daemon)"
                );
                println!("  or switch this provider to `env:VAR_NAME` and export the variable.");
                Ok(None)
            } else {
                Err(error.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{writable_tempdir, ScopedEnv};

    fn config_with_token(token: Option<&str>) -> config::Config {
        let mut config = config::Config::default();
        config.gateway.auth.token = token.map(str::to_string);
        config
    }

    #[test]
    fn gateway_token_prefers_env_then_explicit_then_file() {
        let dir = writable_tempdir();
        let path = dir.path().join("config.toml");

        // One guard for the whole test: every branch below reads the same
        // process-global variable, and the operator's own exported token is
        // put back when it drops rather than destroyed.
        let env = ScopedEnv::set("OXAGENT_GATEWAY_TOKEN", "from-env");

        // 1. The env override wins over everything.
        assert_eq!(
            gateway_token(&config_with_token(Some("explicit")), Some(&path)),
            "from-env"
        );

        // 1b. An empty env value falls through to the config/file chain.
        env.set_value("");
        assert_eq!(
            gateway_token(&config_with_token(Some("explicit")), Some(&path)),
            "explicit"
        );

        // 2. Explicit config token next.
        env.unset();
        assert_eq!(
            gateway_token(&config_with_token(Some("explicit")), Some(&path)),
            "explicit"
        );

        // 3. Token-less config falls back to the generated-token file.
        config::gateway_token::write_token_file(&path, "generated").unwrap();
        assert_eq!(
            gateway_token(&config_with_token(None), Some(&path)),
            "generated"
        );

        // 4. Nothing anywhere → empty (requests fail with a visible auth
        // error rather than a hardcoded default).
        let bare = writable_tempdir();
        assert_eq!(
            gateway_token(&config_with_token(None), Some(bare.path())),
            ""
        );
    }

    #[test]
    fn gateway_token_falls_through_to_the_generated_file() {
        // The resolution contract, pinned where the resolution happens: an
        // explicit token wins, a blank one is not a token, and the generated
        // file of the last gateway is the fallback. A config still carrying
        // the pre-generated sentinel is normalized to "no token" when it is
        // parsed, and that normalization has its own test.
        //
        // The env lock is held for the whole test: the resolver reads a
        // process-global variable, and an empty value is the "absent" shape
        // it falls through on.
        let _env = ScopedEnv::set("OXAGENT_GATEWAY_TOKEN", "");
        let dir = writable_tempdir();
        let path = dir.path().join("config.toml");
        config::gateway_token::write_token_file(&path, "from-file").unwrap();

        assert_eq!(
            gateway_token(&config_with_token(Some("explicit")), Some(&path)),
            "explicit"
        );
        assert_eq!(
            gateway_token(&config_with_token(Some("  ")), Some(&path)),
            "from-file"
        );
        assert_eq!(
            gateway_token(&config_with_token(None), Some(&path)),
            "from-file"
        );

        let bare = writable_tempdir();
        assert_eq!(
            gateway_token(&config_with_token(None), Some(bare.path())),
            ""
        );
    }
}
