//! Characterization tests for the config validation ladder.
//!
//! `Config::validate` is where a bad config is refused, and the message it
//! prints is what the operator reads to fix it — the message is part of the
//! product, not an implementation detail. These tests pin that surface:
//! every rejection message, verbatim, and the order the ladder checks in
//! (the first failing check is the one the operator sees).
//!
//! Written BEFORE the ladder was split into per-section validators, so a
//! message that drifts, or a check that moves, fails here first.

use crate::{Config, Error};
use std::path::PathBuf;

/// One rejection: how to break exactly one rule, and the message the
/// operator must see when it breaks.
struct Case {
    name: &'static str,
    break_it: fn(&mut Config),
    message: String,
}

fn case(name: &'static str, break_it: fn(&mut Config), message: &str) -> Case {
    Case {
        name,
        break_it,
        message: message.to_string(),
    }
}

fn abs_tls_path(file_name: &str) -> PathBuf {
    std::env::temp_dir().join(file_name)
}

fn rel_tls_path(file_name: &str) -> PathBuf {
    PathBuf::from("relative").join(file_name)
}

/// The ladder's cases, in the order the ladder checks them.
fn cases() -> Vec<Case> {
    let defaults = Config::default();
    vec![
        // ---- gateway ----
        case(
            "gateway port",
            |c| c.gateway.port = 0,
            "Gateway port cannot be 0",
        ),
        case(
            "gateway bind",
            |c| c.gateway.bind = String::new(),
            "Gateway bind address cannot be empty",
        ),
        case(
            "gateway tls cert path is relative",
            |c| {
                c.gateway.tls = Some(crate::TlsConfig {
                    cert: rel_tls_path("cert.pem"),
                    key: abs_tls_path("key.pem"),
                    port: None,
                });
            },
            &format!(
                "[gateway] tls paths must be absolute: {}",
                rel_tls_path("cert.pem").display()
            ),
        ),
        case(
            "gateway tls key path is relative",
            |c| {
                c.gateway.tls = Some(crate::TlsConfig {
                    cert: abs_tls_path("cert.pem"),
                    key: rel_tls_path("key.pem"),
                    port: None,
                });
            },
            &format!(
                "[gateway] tls paths must be absolute: {}",
                rel_tls_path("key.pem").display()
            ),
        ),
        case(
            "gateway tls cert and key collide",
            |c| {
                c.gateway.tls = Some(crate::TlsConfig {
                    cert: abs_tls_path("pair.pem"),
                    key: abs_tls_path("pair.pem"),
                    port: None,
                });
            },
            "[gateway] tls.cert and tls.key must name different files",
        ),
        case(
            "gateway tls port collides with the plain port",
            |c| {
                c.gateway.tls = Some(crate::TlsConfig {
                    cert: abs_tls_path("cert.pem"),
                    key: abs_tls_path("key.pem"),
                    port: Some(c.gateway.port),
                });
            },
            "[gateway] tls.port must differ from [gateway] port — the plain listener serves the local clients",
        ),
        case(
            "gateway tls port is zero",
            |c| {
                c.gateway.tls = Some(crate::TlsConfig {
                    cert: abs_tls_path("cert.pem"),
                    key: abs_tls_path("key.pem"),
                    port: Some(0),
                });
            },
            "[gateway] tls.port cannot be 0",
        ),
        // ---- declared roots ----
        case(
            "additional workspace is relative",
            |c| c.agent.additional_workspaces = vec!["relative/path".to_string()],
            "agent.additional_workspaces entry 'relative/path' must be an absolute path",
        ),
        case(
            "sandbox read root is relative",
            |c| c.security.sandbox_read_roots = vec!["relative/path".to_string()],
            "security.sandbox_read_roots entry 'relative/path' must be an absolute path",
        ),
        // ---- agent core ----
        case(
            "agent model",
            |c| c.agent.model = String::new(),
            "Agent model cannot be empty",
        ),
        // ---- agent loop bounds (first slice) ----
        case(
            "max turn seconds",
            |c| c.agent.loop_config.max_turn_seconds = Some(0),
            "agent.loop.max_turn_seconds must be > 0 when set (a large value effectively unbinds)",
        ),
        case(
            "inspection nudge after",
            |c| c.agent.loop_config.inspection_nudge_after = 0,
            "agent.loop.inspection_nudge_after must be > 0",
        ),
        case(
            "checkpoint retention",
            |c| c.agent.loop_config.checkpoint_retention = 0,
            "agent.loop.checkpoint_retention must be > 0 (a large value effectively unbinds)",
        ),
        case(
            "spool retention",
            |c| c.agent.loop_config.spool_retention = 0,
            "agent.loop.spool_retention must be > 0 (a large value effectively unbinds; disable the \
             spool itself with tool_result_spool = false)",
        ),
        case(
            "receipt retention",
            |c| c.agent.loop_config.receipt_retention = 0,
            "agent.loop.receipt_retention must be > 0 (a large value effectively unbinds)",
        ),
        case(
            "background job cap",
            |c| c.agent.loop_config.background_job_cap = 0,
            "agent.loop.background_job_cap must be in 1..=16",
        ),
        case(
            "background job timeout",
            |c| c.agent.loop_config.background_job_timeout_seconds = 0,
            "agent.loop.background_job_timeout_seconds must be in 1..=7200",
        ),
        case(
            "persona name safety",
            |c| c.agent.loop_config.persona = Some("../escape".to_string()),
            "agent.loop.persona must be a safe file name (letters, digits, '-' or '_')",
        ),
        // ---- swarm (first slice) ----
        case(
            "swarm wave retention",
            |c| c.swarm.wave_retention = 0,
            "swarm.wave_retention must be > 0 (a large value effectively unbinds)",
        ),
        case(
            "swarm max total tokens",
            |c| c.swarm.max_total_tokens = Some(0),
            "swarm.max_total_tokens must be > 0 when set (omit the key to leave runs unbounded)",
        ),
        // ---- canvas ----
        case(
            "canvas max html chars",
            |c| c.canvas.max_html_chars = 0,
            "canvas.max_html_chars must be > 0",
        ),
        case(
            "canvas tab retention",
            |c| c.canvas.tab_retention = 0,
            "canvas.tab_retention must be > 0 (a large value effectively unbinds)",
        ),
        // ---- goal ----
        case(
            "goal max iterations",
            |c| c.goal.max_iterations = 0,
            "goal.max_iterations must be > 0",
        ),
        case(
            "goal failure pause threshold",
            |c| c.goal.failure_pause_threshold = 0,
            "goal.failure_pause_threshold must be > 0",
        ),
        case(
            "goal default token budget",
            |c| c.goal.default_token_budget = Some(0),
            "goal.default_token_budget must be > 0 when set (omit the key for unbounded goals)",
        ),
        // ---- agent loop bounds (second slice) ----
        case(
            "post run hook",
            |c| c.agent.loop_config.post_run_hook = Some("   ".to_string()),
            "agent.loop.post_run_hook must be a non-empty command when set (omit the key to disable)",
        ),
        case(
            "inspection max turns",
            |c| c.agent.loop_config.inspection_max_turns = Some(0),
            "agent.loop.inspection_max_turns must be > 0 when set",
        ),
        case(
            "compression threshold",
            |c| c.agent.loop_config.compression_threshold = 1.5,
            "agent.loop.compression_threshold must be > 0.0 and <= 1.0",
        ),
        case(
            "microcompact ratio",
            |c| c.agent.loop_config.microcompact_ratio = 1.5,
            "agent.loop.microcompact_ratio must be >= 0.0 and <= 1.0 (0 disables the tier)",
        ),
        case(
            "compaction force ratio",
            |c| c.agent.loop_config.compaction_force_ratio = 1.5,
            "agent.loop.compaction_force_ratio must be >= 0.0 and <= 1.0 (0 disables the tier)",
        ),
        case(
            "parallel tool call width",
            |c| c.agent.loop_config.parallel_tool_call_width = 0,
            "agent.loop.parallel_tool_call_width must be in 1..=4 (1 disables the wave)",
        ),
        case(
            "context window tokens",
            |c| c.agent.loop_config.context_window_tokens = 0,
            "agent.loop.context_window_tokens must be > 0",
        ),
        case(
            "max instruction file chars",
            |c| c.agent.loop_config.max_instruction_file_chars = Some(0),
            "agent.loop.max_instruction_file_chars must be > 0 when set; omit it to inject \
             instruction files whole",
        ),
        case(
            "fallback buffer tokens",
            |c| {
                c.agent.loop_config.fallback_buffer_tokens =
                    Some(c.agent.loop_config.context_window_tokens)
            },
            "agent.loop.fallback_buffer_tokens must be < agent.loop.context_window_tokens",
        ),
        // ---- agent runtime ----
        case(
            "agent temperature",
            |c| c.agent.temperature = 5.0,
            "Agent temperature 5 must be between 0.0 and 2.0",
        ),
        case(
            "agent workspace is relative",
            |c| c.agent.workspace = PathBuf::from("relative/workspace"),
            "Agent workspace must be an absolute path",
        ),
        case(
            "agent projects_root is relative",
            |c| c.agent.projects_root = PathBuf::from("relative/projects"),
            "Agent projects_root must be an absolute path",
        ),
        case(
            "agent memory path is empty",
            |c| c.agent.memory_path = PathBuf::new(),
            "Agent memory_path must not be empty",
        ),
        case(
            "agent memory path extension",
            |c| c.agent.memory_path = PathBuf::from("/tmp/oxagent-memory.txt"),
            "Agent memory_path must use a SQLite file extension (.db, .sqlite, or .sqlite3)",
        ),
        // ---- multi-agent ----
        case(
            "no agent profiles",
            |c| c.multi_agent.agents.clear(),
            "multi_agent.agents must define at least one provider profile",
        ),
        case(
            "no default agent",
            |c| c.multi_agent.default_agent = None,
            "multi_agent.default_agent must name one provider profile",
        ),
        case(
            "default agent is undefined",
            |c| c.multi_agent.default_agent = Some("ghost".to_string()),
            "multi_agent.default_agent 'ghost' is not defined under multi_agent.agents",
        ),
        case(
            "agent name is blank",
            |c| {
                c.multi_agent
                    .agents
                    .get_mut("local")
                    .expect("default profile")
                    .name = "  ".to_string();
            },
            "Multi-agent definitions must have non-empty names",
        ),
        case(
            "agent base url",
            |c| {
                c.multi_agent
                    .agents
                    .get_mut("local")
                    .expect("default profile")
                    .provider
                    .base_url = String::new();
            },
            "Agent 'local' is missing provider.base_url",
        ),
        case(
            "agent model",
            |c| {
                c.multi_agent
                    .agents
                    .get_mut("local")
                    .expect("default profile")
                    .provider
                    .model = String::new();
            },
            "Agent 'local' is missing provider.model",
        ),
        case(
            "agent context window",
            |c| {
                c.multi_agent
                    .agents
                    .get_mut("local")
                    .expect("default profile")
                    .behavior
                    .context_window_tokens = Some(0);
            },
            "Agent 'local' context_window_tokens must be greater than 0",
        ),
        case(
            "agent stream output cap",
            |c| {
                c.multi_agent
                    .agents
                    .get_mut("local")
                    .expect("default profile")
                    .provider
                    .stream_output_char_cap = Some(999);
            },
            "Agent 'local' stream_output_char_cap must be at least 1000",
        ),
        case(
            "agent stream stall seconds",
            |c| {
                c.multi_agent
                    .agents
                    .get_mut("local")
                    .expect("default profile")
                    .provider
                    .stream_stall_seconds = Some(10);
            },
            "Agent 'local' stream_stall_seconds must be at least 30",
        ),
        case(
            "text tool protocol needs a local provider",
            |c| {
                let agent = c.multi_agent.agents.get_mut("local").expect("default profile");
                agent.provider.provider_type = Some(llm_providers::ProviderType::Cloud);
                agent.provider.experimental_text_tool_protocol = true;
            },
            "Agent 'local' can only enable experimental_text_tool_protocol for local providers",
        ),
        case(
            "agent falls back to itself",
            |c| {
                c.multi_agent
                    .agents
                    .get_mut("local")
                    .expect("default profile")
                    .provider
                    .fallback_providers = vec!["local".to_string()];
            },
            "Agent 'local' cannot list itself as a fallback provider",
        ),
        case(
            "agent falls back to an undefined profile",
            |c| {
                c.multi_agent
                    .agents
                    .get_mut("local")
                    .expect("default profile")
                    .provider
                    .fallback_providers = vec!["ghost".to_string()];
            },
            "Agent 'local' fallback provider 'ghost' is not defined under multi_agent.agents",
        ),
        case(
            "connection key is blank",
            |c| {
                c.multi_agent.connections.insert(
                    String::new(),
                    toml::from_str("base_url = \"https://example.invalid\"").expect("connection"),
                );
            },
            "multi_agent.connections keys must be non-empty",
        ),
        case(
            "connection base url",
            |c| {
                c.multi_agent.connections.insert(
                    "pool".to_string(),
                    toml::from_str("base_url = \"\"").expect("connection"),
                );
            },
            "Connection 'pool' is missing base_url",
        ),
        // ---- security ----
        case(
            "gateway auth token",
            |c| c.gateway.auth.token = Some("  ".to_string()),
            "Security: [gateway.auth].token must not be empty",
        ),
        case(
            "approved command prefix",
            |c| c.security.approved_command_prefixes = vec!["  ".to_string()],
            "security.approved_command_prefixes must not contain empty prefixes",
        ),
        case(
            "command policy network without network policy",
            |c| {
                let mut rule = c.security.command_policy.0[0].clone();
                rule.executable = "curl".to_string();
                rule.network = true;
                c.security.command_policy.0.push(rule);
                c.security.network_policy.enabled = false;
            },
            "command policy cannot enable network while security.network_policy.enabled is false",
        ),
        case(
            "full access without network",
            |c| {
                c.security.sandbox_mode = crate::SandboxMode::FullAccess;
                c.security.network_policy.enabled = false;
            },
            "security.sandbox_mode = full-access requires security.network_policy.enabled = true",
        ),
        case(
            "extra child path dir is relative",
            |c| c.security.extra_child_path_dirs = vec!["relative/dir".to_string()],
            "security.extra_child_path_dirs entries must be absolute (a leading ~ is expanded): \
             'relative/dir'",
        ),
        case(
            "extra child env key is owned",
            |c| {
                c.security
                    .extra_child_env
                    .insert("PATH".to_string(), "/bin".to_string());
            },
            "security.extra_child_env key 'PATH' is owned by the sandbox builder and cannot be \
             overridden",
        ),
        case(
            "extra child env key is malformed",
            |c| {
                c.security
                    .extra_child_env
                    .insert("BAD=KEY".to_string(), "value".to_string());
            },
            "security.extra_child_env key 'BAD=KEY' is not a valid environment variable name",
        ),
        // ---- gateway exposure ----
        case(
            "non-loopback bind without a token",
            |c| {
                c.gateway.bind = "0.0.0.0".to_string();
                c.gateway.auth.token = None;
            },
            "Security: binding a non-loopback address requires an explicit [gateway.auth] token — \
             set one in the config before exposing the gateway.",
        ),
        // ---- swarm bounds ----
        Case {
            name: "swarm default workers",
            break_it: |c| c.swarm.default_workers = 1,
            message: format!(
                "swarm.default_workers (1) must be in [2, swarm.max_workers ({})]",
                defaults.swarm.max_workers
            ),
        },
        case(
            "swarm max workers",
            |c| c.swarm.max_workers = 2049,
            "swarm.max_workers (2049) exceeds the hard cap of 2048",
        ),
        case(
            "swarm max iterations",
            |c| c.swarm.max_iterations = Some(0),
            "swarm.max_iterations must be > 0 when set",
        ),
        case(
            "swarm max waves",
            |c| c.swarm.max_waves = 0,
            "swarm.max_waves must be > 0 (a large value effectively unbinds)",
        ),
        case(
            "swarm max task chars",
            |c| c.swarm.max_task_chars = 10,
            "swarm.max_task_chars (10) must be in [200, 100000] — the cap must bound child \
             contracts without forbidding them",
        ),
        case(
            "swarm flow shrink cooldown",
            |c| c.swarm.flow_shrink_cooldown_ms = 0,
            "swarm.flow_shrink_cooldown_ms must be > 0 (set flow_max_requeues = 0 to disable requeue \
             instead)",
        ),
        case(
            "swarm flow quiet grow",
            |c| c.swarm.flow_quiet_grow_ms = 0,
            "swarm.flow_quiet_grow_ms must be > 0",
        ),
        // ---- brain router ----
        case(
            "router model is undefined",
            |c| c.brain_router.router_model = Some("ghost".to_string()),
            "brain_router.router_model ('ghost') is not a configured [multi_agent.agents] entry",
        ),
        case(
            "cohort member is undefined",
            |c| {
                c.brain_router
                    .cohort
                    .members
                    .insert("ghost".to_string(), Default::default());
            },
            "brain_router.cohort member 'ghost' is not a configured [multi_agent.agents] entry",
        ),
        // ---- consult ----
        case(
            "consult max iterations",
            |c| c.consult.max_iterations = Some(0),
            "consult.max_iterations (0) must be > 0 when set",
        ),
        case(
            "consult max per turn",
            |c| c.consult.max_per_turn = Some(0),
            "consult.max_per_turn must be > 0 when set (use unset/None for unlimited)",
        ),
        case(
            "consult max turn seconds",
            |c| c.consult.max_turn_seconds = Some(0),
            "consult.max_turn_seconds must be > 0 when set (use unset/None for unbounded)",
        ),
        case(
            "big brain read tools may not consult",
            |c| c.consult.big_brain_read_tools = Some(vec!["consult".to_string()]),
            "consult.big_brain_read_tools must not include 'consult' — a Big Brain answering a \
             consult cannot itself consult or fan out a swarm (one level only)",
        ),
        case(
            "big brain read tools may not edit",
            |c| c.consult.big_brain_read_tools = Some(vec!["edit".to_string()]),
            "consult.big_brain_read_tools must not include 'edit' — the read-only consult boundary \
             excludes workspace-mutation tools",
        ),
        case(
            "big brain write tools may not fan out",
            |c| c.consult.big_brain_write_tools = Some(vec!["swarm_spawn".to_string()]),
            "consult.big_brain_write_tools must not include 'swarm_spawn' — a Big Brain answering \
             a consult cannot itself consult or fan out a swarm (one level only)",
        ),
        // ---- web search ----
        case(
            "web search max results",
            |c| c.web_search.max_results = 0,
            "web_search.max_results (0) must be in [1, 10]",
        ),
    ]
}

#[test]
fn the_default_config_validates() {
    Config::default()
        .validate()
        .expect("the default config must pass its own ladder");
}

#[test]
fn every_rejection_message_is_verbatim() {
    for case in cases() {
        let mut config = Config::default();
        (case.break_it)(&mut config);
        let err = config
            .validate()
            .err()
            .unwrap_or_else(|| panic!("case {}: expected a rejection", case.name));
        let message = match err {
            Error::Config(message) => message,
            other => panic!("case {}: expected a config error, got {other:?}", case.name),
        };
        assert_eq!(message, case.message, "case: {}", case.name);
    }
}

#[test]
fn the_first_failing_check_is_the_one_the_operator_sees() {
    // A config broken in several places reports the FIRST break in ladder
    // order, not an arbitrary one: the order is part of what the operator
    // reads.
    let mut config = Config::default();
    config.gateway.port = 0;
    config.agent.model = String::new();
    config.web_search.max_results = 0;

    let err = config.validate().expect_err("a broken config is rejected");
    let Error::Config(message) = err else {
        panic!("expected a config error");
    };
    assert_eq!(message, "Gateway port cannot be 0");

    // And with the first break repaired, the next one surfaces.
    let mut config = Config::default();
    config.gateway.port = 0;
    config.agent.model = String::new();
    config.gateway.port = 18789;

    let err = config.validate().expect_err("a broken config is rejected");
    let Error::Config(message) = err else {
        panic!("expected a config error");
    };
    assert_eq!(message, "Agent model cannot be empty");
}
