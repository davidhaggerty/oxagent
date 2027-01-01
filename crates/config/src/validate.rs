//! The config validation ladder — one validator per slice of it.
//!
//! `Config::validate` is a dispatcher over the validators here: each one
//! owns a slice, and the dispatcher keeps the ORDER. The order is not
//! incidental — the first failing check is the one the operator sees, so a
//! check must never move relative to another. A section whose checks are
//! not contiguous keeps them in the slice they occupy (`agent.loop_config`'s
//! two halves, the swarm's two halves): pulling them together would
//! reorder the messages the operator sees.
//!
//! The rejection text is operator-facing: it is reproduced here verbatim
//! and pinned by `crate::tests::validation_ladder`.

use std::collections::HashMap;

use tracing::warn;

use shared::error::{Error, Result};

use crate::{
    masked_state_dir_candidates, normalize_additional_workspaces, normalize_sandbox_read_roots,
    tool_output_pin_advisory, AgentConfig, BrainRouterConfig, CanvasConfig, Config, ConsultConfig,
    GatewayConfig, GoalConfig, SandboxMode, SecurityConfig, SwarmConfig, WebSearchConfig,
    WebSearchProviderKind, SECURITY_OWNED_ENV,
};

/// The gateway's own shape: a port to bind and an address to bind it to.
pub(crate) fn gateway(gateway: &GatewayConfig) -> Result<()> {
    if gateway.port == 0 {
        return Err(Error::Config("Gateway port cannot be 0".to_string()));
    }
    if gateway.bind.is_empty() {
        return Err(Error::Config(
            "Gateway bind address cannot be empty".to_string(),
        ));
    }
    // TLS paths are read by the listener at boot; a relative path would
    // resolve against whatever directory the launcher happened to be in.
    if let Some(tls) = &gateway.tls {
        for path in [&tls.cert, &tls.key] {
            if !path.is_absolute() {
                return Err(Error::Config(format!(
                    "[gateway] tls paths must be absolute: {}",
                    path.display()
                )));
            }
        }
        if tls.cert == tls.key {
            return Err(Error::Config(
                "[gateway] tls.cert and tls.key must name different files".to_string(),
            ));
        }
        // One port cannot speak both protocols, and the local clients
        // (shell health probe, IPC proxy) speak plain HTTP to loopback.
        let tls_port = tls.port.unwrap_or(gateway.port.saturating_add(1));
        if tls_port == gateway.port {
            return Err(Error::Config(
                "[gateway] tls.port must differ from [gateway] port — the plain listener \
                 serves the local clients"
                    .to_string(),
            ));
        }
        if tls_port == 0 {
            return Err(Error::Config("[gateway] tls.port cannot be 0".to_string()));
        }
    }
    Ok(())
}

/// The operator-declared roots: the writable workspace roots and the
/// sandbox read roots. They share the validation the per-session override
/// applies (same helper, same rules — the surfaces cannot drift).
/// Masked-dir candidates are resolved here so a root can never be
/// declared over operator credential state.
pub(crate) fn declared_roots(agent: &AgentConfig, security: &SecurityConfig) -> Result<()> {
    normalize_additional_workspaces(&agent.additional_workspaces, &masked_state_dir_candidates())?;

    // Read roots: the same normalization — a root the shell sandbox trusts
    // must be as trustworthy as a write root.
    normalize_sandbox_read_roots(&security.sandbox_read_roots, &masked_state_dir_candidates())?;
    Ok(())
}

/// The agent's model name.
pub(crate) fn agent_model(agent: &AgentConfig) -> Result<()> {
    if agent.model.is_empty() {
        return Err(Error::Config("Agent model cannot be empty".to_string()));
    }
    Ok(())
}

/// The loop's own bounds — the half that sits above the cost and decision
/// sections in the ladder.
pub(crate) fn agent_loop_bounds(agent: &AgentConfig) -> Result<()> {
    let loop_config = &agent.loop_config;

    // A zero turn ceiling is NOT an error: it is the operator's explicit
    // opt-out of the turn COUNT, and both spellings mean the same thing —
    // `[agent] max_iterations = 0` and `[agent.loop] max_turns = 0` are the
    // same cap seen through two doors, so they cannot disagree. An uncapped
    // run is still bounded by the wall-clock watchdog
    // (`[agent.loop] max_turn_seconds`) and the stall guards.
    if loop_config.max_turn_seconds == Some(0) {
        return Err(Error::Config(
            "agent.loop.max_turn_seconds must be > 0 when set (a large value effectively unbinds)"
                .to_string(),
        ));
    }
    if loop_config.inspection_nudge_after == 0 {
        return Err(Error::Config(
            "agent.loop.inspection_nudge_after must be > 0".to_string(),
        ));
    }
    if loop_config.checkpoint_retention == 0 {
        return Err(Error::Config(
            "agent.loop.checkpoint_retention must be > 0 (a large value effectively unbinds)"
                .to_string(),
        ));
    }
    if loop_config.spool_retention == 0 {
        return Err(Error::Config(
            "agent.loop.spool_retention must be > 0 (a large value effectively unbinds; \
             disable the spool itself with tool_result_spool = false)"
                .to_string(),
        ));
    }
    if loop_config.receipt_retention == 0 {
        return Err(Error::Config(
            "agent.loop.receipt_retention must be > 0 (a large value effectively unbinds)"
                .to_string(),
        ));
    }
    let max_text_cap = shared::output_guard::MAX_TURN_TEXT_CHAR_CAP;
    if loop_config.turn_text_char_cap > max_text_cap {
        return Err(Error::Config(format!(
            "agent.loop.turn_text_char_cap must be in 0..={max_text_cap}"
        )));
    }
    if !(1..=16).contains(&loop_config.background_job_cap) {
        return Err(Error::Config(
            "agent.loop.background_job_cap must be in 1..=16".to_string(),
        ));
    }
    if !(1..=7_200).contains(&loop_config.background_job_timeout_seconds) {
        return Err(Error::Config(
            "agent.loop.background_job_timeout_seconds must be in 1..=7200".to_string(),
        ));
    }
    if let Some(name) = loop_config.persona.as_deref() {
        if !crate::schema::persona_name_is_valid(name) {
            return Err(Error::Config(
                "agent.loop.persona must be a safe file name (letters, digits, '-' or '_')"
                    .to_string(),
            ));
        }
    }

    // Advisory, never a rejection: an explicit tool-output pin below
    // 8k on a wide-window model starves it — a run can take 14
    // truncations at a 2,000-char pin while projected context sat at
    // 136k/800k, and every truncation cost a spool-read round-trip. The
    // pin still wins by design; this says what it costs. A configured
    // value equal to the built-in default is the "auto" sentinel and
    // scales up instead, so only genuine pins warn.
    if let Some(advisory) = tool_output_pin_advisory(
        agent.max_tool_output_chars,
        loop_config.context_window_tokens,
    ) {
        warn!(
            cap = agent.max_tool_output_chars,
            context_window_tokens = loop_config.context_window_tokens,
            "{advisory}"
        );
    }
    Ok(())
}

/// The swarm's retention and token bounds — the half that sits above the
/// cost and decision sections in the ladder.
pub(crate) fn swarm_roster(swarm: &SwarmConfig) -> Result<()> {
    if swarm.wave_retention == 0 {
        return Err(Error::Config(
            "swarm.wave_retention must be > 0 (a large value effectively unbinds)".to_string(),
        ));
    }
    if swarm.max_total_tokens == Some(0) {
        return Err(Error::Config(
            "swarm.max_total_tokens must be > 0 when set (omit the key to leave runs \
             unbounded)"
                .to_string(),
        ));
    }
    Ok(())
}

/// The canvas surface's caps.
pub(crate) fn canvas(canvas: &CanvasConfig) -> Result<()> {
    if canvas.max_html_chars == 0 {
        return Err(Error::Config(
            "canvas.max_html_chars must be > 0".to_string(),
        ));
    }
    if canvas.tab_retention == 0 {
        return Err(Error::Config(
            "canvas.tab_retention must be > 0 (a large value effectively unbinds)".to_string(),
        ));
    }
    Ok(())
}

/// The goal service's caps.
pub(crate) fn goal(goal: &GoalConfig) -> Result<()> {
    if goal.max_iterations == 0 {
        return Err(Error::Config("goal.max_iterations must be > 0".to_string()));
    }
    if goal.failure_pause_threshold == 0 {
        return Err(Error::Config(
            "goal.failure_pause_threshold must be > 0".to_string(),
        ));
    }
    if goal.default_token_budget == Some(0) {
        return Err(Error::Config(
            "goal.default_token_budget must be > 0 when set (omit the key for unbounded \
             goals)"
                .to_string(),
        ));
    }
    Ok(())
}

/// The loop's context and compaction bounds — the half that sits BELOW the
/// cost and decision sections in the ladder.
pub(crate) fn agent_loop_context(agent: &AgentConfig) -> Result<()> {
    let loop_config = &agent.loop_config;

    // Post-run hook: fail-loud on a blank configured command — an empty
    // string means "set but useless" and would otherwise silently disable
    // itself at the first run boundary.
    if loop_config
        .post_run_hook
        .as_deref()
        .is_some_and(|hook| hook.trim().is_empty())
    {
        return Err(Error::Config(
            "agent.loop.post_run_hook must be a non-empty command when set (omit the key to disable)".to_string(),
        ));
    }
    if loop_config
        .inspection_max_turns
        .is_some_and(|turns| turns == 0)
    {
        return Err(Error::Config(
            "agent.loop.inspection_max_turns must be > 0 when set".to_string(),
        ));
    }
    if !(0.0..=1.0).contains(&loop_config.compression_threshold)
        || loop_config.compression_threshold == 0.0
    {
        return Err(Error::Config(
            "agent.loop.compression_threshold must be > 0.0 and <= 1.0".to_string(),
        ));
    }
    if !(0.0..=1.0).contains(&loop_config.microcompact_ratio) {
        return Err(Error::Config(
            "agent.loop.microcompact_ratio must be >= 0.0 and <= 1.0 (0 disables the tier)"
                .to_string(),
        ));
    }
    if !(1..=shared::types::MAX_PARALLEL_TOOL_CALLS).contains(&loop_config.parallel_tool_call_width)
    {
        return Err(Error::Config(format!(
            "agent.loop.parallel_tool_call_width must be in 1..={} (1 disables the wave)",
            shared::types::MAX_PARALLEL_TOOL_CALLS
        )));
    }
    if !(0.0..=1.0).contains(&loop_config.compaction_force_ratio) {
        return Err(Error::Config(
            "agent.loop.compaction_force_ratio must be >= 0.0 and <= 1.0 (0 disables the tier)"
                .to_string(),
        ));
    }
    if loop_config.context_window_tokens == 0 {
        return Err(Error::Config(
            "agent.loop.context_window_tokens must be > 0".to_string(),
        ));
    }
    if loop_config
        .max_instruction_file_chars
        .is_some_and(|chars| chars == 0)
    {
        return Err(Error::Config(
            "agent.loop.max_instruction_file_chars must be > 0 when set; omit it to inject \
             instruction files whole"
                .to_string(),
        ));
    }
    if loop_config
        .fallback_buffer_tokens
        .is_some_and(|buffer| buffer >= loop_config.context_window_tokens)
    {
        return Err(Error::Config(
            "agent.loop.fallback_buffer_tokens must be < agent.loop.context_window_tokens"
                .to_string(),
        ));
    }
    Ok(())
}

/// The agent's runtime shape: sampling temperature, workspace root, and
/// the memory database's path.
pub(crate) fn agent_runtime(agent: &AgentConfig) -> Result<()> {
    if !(0.0..=2.0).contains(&agent.temperature) {
        return Err(Error::Config(format!(
            "Agent temperature {} must be between 0.0 and 2.0",
            agent.temperature
        )));
    }

    // Workspace must be absolute
    if !agent.workspace.is_absolute() {
        return Err(Error::Config(
            "Agent workspace must be an absolute path".to_string(),
        ));
    }

    // Projects root must be absolute as well: the New Project flow joins a
    // folder name onto it, and a relative value would resolve against the
    // process's launch directory — the ambient dependency this knob exists to
    // remove.
    if !agent.projects_root.is_absolute() {
        return Err(Error::Config(
            "Agent projects_root must be an absolute path".to_string(),
        ));
    }

    if agent.memory_path.as_os_str().is_empty() {
        return Err(Error::Config(
            "Agent memory_path must not be empty".to_string(),
        ));
    }
    if !matches!(
        agent.memory_path.extension().and_then(|ext| ext.to_str()),
        Some("db" | "sqlite" | "sqlite3")
    ) {
        return Err(Error::Config(
            "Agent memory_path must use a SQLite file extension (.db, .sqlite, or .sqlite3)"
                .to_string(),
        ));
    }
    Ok(())
}

/// The provider profiles and the reusable connections behind them.
pub(crate) fn multi_agent(config: &Config) -> Result<()> {
    let multi_agent = &config.multi_agent;

    if multi_agent.agents.is_empty() {
        return Err(Error::Config(
            "multi_agent.agents must define at least one provider profile".to_string(),
        ));
    }

    let default_agent = multi_agent.default_agent.as_deref().ok_or_else(|| {
        Error::Config("multi_agent.default_agent must name one provider profile".to_string())
    })?;
    if !multi_agent.agents.contains_key(default_agent) {
        return Err(Error::Config(format!(
            "multi_agent.default_agent '{}' is not defined under multi_agent.agents",
            default_agent
        )));
    }

    for (name, agent) in &multi_agent.agents {
        if name.trim().is_empty() || agent.name.trim().is_empty() {
            return Err(Error::Config(
                "Multi-agent definitions must have non-empty names".to_string(),
            ));
        }
        // Validate the connection shape before resolving: a profile may
        // reference a reusable connection instead of carrying an inline
        // provider block. When it does, the connection supplies the endpoint
        // + key + transport, so the inline base_url is not required.
        let uses_connection = agent.connection.is_some();
        if !uses_connection && agent.provider.base_url.trim().is_empty() {
            return Err(Error::Config(format!(
                "Agent '{}' is missing provider.base_url",
                name
            )));
        }
        if agent.provider.model.trim().is_empty() {
            return Err(Error::Config(format!(
                "Agent '{}' is missing provider.model",
                name
            )));
        }
        if agent
            .behavior
            .context_window_tokens
            .is_some_and(|window| window == 0)
        {
            return Err(Error::Config(format!(
                "Agent '{}' context_window_tokens must be greater than 0",
                name
            )));
        }
        // The runaway guard exists to bound a degenerate loop; a budget
        // this tight strangles every normal turn instead. There is no
        // ceiling — raising it on a trusted long-think profile is the
        // whole point of the knob.
        if agent
            .provider
            .stream_output_char_cap
            .is_some_and(|cap| cap < 1_000)
        {
            return Err(Error::Config(format!(
                "Agent '{}' stream_output_char_cap must be at least 1000",
                name
            )));
        }
        // The stall watch exists to reap a wedged upstream, not to abort
        // legitimate thinking: heartbeats plus scheduling jitter make
        // anything under 30 s a false positive, so a lower bound it is.
        // No ceiling — a long-think profile keeping 600 s (or raising it)
        // is the other half of the knob.
        if agent
            .provider
            .stream_stall_seconds
            .is_some_and(|secs| secs < 30)
        {
            return Err(Error::Config(format!(
                "Agent '{}' stream_stall_seconds must be at least 30",
                name
            )));
        }
        let max_text_cap = shared::output_guard::MAX_TURN_TEXT_CHAR_CAP;
        if agent
            .behavior
            .turn_text_char_cap
            .is_some_and(|cap| cap > max_text_cap)
        {
            return Err(Error::Config(format!(
                "Agent '{name}' turn_text_char_cap must be in 0..={max_text_cap}"
            )));
        }
        // Resolve through the connection layer (errors on a dangling ref)
        // and validate the merged result. This keeps a single source of
        // truth: inline and connection-backed profiles are checked the same.
        let provider = agent.resolve_provider(&multi_agent.connections)?;
        let provider_type = provider
            .provider_type
            .unwrap_or_else(|| llm_providers::ProviderType::from_url(&provider.base_url));
        if agent.provider.experimental_text_tool_protocol
            && provider_type != llm_providers::ProviderType::Local
        {
            return Err(Error::Config(format!(
                "Agent '{}' can only enable experimental_text_tool_protocol for local providers",
                name
            )));
        }
        for fallback in &agent.provider.fallback_providers {
            if fallback == name {
                return Err(Error::Config(format!(
                    "Agent '{}' cannot list itself as a fallback provider",
                    name
                )));
            }
            if !multi_agent.agents.contains_key(fallback) {
                return Err(Error::Config(format!(
                    "Agent '{}' fallback provider '{}' is not defined under multi_agent.agents",
                    name, fallback
                )));
            }
        }
    }

    // Validate the connections themselves: non-empty id + base_url, and the
    // experimental-text-tool-protocol/local guard carried through the
    // connection's provider_type.
    for (id, connection) in &multi_agent.connections {
        if id.trim().is_empty() {
            return Err(Error::Config(
                "multi_agent.connections keys must be non-empty".to_string(),
            ));
        }
        if connection.base_url.trim().is_empty() {
            return Err(Error::Config(format!(
                "Connection '{}' is missing base_url",
                id
            )));
        }
    }

    for (name, agent) in &multi_agent.agents {
        // Use the resolved provider so connection-backed profiles surface the
        // connection's base_url + key ref for this check.
        let provider = agent.resolve_provider(&multi_agent.connections)?;
        if provider
            .api_key_ref
            .as_deref()
            .unwrap_or_default()
            .is_empty()
            && !provider.base_url.contains("localhost")
            && !provider.base_url.contains("127.0.0.1")
        {
            warn!(agent = %name, "Provider API key reference is empty and base_url is not localhost - API calls may fail");
        }
    }
    Ok(())
}

/// The security surface: the gateway's own token, the approval allowlist,
/// the command policy, the sandbox mode, and the child environment.
pub(crate) fn security(gateway: &GatewayConfig, security: &SecurityConfig) -> Result<()> {
    if let Some(token) = &gateway.auth.token {
        if token.trim().is_empty() {
            return Err(Error::Config(
                "Security: [gateway.auth].token must not be empty".to_string(),
            ));
        }
    }

    for prefix in &security.approved_command_prefixes {
        if prefix.trim().is_empty() {
            return Err(Error::Config(
                "security.approved_command_prefixes must not contain empty prefixes".to_string(),
            ));
        }
    }
    if security.denied_command_prefixes.iter().any(|prefix| {
        prefix.trim().trim_end_matches('*').trim().is_empty() || prefix.contains(['\n', '\r', '\0'])
    }) {
        return Err(Error::Config(
            "security.denied_command_prefixes must contain nonempty single-line command prefixes"
                .to_string(),
        ));
    }
    security.command_policy.validate()?;
    if !security.network_policy.enabled && security.command_policy.0.iter().any(|rule| rule.network)
    {
        return Err(Error::Config(
            "command policy cannot enable network while security.network_policy.enabled is false"
                .to_string(),
        ));
    }
    if matches!(security.sandbox_mode, SandboxMode::FullAccess) && !security.network_policy.enabled
    {
        return Err(Error::Config(
            "security.sandbox_mode = full-access requires security.network_policy.enabled = true"
                .to_string(),
        ));
    }
    for dir in security.resolved_extra_child_path_dirs() {
        if !dir.is_absolute() {
            return Err(Error::Config(format!(
                "security.extra_child_path_dirs entries must be absolute (a leading ~ is expanded): '{}'",
                dir.display()
            )));
        }
    }
    for key in security.extra_child_env.keys() {
        if SECURITY_OWNED_ENV.contains(&key.as_str()) {
            return Err(Error::Config(format!(
                "security.extra_child_env key '{key}' is owned by the sandbox builder and cannot be overridden"
            )));
        }
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            return Err(Error::Config(format!(
                "security.extra_child_env key '{key}' is not a valid environment variable name"
            )));
        }
    }
    Ok(())
}

/// The gateway's exposure rule: a non-loopback bind is reachable from
/// other machines, where a locally-generated token file cannot be handed
/// off — an explicit token is required.
pub(crate) fn gateway_exposure(gateway: &GatewayConfig) -> Result<()> {
    let is_loopback =
        gateway.bind == "127.0.0.1" || gateway.bind == "localhost" || gateway.bind == "::1";

    if !is_loopback && gateway.auth.token.is_none() {
        return Err(Error::Config(
            "Security: binding a non-loopback address requires an explicit \
             [gateway.auth] token — set one in the config before exposing the gateway."
                .to_string(),
        ));
    }
    Ok(())
}

/// The plaintext-exposure warning for a network-facing bind. A non-loopback
/// bind without `[gateway] tls` serves the bearer token and every session body
/// in cleartext. It stays a warning rather than a refusal because fronting the
/// gateway with a TLS-terminating proxy is a supported shape.
pub fn plaintext_bind_warning(gateway: &GatewayConfig) -> Option<String> {
    let is_loopback =
        gateway.bind == "127.0.0.1" || gateway.bind == "localhost" || gateway.bind == "::1";
    if is_loopback || gateway.tls.is_some() {
        return None;
    }
    Some(format!(
        "gateway binds {} with no [gateway] tls: bearer tokens and session content          cross this network in cleartext. Configure [gateway] tls, or terminate TLS          in front of the gateway, on any network you do not control.",
        gateway.bind
    ))
}

/// The swarm's worker and wave bounds.
pub(crate) fn swarm_bounds(swarm: &SwarmConfig) -> Result<()> {
    if swarm.default_workers < 2 || swarm.default_workers > swarm.max_workers {
        return Err(Error::Config(format!(
            "swarm.default_workers ({}) must be in [2, swarm.max_workers ({})]",
            swarm.default_workers, swarm.max_workers
        )));
    }
    if swarm.max_workers > 2048 {
        return Err(Error::Config(format!(
            "swarm.max_workers ({}) exceeds the hard cap of 2048",
            swarm.max_workers
        )));
    }
    if swarm.max_iterations == Some(0) {
        return Err(Error::Config(
            "swarm.max_iterations must be > 0 when set".to_string(),
        ));
    }
    if !(1..=31_536_000).contains(&swarm.child_wall_clock_seconds) {
        return Err(Error::Config(
            "swarm.child_wall_clock_seconds must be between 1 and 31536000".to_string(),
        ));
    }
    if swarm.max_waves == 0 {
        return Err(Error::Config(
            "swarm.max_waves must be > 0 (a large value effectively unbinds)".to_string(),
        ));
    }
    if !(200..=100_000).contains(&swarm.max_task_chars) {
        return Err(Error::Config(format!(
            "swarm.max_task_chars ({}) must be in [200, 100000] — the cap must bound \
             child contracts without forbidding them",
            swarm.max_task_chars
        )));
    }
    if swarm.flow_shrink_cooldown_ms == 0 {
        return Err(Error::Config(
            "swarm.flow_shrink_cooldown_ms must be > 0 (set \
             flow_max_requeues = 0 to disable requeue instead)"
                .to_string(),
        ));
    }
    if swarm.flow_quiet_grow_ms == 0 {
        return Err(Error::Config(
            "swarm.flow_quiet_grow_ms must be > 0".to_string(),
        ));
    }
    Ok(())
}

/// The brain router's references: the engine enum is already constrained by
/// serde (unknown variants fail at parse time), so only the references need
/// checking — a typo in router_model or a cohort member key should fail
/// at load time, not at the first Auto launch.
pub(crate) fn brain_router(
    router: &BrainRouterConfig,
    agents: &HashMap<String, llm_providers::AgentConfig>,
) -> Result<()> {
    if let Some(model) = &router.router_model {
        if !agents.contains_key(model) {
            return Err(Error::Config(format!(
                "brain_router.router_model ('{model}') is not a configured [multi_agent.agents] entry"
            )));
        }
    }
    for key in router.cohort.members.keys() {
        if !agents.contains_key(key) {
            return Err(Error::Config(format!(
                "brain_router.cohort member '{key}' is not a configured [multi_agent.agents] entry"
            )));
        }
    }
    Ok(())
}

/// Consult (Small-Brain → Big-Brain reach-up). The defaults are always
/// valid; only the optional caps need sanity bounds. Whether the feature
/// is *useful* (both a Big and a Small brain configured) is a runtime
/// no-op in the gateway's wiring, not a load-time error — matching how
/// swarm treats a missing big-brain roster.
pub(crate) fn consult(consult: &ConsultConfig) -> Result<()> {
    if let Some(max) = consult.max_iterations {
        if max <= 0 {
            return Err(Error::Config(format!(
                "consult.max_iterations ({max}) must be > 0 when set"
            )));
        }
    }
    if let Some(max_per_turn) = consult.max_per_turn {
        if max_per_turn == 0 {
            return Err(Error::Config(
                "consult.max_per_turn must be > 0 when set (use unset/None for unlimited)"
                    .to_string(),
            ));
        }
    }
    if let Some(seconds) = consult.max_turn_seconds {
        if seconds == 0 {
            return Err(Error::Config(
                "consult.max_turn_seconds must be > 0 when set (use unset/None for unbounded)"
                    .to_string(),
            ));
        }
    }

    // F-27: the Big-Brain tool allowlists are safety boundaries, not
    // preferences. The one-level-only invariant (a Big Brain answering a
    // consult must not itself consult or fan out a swarm) and the
    // read-only boundary (no workspace-mutation tools) are load-time
    // errors; the broker additionally filters `consult`/`swarm_*` at use
    // time as defense in depth.
    for (key, tools, read_only) in [
        (
            "consult.big_brain_read_tools",
            consult.big_brain_read_tools.as_ref(),
            true,
        ),
        (
            "consult.big_brain_write_tools",
            consult.big_brain_write_tools.as_ref(),
            false,
        ),
    ] {
        let Some(tools) = tools else { continue };
        for tool in tools {
            if matches!(
                tool.as_str(),
                "consult" | "swarm_spawn" | "swarm_apply" | "swarm_channel"
            ) {
                return Err(Error::Config(format!(
                    "{key} must not include '{tool}' — a Big Brain answering a consult \
                     cannot itself consult or fan out a swarm (one level only)"
                )));
            }
            if read_only
                && matches!(
                    tool.as_str(),
                    "edit" | "write" | "workspace_patch" | "apply_patch"
                )
            {
                return Err(Error::Config(format!(
                    "{key} must not include '{tool}' — the read-only consult boundary \
                     excludes workspace-mutation tools"
                )));
            }
        }
    }
    Ok(())
}

/// web_search: hard-fail on out-of-range max_results; warn-only when a
/// key-bearing provider is selected without an api_key_ref (the tool
/// falls back to the free DuckDuckGo/Keenable chain at runtime rather than
/// blocking startup). The keyless providers need no key and never warn.
pub(crate) fn web_search(web_search: &WebSearchConfig) -> Result<()> {
    if !(1..=10).contains(&web_search.max_results) {
        return Err(Error::Config(format!(
            "web_search.max_results ({}) must be in [1, 10]",
            web_search.max_results
        )));
    }
    if !matches!(
        web_search.provider,
        WebSearchProviderKind::DuckDuckGo | WebSearchProviderKind::Keenable
    ) && web_search
        .api_key_ref
        .as_deref()
        .unwrap_or_default()
        .is_empty()
    {
        warn!(
            provider = ?web_search.provider,
            "web_search.api_key_ref is empty for a key-bearing provider — \
             falling back to the free search chain at runtime"
        );
    }
    Ok(())
}

#[cfg(test)]
mod plaintext_bind_tests {
    use super::*;

    fn gateway(bind: &str, with_tls: bool) -> GatewayConfig {
        let mut gateway = crate::Config::default().gateway;
        gateway.bind = bind.to_string();
        gateway.tls = with_tls.then(|| crate::schema::TlsConfig {
            cert: "/cfg/cert.pem".into(),
            key: "/cfg/key.pem".into(),
            port: None,
        });
        gateway
    }

    #[test]
    fn a_loopback_bind_never_warns() {
        assert!(plaintext_bind_warning(&gateway("127.0.0.1", false)).is_none());
        assert!(plaintext_bind_warning(&gateway("localhost", false)).is_none());
        assert!(plaintext_bind_warning(&gateway("::1", false)).is_none());
    }

    #[test]
    fn a_network_bind_without_tls_warns() {
        let warning = plaintext_bind_warning(&gateway("0.0.0.0", false)).expect("warning");
        assert!(warning.contains("0.0.0.0"), "{warning}");
        assert!(warning.contains("cleartext"), "{warning}");
    }

    #[test]
    fn a_network_bind_with_tls_is_quiet() {
        assert!(plaintext_bind_warning(&gateway("0.0.0.0", true)).is_none());
    }
}
